//! yt-dlp 更新状态和操作入口。

use super::{ToolType, ToolsPage};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use magekit_tool_manager::ToolUpdate;

pub(super) enum UpdateState {
    Idle,
    Checking,
    Current,
    Available(ToolUpdate),
    Installing(ToolUpdate),
    Updated(String),
    Failed {
        message: String,
        offer: Option<ToolUpdate>,
    },
}

impl UpdateState {
    pub(super) fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Installing(_))
    }

    pub(super) fn offer(&self) -> Option<&ToolUpdate> {
        match self {
            Self::Available(offer)
            | Self::Failed {
                offer: Some(offer), ..
            } => Some(offer),
            _ => None,
        }
    }

    pub(super) fn applied(
        offer: ToolUpdate,
        result: anyhow::Result<()>,
        installed: Option<&str>,
    ) -> Self {
        match (result, installed) {
            (Ok(()), Some(version)) if version != offer.current => {
                Self::Updated(version.to_owned())
            }
            (Ok(()), _) => Self::Failed {
                message: crate::i18n::tr("更新完成后未检测到新版本").to_owned(),
                offer: Some(offer),
            },
            (Err(error), _) => Self::Failed {
                message: error.to_string(),
                offer: Some(offer),
            },
        }
    }
}

impl ToolsPage {
    pub(super) fn render_update_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self.tool(ToolType::YtDlp);
        let accent = cx.theme().primary;
        let muted = cx.theme().muted_foreground;
        let highlighted =
            self.update.offer().is_some() || matches!(self.update, UpdateState::Installing(_));
        let title = match &self.update {
            UpdateState::Idle => crate::i18n::tr("yt-dlp 更新"),
            UpdateState::Checking => crate::i18n::tr("正在检查 yt-dlp 更新"),
            UpdateState::Current => crate::i18n::tr("yt-dlp 已是最新版本"),
            UpdateState::Available(_) => crate::i18n::tr("yt-dlp 有可用更新"),
            UpdateState::Installing(_) => crate::i18n::tr("正在更新 yt-dlp"),
            UpdateState::Updated(_) => crate::i18n::tr("yt-dlp 已更新"),
            UpdateState::Failed { offer: Some(_), .. } => crate::i18n::tr("yt-dlp 更新失败"),
            UpdateState::Failed { offer: None, .. } => crate::i18n::tr("检查更新失败"),
        };
        let version_summary = match &self.update {
            UpdateState::Available(offer) | UpdateState::Installing(offer) => {
                Some(crate::i18n::format(
                    "当前 v{} → 可用 v{}",
                    &[offer.current.clone(), offer.latest.clone()],
                ))
            }
            UpdateState::Updated(version) => {
                Some(crate::i18n::format("当前版本 v{}", &[version.clone()]))
            }
            UpdateState::Failed { message, .. } => Some(message.clone()),
            _ => tool
                .version()
                .map(|version| crate::i18n::format("当前版本 v{}", &[version.to_owned()])),
        };
        let activity = if matches!(self.update, UpdateState::Installing(_)) {
            tool.activity
        } else {
            None
        };
        v_flex()
            .id("tool-updates")
            .gap_3()
            .p_4()
            .border_1()
            .rounded_lg()
            .border_color(if highlighted {
                accent.opacity(0.42)
            } else {
                cx.theme().border
            })
            .bg(if highlighted {
                accent.opacity(0.09)
            } else {
                cx.theme().secondary.opacity(0.6)
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .items_start()
                            .gap_3()
                            .child(
                                h_flex()
                                    .size_9()
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(accent.opacity(0.14))
                                    .text_color(cx.theme().foreground)
                                    .child(Icon::new(IconName::ArrowUp).size_4()),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap_1()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                                    .when_some(version_summary, |text, detail| {
                                        text.child(
                                            div()
                                                .text_sm()
                                                .text_color(
                                                    if matches!(
                                                        self.update,
                                                        UpdateState::Failed { .. }
                                                    ) {
                                                        cx.theme().danger
                                                    } else {
                                                        muted
                                                    },
                                                )
                                                .child(detail),
                                        )
                                    }),
                            ),
                    )
                    .child(if let Some(offer) = self.update.offer() {
                        let label = if matches!(self.update, UpdateState::Failed { .. }) {
                            crate::i18n::tr("重试更新").to_owned()
                        } else {
                            crate::i18n::format("更新到 v{}", &[offer.latest.clone()])
                        };
                        let busy = self.detecting || tool.activity.is_some();
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("recheck-yt-dlp-updates")
                                    .ghost()
                                    .label(crate::i18n::tr("重新检查"))
                                    .disabled(busy || tool.version().is_none())
                                    .on_click(cx.listener(|page, _, _, cx| page.check_updates(cx))),
                            )
                            .child(
                                Button::new("update-yt-dlp")
                                    .primary()
                                    .label(label)
                                    .disabled(busy)
                                    .on_click(cx.listener(|page, _, _, cx| page.apply_update(cx))),
                            )
                            .into_any_element()
                    } else if self.update.busy() {
                        Button::new("yt-dlp-update-busy")
                            .outline()
                            .loading(true)
                            .disabled(true)
                            .label(if activity.is_some() {
                                crate::i18n::tr("更新中")
                            } else {
                                crate::i18n::tr("检查中...")
                            })
                            .into_any_element()
                    } else {
                        Button::new("check-yt-dlp-updates")
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label(crate::i18n::tr(
                                if matches!(self.update, UpdateState::Failed { .. }) {
                                    "重新检查"
                                } else {
                                    "检查更新"
                                },
                            ))
                            .disabled(
                                self.detecting
                                    || tool.activity.is_some()
                                    || tool.version().is_none(),
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.check_updates(cx)))
                            .into_any_element()
                    }),
            )
            .when_some(activity, |panel, progress| {
                let (percent, loading) = progress.progress();
                panel
                    .child(div().text_sm().text_color(muted).child(progress.detail()))
                    .child(
                        Progress::new("yt-dlp-upgrade-progress")
                            .value(percent)
                            .loading(loading)
                            .small()
                            .accessibility_label(crate::i18n::tr("yt-dlp 更新")),
                    )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolUpdate, UpdateState};

    fn offer() -> ToolUpdate {
        ToolUpdate {
            current: "2026.10.26".to_owned(),
            latest: "2026.11.23".to_owned(),
        }
    }

    #[test]
    fn failed_upgrade_keeps_a_retry_and_requires_a_reported_new_version_for_success() {
        let incomplete = UpdateState::applied(offer(), Ok(()), Some("2026.10.26"));
        assert_eq!(incomplete.offer().unwrap().latest, "2026.11.23");
        let failed = UpdateState::applied(
            offer(),
            Err(anyhow::anyhow!("publish failed")),
            Some("2026.10.26"),
        );
        assert!(
            matches!(failed, UpdateState::Failed { message, offer: Some(_) } if message == "publish failed")
        );
        let applied = UpdateState::applied(offer(), Ok(()), Some("2026.11.23"));
        assert!(matches!(applied, UpdateState::Updated(version) if version == "2026.11.23"));
    }
}
