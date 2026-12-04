//! 工具安装、版本检查与工具管理页。

mod update_card;

use super::streamlink_page::RuntimeControls;
use super::widgets::{ToolActivity, ToolInfo, tool_panel};
use crate::app::{AppState, ToolStatus};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tag::TagVariant;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use magekit_shared::{ToolType, UpdateChannel};
use magekit_tool_manager::ToolUpdate;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use update_card::UpdateState;

pub struct ToolsPage {
    app: Arc<AppState>,
    tools: [ToolInfo; 2],
    runtime_controls: Entity<RuntimeControls>,
    detecting: bool,
    update: UpdateState,
}

impl ToolsPage {
    pub fn new(app: Arc<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let runtime_controls = cx.new(|cx| RuntimeControls::new(app.clone(), cx));
        let mut page = Self {
            app,
            tools: [
                ToolInfo::new(ToolType::YtDlp),
                ToolInfo::new(ToolType::Ffmpeg),
            ],
            runtime_controls,
            detecting: false,
            update: UpdateState::Idle,
        };
        page.detect_tools(true, cx);
        page
    }

    fn tool(&self, kind: ToolType) -> &ToolInfo {
        &self.tools[Self::tool_index(kind)]
    }

    fn tool_index(kind: ToolType) -> usize {
        match kind {
            ToolType::YtDlp => 0,
            ToolType::Ffmpeg => 1,
        }
    }

