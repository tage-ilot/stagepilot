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
    let (mut replace, mut again) = (false, false);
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
        again = mode == Mode::Manual && version.is_some_and(|v| v >= (0, 7, 1));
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
    if matches!(mode, Mode::Automatic | Mode::Manual | Mode::Live)
        && rt.propresenter_add_songs.job_running()
    {
        return Change::Stop(RowState::Waiting("The ProPresenter import is running."));
    }
    if matches!(mode, Mode::Automatic | Mode::Live) {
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
    // A person asks again, so a try of a few minutes ago is no reason to wait. Older helpers don't know the field.
    if again {
        body["check_now"] = json!(true);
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
        (200, "refused", "recent") => {
            let wait = RowState::Recent(recent_words(answer["retry_after_s"].as_u64()));
            // A song that got its template, or that has none, is no reason to leave the others. After a try that was stopped (or when the
            // helper doesn't say how it ended) the reason is still there: the next song would only run into it too.
            match answer["last"].as_str() {
                Some("set" | "not_offered") => Change::Skip(wait),
                _ => Change::Stop(wait),
            }
        }
        (200, "refused", _) => Change::Stop(stop_reason(why).unwrap_or(RowState::Failed(
            "The Library Link stopped and changed nothing, for a reason this StagePilot doesn’t know. Look at Playback’s screen, then press Check now.",
        ))),
        (200, "failed", _) => Change::Stop(stop_reason(why).unwrap_or(COULD_NOT_FINISH)),
        _ => Change::Stop(COULD_NOT_FINISH),
    }
}

const COULD_NOT_FINISH: RowState = RowState::Failed(
    "The Library Link could not finish. Check Playback’s screen, then press Check now.",
);

/// The helper touches the screen for a song at most once in 10 minutes. Says how long is left.
fn recent_words(seconds: Option<u64>) -> &'static str {
    macro_rules! minutes {
        ($($n:literal),*) => {
            [$(concat!("The Library Link tried this song a moment ago. It can try again in ", $n, " minutes, or press Check now.")),*]
        };
    }
    const LEFT: [&str; 9] = minutes!(2, 3, 4, 5, 6, 7, 8, 9, 10);
    match seconds {
        Some(0..=60) => {
            "The Library Link tried this song a moment ago. It can try again in a minute, or press Check now."
        }
        Some(s) if s <= 600 => LEFT[s.div_ceil(60) as usize - 2],
        _ => "The Library Link tried this song in the last 10 minutes. It can try again after that.",
    }
}

