//! 工具与运行环境共用的卡片样式和下载状态。

use crate::app::ToolStatus;
use gpui::*;
use gpui_kit::component::tag::{Tag, TagVariant};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use magekit_shared::ToolType;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::pages::tools) enum ToolActivity {
    Preparing,
    Downloading {
        received: u64,
        total: u64,
        speed: u64,
    },
    Applying,
}

impl ToolActivity {
    pub(in crate::ui::pages::tools) fn progress(self) -> (f32, bool) {
        match self {
            Self::Downloading {
                received, total, ..
            } if total > 0 => (
                (received as f64 / total as f64 * 100.0).min(100.0) as f32,
                false,
            ),
            _ => (0.0, true),
        }
    }

    pub(in crate::ui::pages::tools) fn detail(self) -> String {
        match self {
            Self::Preparing => crate::i18n::tr("正在准备下载").to_owned(),
            Self::Applying => crate::i18n::tr("正在应用已校验的文件").to_owned(),
            Self::Downloading {
                received,
                total: 0,
                speed,
            } => crate::i18n::format(
                "已下载 {} · {}/s",
                &[format_bytes(received), format_bytes(speed)],
            ),
            Self::Downloading {
                received,
                total,
                speed,
            } => crate::i18n::format(
                "已下载 {} / {} · {}/s",
                &[
                    format_bytes(received),
                    format_bytes(total),
                    format_bytes(speed),
                ],
            ),
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    match bytes {
        bytes if bytes >= 1 << 30 => format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64),
        bytes if bytes >= 1 << 20 => format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64),
        bytes if bytes >= 1 << 10 => format!("{:.1} KB", bytes as f64 / (1u64 << 10) as f64),
        _ => format!("{bytes} B"),
    }
}

pub(in crate::ui::pages::tools) struct ToolInfo {
    pub(in crate::ui::pages::tools) kind: ToolType,
    pub(in crate::ui::pages::tools) status: Option<ToolStatus>,
    pub(in crate::ui::pages::tools) activity: Option<ToolActivity>,
    pub(in crate::ui::pages::tools) error: Option<String>,
}

impl ToolInfo {
    pub(in crate::ui::pages::tools) fn new(kind: ToolType) -> Self {
        Self {
            kind,
            status: None,
            activity: None,
            error: None,
        }
    }

    pub(in crate::ui::pages::tools) fn name(&self) -> &'static str {
        match self.kind {
            ToolType::YtDlp => "yt-dlp",
            ToolType::Ffmpeg => "FFmpeg",
        }
    }

    pub(in crate::ui::pages::tools) fn needs_install(&self) -> bool {
        self.activity.is_none() && matches!(self.status, Some(ToolStatus::NotInstalled))
    }

    pub(in crate::ui::pages::tools) fn version(&self) -> Option<&str> {
        match &self.status {
            Some(ToolStatus::Installed { version, .. }) => version.as_deref(),
            _ => None,
        }
    }
}

pub(in crate::ui::pages::tools) fn tool_panel(
    id: impl Into<ElementId>,
    title: &'static str,
    description: &'static str,
    icon: Icon,
    badge: &'static str,
    variant: TagVariant,
    cx: &App,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .gap_3()
        .p_4()
        .border_1()
        .border_color(cx.theme().border)
        .rounded_lg()
        .bg(cx.theme().secondary.opacity(0.6))
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_3()
                        .items_center()
                        .child(
                            h_flex()
                                .size_9()
                                .flex_shrink_0()
                                .justify_center()
                                .rounded_md()
                                .bg(cx.theme().muted)
                                .text_color(cx.theme().foreground)
                                .child(icon.size_4()),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .min_w_0()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(description),
                                ),
                        ),
                )
                .child(Tag::new().with_variant(variant).small().child(badge)),
        )
}
