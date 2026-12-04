//! 录制页面主组件 - 完整重写版本
//!
//! 功能：
//! - 添加、删除、监控直播间
//! - 自动检测平台并验证支持性
//! - 持久化保存监控的房间到 AppConfig
//! - 正确的文件路径格式: {base}/record/{平台}/{主播名}/{主播名}_{时间}.ts
//! - 支持 TS 录制和录制后转码

mod history_view;
mod recording;
mod room_card;
mod room_monitor;
mod room_rules;
mod settings_dialog;

use crate::app::AppState;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::Sizable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::empty::{
    Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme, Disableable};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use live_recorder::{LiveRecorder, error::RecorderError, recorder::RecordingHandle};
use magekit_shared::types::{
    LiveRecordConfig, LiveRecordQuality, LiveRoomStatus, MonitoredRoom, RecordingTask,
};
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

static CONFIG_SAVE_GENERATION: AtomicU64 = AtomicU64::new(0);

fn cover_image_source(source: String) -> gpui::ImageSource {
    if source.starts_with("http://") || source.starts_with("https://") {
        source.into()
    } else {
        PathBuf::from(source).into()
    }
}

fn is_placeholder_anchor_name(name: &str) -> bool {
    matches!(name.trim(), "" | "Unknown" | "获取中..." | "获取失败") || name.starts_with("Unknown-")
}

/// 运行时房间状态（用于 UI 显示）
#[derive(Clone)]
struct RuntimeRoomState {
    status: LiveRoomStatus,
    checking: bool,
    auto_suppressed: bool,
    stop_reason: Option<String>,
    is_recording: bool,
    current_task: Option<RecordingTask>,
    last_error: Option<String>,
    /// 封面图 URL
    cover_url: Option<String>,
    /// 本次运行已经尝试获取过一次平台分享封面。
    cover_lookup_attempted: bool,
    /// 直播标题
    title: Option<String>,
    /// 最近一次 SOOP 房态查询得到的短期频道元数据（仅本次运行使用）。
    soop_hint: Option<Value>,
    soop_prefetch_inflight: bool,
    /// 录制句柄（用于停止录制）
    recording_handle: Option<Arc<TokioMutex<RecordingHandle>>>,
}

impl Default for RuntimeRoomState {
    fn default() -> Self {
        Self {
            status: LiveRoomStatus::Unknown,
            checking: false,
            auto_suppressed: false,
            stop_reason: None,
            is_recording: false,
            current_task: None,
            last_error: None,
            cover_url: None,
            cover_lookup_attempted: false,
            title: None,
            soop_hint: None,
            soop_prefetch_inflight: false,
            recording_handle: None,
        }
    }
}

impl RuntimeRoomState {
    fn active_recording_task_mut(&mut self, task_id: Uuid) -> Option<&mut RecordingTask> {
        self.current_task
            .as_mut()
            .filter(|task| self.is_recording && task.id == task_id)
    }
}

/// 录制页面组件
pub struct RecordingPage {
    app_state: Arc<AppState>,
    url_input: Entity<InputState>,
    room_search: Entity<InputState>,
    room_filter: RoomFilter,
    room_sort: RoomSort,
    room_view: RoomView,
    room_scroll: ScrollHandle,

    /// 持久化的监控房间列表（从 AppConfig 加载）
    monitored_rooms: Vec<MonitoredRoom>,
    /// 运行时状态（不持久化）
    room_states: HashMap<Uuid, RuntimeRoomState>,
    /// 录制配置（从 AppConfig 加载）
    record_config: LiveRecordConfig,

    /// UI 状态
    is_loading: bool,
    monitoring_enabled: bool,

    /// 最后一次添加房间的错误
    last_add_error: Option<String>,
    pending_toasts: Vec<(ToastLevel, String)>,

