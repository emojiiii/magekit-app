//! 录制任务启动、状态回收和文件收尾。

use super::{RecordingPage, ToastLevel};
use chrono::Utc;
use gpui::*;
use gpui_kit::component::{WindowExt, notification::Notification};
use live_recorder::{RecordConfig, RecordStatus, VideoQuality, recorder::RecordingHandle};
use magekit_shared::types::{
    LiveRecordConfig, LiveRecordQuality, LiveRoomStatus, MonitoredRoom, RecordingTask,
    RecordingTaskStatus, RoomRecordingRule,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

pub(super) fn recording_outcome(
    config: &LiveRecordConfig,
    input_path: &Path,
    status: RecordStatus,
) -> (RecordingTaskStatus, Option<PathBuf>) {
    let has_media = std::fs::metadata(input_path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0);
    let task_status = match status {
        RecordStatus::Error(message) => RecordingTaskStatus::Failed(message),
        RecordStatus::Completed if !has_media => {
            RecordingTaskStatus::Failed(crate::i18n::tr("录制结束但未写入媒体数据").to_string())
        }
        RecordStatus::Stopped if !has_media => RecordingTaskStatus::Cancelled,
        RecordStatus::Completed | RecordStatus::Stopped => RecordingTaskStatus::Completed,
        _ => unreachable!("录制任务尚未结束"),
    };

    let target_ext = config.transcode_format.as_deref().unwrap_or("mp4");
    let already_target = input_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(target_ext));
    let output = (config.auto_transcode && has_media && !already_target)
        .then(|| input_path.with_extension(target_ext));
    (task_status, output)
}

pub(super) use crate::app::recording::remux_recording;

struct RunPolicy {
    rule: RoomRecordingRule,
    automatic: bool,
}

impl RunPolicy {
    fn time_limit(&self, seconds: u64) -> Option<(&'static str, bool)> {
        if self
            .rule
            .max_duration_secs
            .is_some_and(|limit| seconds >= limit)
        {
            return Some(("录制达到单场时长上限", true));
        }
        if self.automatic && !self.rule.allows_automatic_at(chrono::Local::now().time()) {
            return Some(("自动录制时段已结束", false));
        }
        None
    }
}

