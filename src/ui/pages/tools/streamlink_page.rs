//! 运行环境的安装、更新与结果展示。

use super::widgets::tool_panel;
use crate::app::AppState;
use crate::i18n::Message;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tag::TagVariant;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use live_recorder::streamlink_runtime;
use magekit_tool_manager::deno_runtime;
use std::sync::Arc;

#[derive(Clone, Copy)]
enum RuntimeKind {
    Deno,
    Streamlink,
}

impl RuntimeKind {
    fn name(self) -> &'static str {
        match self {
            Self::Deno => "Deno",
            Self::Streamlink => "Streamlink",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Detect,
    Install,
    Update,
}

struct Version {
    number: String,
    detail: Message,
    supported: bool,
}

impl From<deno_runtime::RuntimeInfo> for Version {
    fn from(info: deno_runtime::RuntimeInfo) -> Self {
        let detail = if !info.supported {
            "检测到 Deno {}，版本过旧；YouTube EJS 需要 Deno 2.3 或更新版本。"
        } else if info.managed {
            "v{} · MageKit 管理"
        } else {
            "v{} · 系统 PATH"
        };
        Self {
            detail: Message::new(detail, &[info.version.clone()]),
            number: info.version,
            supported: info.supported,
        }
    }
}

impl From<streamlink_runtime::RuntimeInfo> for Version {
    fn from(info: streamlink_runtime::RuntimeInfo) -> Self {
        Self {
            detail: Message::new("v{} · 独立 Python 3.12", &[info.streamlink_version.clone()]),
            number: info.streamlink_version,
            supported: true,
        }
    }
}

#[derive(Default)]
struct RuntimeState {
    version: Option<Version>,
    action: Option<Action>,
    feedback: Option<Result<Message, Message>>,
}

pub(super) struct RuntimeControls {
    app: Arc<AppState>,
    deno: RuntimeState,
    streamlink: RuntimeState,
}

impl RuntimeControls {
    pub(super) fn new(app: Arc<AppState>, cx: &mut Context<Self>) -> Self {
        let mut controls = Self {
            app,
            deno: RuntimeState::default(),
            streamlink: RuntimeState::default(),
        };
        controls.run(RuntimeKind::Deno, Action::Detect, cx);
        controls.run(RuntimeKind::Streamlink, Action::Detect, cx);
        controls
    }

    fn run(&mut self, kind: RuntimeKind, action: Action, cx: &mut Context<Self>) {
        let state = self.state_mut(kind);
        if state.action.is_some() {
            return;
        }
        state.action = Some(action);
        state.feedback = None;
        let work = self.app.runtime.spawn(async move {
            match kind {
                RuntimeKind::Deno => {
                    let result = match action {
                        Action::Detect => deno_runtime::status().await,
                        Action::Install => deno_runtime::ensure().await.map(Some),
                        Action::Update => deno_runtime::update().await.map(Some),
                    };
                    result
                        .map(|info| info.map(Version::from))
                        .map_err(|error| error.to_string())
                }
                RuntimeKind::Streamlink => {
                    let result = match action {
                        Action::Detect => streamlink_runtime::status().await,
                        Action::Install => streamlink_runtime::ensure().await.map(Some),
                        Action::Update => streamlink_runtime::update().await.map(Some),
                    };
                    result
                        .map(|info| info.map(Version::from))
                        .map_err(|error| error.to_string())
                }
            }
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |controls, cx| {
                let state = controls.state_mut(kind);
                state.action = None;
                match result {
                    Ok(result) => {
                        if let Some(version) = result.as_ref().filter(|_| action != Action::Detect)
                        {
                            let message = match action {
                                Action::Install => "已安装 v{}",
                                Action::Update
                                    if state
                                        .version
                                        .as_ref()
                                        .is_some_and(|old| old.number == version.number) =>
                                {
                                    "已重新安装当前版本 v{}"
                                }
                                Action::Update => "已更新至 v{}",
                                Action::Detect => unreachable!("重新检测只刷新当前状态"),
                            };
                            state.feedback =
                                Some(Ok(Message::new(message, &[version.number.clone()])));
                        }
                        state.version = result;
                    }
                    Err(error) => {
                        state.feedback = Some(Err(Message::new("操作失败：{error}", &[error])))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn state_mut(&mut self, kind: RuntimeKind) -> &mut RuntimeState {
        match kind {
            RuntimeKind::Deno => &mut self.deno,
            RuntimeKind::Streamlink => &mut self.streamlink,
        }
    }

    fn render_runtime(&self, kind: RuntimeKind, cx: &mut Context<Self>) -> impl IntoElement {
        let (state, role, icon) = match kind {
            RuntimeKind::Deno => (
                &self.deno,
                crate::i18n::tr("YouTube 解析"),
                Icon::new(IconName::SquareTerminal),
            ),
            RuntimeKind::Streamlink => (
                &self.streamlink,
                crate::i18n::tr("直播录制"),
                Icon::new(gpui_kit::assets::IconName::Video),
            ),
        };
        let id = kind.name();
        let usable = state
            .version
            .as_ref()
            .is_some_and(|version| version.supported);
        let (badge, variant) = if state.action.is_some() {
            (crate::i18n::tr("处理中"), TagVariant::Info)
        } else if usable {
            (crate::i18n::tr("已安装"), TagVariant::Success)
        } else if state.version.is_some() {
            (crate::i18n::tr("版本过旧"), TagVariant::Warning)
        } else {
            (crate::i18n::tr("未安装"), TagVariant::Secondary)
        };
        let action = if usable {
            Action::Update
        } else {
            Action::Install
        };
        let action_label = if usable {
            crate::i18n::tr("更新 / 修复")
        } else {
            crate::i18n::tr("安装")
        };
        tool_panel(id, id, role, icon, badge, variant, cx)
            .when_some(state.version.as_ref(), |card, version| {
                card.child(div().text_sm().child(version.detail.render()))
            })
            .when_some(state.action, |card, running| {
                card.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::i18n::tr(match running {
                            Action::Detect => "检查中...",
                            Action::Install => "安装中...",
                            Action::Update => "正在下载并校验更新",
                        })),
                )
            })
            .when_some(state.feedback.as_ref(), |card, feedback| match feedback {
                Ok(message) => card.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().success)
                        .child(message.render()),
                ),
                Err(error) => card.child(Alert::error(
                    SharedString::from(format!("{id}-error")),
                    error.render(),
                )),
            })
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new(SharedString::from(format!("{id}-action")))
                            .small()
                            .outline()
                            .label(action_label)
                            .disabled(state.action.is_some())
                            .loading(matches!(
                                state.action,
                                Some(Action::Install | Action::Update)
                            ))
                            .on_click(cx.listener(move |controls, _, _, cx| {
                                controls.run(kind, action, cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id}-detect")))
                            .small()
                            .ghost()
                            .label(crate::i18n::tr("重新检测"))
                            .disabled(state.action.is_some())
                            .on_click(cx.listener(move |controls, _, _, cx| {
                                controls.run(kind, Action::Detect, cx)
                            })),
                    ),
            )
    }
}

impl Render for RuntimeControls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::i18n::tr("运行环境")),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .gap_3()
                    .when(window.bounds().size.width < px(1080.), |row| row.flex_col())
                    .child(self.render_runtime(RuntimeKind::Deno, cx))
                    .child(self.render_runtime(RuntimeKind::Streamlink, cx)),
            )
    }
}
