//! Setting a song's Lyrics Bus template in Playback during the ProPresenter import (BUILD-21C): the product's [`TemplateSetter`].
//!
//! StagePilot never writes Playback. It asks the Library Link on the Playback computer (`POST /lyrics-bus`, signed with the helper's key),
//! which drives Playback's own screen the way a person does (docs/playback-api.md, "Setting the Lyrics Bus template"). Before it asks, it
//! checks what only StagePilot can see: Playback has been stopped for at least 30 seconds (its own connection to Playback), no service timer
//! runs, Auto-Presenter is not following a song and no lights replay is running. After the helper says the template is set, it waits for the
//! cues to show in the Library Link data and reads the song again, so the import builds the copy from them.
//!
//! Every helper answer is logged at info level with the step, the answer and the time it took; the key never is.

use crate::playback_library::{base_url, effective_settings};
use crate::propresenter_add_songs::{library_plan, wanted_with_cues};
use crate::runtime::Runtime;
use async_trait::async_trait;
use serde_json::{json, Value};
use stagepilot_core::state::TimerStatus;
use stagepilot_propresenter::follow::engine::FollowState;
use stagepilot_propresenter::link::add_songs::{TemplateOutcome, TemplateSetter, WantedSong};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Playback must have been stopped this long before its screen is touched.
pub const STOPPED_FOR_S: f64 = 30.0;

pub(crate) struct LyricsBusTemplates {
    rt: Arc<Runtime>,
}

impl LyricsBusTemplates {
    pub(crate) fn new(rt: Arc<Runtime>) -> Self {
        Self { rt }
    }

    /// What only StagePilot can see, in the order it is asked. `Ok(seconds Playback has been stopped)` or why not.
    async fn quiet(&self) -> Result<f64, String> {
        let rt = &self.rt;
        quiet_verdict(&Seen {
            stopped_for: rt.propresenter_add_songs.playback_stopped_for(rt),
            playing: rt
                .playback
                .status()
                .heartbeat
                .is_some_and(|heartbeat| heartbeat.playing),
            timer_running: rt.store.snapshot().timer.status == TimerStatus::Running,
            following: matches!(
                rt.propresenter_follow.current_status().state,
                FollowState::Following | FollowState::Held
            ),
            lights_replaying: rt
                .outputs
                .lights
                .lightkey_status()
                .await
                .replaying_song
                .is_some(),
        })
    }