fn disk_limit(path: &Path, minimum: u64) -> anyhow::Result<()> {
    let parent = path.parent().expect("录制文件必须位于输出目录");
    let available = magekit_shared::utils::get_available_space(parent)?;
    anyhow::ensure!(
        available >= minimum,
        "{}",
        crate::i18n::tr("剩余磁盘空间低于录制限制")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::disk_limit;

    #[test]
    fn disk_limit_checks_the_recording_directory_volume() {
        let directory = tempfile::tempdir().unwrap();
        let future_file = directory.path().join("capture.ts");
        assert!(disk_limit(&future_file, 0).is_ok());
        assert!(disk_limit(&future_file, u64::MAX).is_err());
    }
}

fn media_path(path: &Path) -> Option<PathBuf> {
    std::fs::metadata(path)
        .is_ok_and(|file| file.is_file() && file.len() > 0)
        .then(|| path.to_owned())
}

impl RecordingPage {
    pub(super) fn resolve_ffmpeg_path(&self) -> Option<PathBuf> {
        let bundled = self
            .app_state
            .tool_manager
            .storage
            .get_tool_path(magekit_shared::ToolType::Ffmpeg);
        if bundled.exists() {
            return Some(bundled);
        }
        magekit_shared::resolve_ffmpeg_path().or_else(|| which::which("ffmpeg").ok())
    }

    fn start_transcode_in_background(
        &mut self,
        room_id: Uuid,
        task_id: Uuid,
        input_path: PathBuf,
        output_path: PathBuf,
        completion_status: RecordingTaskStatus,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(ffmpeg) = self.resolve_ffmpeg_path() else {
            self.push_toast(
                ToastLevel::Warning,
                crate::i18n::tr("未找到 ffmpeg，跳过自动转码"),
            );
            self.finish_history(task_id, input_path, completion_status, reason, cx);
            return;
        };

        if let Some(task) = self
            .room_states
            .get_mut(&room_id)
            .and_then(|state| state.current_task.as_mut())
            .filter(|task| task.id == task_id)
        {
            task.status = RecordingTaskStatus::Transcoding;
        }
        let interrupted = matches!(&completion_status, RecordingTaskStatus::Failed(_));
        self.push_toast(
            ToastLevel::Info,
            if interrupted {
                crate::i18n::tr("录制中断，正在转封装已录内容")
            } else {
                crate::i18n::tr("录制已完成，后台转码中")
            },
        );

        let runtime = self.app_state.runtime.clone();
        let history = self.app_state.recording_history.clone();
        cx.spawn(async move |this, cx| {
            let ui_output = output_path.clone();
            let history_completion = completion_status.clone();
            let result = runtime
                .spawn(async move {
                    if let Err(error) =
                        history.note_active(task_id, &input_path, RecordingTaskStatus::Transcoding)
                    {
                        tracing::warn!("无法更新录制历史: {error}");
                    }
                    let result = remux_recording(&ffmpeg, &input_path, &output_path).await;
                    let (path, status) = match &result {
                        Ok(_) => (Some(output_path), history_completion),
                        Err(error) => (
                            media_path(&input_path),
                            RecordingTaskStatus::Failed(error.to_string()),
                        ),
                    };
                    if let Err(error) = history.finish(task_id, &input_path, path, status, reason) {
                        tracing::warn!("无法保存录制收尾记录: {error}");
                    }
                    result
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = this.update(cx, move |page, cx| {
                let task = page
                    .room_states
                    .get_mut(&room_id)
                    .and_then(|state| state.current_task.as_mut())
                    .filter(|task| task.id == task_id);

                match result {
                    Ok(delete_error) => {
                        if let Some(task) = task {
                            task.output_path = ui_output;
                            task.status = if interrupted {
                                completion_status
                            } else {
                                RecordingTaskStatus::Completed
                            };
                        }
                        if interrupted {
                            page.push_toast(
                                ToastLevel::Success,
                                crate::i18n::tr("部分录制已转封装"),
                            );
                        }
                        if let Some(error) = delete_error {
                            page.push_toast(
                                ToastLevel::Warning,
                                crate::i18n::format(
                                    "已转码但清理源文件失败：{}",
                                    &[error.to_string()],
                                ),
                            );
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if let Some(task) = task {
                            task.status = RecordingTaskStatus::Failed(message.clone());
                        }
                        page.push_toast(
                            ToastLevel::Error,
                            crate::i18n::format("转码失败：{}", &[message]),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_history(
        &self,
        id: Uuid,
        input: PathBuf,
        status: RecordingTaskStatus,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let history = self.app_state.recording_history.clone();
        cx.spawn(async move |_, _| {
            smol::unblock(move || {
                if let Err(error) = history.finish(id, &input, media_path(&input), status, reason) {
                    tracing::warn!("无法保存录制收尾记录: {error}");
                }
            })
            .await;
        })
        .detach();
    }

    fn platform_record_dir_name(platform: &str) -> &str {
        match platform {
            // 兼容旧配置（曾保存为中文平台名）
            "抖音直播" | "douyin" => "抖音直播",
            "B站直播" | "bilibili" => "B站直播",
            "虎牙直播" | "huya" => "虎牙直播",
            "斗鱼直播" | "douyu" => "斗鱼直播",
            "快手直播" | "kuaishou" => "快手直播",
            "SOOP" | "soop" => "SOOP",
            other => other,
        }
    }

    fn sanitize_path_component(raw: &str) -> String {
        let mut s = raw
            .chars()
            .map(|c| match c {
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                c if c.is_control() => '_',
                c => c,
            })
            .collect::<String>();

        s = s.trim().trim_matches('.').to_string();

        if s.is_empty() { "_".to_string() } else { s }
    }

    /// 生成录制输出路径
    fn generate_output_path(&self, room: &MonitoredRoom) -> PathBuf {
        let download_path = self
            .app_state
            .config
            .blocking_read()
            .download
            .default_output_path
            .clone();
        let record_base = download_path.join(&self.record_config.output_base_path);

        // 格式: {base}/record/{平台}/{主播名}/{主播名}_{时间}.ts
        let platform_dir = record_base.join(Self::platform_record_dir_name(&room.platform));
        let safe_anchor_name = Self::sanitize_path_component(&room.anchor_name);
        let anchor_dir = platform_dir.join(&safe_anchor_name);

        let timestamp = Utc::now().format("%Y-%m-%d_%H-%M-%S_%3f");
        let filename = format!(
            "{}_{}.{}",
            safe_anchor_name, timestamp, self.record_config.record_format
        );

        anchor_dir.join(filename)
    }

    pub(super) fn start_recording(
        &mut self,
        room_id: Uuid,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.monitored_rooms.iter().find(|room| room.id == room_id) else {
            return;
        };
        let Some(state) = self.room_states.get(&room_id) else {
            return;
        };
        if state.status != LiveRoomStatus::Live || state.is_recording {
            if let Some(window) = window {
                let message = if state.is_recording {
                    crate::i18n::tr("该直播间已在录制中")
                } else {
                    crate::i18n::tr("直播间未开播，无法录制")
                };
                window.push_notification(Notification::warning(message), cx);
            }
            return;
        }

        let output_path = self.generate_output_path(room);
        if let Some(parent) = output_path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            tracing::error!("❌ 无法创建输出目录: {error}");
            if let Some(window) = window {
                window.push_notification(
                    Notification::error(&crate::i18n::format(
                        "无法创建输出目录: {}",
                        &[error.to_string()],
                    )),
                    cx,
                );
            }
            return;
        }

        let live_recorder = self.current_live_recorder();
        let app_state = self.app_state.clone();
        let runtime = app_state.runtime.clone();
        let url = room.url.clone();
        let anchor = room.anchor_name.clone();
        let policy = RunPolicy {
            rule: room.recording_rule.clone(),
            automatic: window.is_none(),
        };
        let soop_hint = state.soop_hint.clone();
        let task_id = Uuid::new_v4();
        let config = RecordConfig {
            output_path_template: output_path.to_string_lossy().into_owned(),
            format: self.record_config.record_format.clone(),
            quality: match self.record_config.quality {
                LiveRecordQuality::Original => VideoQuality::Original,
                LiveRecordQuality::Blue => VideoQuality::Blue,
                LiveRecordQuality::Ultra => VideoQuality::Ultra,
                LiveRecordQuality::High => VideoQuality::High,
                LiveRecordQuality::Standard => VideoQuality::Standard,
            },
            segment_duration: self.record_config.segment_duration,
            retry_count: self.record_config.retry_count,
            reconnect_delay: self.record_config.reconnect_delay,
            headers: Default::default(),
            ..RecordConfig::default()
        };
        let state = self
            .room_states
            .get_mut(&room_id)
            .expect("已经检查过房间状态");
        state.is_recording = true;
        state.stop_reason = None;
        let task = RecordingTask {
            id: task_id,
            room_id,
            output_path,
            start_time: Utc::now(),
            duration: 0,
            recorded_bytes: 0,
            status: RecordingTaskStatus::Recording,
        };
        state.current_task = Some(task.clone());
        if let Some(window) = window {
            window.push_notification(
                Notification::info(&crate::i18n::format(
                    "正在连接直播流: {}",
                    &[room.anchor_name.clone()],
                )),
                cx,
            );
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let minimum = policy.rule.min_free_bytes;
            let result = runtime
                .spawn(async move {
                    let history = app_state.recording_history.clone();
                    if let Err(error) = history.begin(&task, anchor) {
                        tracing::warn!("无法记录录制开始状态: {error}");
                    }
                    let cookies = app_state.config.read().await.advanced.cookies.clone();
                    let low_space =
                        minimum.and_then(|minimum| disk_limit(&task.output_path, minimum).err());
                    let result = if let Some(error) = low_space {
                        Err((error.to_string(), true))
                    } else {
                        live_recorder
                            .start_recording_with_cookies_and_hint(
                                &url, config, &cookies, soop_hint,
                            )
                            .await
                            .map_err(|error| (error.to_string(), false))
                    };
                    match &result {
                        Ok(handle) if handle.output_path() != task.output_path => {
                            if let Err(error) = history.note_active(
                                task_id,
                                handle.output_path(),
                                RecordingTaskStatus::Recording,
                            ) {
                                tracing::warn!("无法更新实际录制路径: {error}");
                            }
                        }
                        Err((message, _)) => {
                            if let Err(error) = history.finish(
                                task_id,
                                &task.output_path,
                                media_path(&task.output_path),
                                RecordingTaskStatus::Failed(message.clone()),
                                None,
                            ) {
                                tracing::warn!("无法记录启动失败: {error}");
                            }
                        }
                        _ => {}
                    }
                    result
                })
                .await;
            let (message, suppressed) = match result {
                Ok(Ok(handle)) => {
                    let _ = this.update(cx, |page, cx| {
                        page.recording_started(room_id, task_id, handle, policy, cx);
                    });
                    return;
                }
                Ok(Err((error, suppressed))) => {
                    (crate::i18n::format("录制失败: {}", &[error]), suppressed)
                }
                Err(error) => (
                    crate::i18n::format("任务执行失败: {}", &[error.to_string()]),
                    false,
                ),
            };
            tracing::error!("❌ {message}");
            let _ = this.update(cx, |page, cx| {
                if let Some(state) = page.room_states.get_mut(&room_id)
                    && state
                        .current_task
                        .as_ref()
                        .is_some_and(|task| task.id == task_id)
                {
                    state.is_recording = false;
                    state.auto_suppressed |= suppressed;
                    state.last_error = Some(message.clone());
                    state.recording_handle = None;
                    if let Some(task) = &mut state.current_task {
                        task.status = RecordingTaskStatus::Failed(message);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn recording_started(
        &mut self,
        room_id: Uuid,
        task_id: Uuid,
        handle: RecordingHandle,
        policy: RunPolicy,
        cx: &mut Context<Self>,
    ) {
        let input_path = handle.output_path().to_owned();
        let handle = Arc::new(TokioMutex::new(handle));
        if let Some(state) = self.room_states.get_mut(&room_id)
            && let Some(task) = state.active_recording_task_mut(task_id)
        {
            task.output_path = input_path.clone();
            state.recording_handle = Some(handle.clone());
            self.start_progress_monitor(room_id, task_id, input_path, handle, policy, cx);
        } else {
            // 连接期间已经停止或重开。等待旧进程退出，仍然处理它实际写出的文件。
            let reason = self
                .room_states
                .get_mut(&room_id)
                .and_then(|state| state.stop_reason.take());
            self.stop_and_finalize_recording(room_id, task_id, input_path, handle, reason, cx);
        }
        cx.notify();
    }

    fn stop_and_finalize_recording(
        &self,
        room_id: Uuid,
        task_id: Uuid,
        input_path: PathBuf,
        handle: Arc<TokioMutex<RecordingHandle>>,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let runtime = self.app_state.runtime.clone();
        cx.spawn(async move |this, cx| {
            let status = match runtime
                .spawn(async move { handle.lock().await.stop().await })
                .await
            {
                Ok(Ok(())) => RecordStatus::Stopped,
                Ok(Err(error)) => RecordStatus::Error(error.to_string()),
                Err(error) => RecordStatus::Error(error.to_string()),
            };
            let _ = this.update(cx, |page, cx| {
                page.finalize_recording(room_id, task_id, input_path, status, reason, cx);
            });
        })
        .detach();
    }

    /// 停止录制
    pub(super) fn stop_recording(
        &mut self,
        room_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor_name = self
            .monitored_rooms
            .iter()
            .find(|r| r.id == room_id)
            .map(|r| r.anchor_name.clone())
            .unwrap_or_default();
        tracing::info!(
            "⏹️ 请求停止录制: room_id={} anchor={}",
            room_id,
            anchor_name
        );

        self.request_recording_stop(room_id, crate::i18n::tr("手动停止").to_owned(), true, cx);

        window.push_notification(
            Notification::info(&crate::i18n::format("正在停止录制：{}", &[anchor_name])),
            cx,
        );
        cx.notify();
    }

    fn request_recording_stop(
        &mut self,
        room_id: Uuid,
        reason: String,
        suppress: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.room_states.get_mut(&room_id) {
            state.auto_suppressed |= suppress;
            state.is_recording = false;
            state.stop_reason = Some(reason.clone());
            if let Some(handle) = state.recording_handle.take() {
                let task = state.current_task.as_ref().expect("录制句柄必须关联任务");
                let task_id = task.id;
                let input_path = task.output_path.clone();
                self.stop_and_finalize_recording(
                    room_id,
                    task_id,
                    input_path,
                    handle,
                    Some(reason),
                    cx,
                );
            }
        }
    }

    fn finalize_recording(
        &mut self,
        room_id: Uuid,
        task_id: Uuid,
        input_path: PathBuf,
        status: RecordStatus,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let stopped = matches!(&status, RecordStatus::Stopped);
        let (completion_status, output_path) =
            recording_outcome(&self.record_config, &input_path, status);
        let error = match &completion_status {
            RecordingTaskStatus::Failed(error) => Some(error),
            _ => None,
        };
        if let Some(state) = self.room_states.get_mut(&room_id)
            && let Some(task) = state
                .current_task
                .as_mut()
                .filter(|task| task.id == task_id)
        {
            state.is_recording = false;
            state.recording_handle = None;
            state.last_error = error.cloned();
            task.status = completion_status.clone();
        }

        if let Some(message) = error {
            tracing::error!("❌ 录制失败: room_id={} error={}", room_id, message);
            self.push_toast(
                ToastLevel::Error,
                crate::i18n::format("录制失败：{}", &[message.clone()]),
            );
        } else if stopped
            && completion_status == RecordingTaskStatus::Completed
            && output_path.is_none()
        {
            let anchor_name = self
                .monitored_rooms
                .iter()
                .find(|room| room.id == room_id)
                .map(|room| room.anchor_name.clone())
                .unwrap_or_default();
            self.push_toast(
                ToastLevel::Success,
                crate::i18n::format("录制已停止：{}", &[anchor_name]),
            );
        }

        if let Some(output_path) = output_path {
            self.start_transcode_in_background(
                room_id,
                task_id,
                input_path,
                output_path,
                completion_status,
                reason,
                cx,
            );
        } else {
            self.finish_history(task_id, input_path, completion_status, reason, cx);
        }
        cx.notify();
    }

    /// 启动进度监控任务，定期获取录制进度并更新 UI
    fn start_progress_monitor(
        &self,
        room_id: Uuid,
        task_id: Uuid,
        input_path: PathBuf,
        handle: Arc<TokioMutex<RecordingHandle>>,
        policy: RunPolicy,
        cx: &mut Context<Self>,
    ) {
        let runtime = self.app_state.runtime.clone();

        cx.spawn(async move |this, cx| {
            let mut disk_checked_at = Instant::now();
            loop {
                smol::Timer::after(std::time::Duration::from_secs(1)).await;
                let still_recording = this
                    .update(cx, |this, _cx| {
                        this.room_states.get(&room_id).is_some_and(|state| {
                            state.is_recording
                                && state
                                    .current_task
                                    .as_ref()
                                    .is_some_and(|task| task.id == task_id)
                        })
                    })
                    .unwrap_or(false);
                if !still_recording {
                    break;
                }

                // 等待录制进程退出后再读取成品文件。
                let progress_handle = handle.clone();
                let progress = runtime
                    .spawn(async move {
                        let mut handle = progress_handle.lock().await;
                        let progress = handle.get_progress().await;
                        let active = progress.as_ref().is_some_and(|progress| {
                            !matches!(
                                &progress.status,
                                RecordStatus::Completed
                                    | RecordStatus::Stopped
                                    | RecordStatus::Error(_)
                            )
                        });
                        if active {
                            return (progress, handle.status().clone());
                        }

                        let status = match handle.wait_for_completion().await {
                            Err(error) => RecordStatus::Error(error.to_string()),
                            Ok(()) => match progress {
                                Some(progress) => progress
                                    .error
                                    .map_or_else(|| handle.status().clone(), RecordStatus::Error),
                                None => RecordStatus::Error(
                                    crate::i18n::tr("Streamlink worker 未返回最终状态").to_string(),
                                ),
                            },
                        };
                        (None, status)
                    })
                    .await;

                let status = match progress {
                    Ok((Some(progress), _)) => {
                        let mut stop =
                            policy
                                .time_limit(progress.duration)
                                .map(|(reason, suppress)| {
                                    (crate::i18n::tr(reason).to_owned(), suppress)
                                });
                        if stop.is_none()
                            && let Some(minimum) = policy.rule.min_free_bytes
                            && disk_checked_at.elapsed() >= Duration::from_secs(5)
                        {
                            disk_checked_at = Instant::now();
                            let path = input_path.clone();
                            if let Err(error) =
                                smol::unblock(move || disk_limit(&path, minimum)).await
                            {
                                stop = Some((error.to_string(), true));
                            }
                        }
                        let _ = this.update(cx, |this, cx| {
                            if let Some((reason, suppress)) = stop {
                                if this
                                    .room_states
                                    .get_mut(&room_id)
                                    .and_then(|state| state.active_recording_task_mut(task_id))
                                    .is_some()
                                {
                                    this.push_toast(ToastLevel::Info, reason.clone());
                                    this.request_recording_stop(room_id, reason, suppress, cx);
                                }
                                cx.notify();
                                return;
                            }
                            let mut first_media = false;
                            if let Some(state) = this.room_states.get_mut(&room_id) {
                                if let Some(task) = state.active_recording_task_mut(task_id) {
                                    first_media = task.recorded_bytes == 0 && progress.size > 0;
                                    task.recorded_bytes = progress.size;
                                    // 连接阶段尚未写入数据，不开始录制计时。
                                    if progress.size > 0 {
                                        task.duration = Utc::now()
                                            .signed_duration_since(task.start_time)
                                            .num_seconds()
                                            .max(0)
                                            as u64;
                                    }
                                }
                            }
                            if first_media {
                                tracing::info!("✅ 录制收到首个媒体数据: room_id={}", room_id);
                                this.push_toast(
                                    ToastLevel::Success,
                                    crate::i18n::tr("直播流已连接，开始写入数据"),
                                );
                            }
                            cx.notify();
                        });
                        continue;
                    }
                    Ok((None, status)) => status,
                    Err(error) => {
                        let message =
                            crate::i18n::format("获取录制进度失败：{}", &[error.to_string()]);
                        let stop_handle = handle.clone();
                        match runtime
                            .spawn(async move { stop_handle.lock().await.stop().await })
                            .await
                        {
                            Ok(Ok(())) => RecordStatus::Error(message),
                            Ok(Err(error)) => RecordStatus::Error(error.to_string()),
                            Err(error) => {
                                tracing::error!(
                                    "❌ 无法等待录制进程退出: room_id={} error={}",
                                    room_id,
                                    error
                                );
                                break;
                            }
                        }
                    }
                };

                let _ = this.update(cx, |this, cx| {
                    // 手动停止会取走句柄并负责结束流程，避免重复处理同一文件。
                    if this.room_states.get(&room_id).is_some_and(|state| {
                        state.is_recording
                            && state
                                .current_task
                                .as_ref()
                                .is_some_and(|task| task.id == task_id)
                    }) {
                        this.finalize_recording(room_id, task_id, input_path, status, None, cx);
                    }
                });
                break;
            }
        })
        .detach();
    }
}
