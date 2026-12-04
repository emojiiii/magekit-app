//! 录制设置表单。

use super::RecordingPage;
use gpui::*;
use gpui_kit::component::{
    ActiveTheme, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    input::{Input, InputState},
    notification::Notification,
    radio::RadioGroup,
    switch::Switch,
};
use magekit_shared::types::{LiveRecordConfig, LiveRecordQuality};
use parking_lot::RwLock;
use std::{path::PathBuf, sync::Arc};

struct RecordingSettingsDraft {
    format: String,
    quality: LiveRecordQuality,
    auto_transcode: bool,
    auto_record: bool,
    interval: String,
    segment: String,
    retry: String,
    reconnect: String,
    path: String,
}

impl RecordingSettingsDraft {
    fn validate(self, mut next: LiveRecordConfig) -> Result<LiveRecordConfig, String> {
        let invalid = |field: &'static str| {
            crate::i18n::format("输入值无效：{}", &[crate::i18n::tr(field).to_owned()])
        };
        next.check_interval = self
            .interval
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| *value >= 10)
            .ok_or_else(|| invalid("检测间隔"))?;
        let segment = self.segment.trim();
        next.segment_duration = if segment.is_empty() {
            None
        } else {
            Some(
                segment
                    .parse::<u64>()
                    .ok()
                    .filter(|value| *value > 0)
                    .ok_or_else(|| invalid("分段录制"))?,
            )
        };
        next.retry_count = self
            .retry
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| invalid("重试次数"))?;
        next.reconnect_delay = self
            .reconnect
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| (1..=60).contains(value))
            .ok_or_else(|| invalid("断流后等待多久重试"))?;
        let path = self.path.trim();
        next.output_base_path = PathBuf::from(if path.is_empty() { "record" } else { path });
        next.record_format = self.format;
        next.quality = self.quality;
        next.auto_transcode = self.auto_transcode;
        next.auto_record = self.auto_record;
        Ok(next)
    }
}

impl RecordingPage {
    pub(super) fn show_settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.record_config.clone();
        let this = cx.entity().clone();

        // 格式选项
        let format_options = ["ts", "mkv", "flv", "mp4"];
        let format_index = format_options
            .iter()
            .position(|&f| f == config.record_format.as_str())
            .unwrap_or(0);

        // 质量选项
        let quality_options = [
            LiveRecordQuality::Original,
            LiveRecordQuality::Blue,
            LiveRecordQuality::Ultra,
            LiveRecordQuality::High,
            LiveRecordQuality::Standard,
        ];
        let quality_index = quality_options
            .iter()
            .position(|q| *q == config.quality)
            .unwrap_or(0);

        // 使用 Arc<RwLock> 存储选择状态（因为 Dialog 闭包需要 Fn）
        let selected_format = Arc::new(RwLock::new(format_index));
        let selected_quality = Arc::new(RwLock::new(quality_index));
        let auto_transcode = Arc::new(RwLock::new(config.auto_transcode));
        let auto_record = Arc::new(RwLock::new(config.auto_record));