    fn detect_tools(&mut self, check_updates: bool, cx: &mut Context<Self>) {
        if self.detecting
            || self.update.busy()
            || self.tools.iter().any(|tool| tool.activity.is_some())
        {
            return;
        }
        self.detecting = true;
        let app = self.app.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let states = smol::unblock(move || {
                [ToolType::YtDlp, ToolType::Ffmpeg].map(|kind| app.check_tool_status_sync(kind))
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                let previous = page.tool(ToolType::YtDlp).version().map(str::to_owned);
                for (tool, state) in page.tools.iter_mut().zip(states) {
                    tool.status = Some(state);
                    tool.error = None;
                }
                page.detecting = false;
                if previous.as_deref() != page.tool(ToolType::YtDlp).version() {
                    page.update = UpdateState::Idle;
                }
                if check_updates {
                    page.check_updates(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        let tool = self.tool(ToolType::YtDlp);
        if self.detecting
            || self.update.busy()
            || tool.activity.is_some()
            || tool.version().is_none()
        {
            return;
        }
        self.update = UpdateState::Checking;
        let app = self.app.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                smol::unblock(move || app.check_for_tool_updates_sync(UpdateChannel::Stable)).await;
            let _ = this.update(cx, |page, cx| {
                page.update = match result {
                    Ok(info) => info
                        .yt_dlp_update
                        .map_or(UpdateState::Current, UpdateState::Available),
                    Err(error) => UpdateState::Failed {
                        message: error.to_string(),
                        offer: None,
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn install_missing(&mut self, cx: &mut Context<Self>) {
        for kind in [ToolType::YtDlp, ToolType::Ffmpeg] {
            if self.tool(kind).needs_install() {
                self.install_tool(kind, None, cx);
            }
        }
    }

    fn apply_update(&mut self, cx: &mut Context<Self>) {
        if let Some(offer) = self.update.offer().cloned() {
            self.install_tool(ToolType::YtDlp, Some(offer), cx);
        }
    }

    fn install_tool(&mut self, kind: ToolType, offer: Option<ToolUpdate>, cx: &mut Context<Self>) {
        let tool = &mut self.tools[Self::tool_index(kind)];
        if self.detecting
            || tool.activity.is_some()
            || kind == ToolType::YtDlp && self.update.busy()
        {
            return;
        }
        tool.activity = Some(ToolActivity::Preparing);
        tool.error = None;
        if let Some(offer) = &offer {
            self.update = UpdateState::Installing(offer.clone());
        }

        let app = self.app.clone();
        let received = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let speed = Arc::new(AtomicU64::new(0));
        let callback = {
            let (received, total, speed) = (received.clone(), total.clone(), speed.clone());
            Arc::new(move |bytes, length, rate| {
                received.store(bytes, Ordering::Relaxed);
                total.store(length, Ordering::Relaxed);
                speed.store(rate, Ordering::Release);
            })
        };
        let work = app.install_tool_with_progress(kind, callback);
        cx.notify();
        cx.spawn(async move |this, cx| {
            while !work.is_finished() {
                smol::Timer::after(Duration::from_millis(125)).await;
                let speed = speed.load(Ordering::Acquire);
                let received = received.load(Ordering::Relaxed);
                let activity = if speed == u64::MAX {
                    ToolActivity::Applying
                } else if received > 0 {
                    ToolActivity::Downloading {
                        received,
                        total: total.load(Ordering::Relaxed),
                        speed,
                    }
                } else {
                    ToolActivity::Preparing
                };
                let _ = this.update(cx, |page, cx| {
                    let tool = &mut page.tools[Self::tool_index(kind)];
                    if tool.activity != Some(activity) {
                        tool.activity = Some(activity);
                        cx.notify();
                    }
                });
            }
            let (result, status) = smol::unblock(move || {
                let result = work
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!(crate::i18n::tr("安装线程崩溃"))));
                (result, app.check_tool_status_sync(kind))
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                let tool = &mut page.tools[Self::tool_index(kind)];
                tool.activity = None;
                tool.status = Some(status);
                if let Some(offer) = offer {
                    page.update = UpdateState::applied(offer, result, tool.version());
                } else if let Err(error) = result {
                    tool.error = Some(error.to_string());
                } else if tool.needs_install() {
                    tool.error = Some(crate::i18n::tr("安装后未找到工具").to_owned());
                } else if kind == ToolType::YtDlp {
                    page.update = UpdateState::Idle;
                    page.check_updates(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_tool(&mut self, kind: ToolType, cx: &mut Context<Self>) {
        if self.tools.iter().any(|tool| tool.activity.is_some())
            || self.detecting
            || self.update.busy()
        {
            return;
        }
        match self.app.delete_tool_sync(kind) {
            Ok(()) => self.detect_tools(false, cx),
            Err(error) => self.tools[Self::tool_index(kind)].error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn render_tool(&self, tool: &ToolInfo, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = tool.kind;
        let editing = self.detecting || kind == ToolType::YtDlp && self.update.busy();
        let (description, icon) = match kind {
            ToolType::YtDlp => (
                crate::i18n::tr("视频解析与下载"),
                Icon::new(IconName::ArrowDown),
            ),
            ToolType::Ffmpeg => (
                crate::i18n::tr("音视频合并与转码"),
                Icon::new(gpui_kit::assets::IconName::Film),
            ),
        };
        let (badge, variant) = if tool.activity.is_some() {
            (crate::i18n::tr("处理中"), TagVariant::Info)
        } else {
            match tool.status {
                None => (crate::i18n::tr("检查中..."), TagVariant::Secondary),
                Some(ToolStatus::NotInstalled) => {
                    (crate::i18n::tr("未安装"), TagVariant::Secondary)
                }
                Some(ToolStatus::Installed { .. })
                    if kind == ToolType::YtDlp && self.update.offer().is_some() =>
                {
                    (crate::i18n::tr("可更新"), TagVariant::Warning)
                }
                Some(ToolStatus::Installed { .. }) => {
                    (crate::i18n::tr("已安装"), TagVariant::Success)
                }
            }
        };
        let installed = match &tool.status {
            Some(ToolStatus::Installed { version, is_system }) => {
                Some((version.as_deref(), *is_system))
            }
            _ => None,
        };
        let id = Self::tool_index(kind);
        tool_panel(
            ("tool", id),
            tool.name(),
            description,
            icon,
            badge,
            variant,
            cx,
        )
        .when_some(installed, |card, (version, system)| {
            let detail = match version {
                Some(version) if system => crate::i18n::format("v{} (系统)", &[version.to_owned()]),
                Some(version) => format!("v{version}"),
                None => crate::i18n::tr("版本读取失败").to_owned(),
            };
            card.child(div().text_sm().child(detail))
        })
        .when_some(tool.error.as_ref(), |card, error| {
            card.child(Alert::error(("tool-error", id), crate::i18n::text(error)))
        })
        .when(tool.needs_install(), |card| {
            card.child(
                h_flex().child(
                    Button::new(("install-tool", id))
                        .small()
                        .primary()
                        .label(crate::i18n::tr("安装"))
                        .disabled(editing)
                        .on_click(
                            cx.listener(move |page, _, _, cx| page.install_tool(kind, None, cx)),
                        ),
                ),
            )
        })
        .when(
            tool.activity.is_none() && installed.is_some_and(|(_, system)| !system),
            |card| {
                card.child(
                    h_flex().justify_end().child(
                        Button::new(("delete-tool", id))
                            .small()
                            .ghost()
                            .icon(gpui_kit::assets::IconName::Trash)
                            .label(crate::i18n::tr("删除"))
                            .disabled(
                                self.detecting
                                    || self.update.busy()
                                    || self.tools.iter().any(|tool| tool.activity.is_some()),
                            )
                            .on_click(
                                cx.listener(move |page, _, _, cx| page.delete_tool(kind, cx)),
                            ),
                    ),
                )
            },
        )
        .when_some(
            tool.activity
                .filter(|_| kind != ToolType::YtDlp || !self.update.busy()),
            |card, activity| {
                let (percent, loading) = activity.progress();
                card.child(div().text_sm().child(activity.detail())).child(
                    Progress::new(("install-progress", id))
                        .value(percent)
                        .loading(loading)
                        .small()
                        .accessibility_label(tool.name()),
                )
            },
        )
    }
}

impl Render for ToolsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.detecting
            || self.update.busy()
            || self.tools.iter().any(|tool| tool.activity.is_some());
        let show_install_all = self
            .tools
            .iter()
            .filter(|tool| tool.needs_install())
            .count()
            > 1;
        v_flex()
            .id("tools-page")
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .id("tools-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(1120.))
                            .mx_auto()
                            .p_6()
                            .gap_5()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(crate::i18n::tr("工具管理")),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Button::new("detect-tools")
                                                    .outline()
                                                    .icon(IconName::RefreshCw)
                                                    .label(crate::i18n::tr("重新检测工具"))
                                                    .loading(self.detecting)
                                                    .disabled(locked)
                                                    .on_click(cx.listener(|page, _, _, cx| {
                                                        page.detect_tools(false, cx)
                                                    })),
                                            )
                                            .when(show_install_all, |row| {
                                                row.child(
                                                    Button::new("install-all")
                                                        .primary()
                                                        .label(crate::i18n::tr("一键安装全部"))
                                                        .disabled(locked)
                                                        .on_click(cx.listener(|page, _, _, cx| {
                                                            page.install_missing(cx)
                                                        })),
                                                )
                                            }),
                                    ),
                            )
                            .when(
                                !matches!(self.update, UpdateState::Idle)
                                    || matches!(
                                        self.tool(ToolType::YtDlp).status,
                                        Some(ToolStatus::Installed { .. })
                                    ),
                                |content| content.child(self.render_update_panel(cx)),
                            )
                            .child(
                                h_flex()
                                    .items_stretch()
                                    .gap_3()
                                    .when(window.bounds().size.width < px(1080.), |row| {
                                        row.flex_col()
                                    })
                                    .child(self.render_tool(&self.tools[0], cx))
                                    .child(self.render_tool(&self.tools[1], cx)),
                            )
                            .child(self.runtime_controls.clone()),
                    ),
            )
    }
}