    /// 监控定时器 ID
    check_task_running: Arc<RwLock<bool>>,
    /// 上一轮房间状态检查完成前，不启动新一轮。
    check_cycle_running: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomFilter {
    All,
    Recording,
    Live,
    Offline,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomSort {
    Activity,
    Name,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomView {
    Grid,
    List,
}

#[derive(Debug, Clone, Copy)]
enum ToastLevel {
    Success,
    Info,
    Warning,
    Error,
}

struct CheckCycleGuard(Arc<AtomicBool>);

impl Drop for CheckCycleGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl RecordingPage {
    fn push_toast(&mut self, level: ToastLevel, message: impl Into<String>) {
        self.pending_toasts.push((level, message.into()));
    }

    pub fn new(app_state: Arc<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 创建 URL 输入框
        let url_input = cx.new(|cx| {
            crate::i18n::input(
                "输入直播间地址（抖音使用原生录制，其他支持的平台使用 Streamlink）",
                window,
                cx,
            )
        });

        let room_search = cx.new(|cx| crate::i18n::input("搜索主播或房间", window, cx));
        cx.subscribe(&room_search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.room_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
        })
        .detach();

        // 从配置加载数据
        let config = app_state.config.blocking_read().clone();
        let monitored_rooms = config.monitored_rooms.clone();
        let record_config = config.live_record.clone();

        // 初始化运行时状态：先显示历史封面，等本次状态刷新拿到新封面后再替换。
        // 历史 URL 即使已经过期，也会由 img 的 fallback 安全降级为占位图。
        let mut room_states = HashMap::new();
        for room in &monitored_rooms {
            room_states.insert(
                room.id,
                RuntimeRoomState {
                    cover_url: room.cached_cover_url.clone(),
                    title: room.cached_title.clone(),
                    ..RuntimeRoomState::default()
                },
            );
        }

        let page = Self {
            app_state,
            url_input,
            room_search,
            room_filter: RoomFilter::All,
            room_sort: RoomSort::Activity,
            room_view: RoomView::Grid,
            room_scroll: ScrollHandle::new(),
            monitored_rooms,
            room_states,
            record_config,
            is_loading: false,
            monitoring_enabled: true,
            last_add_error: None,
            pending_toasts: Vec::new(),
            check_task_running: Arc::new(RwLock::new(false)),
            check_cycle_running: Arc::new(AtomicBool::new(false)),
        };

        // 启动监控任务
        page.start_monitoring_task(cx);

        page
    }

    /// 创建混合录制器，并应用可选的 SOOP 登录信息。
    fn current_live_recorder(&self) -> Arc<LiveRecorder> {
        let (username, password, proxy) = self
            .app_state
            .config
            .try_read()
            .map(|config| {
                (
                    config.live_record.soop_username.clone(),
                    config.live_record.soop_password.clone(),
                    config.advanced.proxy.as_ref().map(|proxy| {
                        if proxy.url.trim().eq_ignore_ascii_case("system") {
                            live_recorder::proxy::system_proxy_url()
                                .unwrap_or_else(|| "system".to_string())
                        } else {
                            proxy.url.clone()
                        }
                    }),
                )
            })
            .unwrap_or_else(|_| {
                (
                    self.record_config.soop_username.clone(),
                    self.record_config.soop_password.clone(),
                    None,
                )
            });
        Arc::new(
            LiveRecorder::new()
                .with_soop_credentials(username, password)
                .with_proxy(proxy),
        )
    }

    /// 仅对手动录制的在线 SOOP 房间预热所选流，不阻塞房态更新。
    fn prefetch_soop_stream_background(
        &mut self,
        room_id: Uuid,
        hint: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(url) = self
            .monitored_rooms
            .iter()
            .find(|room| room.id == room_id)
            .map(|room| room.url.clone())
        else {
            return;
        };
        let Some(state) = self.room_states.get_mut(&room_id) else {
            return;
        };
        if state.soop_prefetch_inflight || state.is_recording {
            return;
        }
        state.soop_prefetch_inflight = true;

        let checked_at = hint["checked_at"].clone();
        let quality = match self.record_config.quality {
            LiveRecordQuality::Original => live_recorder::types::VideoQuality::Original,
            LiveRecordQuality::Blue => live_recorder::types::VideoQuality::Blue,
            LiveRecordQuality::Ultra => live_recorder::types::VideoQuality::Ultra,
            LiveRecordQuality::High => live_recorder::types::VideoQuality::High,
            LiveRecordQuality::Standard => live_recorder::types::VideoQuality::Standard,
        };
        let recorder = self.current_live_recorder();
        let runtime = self.app_state.runtime.clone();
        let app_state = self.app_state.clone();
        cx.spawn(async move |this, cx| {
            let cookies = app_state.config.blocking_read().advanced.cookies.clone();
            let result = runtime
                .spawn(async move {
                    recorder
                        .prepare_soop_stream_with_cookies(&url, quality, &cookies, hint)
                        .await
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                let Some(state) = page.room_states.get_mut(&room_id) else {
                    return;
                };
                state.soop_prefetch_inflight = false;
                if state.is_recording
                    || state.status != LiveRoomStatus::Live
                    || state.soop_hint.as_ref().map(|hint| &hint["checked_at"]) != Some(&checked_at)
                {
                    return;
                }
                if let Ok(Ok(prepared_hint)) = result {
                    state.soop_hint = Some(prepared_hint);
                    tracing::info!("⚡ SOOP 手动录制流已预热: room_id={room_id}");
                    cx.notify();
                } else {
                    tracing::debug!("⚠️ SOOP 流预热未完成: room_id={room_id}");
                }
            });
        })
        .detach();
    }

    /// 返回录制页当前使用的引擎。
    fn current_engine_label(&self) -> &'static str {
        crate::i18n::tr("抖音原生 / 其他平台 Streamlink")
    }

    /// 启动监控任务（定期检查房间状态）
    fn start_monitoring_task(&self, cx: &mut Context<Self>) {
        let check_running = self.check_task_running.clone();

        // 检查是否已在运行
        if *check_running.read() {
            return;
        }
        *check_running.write() = true;

        tracing::debug!("🚀 启动监控任务");

        cx.spawn(async move |this, cx| {
            loop {
                // 组件被销毁时 update 会失败，用于退出后台循环
                let result = this.update(cx, |this, cx| {
                    this.check_all_rooms(cx);
                    this.record_config.check_interval.max(10)
                });

                let interval_secs = match result {
                    Ok(v) => v,
                    Err(_) => break,
                };

                smol::Timer::after(std::time::Duration::from_secs(interval_secs)).await;
            }

            *check_running.write() = false;
            tracing::debug!("🛑 监控任务已退出");
        })
        .detach();
    }

    fn persist_record_config(
        &self,
        rooms: &[MonitoredRoom],
        settings: &LiveRecordConfig,
    ) -> anyhow::Result<()> {
        CONFIG_SAVE_GENERATION.fetch_add(1, Ordering::AcqRel);
        let mut config = self.app_state.config.blocking_write();
        Self::commit_record_config(&mut config, rooms.to_vec(), settings.clone())
    }

    fn commit_record_config(
        config: &mut magekit_shared::AppConfig,
        rooms: Vec<MonitoredRoom>,
        mut settings: LiveRecordConfig,
    ) -> anyhow::Result<()> {
        let mut next = config.clone();
        settings
            .soop_username
            .clone_from(&config.live_record.soop_username);
        settings
            .soop_password
            .clone_from(&config.live_record.soop_password);
        next.live_record = settings;
        next.monitored_rooms = rooms;
        magekit_shared::save_app_config(&next)?;
        *config = next;
        Ok(())
    }

    fn save_config(&mut self) {
        if let Err(error) = self.persist_record_config(&self.monitored_rooms, &self.record_config) {
            self.push_toast(ToastLevel::Error, error.to_string());
        }
    }

    /// 轮询持久化只携带录制字段，获取共享配置锁后再合并最新配置。
    fn save_config_background(&self, cx: &mut Context<Self>) {
        let app_state = self.app_state.clone();
        let rooms = self.monitored_rooms.clone();
        let record_config = self.record_config.clone();
        let generation = CONFIG_SAVE_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        cx.spawn(async move |_this, _cx| {
            smol::unblock(move || {
                let mut config = app_state.config.blocking_write();
                if CONFIG_SAVE_GENERATION.load(Ordering::Acquire) != generation {
                    return;
                }
                if let Err(error) = Self::commit_record_config(&mut config, rooms, record_config) {
                    tracing::error!("Failed to save recording settings: {error}");
                }
            })
            .await;
        })
        .detach();
    }

    /// 显示添加直播间对话框
    fn show_add_room_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url_input = self.url_input.clone();
        let this = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _window, cx| {
            let url_input = url_input.clone();
            let this = this.clone();
            let value = url_input.read(cx).value();
            let valid = recording_platform(value.trim()).is_some();
            let show_validation = !value.trim().is_empty() && !valid;

            dialog
                .title(crate::i18n::tr("添加直播间"))
                .child(
                    v_flex()
                        .gap_4()
                        .child(div().text_sm().child(crate::i18n::tr("请输入直播间链接")))
                        .child(Input::new(&url_input).cleanable(true))
                        .when(show_validation, |el| el.child(Alert::error("room-url-invalid", crate::i18n::tr("请输入支持的直播平台的完整 HTTP 或 HTTPS 链接"))))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(
                            crate::i18n::tr("抖音使用原生录制；B站、虎牙、斗鱼、SOOP 等平台使用 Streamlink；快手暂不支持"),
                        )),
                )
                .footer({
                    let url_input = url_input.clone();
                    let this = this.clone();

                    DialogFooter::new().children([
                        Button::new("confirm-add").primary().disabled(!valid).label(crate::i18n::tr("添加")).on_click(
                            move |_event, window, cx| {
                                let url = url_input.read(cx).text().to_string().trim().to_string();

                                let added = this.update(cx, |this, cx| this.add_room(url, window, cx));
                                if added {
                                    url_input.update(cx, |input, cx| input.set_value("", window, cx));
                                    window.close_dialog(cx);
                                }
                            },
                        ),
                        Button::new("cancel-add")
                            .label(crate::i18n::tr("取消"))
                            .on_click(|_event, window, cx| {
                                window.close_dialog(cx);
                            }),
                    ])
                })
        });
    }

    /// 添加直播间 - 立即添加到列表，后台获取信息
    fn add_room(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(platform) = recording_platform(&url) else {
            window.push_notification(
                Notification::error(crate::i18n::tr(
                    "请输入支持的直播平台的完整 HTTP 或 HTTPS 链接",
                )),
                cx,
            );
            return false;
        };
        // 检查是否已存在
        if self.monitored_rooms.iter().any(|r| r.url == url) {
            window.push_notification(
                Notification::warning(crate::i18n::tr("该直播间已在监控列表中")),
                cx,
            );
            return false;
        }

        tracing::info!("🚀 开始添加直播间: {}", url);

        // 立即创建房间并添加到列表
        let mut monitored_room = MonitoredRoom::new(
            url.clone(),
            platform.to_string(),
            String::new(),           // room_id 稍后获取
            "获取中...".to_string(), // anchor_name 稍后获取
        );
        // 录制策略：默认只监控，不自动录制（避免“仅想看状态却自动开录”的误触发）
        monitored_room.auto_record = false;

        let room_id = monitored_room.id;

        // 添加到列表，状态为 Unknown（加载中）
        self.monitored_rooms.push(monitored_room);
        self.room_filter = RoomFilter::All;
        self.room_sort = RoomSort::Activity;
        self.room_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.room_scroll.set_offset(point(px(0.0), px(0.0)));
        self.room_states
            .insert(room_id, RuntimeRoomState::default());
        self.save_config();
        self.refresh_room(room_id, cx);
        true
    }

    /// 格式化错误消息（友好显示）
    fn format_error(error: &RecorderError) -> String {
        match error {
            RecorderError::UnsupportedPlatform(url) => crate::i18n::format(
                "当前录制器不支持该地址: {}\n抖音使用原生录制；其他支持的平台由 Streamlink 插件解析",
                &[format!("{}", url)],
            ),
            RecorderError::RoomNotFound(room_id) => {
                crate::i18n::format("直播间不存在: {}", &[format!("{}", room_id)])
            }
            RecorderError::HttpError(e) => crate::i18n::format("网络错误: {}", &[format!("{}", e)]),
            RecorderError::JsonError(e) => crate::i18n::format("解析错误: {}", &[format!("{}", e)]),
            RecorderError::InvalidResponseFormat(msg) => {
                crate::i18n::format("响应格式错误: {}", &[format!("{}", msg)])
            }
            RecorderError::AuthenticationRequired(msg) => crate::i18n::format(
                "需要登录: {}\n请在设置中配置平台账号或 Cookie",
                &[format!("{}", msg)],
            ),
            RecorderError::AuthenticationFailed(msg) => {
                crate::i18n::format("认证失败: {}", &[format!("{}", msg)])
            }
            RecorderError::NetworkTimeout => crate::i18n::tr("网络超时").to_string(),
            _ => format!("{}", error),
        }
    }

    fn confirm_remove_room(&mut self, room_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .room_states
            .get(&room_id)
            .is_some_and(|state| state.is_recording)
        {
            window.push_notification(
                Notification::warning(crate::i18n::tr("请先停止录制再删除")),
                cx,
            );
            return;
        }
        let Some(room) = self.monitored_rooms.iter().find(|room| room.id == room_id) else {
            return;
        };
        let name = room.anchor_name.clone();
        let entity = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            dialog
                .title(crate::i18n::tr("移除直播间"))
                .child(crate::i18n::format(
                    "移除 {} 的监控配置？已录制的文件会保留。",
                    &[name.clone()],
                ))
                .footer(
                    DialogFooter::new().children([
                        Button::new("cancel-remove-room")
                            .label(crate::i18n::tr("取消"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                        Button::new("confirm-remove-room")
                            .danger()
                            .label(crate::i18n::tr("移除"))
                            .on_click(move |_, window, cx| {
                                let _ = entity
                                    .update(cx, |this, cx| this.remove_room(room_id, window, cx));
                                window.close_dialog(cx);
                            }),
                    ]),
                )
        });
    }

    /// 删除直播间
    fn remove_room(&mut self, room_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        // 检查是否正在录制
        if let Some(state) = self.room_states.get(&room_id) {
            if state.is_recording {
                window.push_notification(
                    Notification::warning(crate::i18n::tr("请先停止录制再删除")),
                    cx,
                );
                return;
            }
        }

        if let Some(index) = self.monitored_rooms.iter().position(|r| r.id == room_id) {
            self.monitored_rooms.remove(index);
            self.room_states.remove(&room_id);
            self.save_config();

            window.push_notification(Notification::info(crate::i18n::tr("直播间已移除")), cx);
            cx.notify();
        }
    }

    /// 切换监控状态
    fn toggle_monitoring(&mut self, room_id: Uuid, cx: &mut Context<Self>) {
        if let Some(room) = self.monitored_rooms.iter_mut().find(|r| r.id == room_id) {
            room.monitoring_enabled = !room.monitoring_enabled;
            self.save_config();
            cx.notify();
        }
    }

    /// 切换自动录制（仅影响“监控检测到开播后自动开始录制”，不影响手动点击录制）
    fn toggle_auto_record(&mut self, room_id: Uuid, cx: &mut Context<Self>) {
        if let Some(room) = self.monitored_rooms.iter_mut().find(|r| r.id == room_id) {
            room.auto_record = !room.auto_record;
            self.save_config();
            cx.notify();
        }
    }
}

