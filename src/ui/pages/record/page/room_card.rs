//! 直播间卡片和操作菜单。

use super::{RecordingPage, cover_image_source, is_placeholder_anchor_name};
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme, ColorName, Icon, Sizable,
    button::{Button, ButtonVariants},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    spinner::Spinner,
    tag::{Tag, TagVariant},
    v_flex,
};
use magekit_shared::types::{LiveRoomStatus, MonitoredRoom};
use std::rc::Rc;
use uuid::Uuid;

fn room_platform_color(platform: &str) -> ColorName {
    match platform {
        "douyin" | "抖音直播" | "tiktok" => ColorName::Rose,
        "bilibili" | "B站直播" => ColorName::Sky,
        "huya" | "虎牙直播" => ColorName::Amber,
        "douyu" | "斗鱼直播" => ColorName::Orange,
        "kuaishou" | "快手直播" => ColorName::Violet,
        "soop" | "SOOP" => ColorName::Indigo,
        "twitch" => ColorName::Purple,
        "youtube" => ColorName::Red,
        "kick" => ColorName::Green,
        _ => ColorName::Gray,
    }
}

#[derive(Clone, Copy)]
enum RoomAction {
    Open,
    Monitor,
    Auto,
    Refresh,
    Rules,
    Remove,
    Start,
    Stop,
}

type Dispatch = Rc<dyn Fn(RoomAction, &mut Window, &mut App)>;

struct RoomCard {
    id: Uuid,
    label: String,
    anchor_name: String,
    platform: String,
    title: Option<String>,
    cover: Option<String>,
    error: Option<String>,
    status: LiveRoomStatus,
    monitoring: bool,
    automatic: bool,
    global_auto: bool,
    checking: bool,
    recording: bool,
    duration: Option<u64>,
}

impl RecordingPage {
    pub(super) fn render_room_card(
        &self,
        room: &MonitoredRoom,
        list: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.room_states[&room.id];
        let card = RoomCard {
            id: room.id,
            label: format!("#{}", room.room_id),
            anchor_name: if is_placeholder_anchor_name(&room.anchor_name) {
                crate::i18n::text(&room.anchor_name)
            } else {
                room.anchor_name.clone()
            },
            platform: room.platform.clone(),
            title: state.title.clone(),
            cover: state.cover_url.clone(),
            error: state.last_error.clone(),
            status: if state.checking && state.status == LiveRoomStatus::Unknown {
                LiveRoomStatus::Checking
            } else {
                state.status.clone()
            },
            monitoring: room.monitoring_enabled,
            automatic: room.auto_record,
            global_auto: self.record_config.auto_record,
            checking: state.checking,
            recording: state.is_recording,
            duration: state
                .current_task
                .as_ref()
                .filter(|task| task.recorded_bytes > 0)
                .map(|task| task.duration),
        };
        let id = room.id;
        let page = cx.entity().downgrade();
        card.render(
            list,
            Rc::new(move |action, window, cx| {
                let _ = page.update(cx, |page, cx| match action {
                    RoomAction::Open => {
                        if let Some(room) = page.monitored_rooms.iter().find(|room| room.id == id)
                            && let Err(error) = open::that(&room.url)
                        {
                            tracing::error!("无法打开直播间: {error}");
                        }
                    }
                    RoomAction::Monitor => page.toggle_monitoring(id, cx),
                    RoomAction::Auto => page.toggle_auto_record(id, cx),
                    RoomAction::Refresh => page.refresh_room(id, cx),
                    RoomAction::Rules => page.show_room_rules(id, window, cx),
                    RoomAction::Remove => page.confirm_remove_room(id, window, cx),
                    RoomAction::Start => page.start_recording(id, Some(window), cx),
                    RoomAction::Stop => page.stop_recording(id, window, cx),
                });
            }),
            cx,
        )
    }
}

fn action_item(label: &'static str, action: RoomAction, dispatch: &Dispatch) -> PopupMenuItem {
    let dispatch = dispatch.clone();
    PopupMenuItem::new(crate::i18n::tr(label))
        .on_click(move |_, window, cx| dispatch(action, window, cx))
}

