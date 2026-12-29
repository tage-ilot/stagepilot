//! One guarded Lyrics Bus change, shared by the loaded setlist checker and the human import.

use crate::lyric_lines::{choice, Mode, RowState};
use crate::playback_library::{base_url, effective_settings};
use crate::propresenter_add_songs::{library_plan, wanted_with_cues};
use crate::runtime::Runtime;
use async_trait::async_trait;
use serde_json::json;
use stagepilot_core::state::TimerStatus;
use stagepilot_playback::library::LyricCue;
use stagepilot_propresenter::follow::engine::FollowState;
use stagepilot_propresenter::link::add_songs::{
    template_id, TemplateOutcome, TemplateSetter, WantedSong, USER_CUES,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const STOPPED_FOR_S: f64 = 30.0;
/// Before a change nobody asked for. A rehearsal has no planned time StagePilot knows, and its pauses are longer than 30 seconds.
pub const AUTOMATIC_STOPPED_FOR_S: f64 = 600.0;

pub(crate) enum Change {
    Set(Vec<LyricCue>),
    Skip(RowState),
    Stop(RowState),
}

pub(crate) struct LyricsBusTemplates {
    rt: Arc<Runtime>,
    lines: Option<u8>,
}

impl LyricsBusTemplates {
    pub(crate) fn new(rt: Arc<Runtime>, lines: Option<u8>) -> Self {
        Self { rt, lines }
    }
}

pub(crate) async fn quiet(rt: &Runtime) -> Result<f64, &'static str> {
    // The replay check is async. Read Playback and the timer after that await, right before dispatch.
    let lights_replaying = rt
        .outputs
        .lights
        .lightkey_status()
        .await
        .replaying_song
        .is_some();
    if rt.playback.discovery_snapshot().state.as_str() == "running" {
        return Err("Wait for Discover Song Order to finish.");
    }
    quiet_verdict(&Seen {
        stopped_for: rt.propresenter_add_songs.playback_stopped_for(rt),
        playing: rt.playback.status().heartbeat.is_some_and(|h| h.playing)
            || rt.playback.moment().is_some_and(|m| m.playing),
        timer_running: rt
            .store
            .with_state(|s| s.timer.status == TimerStatus::Running),
        following: matches!(
            rt.propresenter_follow.current_status().state,
            FollowState::Following | FollowState::Held
        ),
        lights_replaying,
    })
}

/// [`quiet`], and for a check that starts by itself also the longer time Playback must have been stopped.
pub(crate) async fn quiet_for(rt: &Runtime, mode: Mode) -> Result<f64, &'static str> {
    let stopped = quiet(rt).await?;
    if mode == Mode::Automatic && stopped < AUTOMATIC_STOPPED_FOR_S {
        return Err("Waiting until Playback has been stopped for 10 minutes, in case someone is rehearsing.");
    }
    Ok(stopped)
}

