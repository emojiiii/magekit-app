//! 房态查询共用同一套缓存与自动录制决策。

use super::{
    CheckCycleGuard, RecordingPage, RuntimeRoomState, cover_image_source,
    is_placeholder_anchor_name,
};
use chrono::Utc;
use futures_util::{StreamExt, stream};
use gpui::*;
use live_recorder::{
    LiveRecorder,
    types::{LiveRoomInfo, LiveStatus},
};
use magekit_shared::types::LiveRoomStatus;
use std::sync::{Arc, atomic::Ordering};
use uuid::Uuid;

impl RuntimeRoomState {
    fn begin_check(&mut self) -> bool {
        if self.checking {
            return false;
        }
        self.checking = true;
        true
    }

    fn observe_status(&mut self, status: LiveRoomStatus) {
        self.checking = false;
        self.last_error = None;
        if matches!(status, LiveRoomStatus::Offline | LiveRoomStatus::Playback) {
            self.auto_suppressed = false;
        }
        self.status = status;
    }
}

async fn probe(
    app: Arc<crate::app::AppState>,
    recorder: Arc<LiveRecorder>,
    url: String,
    fetch_cover: bool,
) -> Result<LiveRoomInfo, String> {
    let runtime = app.runtime.clone();
    runtime
        .spawn(async move {
            let cookies = app.config.read().await.advanced.cookies.clone();
            recorder
                .check_room_status_with_cookies_and_cover(&url, &cookies, fetch_cover)
                .await
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| RecordingPage::format_error(&error))
}

impl RecordingPage {
    pub(super) fn check_all_rooms(&mut self, cx: &mut Context<Self>) {
        if self.check_cycle_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let cycle = CheckCycleGuard(self.check_cycle_running.clone());
        let pending: Vec<_> = self
            .monitored_rooms
            .iter()
            .filter(|room| room.monitoring_enabled)
            .filter_map(|room| {
                let state = self.room_states.get_mut(&room.id)?;
                state
                    .begin_check()
                    .then(|| (room.id, room.url.clone(), !state.cover_lookup_attempted))
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        let recorder = self.current_live_recorder();
        let app = self.app_state.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let _cycle = cycle;
            let results = stream::iter(pending)
                .map(|(id, url, fetch_cover)| {
                    let recorder = recorder.clone();
                    let app = app.clone();
                    async move {
                        (
                            id,
                            fetch_cover,
                            probe(app, recorder, url, fetch_cover).await,
                        )
                    }
                })
                .buffer_unordered(4);
            futures_util::pin_mut!(results);
            while let Some((id, fetch_cover, result)) = results.next().await {
                let _ = this.update(cx, |page, cx| {
                    if !page.apply_room_probe(id, result, fetch_cover, cx) {
                        return;
                    }
                    let state = &page.room_states[&id];
                    let room = page
                        .monitored_rooms
                        .iter()
                        .find(|room| room.id == id)
                        .expect("已经应用房间状态");
                    if !state.is_recording
                        && !state.auto_suppressed
                        && room.monitoring_enabled
                        && room.auto_record
                        && page.record_config.auto_record
                        && room
                            .recording_rule
                            .allows_automatic_at(chrono::Local::now().time())
                    {
                        page.start_recording(id, None, cx);
                    } else if !state.is_recording
                        && let Some(hint) = state.soop_hint.clone()
                    {
                        page.prefetch_soop_stream_background(id, hint, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn refresh_room(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(room) = self.monitored_rooms.iter().find(|room| room.id == id) else {
            return;
        };
        let state = self
            .room_states
            .get_mut(&id)
            .expect("直播间有对应的运行状态");
        if !state.begin_check() {
            return;
        }
        let url = room.url.clone();
        let app = self.app_state.clone();
        let recorder = self.current_live_recorder();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = probe(app, recorder, url, true).await;
            let _ = this.update(cx, |this, cx| {
                this.apply_room_probe(id, result, true, cx);
            });
        })
        .detach();
    }

    fn apply_room_probe(
        &mut self,
        id: Uuid,
        result: Result<LiveRoomInfo, String>,
        fetched_cover: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.room_states.get_mut(&id) else {
            return false;
        };
        let room = self
            .monitored_rooms
            .iter_mut()
            .find(|room| room.id == id)
            .expect("运行状态有对应的直播间");
        let info = match result {
            Ok(info) => info,
            Err(error) => {
                state.checking = false;
                state.last_error = Some(error.clone());
                if matches!(
                    state.status,
                    LiveRoomStatus::Unknown | LiveRoomStatus::Error(_)
                ) {
                    state.status = LiveRoomStatus::Error(error);
                    if is_placeholder_anchor_name(&room.anchor_name) {
                        room.anchor_name = "获取失败".to_owned();
                    }
                }
                cx.notify();
                return false;
            }
        };
        let status = match info.status {
            LiveStatus::Live => LiveRoomStatus::Live,
            LiveStatus::Offline => LiveRoomStatus::Offline,
            LiveStatus::Playback => LiveRoomStatus::Playback,
            LiveStatus::Unknown => LiveRoomStatus::Unknown,
        };
        let live = status == LiveRoomStatus::Live;
        let was_live = state.status == LiveRoomStatus::Live || state.is_recording;
        state.observe_status(status);
        state.cover_lookup_attempted |= fetched_cover;
        if live {
            if let Some(hint) = info.extra.get("soop_hint") {
                state.soop_hint = Some(hint.clone());
            }
        } else {
            state.soop_hint = None;
        }
        let mut changed = false;
        room.last_checked = Some(Utc::now());
        if !info.room_id.is_empty() && room.room_id.is_empty() {
            room.room_id = info.room_id;
            changed = true;
        }
        if !info.anchor_name.trim().is_empty() && is_placeholder_anchor_name(&room.anchor_name) {
            room.anchor_name = info.anchor_name;
            changed = true;
        }
        if !info.title.is_empty() {
            let title = Some(info.title);
            if room.cached_title != title {
                room.cached_title = title.clone();
                changed = true;
            }
            state.title = title;
        }
        if fetched_cover && let Some(cover) = info.cover_url {
            cover_image_source(cover.clone()).remove_asset(cx);
            let cover = Some(cover);
            if room.cached_cover_url != cover {
                room.cached_cover_url = cover.clone();
                changed = true;
            }
            state.cover_url = cover;
        }
        if live && (!was_live || room.last_live_at.is_none()) {
            room.last_live_at = room.last_checked;
            changed = true;
        }
        if changed {
            self.save_config_background(cx);
        }
        cx.notify();
        live
    }
}

#[cfg(test)]
mod tests {
    use super::{LiveRoomStatus, RuntimeRoomState};

    #[test]
    fn a_probe_keeps_the_last_status_and_stop_holds_until_offline() {
        let mut state = RuntimeRoomState {
            status: LiveRoomStatus::Live,
            auto_suppressed: true,
            ..Default::default()
        };
        assert!(state.begin_check());
        assert!(!state.begin_check());
        assert_eq!(state.status, LiveRoomStatus::Live);
        state.observe_status(LiveRoomStatus::Live);
        assert!(state.auto_suppressed);
        state.observe_status(LiveRoomStatus::Unknown);
        assert!(state.auto_suppressed);
        state.observe_status(LiveRoomStatus::Offline);
        assert!(!state.auto_suppressed);
    }
}