fn format_record_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

impl RoomCard {
    fn room_menu_button(&self, dispatch: Dispatch) -> impl IntoElement + use<> {
        let id = self.id;
        let label = self.label.clone();
        let monitoring = self.monitoring;
        let automatic = self.automatic;
        let global_auto = self.global_auto;
        let checking = self.checking;
        let recording = self.recording;
        Button::new(SharedString::from(format!("room-menu-{id}")))
            .ghost()
            .small()
            .icon(gpui_kit::assets::IconName::Settings2)
            .tooltip(crate::i18n::tr("房间设置"))
            .accessibility_label(crate::i18n::format(
                "房间设置: {}",
                &[self.anchor_name.clone()],
            ))
            .dropdown_menu(move |menu, _, _| {
                menu.item(PopupMenuItem::label(label.clone()))
                    .item(
                        action_item("打开", RoomAction::Open, &dispatch)
                            .icon(gpui_kit::assets::IconName::ExternalLink),
                    )
                    .separator()
                    .item(action_item("监控", RoomAction::Monitor, &dispatch).checked(monitoring))
                    .item(action_item("自动录制", RoomAction::Auto, &dispatch).checked(automatic))
                    .when(!global_auto, |menu| {
                        menu.item(PopupMenuItem::label(crate::i18n::tr("自动录制:全局关")))
                    })
                    .item(action_item("房间录制规则", RoomAction::Rules, &dispatch))
                    .separator()
                    .item(
                        action_item("刷新", RoomAction::Refresh, &dispatch)
                            .icon(gpui_kit::assets::IconName::RefreshCw)
                            .disabled(checking),
                    )
                    .separator()
                    .item(
                        action_item("移除", RoomAction::Remove, &dispatch)
                            .icon(gpui_kit::assets::IconName::Trash)
                            .disabled(recording),
                    )
            })
    }