impl Render for RecordingPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
        use gpui_kit::component::tab::{Tab, TabBar};
        if let Some(error) = self.last_add_error.take() {
            window.push_notification(
                Notification::error(crate::i18n::format("添加失败: {}", &[error])),
                cx,
            );
        }
        while let Some((level, message)) = self.pending_toasts.pop() {
            window.push_notification(
                match level {
                    ToastLevel::Success => Notification::success(&message),
                    ToastLevel::Info => Notification::info(&message),
                    ToastLevel::Warning => Notification::warning(&message),
                    ToastLevel::Error => Notification::error(&message),
                },
                cx,
            );
        }
        let counts = [
            RoomFilter::All,
            RoomFilter::Recording,
            RoomFilter::Live,
            RoomFilter::Offline,
        ]
        .map(|filter| {
            self.monitored_rooms
                .iter()
                .filter(|room| room_matches_filter(self.room_states.get(&room.id), filter))
                .count()
        });
        let query = self.room_search.read(cx).value().to_lowercase();
        let mut rooms: Vec<_> = self
            .monitored_rooms
            .iter()
            .filter(|room| {
                let state = self.room_states.get(&room.id);
                room_matches_filter(state, self.room_filter)
                    && room_matches_query(
                        room,
                        state.and_then(|state| state.title.as_deref()),
                        &query,
                    )
            })
            .cloned()
            .collect();
        rooms.sort_by(|a, b| {
            match self.room_sort {
                RoomSort::Name => a
                    .anchor_name
                    .to_lowercase()
                    .cmp(&b.anchor_name.to_lowercase()),
                RoomSort::Activity => {
                    let priority = |room: &MonitoredRoom| {
                        self.room_states.get(&room.id).map_or(0, |s| {
                            if s.is_recording {
                                2
                            } else if s.status == LiveRoomStatus::Live {
                                1
                            } else {
                                0
                            }
                        })
                    };
                    priority(b).cmp(&priority(a)).then_with(|| {
                        b.last_live_at
                            .or(b.last_checked)
                            .unwrap_or(b.added_at)
                            .cmp(&a.last_live_at.or(a.last_checked).unwrap_or(a.added_at))
                    })
                }
            }
            .then_with(|| a.id.cmp(&b.id))
        });
        let width = window.bounds().size.width.as_f32();
        let columns = if self.room_view == RoomView::List {
            1
        } else if width >= 1440.0 {
            4
        } else if width >= 1100.0 {
            3
        } else if width >= 760.0 {
            2
        } else {
            1
        };
        let sort_entity = cx.entity().downgrade();
        let list = self.room_view == RoomView::List;
        let filtered_count = rooms.len();
        v_flex()
            .id("recording-page")
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .flex_wrap()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_3()
                            .flex_1()
                            .min_w(px(180.0))
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(crate::i18n::tr("直播录制")),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(crate::i18n::format(
                                        "{} 个房间",
                                        &[counts[0].to_string()],
                                    )),
                            ),
                    )
                    .child(
                        div().w(px(250.0)).child(
                            Input::new(&self.room_search)
                                .prefix(Icon::new(gpui_kit::assets::IconName::Search).size_4())
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Button::new("recording-history")
                            .outline()
                            .icon(gpui_kit::assets::IconName::Clock)
                            .accessibility_label(crate::i18n::tr("录制历史"))
                            .tooltip(crate::i18n::tr("录制历史"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_recording_history(window, cx)
                            })),
                    )
                    .child(
                        Button::new("recording-settings")
                            .outline()
                            .icon(gpui_kit::assets::IconName::Settings2)
                            .accessibility_label(crate::i18n::tr("录制设置"))
                            .tooltip(crate::i18n::tr("录制设置"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_settings_dialog(window, cx)
                            })),
                    )
                    .child(
                        Button::new("add-room")
                            .primary()
                            .icon(IconName::Plus)
                            .label(crate::i18n::tr("添加直播间"))
                            .disabled(self.is_loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_add_room_dialog(window, cx)
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .px_6()
                    .py_3()
                    .child(
                        TabBar::new("room-filter-tabs")
                            .pill()
                            .small()
                            .selected_index(self.room_filter as usize)
                            .children(
                                ["全部", "录制中", "直播中", "未开播"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, title)| {
                                        Tab::new().label(format!(
                                            "{}  {}",
                                            crate::i18n::tr(title),
                                            counts[i]
                                        ))
                                    }),
                            )
                            .on_click(cx.listener(|this, i: &usize, _, cx| {
                                this.room_filter = [
                                    RoomFilter::All,
                                    RoomFilter::Recording,
                                    RoomFilter::Live,
                                    RoomFilter::Offline,
                                ][*i];
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("room-sort")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronDown)
                                    .label(crate::i18n::tr(
                                        if self.room_sort == RoomSort::Activity {
                                            "最近活动"
                                        } else {
                                            "主播名称"
                                        },
                                    ))
                                    .dropdown_menu(move |menu, _, _| {
                                        let by_activity = sort_entity.clone();
                                        let by_name = sort_entity.clone();
                                        menu.item(
                                            PopupMenuItem::new(crate::i18n::tr("最近活动"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = by_activity.update(cx, |this, cx| {
                                                        this.room_sort = RoomSort::Activity;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(crate::i18n::tr("主播名称"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = by_name.update(cx, |this, cx| {
                                                        this.room_sort = RoomSort::Name;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("room-grid-view")
                                    .small()
                                    .icon(gpui_kit::assets::IconName::LayoutGrid)
                                    .when(!list, |b| b.primary())
                                    .when(list, |b| b.ghost())
                                    .accessibility_label(crate::i18n::tr("网格视图"))
                                    .tooltip(crate::i18n::tr("网格视图"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.room_view = RoomView::Grid;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("room-list-view")
                                    .small()
                                    .icon(gpui_kit::assets::IconName::List)
                                    .when(list, |b| b.primary())
                                    .when(!list, |b| b.ghost())
                                    .accessibility_label(crate::i18n::tr("列表视图"))
                                    .tooltip(crate::i18n::tr("列表视图"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.room_view = RoomView::List;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("room-results-scroll")
                    .track_scroll(&self.room_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_6()
                    .pb_6()
                    .when(!rooms.is_empty(), |el| {
                        el.child(
                            div()
                                .grid()
                                .grid_cols(columns)
                                .gap_4()
                                .items_start()
                                .children(rooms.iter().map(|room| {
                                    self.render_room_card(room, list, cx).into_any_element()
                                })),
                        )
                    })
                    .when(rooms.is_empty(), |el| {
                        el.child(
                            Empty::new()
                                .py_12()
                                .header(
                                    EmptyHeader::new()
                                        .media(
                                            EmptyMedia::new().child(Icon::new(
                                                gpui_kit::assets::IconName::Radio,
                                            )),
                                        )
                                        .title(EmptyTitle::new().child(crate::i18n::tr(
                                            if counts[0] == 0 {
                                                "暂无直播间"
                                            } else {
                                                "没有匹配的直播间"
                                            },
                                        )))
                                        .description(EmptyDescription::new().child(
                                            crate::i18n::tr(if counts[0] == 0 {
                                                "添加直播间，开始监控与录制"
                                            } else {
                                                "尝试其他关键词或状态筛选"
                                            }),
                                        )),
                                )
                                .when(counts[0] == 0, |empty| {
                                    empty.child(
                                        EmptyContent::new().child(
                                            Button::new("add-first-room")
                                                .primary()
                                                .icon(IconName::Plus)
                                                .label(crate::i18n::tr("添加直播间"))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.show_add_room_dialog(window, cx)
                                                })),
                                        ),
                                    )
                                }),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .px_6()
                    .py_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(crate::i18n::format(
                        "显示 {} / {} 个房间 · {} 个录制中",
                        &[
                            filtered_count.to_string(),
                            counts[0].to_string(),
                            counts[1].to_string(),
                        ],
                    ))
                    .child(crate::i18n::format(
                        "检查间隔: {} 秒",
                        &[self.record_config.check_interval.to_string()],
                    )),
            )
    }
}

fn room_matches_filter(state: Option<&RuntimeRoomState>, filter: RoomFilter) -> bool {
    match filter {
        RoomFilter::All => true,
        RoomFilter::Recording => state.is_some_and(|state| state.is_recording),
        RoomFilter::Live => {
            state.is_some_and(|state| state.status == LiveRoomStatus::Live && !state.is_recording)
        }
        RoomFilter::Offline => state
            .is_some_and(|state| state.status == LiveRoomStatus::Offline && !state.is_recording),
    }
}

fn room_matches_query(room: &MonitoredRoom, title: Option<&str>, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let aliases = match room.platform.as_str() {
        "douyin" => "抖音",
        "bilibili" => "B站 哔哩哔哩",
        "huya" => "虎牙",
        "douyu" => "斗鱼",
        "kuaishou" => "快手",
        _ => "",
    };
    query.is_empty()
        || [
            &room.anchor_name,
            &room.platform,
            &room.room_id,
            &room.url,
            title.unwrap_or(""),
            aliases,
        ]
        .into_iter()
        .any(|value| value.to_lowercase().contains(query.as_str()))
}

fn recording_platform(value: &str) -> Option<&'static str> {
    let parsed = url::Url::parse(value).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    match magekit_shared::platform_from_url(value) {
        Some(platform @ ("douyin" | "bilibili" | "huya" | "douyu" | "kuaishou")) => Some(platform),
        Some("soop" | "soop_global" | "sooplive" | "sooplive_global") => Some("soop"),
        // Streamlink 支持更多站点；合法未知 host 交给实际后端解析。
        _ => Some("unknown"),
    }
}

#[cfg(test)]
mod review_tests {
    use super::{
        LiveRecordConfig, LiveRoomStatus, MonitoredRoom, RecordingTask, RoomFilter,
        RuntimeRoomState, Uuid,
        recording::{recording_outcome, remux_recording},
        recording_platform, room_matches_filter, room_matches_query,
    };

    use chrono::Utc;
    use live_recorder::RecordStatus;
    use magekit_shared::types::RecordingTaskStatus;

    #[test]
    fn room_search_matches_names_titles_ids_and_platform_aliases() {
        let room = MonitoredRoom::new(
            "https://live.bilibili.com/128".into(),
            "bilibili".into(),
            "128".into(),
            "Aero 山野".into(),
        );
        for query in ["aero", " AERO ", "山野", "B站", "128", "forest"] {
            assert!(
                room_matches_query(&room, Some("Forest radio"), query),
                "{query}"
            );
        }
        assert!(!room_matches_query(&room, None, "another room"));
    }

    #[test]
    fn room_filters_keep_unknown_distinct_and_recording_authoritative() {
        assert!(room_matches_filter(None, RoomFilter::All));
        assert!(!room_matches_filter(None, RoomFilter::Offline));
        let mut state = RuntimeRoomState::default();
        state.status = LiveRoomStatus::Offline;
        assert!(room_matches_filter(Some(&state), RoomFilter::Offline));
        state.is_recording = true;
        assert!(room_matches_filter(Some(&state), RoomFilter::Recording));
        assert!(!room_matches_filter(Some(&state), RoomFilter::Offline));
        state.status = LiveRoomStatus::Live;
        assert!(!room_matches_filter(Some(&state), RoomFilter::Live));
        state.is_recording = false;
        assert!(room_matches_filter(Some(&state), RoomFilter::Live));
    }

    #[test]
    fn recording_urls_use_parsed_hosts() {
        assert_eq!(
            recording_platform("https://live.bilibili.com/123"),
            Some("bilibili")
        );
        for url in [
            "",
            "file:///tmp/huya",
            "https://name:secret@example.com/room",
        ] {
            assert_eq!(recording_platform(url), None);
        }
        for url in [
            "https://www.twitch.tv/example",
            "https://huya.com.evil.example/1",
            "https://evil.example/?next=live.bilibili.com",
        ] {
            assert_eq!(recording_platform(url), Some("unknown"));
        }
    }

    #[test]
    fn interrupted_recording_remuxes_only_when_media_exists_and_conversion_is_enabled() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("interrupted.ts");
        let error = "直播断流".to_owned();
        let mut config = LiveRecordConfig {
            auto_transcode: true,
            ..Default::default()
        };

        for content in [None, Some(&[][..]), Some(b"media".as_slice())] {
            if let Some(content) = content {
                std::fs::write(&input, content).unwrap();
            }
            let (status, target) =
                recording_outcome(&config, &input, RecordStatus::Error(error.clone()));
            assert_eq!(status, RecordingTaskStatus::Failed(error.clone()));
            assert_eq!(
                target,
                content
                    .filter(|bytes| !bytes.is_empty())
                    .map(|_| input.with_extension("mp4"))
            );
        }

        config.auto_transcode = false;
        assert_eq!(
            recording_outcome(&config, &input, RecordStatus::Completed).1,
            None
        );
        config.auto_transcode = true;
        let already_mp4 = input.with_extension("MP4");
        std::fs::write(&already_mp4, b"media").unwrap();
        assert_eq!(
            recording_outcome(&config, &already_mp4, RecordStatus::Completed).1,
            None
        );
    }

    #[test]
    fn stopping_during_connection_finalizes_any_media_written_before_exit() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("late.ts");
        let task_id = Uuid::new_v4();
        let mut state = RuntimeRoomState {
            is_recording: true,
            current_task: Some(RecordingTask {
                id: task_id,
                room_id: Uuid::new_v4(),
                output_path: input.clone(),
                start_time: Utc::now(),
                duration: 0,
                recorded_bytes: 0,
                status: RecordingTaskStatus::Recording,
            }),
            ..Default::default()
        };
        assert!(state.active_recording_task_mut(task_id).is_some());
        assert!(state.recording_handle.is_none());

        state.is_recording = false;
        assert!(state.active_recording_task_mut(task_id).is_none());
        let config = LiveRecordConfig {
            auto_transcode: true,
            ..Default::default()
        };
        assert_eq!(
            recording_outcome(&config, &input, RecordStatus::Stopped),
            (RecordingTaskStatus::Cancelled, None)
        );
        std::fs::write(&input, b"media received before stop completed").unwrap();
        assert_eq!(
            recording_outcome(&config, &input, RecordStatus::Stopped),
            (
                RecordingTaskStatus::Completed,
                Some(input.with_extension("mp4"))
            )
        );
    }

    #[tokio::test]
    async fn recording_remux_publishes_playable_mp4_and_retains_ts_on_failure() {
        let Ok(ffmpeg) = which::which("ffmpeg") else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("直播.ts");
        let output = input.with_extension("mp4");
        let generated = magekit_shared::create_tokio_command(&ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440",
                "-t",
                "2",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
                "-f",
                "mpegts",
            ])
            .arg(&input)
            .output()
            .await
            .unwrap();
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );

        let media = std::fs::read(&input).unwrap();
        assert!(
            remux_recording(&ffmpeg, &input, &output)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!input.exists());
        let decoded = magekit_shared::create_tokio_command(&ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&output)
            .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
            .output()
            .await
            .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );

        let mp4 = std::fs::read(&output).unwrap();
        std::fs::write(&input, &media).unwrap();
        assert!(remux_recording(&ffmpeg, &input, &output).await.is_err());
        assert_eq!(std::fs::read(&input).unwrap(), media);
        assert_eq!(std::fs::read(&output).unwrap(), mp4);

        let damaged = directory.path().join("damaged.ts");
        let target = damaged.with_extension("mp4");
        std::fs::write(&damaged, b"not MPEG-TS").unwrap();
        assert!(remux_recording(&ffmpeg, &damaged, &target).await.is_err());
        assert_eq!(std::fs::read(&damaged).unwrap(), b"not MPEG-TS");
        assert!(!target.exists());

        // 前 20 个 TS 包包含视频头与不完整的首帧。流复制能完成，但成品无法正常解码。
        let truncated = directory.path().join("truncated.ts");
        let partial = &media[..188 * 20];
        std::fs::write(&truncated, partial).unwrap();
        let unchecked = directory.path().join("unchecked.mp4");
        let copied = magekit_shared::create_tokio_command(&ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&truncated)
            .args(["-c", "copy", "-abort_on", "empty_output"])
            .arg(&unchecked)
            .output()
            .await
            .unwrap();
        assert!(
            copied.status.success(),
            "{}",
            String::from_utf8_lossy(&copied.stderr)
        );
        let target = truncated.with_extension("mp4");
        let error = remux_recording(&ffmpeg, &truncated, &target)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("MP4"), "{error}");
        assert_eq!(std::fs::read(&truncated).unwrap(), partial);
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 5);
    }
}