/// Why the helper stopped, in words that say what to do. `None`: a code this version doesn't know. `Waiting` goes on by itself when the
/// cause is gone; `Failed` stays until a person presses Check now.
fn stop_reason(why: &str) -> Option<RowState> {
    use RowState::{Failed, Waiting};
    Some(match why {
        // Something about the computer or the moment.
        "user_busy" => Waiting("Someone is using this Mac. Leave the Playback computer’s keyboard and mouse alone for a full minute, then press Check now."),
        "busy" => Waiting("The Library Link is busy. Try again in a minute."),
        "needs_permission" => Waiting("Allow Playback Library in macOS System Settings → Privacy & Security → Accessibility."),
        "off" => Waiting("The Library Link is set to leave the Lyrics Bus alone. On the Playback computer, set lyrics_bus to true in its config.json and restart it."),
        "playback_not_stopped" => Waiting("Playback has to be stopped for 30 seconds first. Leave it stopped, then press Check now."),
        "playback_not_running" => Waiting("Playback isn’t open on its computer. Open it with your setlist, then press Check now."),
        "edit_mode" => Waiting("Turn off Edit mode in Playback."),
        "popover_open" | "dialog_open" => Waiting("Close the open window or dialog in Playback."),
        "already_set" => Waiting("The choice just changed in Playback. Wait for the Library Link to read it again."),
        "no_window" | "not_setlist" => Failed("Playback isn’t showing its setlist. Open the setlist in Playback, then press Check now."),
        "not_frontmost" => Failed("Playback didn’t come to the front of its computer’s screen. Click its window once, wait a minute, then press Check now."),
        "covered" => Failed("Something covers the song’s card on the Playback computer, such as a notification. Close it, then press Check now."),
        "ax_unavailable" => Failed("The Library Link can’t use Playback’s screen on this Mac. Choose the template by hand in Playback."),
        // The right song.
        "wrong_song" => Failed("The title in Playback’s settings window doesn’t match this song. Nothing was changed. Check that Playback shows this setlist, then press Check now."),
        "song_not_found" => Failed("This song isn’t at this place in Playback’s open setlist. Nothing was changed. Wait a minute, then press Check now."),
        "same_title" => Failed("Two songs in this setlist have the same title, so StagePilot can’t tell them apart. Choose the template by hand in Playback."),
        "not_user_cues" => Failed("Playback changed its Lyrics Bus choice or now has its own cues. Nothing was changed."),
        "not_user_cues_on_screen" => Failed("Playback shows a different Lyrics Bus choice than the Library Link read. Nothing was changed. Wait a minute, then press Check now."),
        // Finding the way on the screen.
        "no_card" => Failed("This song’s card isn’t visible. Choose its template by hand in Playback."),
        "no_edit_button" | "no_edit_on" => Failed("Edit mode didn’t turn on in Playback. Check that its Edit button works, then press Check now."),
        "no_popover" => Failed("The song’s settings didn’t open in Playback. Press Check now to try again."),
        "no_lyrics_bus_row" => Failed("The Library Link didn’t find Lyrics Bus in this song’s settings. Nothing was changed. Press Check now to try again, or choose the template by hand in Playback."),
        "no_picker" | "no_template_row" => Failed("The list of templates didn’t open in Playback. Nothing was changed. Press Check now to try again, or choose the template by hand in Playback."),
        "template_not_chosen" => Failed("Playback didn’t take the template. Nothing was saved. Press Check now to try again, or choose it by hand in Playback."),
        "no_update" => Failed("The Update button in Playback didn’t work. Nothing was saved. Press Check now to try again, or choose the template by hand in Playback."),
        "timeout" => Failed("Playback’s window answered too slowly. Check its screen, then press Check now."),
        "cues_not_created" => Failed("Playback did not make the new lyric cues in time. Check that its computer is online, then press Check now."),
        "error" => COULD_NOT_FINISH,
        _ => return None,
    })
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

    /// Every reason in the helper StagePilot carries has its own words here. `lines()` also takes Windows line endings.
    #[test]
    fn every_reason_the_helper_can_give_has_a_sentence() {
        let source = String::from_utf8_lossy(
            stagepilot_playback::helper_assets::file("playback_library.py").unwrap(),
        )
        .to_string();
        let codes = |source: &str| -> Vec<String> {
            source
                .lines()
                .skip_while(|line| *line != "LB_MESSAGES = {")
                .skip(1)
                .take_while(|line| *line != "}")
                .filter_map(|line| {
                    Some(
                        line.trim()
                            .strip_prefix('"')?
                            .split_once('"')?
                            .0
                            .to_string(),
                    )
                })
                .collect()
        };
        let found = codes(&source);
        assert!(found.len() > 30, "{found:?}");
        assert_eq!(codes(&source.replace('\n', "\r\n")), found);
        for code in &found {
            // Three have an answer of their own in `change`.
            let own = ["recent", "own_cues", "no_templates_offered"].contains(&code.as_str());
            assert!(own || stop_reason(code).is_some(), "{code}");
        }
        assert!(stop_reason("something new").is_none());
    }

    #[test]
    fn the_wait_is_said_in_whole_minutes() {
        for (seconds, words) in [
            (Some(1), "in a minute"),
            (Some(60), "in a minute"),
            (Some(61), "in 2 minutes"),
            (Some(415), "in 7 minutes"),
            (Some(600), "in 10 minutes"),
            (Some(601), "last 10 minutes"),
            (None, "last 10 minutes"),
        ] {
            let said = recent_words(seconds);
            assert!(said.contains(words), "{seconds:?}: {said}");
        }
    }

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