    fn render(self, list: bool, dispatch: Dispatch, cx: &App) -> AnyElement {
        let theme = cx.theme().clone();
        let room_id = self.id;
        let is_live = self.status == LiveRoomStatus::Live;
        let is_recording = self.recording;
        let anchor_name = self.anchor_name.clone();
        let platform = match self.platform.as_str() {
            "douyin" | "抖音直播" => crate::i18n::tr("抖音"),
            "bilibili" | "B站直播" => crate::i18n::tr("B站"),
            "huya" | "虎牙直播" => crate::i18n::tr("虎牙"),
            "douyu" | "斗鱼直播" => crate::i18n::tr("斗鱼"),
            "kuaishou" | "快手直播" => crate::i18n::tr("快手"),
            "soop" | "SOOP" => "SOOP",
            _ => &self.platform,
        };
        let (status, variant) = if is_recording {
            (
                self.duration
                    .map(|duration| {
                        format!(
                            "{} {}",
                            crate::i18n::tr("录制中"),
                            format_record_duration(duration)
                        )
                    })
                    .unwrap_or_else(|| crate::i18n::tr("连接中").into()),
                TagVariant::Danger,
            )
        } else {
            (
                crate::i18n::text(self.status.display_name()),
                match self.status {
                    LiveRoomStatus::Live => TagVariant::Success,
                    LiveRoomStatus::Checking => TagVariant::Info,
                    LiveRoomStatus::Error(_) => TagVariant::Danger,
                    LiveRoomStatus::Playback => TagVariant::Warning,
                    _ => TagVariant::Color(ColorName::Gray),
                },
            )
        };
        let platform_color = room_platform_color(&self.platform);
        let platform_tag = || {
            Tag::color(platform_color)
                // Opaque Kit palette backgrounds keep labels readable over any cover.
                .bg(platform_color.scale(if theme.is_dark() { 950 } else { 50 }))
                .text_color(platform_color.scale(if theme.is_dark() { 300 } else { 700 }))
                .small()
                .child(platform.to_string())
        };
        let status_icon = if is_recording {
            gpui_kit::assets::IconName::Square
        } else {
            match self.status {
                LiveRoomStatus::Live => gpui_kit::assets::IconName::Radio,
                LiveRoomStatus::Checking => gpui_kit::assets::IconName::RefreshCw,
                LiveRoomStatus::Error(_) => gpui_kit::assets::IconName::TriangleAlert,
                _ => gpui_kit::assets::IconName::Circle,
            }
        };
        let status_tag = || {
            Tag::new().with_variant(variant).small().child(
                h_flex()
                    .gap_1()
                    .child(Icon::new(status_icon).size(px(10.0)))
                    .child(status.clone()),
            )
        };
        let placeholder_color = theme.muted_foreground;
        let placeholder = move || {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(placeholder_color)
                .child(Icon::new(gpui_kit::assets::IconName::Radio).size(px(28.0)))
                .child(div().text_xs().child(crate::i18n::tr("暂无封面")))
                .into_any_element()
        };
        let cover = div()
            .relative()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme.muted)
            // Cross-axis stretch follows the complete row, including wrapped
            // metadata/errors. A fixed image height leaves a blank strip below it.
            .when(list, |el| el.w(px(144.0)).min_h(px(96.0)))
            .when(!list, |el| el.w_full().aspect_ratio(16.0 / 9.0))
            .when_some(self.cover.clone(), |el, source| {
                el.child(
                    img(cover_image_source(source))
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .with_loading(|| Spinner::new().into_any_element())
                        .with_fallback(placeholder),
                )
            })
            .when(self.cover.is_none(), |el| el.child(placeholder()))
            .when(!list, |el| {
                el.child(
                    h_flex()
                        .absolute()
                        .top_2()
                        .left_2()
                        .right_2()
                        .justify_between()
                        .gap_1()
                        .child(platform_tag())
                        .child(status_tag()),
                )
            });
        let (primary, action) = if is_recording {
            (
                Button::new(SharedString::from(format!("stop-{room_id}")))
                    .danger()
                    .small()
                    .icon(gpui_kit::assets::IconName::Square)
                    .label(crate::i18n::tr("停止")),
                RoomAction::Stop,
            )
        } else if is_live {
            (
                Button::new(SharedString::from(format!("start-{room_id}")))
                    .primary()
                    .small()
                    .icon(gpui_kit::assets::IconName::Circle)
                    .label(crate::i18n::tr("录制")),
                RoomAction::Start,
            )
        } else {
            (
                Button::new(SharedString::from(format!("open-{room_id}")))
                    .outline()
                    .small()
                    .icon(gpui_kit::assets::IconName::ExternalLink)
                    .label(crate::i18n::tr("打开")),
                RoomAction::Open,
            )
        };
        let primary_dispatch = dispatch.clone();
        let primary = primary.on_click(move |_, window, cx| primary_dispatch(action, window, cx));
        let subtitle = self
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(|title| format!("{title} · {}", self.label))
            .unwrap_or_else(|| self.label.clone());
        let footer = h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .p_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(anchor_name),
                            )
                            .when(
                                self.monitoring && self.automatic && self.global_auto,
                                |el| {
                                    el.child(
                                        Tag::primary()
                                            .outline()
                                            .small()
                                            .child(crate::i18n::tr("自动")),
                                    )
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(subtitle),
                    )
                    .when(list, |el| {
                        el.child(h_flex().gap_2().child(platform_tag()).child(status_tag()))
                    })
                    .when_some(self.error.as_ref(), |el, error| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .truncate()
                                .child(crate::i18n::text(error)),
                        )
                    }),
            )
            .child(primary)
            .child(self.room_menu_button(dispatch));
        GroupBox::new()
            .id(SharedString::from(format!("room-card-{room_id}")))
            .fill()
            .min_w_0()
            .content_style(
                div()
                    .p_0()
                    .gap_0()
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .style()
                    .clone(),
            )
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_stretch()
                    .when(!list, |el| el.flex_col())
                    .child(cover)
                    .child(footer),
            )
            .into_any_element()
    }
}