/// Caller holds the shared pass lock. No awaits between the final guards and starting the helper request.
pub(crate) async fn change(
    rt: &Runtime,
    song: &WantedSong,
    lines: u8,
    base: &str,
    mode: Mode,
) -> Change {
    let (Ok(id), Some(content_id)) = (song.ref_id.parse::<i64>(), song.content_id) else {
        return Change::Skip(RowState::UnknownSong);
    };
    let legacy = mode == Mode::LegacyImport;
    let mut replace = false;
    if !legacy {
        if let Err(why) = quiet_for(rt, mode).await {
            return Change::Stop(RowState::Waiting(why));
        }
        let settings = effective_settings(rt);
        let status = rt.playback_library.status(&settings, false).await;
        if status.stale || !status.active || !status.helper.paired {
            return Change::Stop(RowState::Waiting(
                "Connect the Library Link on the Playback computer.",
            ));
        }
        let version = status.version.as_deref().and_then(|v| {
            let mut parts = v.split('.').map(|n| n.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??, parts.next()??))
        });
        if version.is_none_or(|v| v < (0, 6, 0)) {
            return Change::Skip(RowState::OldHelper);
        }
        let Some((kind, own, _)) = rt.playback_library.lyrics_detail(base, id).await else {
            return Change::Stop(RowState::Failed(
                "The Library Link could not read this song’s cues.",
            ));
        };
        match kind {
            Some(USER_CUES) if own => return Change::Skip(RowState::OwnCues),
            Some(USER_CUES) => {}
            kind if kind == template_id(lines) => return Change::Skip(RowState::Set),
            Some(0..=2) if version.is_some_and(|v| v >= (0, 7, 0)) => replace = true,
            Some(0..=2) => return Change::Skip(RowState::UpdateHelper),
            _ => return Change::Skip(RowState::UnknownChoice),
        }
    }
    let stopped = match quiet_for(rt, mode).await {
        Ok(seconds) => seconds,
        Err(why) => return Change::Stop(RowState::Waiting(why)),
    };
    let follow = choice(rt);
    if (legacy && !follow.legacy_template_change())
        || (!legacy && follow.lyric_lines() != Some(lines))
        || base_url(&effective_settings(rt).address).as_deref() != Some(base)
    {
        return Change::Stop(RowState::Waiting(
            "The settings changed. Check again with the saved choice.",
        ));
    }
    if mode != Mode::LegacyImport && rt.lyric_lines.stopping() {
        return Change::Stop(RowState::Waiting("StagePilot is stopping."));
    }
    if matches!(mode, Mode::Automatic | Mode::Manual) && rt.propresenter_add_songs.job_running() {
        return Change::Stop(RowState::Waiting("The ProPresenter import is running."));
    }
    if mode == Mode::Automatic {
        if let Err(why) = crate::lyric_lines::outside_service(rt, chrono::Utc::now()) {
            return Change::Stop(RowState::Waiting(why));
        }
    }
    let mut body = json!({
        "setlist_song_id": id, "content_id": content_id, "title": song.title,
        "position": song.position, "template_lines": lines,
        "playback_stopped_for_s": (stopped * 10.0).floor() / 10.0,
    });
    // 0.6.x accepts only the original six fields. It still handles empty User Cues.
    if replace {
        body["replace_template"] = json!(true);
    }
    let asked = rt
        .playback_library
        .set_lyrics_bus(base, body.to_string().into_bytes())
        .await;
    let (status, answer) =
        match asked {
            Ok(done) => done,
            Err(_) => return Change::Stop(RowState::Failed(
                "The Library Link did not answer. Look at Playback’s screen before checking again.",
            )),
        };
    let state = answer["state"].as_str().unwrap_or_default();
    let why = answer["why"].as_str().unwrap_or_default();
    // These fields and the UI copy below never relay the helper's untrusted text/errors.
    tracing::info!(song_id = id, lines, status, "lyrics_bus_answer");
    match (status, state, why) {
        (404 | 405, _, _) => Change::Skip(RowState::OldHelper),
        (401 | 403 | 429, _, _) => {
            let why = "The Library Link did not accept StagePilot’s request (its key or its address).";
            Change::Stop(if legacy { RowState::Waiting(why) } else { RowState::Failed(why) })
        }
        (200, "set", _) => {
            let result = after_set(rt, base, id, lines, legacy, replace).await;
            rt.playback_library.lyrics_changed().await;
            rt.propresenter_follow.work_out_again();
            result
        }
        (200, "not_offered", _) => Change::Skip(RowState::NotOffered),
        (200, "refused", "own_cues") => Change::Skip(RowState::OwnCues),
        (200, "refused", "not_user_cues") if !replace => Change::Stop(RowState::Failed("Playback changed its Lyrics Bus choice or now has its own cues. Nothing was changed.")),
        (200, "refused", "already_set") => Change::Stop(RowState::Waiting("The choice just changed in Playback. Wait for the Library Link to read it again.")),
        (200, "refused", "user_busy") => Change::Stop(RowState::Waiting("Someone is using this Mac. Playback needs a full minute without keyboard or mouse activity.")),
        (200, "refused", "busy") => Change::Stop(RowState::Waiting("The Library Link is busy.")),
        // Only about this song, and the screen was not touched: the other songs go on.
        (200, "refused", "recent") => Change::Skip(RowState::Waiting("The Library Link tried this song in the last 10 minutes. It can try again after that.")),
        (200, "refused", "edit_mode") => Change::Stop(RowState::Waiting("Turn off Edit mode in Playback.")),
        (200, "refused", "popover_open" | "dialog_open") => Change::Stop(RowState::Waiting("Close the open window or dialog in Playback.")),
        (200, "refused", "no_card") => Change::Stop(RowState::Failed("This song’s card isn’t visible. Choose its template by hand in Playback.")),
        (200, "refused", "wrong_song" | "same_title" | "song_not_found" | "not_user_cues_on_screen") => Change::Stop(RowState::Failed("The Library Link could not confirm the right song and Lyrics Bus choice on Playback’s screen.")),
        (200, "refused", "needs_permission") => Change::Stop(RowState::Waiting("Allow Playback Library in macOS System Settings → Privacy & Security → Accessibility.")),
        (200, "failed", "timeout") => Change::Stop(RowState::Failed("Playback’s window answered too slowly. Check its screen before trying again.")),
        (200, "failed", "cues_not_created") => Change::Stop(RowState::Failed("Playback did not make the new lyric cues in time.")),
        (200, "refused", _) => Change::Stop(RowState::Failed("The Library Link left Playback alone. Check its screen and the Library Link settings.")),
        _ => Change::Stop(RowState::Failed("The Library Link could not finish. Check Playback’s screen before trying again.")),
    }
}

async fn after_set(
    rt: &Runtime,
    base: &str,
    id: i64,
    lines: u8,
    legacy: bool,
    replace: bool,
) -> Change {
    let (poll, give_up) = rt.propresenter_add_songs.cue_wait();
    let began = Instant::now();
    loop {
        if let Some((kind, _, cues)) = rt.playback_library.lyrics_detail(base, id).await {
            // When replacing a template, the old cues are non-empty too. Require the new choice in the same answer.
            if !cues.is_empty()
                && (legacy || kind == template_id(lines) || (!replace && kind.is_none()))
            {
                return Change::Set(cues);
            }
        }
        if began.elapsed() >= give_up {
            return Change::Stop(RowState::Failed(
                "The template was set, but its cues did not show in the Library Link data in time.",
            ));
        }
        tokio::time::sleep(poll).await;
    }
}

