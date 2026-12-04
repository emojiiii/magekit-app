//! 查看频道最近一批作品相对本地基线的变化。

use super::{ChannelPage, ChannelState, ITEMS_PER_PAGE};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::{
    Disableable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    v_flex,
};
use magekit_shared::{ChannelVideoEntry, TaskState};
use std::collections::HashSet;

pub(super) struct NewVideos {
    pub(super) scope: String,
    pub(super) entries: Vec<ChannelVideoEntry>,
}

impl ChannelPage {
    pub(super) fn load_new_videos(&mut self, cx: &mut Context<Self>) {
        let ChannelState::Ready(info) = &self.state else {
            return;
        };
        let scope = match url::Url::parse(&info.url) {
            Ok(url) if !info.id.is_empty() => {
                format!("{}:{}", url.host_str().unwrap_or_default(), info.id)
            }
            _ => info.url.clone(),
        };
        let entries: Vec<_> = self
            .current_tab_index
            .and_then(|index| info.tabs.get(index))
            .map(|tab| tab.entries.as_slice())
            .unwrap_or(&info.entries)
            .iter()
            .take(ITEMS_PER_PAGE)
            .cloned()
            .collect();
        let app = self.app_state.clone();
        let generation = self.request_generation;
        self.new_videos = None;
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut entries = app.channel_history.compare(&scope, entries)?;
                let tasks = app.tasks.blocking_read();
                let queued: HashSet<_> = tasks
                    .values()
                    .filter(|task| task.is_active() || task.state == TaskState::Completed)
                    .map(|task| task.url.as_str())
                    .collect();
                entries.retain(|entry| {
                    !queued.contains(magekit_shared::normalize_url(&entry.url).as_str())
                });
                Ok::<_, anyhow::Error>(NewVideos { scope, entries })
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                if page.request_generation == generation {
                    page.new_videos = Some(result.map_err(|error| error.to_string()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn show_new_videos(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = &self.new_videos else {
            return;
        };
        let (entries, empty) = match result {
            Ok(delta) => (
                delta.entries.clone(),
                crate::i18n::tr("没有新增视频").to_owned(),
            ),
            Err(error) => (Vec::new(), error.clone()),
        };
        let generation = self.request_generation;
        let page = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let entries_for_download = entries.clone();
            let page = page.clone();
            dialog
                .title(crate::i18n::tr("新增视频"))
                .w(px(520.0))
                .child(
                    div()
                        .id("new-videos")
                        .max_h(px(360.0))
                        .overflow_y_scroll()
                        .child(
                            v_flex()
                                .gap_2()
                                .when(entries.is_empty(), |list| list.child(empty.clone()))
                                .children(
                                    entries
                                        .iter()
                                        .map(|entry| div().text_sm().child(entry.title.clone())),
                                ),
                        ),
                )
                .footer(
                    DialogFooter::new().children([
                        Button::new("add-new-videos")
                            .primary()
                            .disabled(entries.is_empty())
                            .label(crate::i18n::tr("将新增视频加入队列"))
                            .on_click(move |_, window, cx| {
                                page.update(cx, |page, cx| {
                                    if page.request_generation == generation && !page.submitting {
                                        window.close_dialog(cx);
                                        page.enqueue_entries(
                                            entries_for_download.clone(),
                                            window,
                                            cx,
                                        );
                                    }
                                });
                            }),
                        Button::new("close-new-videos")
                            .label(crate::i18n::tr("取消"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ]),
                )
        });
    }
}