    async fn run(&self, wanted: &WantedSong, lines: u8) -> TemplateOutcome {
        let rt = &self.rt;
        let Ok(setlist_song_id) = wanted.ref_id.parse::<i64>() else {
            return TemplateOutcome::Refused(
                "Playback did not give this song a number StagePilot can name.".into(),
            );
        };
        let Some(content_id) = wanted.content_id else {
            return TemplateOutcome::Refused(
                "Playback did not give this song's MultiTracks number.".into(),
            );
        };
        let stopped = match self.quiet().await {
            Ok(seconds) => seconds,
            Err(why) => return TemplateOutcome::Refused(why),
        };
        let settings = effective_settings(rt);
        let Some(base) = base_url(&settings.address) else {
            return TemplateOutcome::Refused("The Library Link's address is not set.".into());
        };
        let body = json!({
            "setlist_song_id": setlist_song_id,
            "content_id": content_id,
            "title": wanted.title,
            "position": wanted.position,
            "template_lines": lines,
            "playback_stopped_for_s": (stopped * 10.0).floor() / 10.0,
        });
        let began = Instant::now();
        let asked = rt
            .playback_library
            .set_lyrics_bus(&base, body.to_string().into_bytes())
            .await;
        let (status, answer) = match asked {
            Ok(done) => done,
            Err(failure) => {
                tracing::info!(song = %wanted.ref_id, step = "lyrics_bus", answer = "no_answer", elapsed_ms = elapsed(began), "presenter_link_template_helper");
                return TemplateOutcome::Failed(format!(
                    "The Library Link did not answer ({}). Look at Playback's screen: nothing more was done.",
                    failure.words()
                ));
            }
        };
        let state = answer.get("state").and_then(Value::as_str).unwrap_or("");
        let why = answer.get("why").and_then(Value::as_str).unwrap_or("");
        tracing::info!(
            song = %wanted.ref_id,
            step = "lyrics_bus",
            status,
            answer = state,
            why,
            elapsed_ms = elapsed(began),
            "presenter_link_template_helper"
        );
        let said = |fallback: &str| {
            answer
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| answer.get("error").and_then(Value::as_str))
                .unwrap_or(fallback)
                .to_string()
        };
        match (status, state) {
            (404 | 405, _) => TemplateOutcome::Refused(
                "The Library Link on the Playback computer is older than 0.6.0 and cannot set the Lyrics Bus. StagePilot updates it by itself when nothing is playing, or run the setup command on the Playback computer again.".into(),
            ),
            (401 | 403 | 429, _) => TemplateOutcome::Refused(
                "The Library Link did not accept StagePilot's request (its key or its address).".into(),
            ),
            (200, "set") => self.after_set(wanted, &base, setlist_song_id).await,
            (200, "not_offered") => TemplateOutcome::NotOffered,
            (200, "refused") => TemplateOutcome::Refused(said("The Library Link left Playback alone.")),
            (200, "failed") => TemplateOutcome::Failed(said("It did not finish.")),
            _ => TemplateOutcome::Failed(
                "The Library Link gave an answer StagePilot does not understand.".into(),
            ),
        }
    }

    /// The helper says the template is set and the cue events are in Playback's database: wait for the same cues to show in the Library Link
    /// data (the helper serves a copy it refreshes every few seconds), then read the song again.
    async fn after_set(&self, wanted: &WantedSong, base: &str, id: i64) -> TemplateOutcome {
        let rt = &self.rt;
        let (poll, give_up) = rt.propresenter_add_songs.cue_wait();
        let began = Instant::now();
        let cues = loop {
            if let Some(cues) = rt.playback_library.lyric_cues_of(base, id).await {
                if !cues.is_empty() {
                    break cues;
                }
            }
            if began.elapsed() >= give_up {
                return TemplateOutcome::Failed(
                    "The template was set, but its cues did not show in the Library Link data in time. Look at the song in Playback and import it again.".into(),
                );
            }
            tokio::time::sleep(poll).await;
        };
        let Ok(plan) = library_plan(rt).await else {
            return TemplateOutcome::Failed(
                "The template was set, but Playback's plan could not be read again.".into(),
            );
        };
        let count = u32::try_from(cues.len()).unwrap_or(u32::MAX);
        match wanted_with_cues(&plan, &wanted.ref_id, cues) {
            Some(mut again) => {
                // The song information was resolved for the first look (Planning Center included); the cues are all that changed.
                again.metadata = wanted.metadata.clone();
                TemplateOutcome::Set {
                    cues: count,
                    wanted: Box::new(again),
                }
            }
            None => TemplateOutcome::Failed(
                "The template was set, but the song is not in Playback's plan any more.".into(),
            ),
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
pub(crate) fn quiet_verdict(seen: &Seen) -> Result<f64, String> {
    let Some(stopped) = seen.stopped_for else {
        return Err("Playback is playing, or StagePilot is not connected to Playback and cannot tell that it has stopped.".into());
    };
    if seen.playing {
        return Err("Playback is playing.".into());
    }
    if stopped.as_secs_f64() < STOPPED_FOR_S {
        return Err("Playback stopped less than 30 seconds ago.".into());
    }
    if seen.timer_running {
        return Err("A service timer is running.".into());
    }
    if seen.following {
        return Err("Auto-Presenter is following a song.".into());
    }
    if seen.lights_replaying {
        return Err("The lights are replaying a song.".into());
    }
    Ok(stopped.as_secs_f64())
}

fn elapsed(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[async_trait]
impl TemplateSetter for LyricsBusTemplates {
    async fn set_template(&self, wanted: &WantedSong, lines: u8) -> TemplateOutcome {
        let began = Instant::now();
        let outcome = self.run(wanted, lines).await;
        let (answer, detail) = match &outcome {
            TemplateOutcome::Set { cues, .. } => ("set", format!("{cues} cues")),
            TemplateOutcome::NotOffered => ("not_offered", String::new()),
            TemplateOutcome::Refused(why) => ("refused", why.clone()),
            TemplateOutcome::Failed(why) => ("failed", why.clone()),
        };
        tracing::info!(
            song = %wanted.ref_id,
            step = "template",
            answer,
            detail = %detail,
            elapsed_ms = elapsed(began),
            lines,
            "presenter_link_template"
        );
        outcome
    }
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