#[async_trait]
impl TemplateSetter for LyricsBusTemplates {
    async fn set_template(&self, song: &WantedSong, lines: u8) -> TemplateOutcome {
        let rt = &self.rt;
        let Ok(_flight) = rt.lyric_lines.flight.try_lock() else {
            return TemplateOutcome::Refused("Another Lyrics Bus check is running.".into());
        };
        let Some(base) = base_url(&effective_settings(rt).address) else {
            return TemplateOutcome::Refused("The Library Link’s address is not set.".into());
        };
        let mode = if let Some(expected) = self.lines {
            if expected != lines {
                return TemplateOutcome::Refused(
                    "The lyric line choice changed. Preview the import again.".into(),
                );
            }
            Mode::Import
        } else {
            Mode::LegacyImport
        };
        if rt
            .lyric_lines
            .was_not_offered(&base, song.content_id, lines)
        {
            return TemplateOutcome::NotOffered;
        }
        match change(rt, song, lines, &base, mode).await {
            Change::Set(cues) => {
                let count = u32::try_from(cues.len()).unwrap_or(u32::MAX);
                if let Ok(plan) = library_plan(rt).await {
                    if let Some(mut again) = wanted_with_cues(&plan, &song.ref_id, cues) {
                        again.metadata = song.metadata.clone();
                        again.lyric_cue_type_id = template_id(lines);
                        again.lines_per_slide = Some(lines);
                        return TemplateOutcome::Set {
                            cues: count,
                            wanted: Box::new(again),
                        };
                    }
                }
                TemplateOutcome::Failed(
                    "The template was set, but the song could not be read again.".into(),
                )
            }
            Change::Skip(RowState::NotOffered) => {
                rt.lyric_lines
                    .remember_not_offered(&base, song.content_id, lines);
                TemplateOutcome::NotOffered
            }
            Change::Stop(RowState::Failed(why)) => TemplateOutcome::Failed(why.into()),
            Change::Skip(state) | Change::Stop(state) => {
                TemplateOutcome::Refused(state.words(lines).into())
            }
        }
    }
}

/// Everything StagePilot looks at before it asks the Library Link to touch Playback's screen.
pub(crate) struct Seen {
    /// How long Playback's heartbeats have said it is stopped; `None`: no connection, or it plays.
    pub stopped_for: Option<Duration>,
    pub playing: bool,
    pub timer_running: bool,
    /// Auto-Presenter is following a song (or a click of a person holds it).
    pub following: bool,
    pub lights_replaying: bool,
}

/// `Ok(seconds)` when Playback is quiet enough, else the plain sentence of the first thing in the way.
pub(crate) fn quiet_verdict(seen: &Seen) -> Result<f64, &'static str> {
    let Some(stopped) = seen.stopped_for else {
        return Err("Playback is playing, or StagePilot is not connected to Playback and cannot tell that it has stopped.");
    };
    if seen.playing {
        return Err("Playback is playing.");
    }
    if stopped.as_secs_f64() < STOPPED_FOR_S {
        return Err("Playback stopped less than 30 seconds ago.");
    }
    if seen.timer_running {
        return Err("A service timer is running.");
    }
    if seen.following {
        return Err("Auto-Presenter is following a song.");
    }
    if seen.lights_replaying {
        return Err("The lights are replaying a song.");
    }
    Ok(stopped.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet() -> Seen {
        Seen {
            stopped_for: Some(Duration::from_secs(45)),
            playing: false,
            timer_running: false,
            following: false,
            lights_replaying: false,
        }
    }

    #[test]
    fn quiet_playback_is_enough() {
        assert_eq!(quiet_verdict(&quiet()), Ok(45.0));
        let exactly = Seen {
            stopped_for: Some(Duration::from_secs(30)),
            ..quiet()
        };
        assert_eq!(quiet_verdict(&exactly), Ok(30.0));
    }

    #[test]
    fn each_thing_in_the_way_is_named_and_refuses() {
        let cases = [
            (
                Seen {
                    stopped_for: None,
                    ..quiet()
                },
                "cannot tell",
            ),
            (
                Seen {
                    stopped_for: Some(Duration::from_millis(29_900)),
                    ..quiet()
                },
                "less than 30 seconds",
            ),
            (
                Seen {
                    playing: true,
                    ..quiet()
                },
                "is playing",
            ),
            (
                Seen {
                    timer_running: true,
                    ..quiet()
                },
                "service timer",
            ),
            (
                Seen {
                    following: true,
                    ..quiet()
                },
                "Auto-Presenter is following",
            ),
            (
                Seen {
                    lights_replaying: true,
                    ..quiet()
                },
                "lights are replaying",
            ),
        ];
        for (seen, words) in cases {
            let why = quiet_verdict(&seen).unwrap_err();
            assert!(why.contains(words), "{why}");
        }
    }
}
