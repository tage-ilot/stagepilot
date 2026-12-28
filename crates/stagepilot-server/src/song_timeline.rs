//! The dashboard's view-only timeline, also available as a projection of the existing Lighting read tool.
//! Only one song of the loaded plan, no raw lyrics, library payloads, fixture names or cue rows. Never runs a cue or saves anything.

use crate::playback_library::{effective_settings, plan_song_key};
use crate::validation::{http_error, ok};
use crate::Runtime;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::{routing::get, Router};
use serde::{Deserialize, Serialize};
use stagepilot_core::state::{ServicePlan, Song};
use stagepilot_lights::activity::{light_activity, LightActivity};
use stagepilot_playback::library::{LibrarySong, LibraryState, PlanMatch};
use std::sync::Arc;

const NO_LIGHTS: &str = "No light recording or cues for this song.";

#[derive(Serialize)]
pub(crate) struct SongTimeline {
    title: String,
    length_seconds: f64,
    waveform_song_id: Option<i64>,
    sections: Vec<Section>,
    slides: Vec<Slide>,
    slides_reason: Option<String>,
    lights: Option<Lights>,
    lights_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Section {
    name: String,
    start: f64,
    end: f64,
}

#[derive(Serialize)]
struct Slide {
    at_seconds: f64,
    number: usize,
}

#[derive(Serialize)]
struct Lights {
    bin_seconds: f64,
    heat: Vec<u8>,
}

/// Publish an invalidation, not any of the data. The store wakes the existing state stream and its normal coalescing applies.
pub(crate) fn invalidate(rt: &Runtime) {
    rt.store.mutate(|state| {
        state.song_timeline_revision = Some(state.song_timeline_revision.unwrap_or(0) + 1)
    });
}

/// Copy the small service plan under its own lock; only the requested song's lighting Arc is taken later, under the settings
/// lock. Library and follower reads happen with neither lock held. Layout and cursor choices are never saved on the server.
pub(crate) fn loaded_song(rt: &Runtime, id: &str, by_key: bool) -> Option<(ServicePlan, Song)> {
    rt.store.with_state(|s| {
        let plan = s.plan.as_ref()?;
        let song = plan.songs.iter().find(|s| s.id == id).or_else(|| {
            by_key
                .then(|| {
                    plan.songs
                        .iter()
                        .find(|s| s.source_song_id.as_deref() == Some(id))
                })
                .flatten()
        })?;
        Some((plan.clone(), song.clone()))
    })
}

pub(crate) async fn summary(rt: &Runtime, plan: &ServicePlan, song: &Song) -> SongTimeline {
    let key = plan_song_key(song);
    let (method, map) = rt
        .settings_service
        .with_persistent(|saved| (saved.lights.method, saved.lights.cue_maps.shared(&key)));
    let library = match rt.propresenter_add_songs.plan_stand_in() {
        Some(plan) => plan,
        None => {
            rt.playback_library
                .plan(&effective_settings(rt), Some(plan), false)
                .await
        }
    };
    let paired = (library.state == LibraryState::Ready)
        .then(|| {
            library
                .songs
                .iter()
                .find(|row| row.key == key && row.status == PlanMatch::Matched)
                .and_then(|row| row.library.as_ref())
        })
        .flatten();
    let seconds = length_of(song, paired);
    let waveform_song_id = paired.and_then(|l| l.setlist_song_id).filter(|&id| id > 0);
    let sections = paired
        .into_iter()
        .flat_map(|s| &s.sections)
        .take(stagepilot_playback::library::MAX_SECTIONS)
        .map(|s| Section {
            name: crate::agent_tools::shown_text(&s.name),
            start: s.start,
            end: s.end,
        })
        .collect();
    let (slides, slides_reason) =
        match rt
            .propresenter_follow
            .timeline_steps(rt, &plan.id, &key, waveform_song_id)
        {
            Ok((prepared, offset)) => {
                // The engine looks ahead by offset_ms (a positive offset fires earlier). Keep the first slide on this
                // timeline when it would fire before zero. The actual start, pause and hold decisions still belong to Auto-Presenter.
                let mut slides: Vec<_> = prepared
                    .schedule
                    .steps
                    .iter()
                    .filter(|step| step.time_s < seconds)
                    .filter_map(|step| {
                        let at = (step.time_s - f64::from(offset) / 1_000.0).max(0.0);
                        (at < seconds).then_some(Slide {
                            at_seconds: at,
                            number: step.flat_index + 1,
                        })
                    })
                    .take(stagepilot_playback::library::MAX_LYRIC_CUES)
                    .collect();
                // Two scheduled steps can fall at the same instant (also after clamping to the start). The last one is visible.
                slides.reverse();
                slides.dedup_by(|a, b| a.at_seconds == b.at_seconds);
                slides.reverse();
                let reason = slides
                    .is_empty()
                    .then(|| "No slide changes within this song.".into());
                (slides, reason)
            }
            Err(reason) => (Vec::new(), Some(crate::agent_tools::shown_text(&reason))),
        };
    let lights = map
        .as_deref()
        .and_then(|map| light_activity(map, method, seconds))
        .map(|LightActivity { bin_seconds, heat }| Lights { bin_seconds, heat });
    SongTimeline {
        title: crate::agent_tools::shown_text(&song.title),
        length_seconds: seconds,
        waveform_song_id,
        sections,
        slides,
        slides_reason,
        lights_reason: lights.is_none().then_some(NO_LIGHTS),
        lights,
    }
}

fn length_of(song: &Song, paired: Option<&LibrarySong>) -> f64 {
    // The played arrangement ends where its last section ends, not where the countdown reaches 0 (often its last measure).
    // A MIDI song, with no Library Link matchup, already has the plan's length.
    let length = paired
        .into_iter()
        .flat_map(|p| &p.sections)
        .map(|s| s.end)
        .fold(0.0, f64::max);
    if length > 0.0 {
        length
    } else {
        paired
            .and_then(|p| p.countdown_length_s)
            .or_else(|| song.duration_seconds.map(f64::from))
            .unwrap_or(0.0)
    }
}

#[derive(Deserialize)]
struct Ask {
    song_id: String,
}

async fn read(State(rt): State<Arc<Runtime>>, Query(ask): Query<Ask>) -> Response {
    if ask.song_id.len() > 1_024 {
        return http_error(400, "Song ID is too long.").into_response();
    }
    let Some((plan, song)) = loaded_song(&rt, &ask.song_id, false) else {
        return http_error(404, "This song is not in the loaded service plan.").into_response();
    };
    let result =
        serde_json::to_value(summary(&rt, &plan, &song).await).unwrap_or(serde_json::Value::Null);
    ok(stagepilot_agent::registry::sanitize(&result)).into_response()
}

pub(crate) fn routes() -> Router<Arc<Runtime>> {
    Router::new().route("/api/v1/song-timeline", get(read))
}
