//! 每个直播间的录制规则及其表单。

use super::RecordingPage;
use chrono::NaiveTime;
use gpui::*;
use gpui_kit::component::{
    WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    input::{Input, InputState},
    notification::Notification,
    v_flex,
};
use magekit_shared::types::{RecordingWindow, RoomRecordingRule};
use uuid::Uuid;

#[derive(Clone)]
struct RuleInputs {
    start: Entity<InputState>,
    end: Entity<InputState>,
    minutes: Entity<InputState>,
    free_gib: Entity<InputState>,
}

fn parse_rule(
    start: &str,
    end: &str,
    minutes: &str,
    free_gib: &str,
) -> Result<RoomRecordingRule, &'static str> {
    let start = start.trim();
    let end = end.trim();
    let window = if start.is_empty() && end.is_empty() {
        None
    } else {
        let start = NaiveTime::parse_from_str(start, "%H:%M").map_err(|_| "自动录制开始时间")?;
        let end = NaiveTime::parse_from_str(end, "%H:%M").map_err(|_| "自动录制结束时间")?;
        Some(RecordingWindow { start, end })
    };
    let optional_limit = |value: &str, factor: u64| {
        let value = value.trim();
        if value.is_empty() {
            Ok(None)
        } else {
            value
                .parse::<u64>()
                .ok()
                .filter(|value| *value > 0)
                .and_then(|value| value.checked_mul(factor))
                .map(Some)
                .ok_or(())
        }
    };
    Ok(RoomRecordingRule {
        window,
        max_duration_secs: optional_limit(minutes, 60).map_err(|_| "单场时长上限（分钟）")?,
        min_free_bytes: optional_limit(free_gib, 1 << 30).map_err(|_| "最少剩余空间（GiB）")?,
    })
}

fn field(label: &'static str, input: &Entity<InputState>) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(crate::i18n::tr(label))
        .child(Input::new(input))
}

impl RecordingPage {
    pub(super) fn show_room_rules(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.monitored_rooms.iter().find(|room| room.id == id) else {
            return;
        };
        let rule = &room.recording_rule;
        let start = rule
            .window
            .as_ref()
            .map(|value| value.start.format("%H:%M").to_string())
            .unwrap_or_default();
        let end = rule
            .window
            .as_ref()
            .map(|value| value.end.format("%H:%M").to_string())
            .unwrap_or_default();
        let minutes = rule
            .max_duration_secs
            .map(|value| (value / 60).to_string())
            .unwrap_or_default();
        let free_gib = rule
            .min_free_bytes
            .map(|value| (value / (1 << 30)).to_string())
            .unwrap_or_default();
        let inputs = RuleInputs {
            start: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("22:00")
                    .default_value(start)
            }),
            end: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("06:00")
                    .default_value(end)
            }),
            minutes: cx.new(|cx| crate::i18n::input("留空关闭", window, cx).default_value(minutes)),
            free_gib: cx
                .new(|cx| crate::i18n::input("留空关闭", window, cx).default_value(free_gib)),
        };
        let page = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let form = inputs.clone();
            let page = page.clone();
            dialog
                .title(crate::i18n::tr("房间录制规则"))
                .w(px(420.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(field("自动录制开始时间", &form.start))
                        .child(field("自动录制结束时间", &form.end))
                        .child(field("单场时长上限（分钟）", &form.minutes))
                        .child(field("最少剩余空间（GiB）", &form.free_gib)),
                )
                .footer({
                    let form = form.clone();
                    let page = page.clone();
                    DialogFooter::new().children([
                        Button::new("save-room-rule")
                            .primary()
                            .label(crate::i18n::tr("保存"))
                            .on_click(move |_, window, cx| {
                                let rule = match parse_rule(
                                    &form.start.read(cx).text().to_string(),
                                    &form.end.read(cx).text().to_string(),
                                    &form.minutes.read(cx).text().to_string(),
                                    &form.free_gib.read(cx).text().to_string(),
                                ) {
                                    Ok(rule) => rule,
                                    Err(field) => {
                                        let error = crate::i18n::format(
                                            "输入值无效：{}",
                                            &[crate::i18n::tr(field).to_owned()],
                                        );
                                        window.push_notification(Notification::error(&error), cx);
                                        return;
                                    }
                                };
                                let saved = page.update(cx, |page, cx| -> anyhow::Result<()> {
                                    let mut rooms = page.monitored_rooms.clone();
                                    let room =
                                        rooms.iter_mut().find(|room| room.id == id).ok_or_else(
                                            || anyhow::anyhow!(crate::i18n::tr("直播间已移除")),
                                        )?;
                                    room.recording_rule = rule.clone();
                                    page.persist_record_config(&rooms, &page.record_config)?;
                                    page.monitored_rooms = rooms;
                                    cx.notify();
                                    Ok(())
                                });
                                match saved {
                                    Ok(()) => window.close_dialog(cx),
                                    Err(error) => {
                                        let message = crate::i18n::format(
                                            "无法保存配置：{}",
                                            &[error.to_string()],
                                        );
                                        window.push_notification(Notification::error(&message), cx);
                                    }
                                }
                            }),
                        Button::new("cancel-room-rule")
                            .label(crate::i18n::tr("取消"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ])
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::parse_rule;
    use chrono::NaiveTime;

    #[test]
    fn overnight_limits_validate_and_use_local_clock_time() {
        let rule = parse_rule("22:00", "06:00", "30", "2").unwrap();
        assert!(rule.allows_automatic_at(NaiveTime::from_hms_opt(23, 0, 0).unwrap()));
        assert!(!rule.allows_automatic_at(NaiveTime::from_hms_opt(6, 0, 0).unwrap()));
        assert_eq!(rule.max_duration_secs, Some(1800));
        assert_eq!(rule.min_free_bytes, Some(2 << 30));
        assert!(parse_rule("22:00", "", "30", "2").is_err());
        assert!(parse_rule("", "", "0", "2").is_err());
    }
}
