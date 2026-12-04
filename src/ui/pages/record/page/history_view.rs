//! 录制历史视图，只负责展示日志和发出恢复命令。

use super::RecordingPage;
use crate::app::{AppState, recording::RecordingHistoryEntry};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::{
    ActiveTheme, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    notification::Notification,
    tag::Tag,
    v_flex,
};
use magekit_shared::types::RecordingTaskStatus;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use uuid::Uuid;

struct HistoryRow {
    entry: RecordingHistoryEntry,
    status: &'static str,
    recoverable: bool,
}

struct RecordingHistoryView {
    app: Arc<AppState>,
    ffmpeg: Option<PathBuf>,
    rows: Vec<HistoryRow>,
    pending: HashSet<Uuid>,
    error: Option<String>,
    loading: bool,
    load_revision: u64,
}

impl RecordingHistoryView {
    fn new(app: Arc<AppState>, ffmpeg: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            app,
            ffmpeg,
            rows: Vec::new(),
            pending: HashSet::new(),
            error: None,
            loading: false,
            load_revision: 0,
        };
        view.load(cx);
        view
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.load_revision += 1;
        let revision = self.load_revision;
        self.loading = true;
        let journal = self.app.recording_history.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let rows = smol::unblock(move || {
                journal.list().map(|items| {
                    items
                        .into_iter()
                        .map(|entry| HistoryRow {
                            status: entry.status_label(),
                            recoverable: entry.can_recover(),
                            entry,
                        })
                        .collect()
                })
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                if view.load_revision != revision {
                    return;
                }
                view.loading = false;
                match rows {
                    Ok(rows) => {
                        view.rows = rows;
                        view.error = None;
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn recover(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ffmpeg) = self.ffmpeg.clone() else {
            window.push_notification(
                Notification::error(crate::i18n::tr("未找到 FFmpeg 工具")),
                cx,
            );
            return;
        };
        if !self.pending.insert(id) {
            return;
        }
        let journal = self.app.recording_history.clone();
        let job = self
            .app
            .runtime
            .spawn(async move { journal.recover_mp4(id, &ffmpeg).await });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = job
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = this.update_in(cx, |view, window, cx| {
                view.pending.remove(&id);
                match result {
                    Ok(None) => window.push_notification(
                        Notification::success(crate::i18n::tr("已恢复为 MP4")),
                        cx,
                    ),
                    Ok(Some(error)) => window.push_notification(
                        Notification::warning(&crate::i18n::format(
                            "已转码但清理源文件失败：{}",
                            &[error.to_string()],
                        )),
                        cx,
                    ),
                    Err(error) => window.push_notification(
                        Notification::error(&crate::i18n::format(
                            "转码失败：{}",
                            &[error.to_string()],
                        )),
                        cx,
                    ),
                }
                view.load(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn import_ts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(crate::i18n::tr("导入 TS").into()),
        });
        let journal = self.app.recording_history.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let Some(path) = path.await??.and_then(|paths| paths.into_iter().next()) else {
                    return Ok::<_, anyhow::Error>(false);
                };
                smol::unblock(move || journal.import_ts(&path)).await?;
                Ok(true)
            }
            .await;
            let _ = this.update_in(cx, |view, window, cx| match result {
                Ok(true) => view.load(cx),
                Ok(false) => (),
                Err(error) => window.push_notification(Notification::error(&error.to_string()), cx),
            });
        })
        .detach();
    }
}

impl Render for RecordingHistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let border = cx.theme().border;
        v_flex()
            .size_full()
            .min_h_0()
            .gap_2()
            .child(
                h_flex().justify_end().gap_2().children([
                    Button::new("import-history-ts")
                        .small()
                        .outline()
                        .label(crate::i18n::tr("导入 TS"))
                        .on_click(cx.listener(|view, _, window, cx| view.import_ts(window, cx))),
                    Button::new("reload-history")
                        .small()
                        .loading(self.loading)
                        .label(crate::i18n::tr("刷新"))
                        .on_click(cx.listener(|view, _, _, cx| view.load(cx))),
                ]),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(div().text_color(danger).child(error))
            })
            .when(
                self.rows.is_empty() && !self.loading && self.error.is_none(),
                |view| {
                    view.child(
                        div()
                            .text_color(muted)
                            .child(crate::i18n::tr("暂无录制历史")),
                    )
                },
            )
            .child(
                div()
                    .id("recording-history-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(self.rows.iter().map(|row| {
                        let entry = &row.entry;
                        let id = entry.id;
                        let path = entry.output.as_ref().unwrap_or(&entry.input);
                        let folder = path.parent().map(|path| path.to_owned());
                        let description = match &entry.status {
                            RecordingTaskStatus::Failed(error) => Some(error.clone()),
                            _ => entry.end_reason.clone(),
                        };
                        h_flex()
                            .min_w_0()
                            .gap_3()
                            .border_b_1()
                            .border_color(border)
                            .py_3()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(div().truncate().child(entry.anchor.clone()))
                                            .child(
                                                Tag::secondary()
                                                    .small()
                                                    .child(crate::i18n::tr(row.status)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(path.to_string_lossy().into_owned()),
                                    )
                                    .child(
                                        div().text_xs().text_color(muted).child(
                                            entry
                                                .started_at
                                                .with_timezone(&chrono::Local)
                                                .format("%Y-%m-%d %H:%M")
                                                .to_string(),
                                        ),
                                    )
                                    .when_some(description, |view, detail| {
                                        view.child(div().text_xs().child(detail))
                                    }),
                            )
                            .when_some(folder, |row, folder| {
                                row.child(
                                    Button::new(SharedString::from(format!("history-folder-{id}")))
                                        .small()
                                        .outline()
                                        .label(crate::i18n::tr("打开文件夹"))
                                        .on_click(move |_, window, cx| {
                                            if let Err(error) = open::that(&folder) {
                                                window.push_notification(
                                                    Notification::error(&error.to_string()),
                                                    cx,
                                                );
                                            }
                                        }),
                                )
                            })
                            .when(row.recoverable || self.pending.contains(&id), |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "history-recover-{id}"
                                    )))
                                    .small()
                                    .primary()
                                    .loading(self.pending.contains(&id))
                                    .label(crate::i18n::tr("恢复为 MP4"))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.recover(id, window, cx)
                                    })),
                                )
                            })
                    })),
            )
    }
}

impl RecordingPage {
    pub(super) fn show_recording_history(&self, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app_state.clone();
        let ffmpeg = self.resolve_ffmpeg_path();
        let view = cx.new(|cx| RecordingHistoryView::new(app, ffmpeg, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(crate::i18n::tr("录制历史"))
                .w(px(720.0))
                .h(px(500.0))
                .child(view.clone())
        });
    }
}