        // 在 open_dialog 之前创建所有 InputState
        let interval_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("60")
                .default_value(config.check_interval.to_string())
        });
        let segment_input = cx.new(|cx| {
            crate::i18n::input("留空关闭", window, cx).default_value(
                config
                    .segment_duration
                    .map(|d| d.to_string())
                    .unwrap_or_default(),
            )
        });
        let retry_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("3")
                .default_value(config.retry_count.to_string())
        });
        let reconnect_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("10")
                .default_value(config.reconnect_delay.to_string())
        });
        let path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("record")
                .default_value(config.output_base_path.to_string_lossy().to_string())
        });

        // Clone for closures
        let interval_input_clone = interval_input.clone();
        let segment_input_clone = segment_input.clone();
        let retry_input_clone = retry_input.clone();
        let reconnect_input_clone = reconnect_input.clone();
        let path_input_clone = path_input.clone();
        let selected_format_clone = selected_format.clone();
        let selected_quality_clone = selected_quality.clone();
        let auto_transcode_clone = auto_transcode.clone();
        let auto_record_clone = auto_record.clone();

        window.open_dialog(cx, move |dialog, _window, cx| {
            let selected_format = selected_format.clone();
            let selected_quality = selected_quality.clone();
            let auto_transcode = auto_transcode.clone();
            let auto_record = auto_record.clone();
            let theme = cx.theme();
            let border_color = theme.border;
            let muted_fg = theme.muted_foreground;

            dialog
                .title(crate::i18n::tr("录制设置"))
                .overlay(true)
                .h(px(580.0))
                .w(px(500.0))
                .child({
                    let selected_format = selected_format.clone();
                    let selected_quality = selected_quality.clone();
                    let auto_transcode = auto_transcode.clone();

                    div()
                        .id("settings-scroll")
                        .overflow_y_scroll()
                        .p_5()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_5()
                                // === 输出设置分组 ===
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_4()
                                        .p_4()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(border_color)
                                        // 分组标题
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .pb_2()
                                                .border_b_1()
                                                .border_color(border_color)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            gpui_kit::component::Icon::new(
                                                                gpui_kit::component::IconName::Folder,
                                                            )
                                                            .size(px(16.0))
                                                            .text_color(theme.foreground),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_base()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .child(crate::i18n::tr("输出设置")),
                                                        )
                                                )
                                        )
                                        // 录制格式
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(crate::i18n::tr("录制格式"))
                                                )
                                                .child({
                                                    let selected_format = selected_format.clone();
                                                    let current_idx = *selected_format.read();
                                                    RadioGroup::horizontal("format-radio")
                                                        .children(["TS", "MKV", "FLV", "MP4"])
                                                        .selected_index(Some(current_idx))
                                                        .on_click({
                                                            let selected_format = selected_format.clone();
                                                            move |idx: &usize, _window, _cx| {
                                                                *selected_format.write() = *idx;
                                                            }
                                                        })
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .child(crate::i18n::tr("TS 最稳定，MP4 兼容性最好"))
                                                )
                                        )
                                        // 视频质量
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(crate::i18n::tr("视频质量"))
                                                )
                                                .child({
                                                    let selected_quality = selected_quality.clone();
                                                    let current_idx = *selected_quality.read();
                                                    RadioGroup::horizontal("quality-radio")
                                                        .children([crate::i18n::tr("原画"), crate::i18n::tr("蓝光"), crate::i18n::tr("超清"), crate::i18n::tr("高清"), crate::i18n::tr("标清")])
                                                        .selected_index(Some(current_idx))
                                                        .on_click({
                                                            let selected_quality = selected_quality.clone();
                                                            move |idx: &usize, _window, _cx| {
                                                                *selected_quality.write() = *idx;
                                                            }
                                                        })
                                                })
                                        )
                                        // 自动转码开关
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .pt_2()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .child(crate::i18n::tr("录制后自动转码"))
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("录制完成后自动转为 MP4 格式"))
                                                        )
                                                )
                                                .child({
                                                    let auto_transcode = auto_transcode.clone();
                                                    let checked = *auto_transcode.read();
                                                    Switch::new("auto-transcode")
                                                        .checked(checked)
                                                        .on_click({
                                                            let auto_transcode = auto_transcode.clone();
                                                            move |checked: &bool, _window, _cx| {
                                                                *auto_transcode.write() = *checked;
                                                            }
                                                        })
                                                })
                                        )
                                )
                                // === 监控设置分组 ===
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_4()
                                        .p_4()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(border_color)
                                        // 分组标题
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .pb_2()
                                                .border_b_1()
                                                .border_color(border_color)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            gpui_kit::component::Icon::new(
                                                                gpui_kit::component::IconName::Search,
                                                            )
                                                            .size(px(16.0))
                                                            .text_color(theme.foreground),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_base()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .child(crate::i18n::tr("监控设置")),
                                                        )
                                                )
                                        )
                                        // 检测间隔
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .child(crate::i18n::tr("检测间隔"))
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("检查直播间状态的时间间隔（最小 10 秒）"))
                                                        )
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .w(px(80.0))
                                                                .child(Input::new(&interval_input).small())
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("秒"))
                                                        )
                                                )
                                        )
                                        // 自动录制（全局开关）
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .child(crate::i18n::tr("自动录制")),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("检测到开播时自动开始录制（与监控分离）")),
                                                        ),
                                                )
                                                .child({
                                                    let auto_record = auto_record.clone();
                                                    let checked = *auto_record.read();
                                                    Switch::new("record-auto-record")
                                                        .checked(checked)
                                                        .on_click({
                                                            let auto_record = auto_record.clone();
                                                            move |checked: &bool, _window, _cx| {
                                                                *auto_record.write() = *checked;
                                                            }
                                                        })
                                                }),
                                        )
                                        // 重试设置
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(crate::i18n::tr("重试/超时设置"))
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_3()
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .w(px(50.0))
                                                                        .child(Input::new(&retry_input).small())
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .text_color(muted_fg)
                                                                        .child(crate::i18n::tr("次"))
                                                                )
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .text_color(muted_fg)
                                                                        .child(crate::i18n::tr("超时"))
                                                                )
                                                                .child(
                                                                    div()
                                                                        .w(px(50.0))
                                                                        .child(Input::new(&reconnect_input).small())
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .text_color(muted_fg)
                                                                        .child(crate::i18n::tr("秒"))
                                                                )
                                                        )
                                                )
                                        )
                                )
                                // === 高级设置分组 ===
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_4()
                                        .p_4()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(border_color)
                                        // 分组标题
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .pb_2()
                                                .border_b_1()
                                                .border_color(border_color)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            gpui_kit::component::Icon::new(
                                                                gpui_kit::component::IconName::Settings2,
                                                            )
                                                            .size(px(16.0))
                                                            .text_color(theme.foreground),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_base()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .child(crate::i18n::tr("高级设置")),
                                                        )
                                                )
                                        )
                                        // 分段录制
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .child(crate::i18n::tr("分段录制"))
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("按固定时长分割文件（留空关闭）"))
                                                        )
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .w(px(80.0))
                                                                .child(Input::new(&segment_input).small())
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(muted_fg)
                                                                .child(crate::i18n::tr("秒"))
                                                        )
                                                )
                                        )
                                        // 保存路径
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(crate::i18n::tr("保存路径"))
                                                )
                                                .child(Input::new(&path_input).small())
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .child(crate::i18n::tr("相对于下载路径的保存目录"))
                                                )
                                        )
                                )
                        )
                })
                .footer({
                    let interval_input = interval_input_clone.clone();
                    let segment_input = segment_input_clone.clone();
                    let retry_input = retry_input_clone.clone();
                    let reconnect_input = reconnect_input_clone.clone();
                    let path_input = path_input_clone.clone();
                    let selected_format = selected_format_clone.clone();
                    let selected_quality = selected_quality_clone.clone();
                    let auto_transcode = auto_transcode_clone.clone();
                    let auto_record = auto_record_clone.clone();
                    let this = this.clone();

                    DialogFooter::new().children([
                        Button::new("save-settings")
                            .primary()
                            .label(crate::i18n::tr("保存"))
                            .on_click(move |_event, window, cx| {
                                // 从 RadioGroup 获取选择
                                let format_options = ["ts", "mkv", "flv", "mp4"];
                                let quality_options = [
                                    LiveRecordQuality::Original,
                                    LiveRecordQuality::Blue,
                                    LiveRecordQuality::Ultra,
                                    LiveRecordQuality::High,
                                    LiveRecordQuality::Standard,
                                ];
                                let draft = RecordingSettingsDraft {
                                    format: format_options[*selected_format.read()].into(),
                                    quality: quality_options[*selected_quality.read()].clone(),
                                    auto_transcode: *auto_transcode.read(),
                                    auto_record: *auto_record.read(),
                                    interval: interval_input.read(cx).text().to_string(),
                                    segment: segment_input.read(cx).text().to_string(),
                                    retry: retry_input.read(cx).text().to_string(),
                                    reconnect: reconnect_input.read(cx).text().to_string(),
                                    path: path_input.read(cx).text().to_string(),
                                };
                                let result = this.update(cx, |page, cx| {
                                    let next = draft.validate(page.record_config.clone())?;
                                    page.persist_record_config(&page.monitored_rooms, &next)
                                        .map_err(|error| crate::i18n::format("无法保存配置：{}", &[error.to_string()]))?;
                                    page.record_config = next;
                                    cx.notify();
                                    Ok::<_, String>(())
                                });
                                if let Err(error) = result {
                                    window.push_notification(Notification::error(&error), cx);
                                    return;
                                }
                                window.push_notification(
                                    Notification::success(crate::i18n::tr("设置已保存")),
                                    cx,
                                );
                                window.close_dialog(cx);
                            }),
                        Button::new("close-settings")
                            .label(crate::i18n::tr("取消"))
                            .on_click(|_event, window, cx| {
                                window.close_dialog(cx);
                            }),
                    ])
                })
        });
    }
}
