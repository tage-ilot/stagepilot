//! AG-17: the small things a person can look at that an AI could not yet.
//!
//! Three read tools, all over data StagePilot already holds or already reads for its own screens, all allow-listed and capped
//! (a list that is cut says how many more are not shown), none of them writing or sending anything:
//!
//! * `list_propresenter_library_songs {contains?, offset?}`: the file names of ProPresenter's Songs library (names only), so
//!   the AI can pick the right file. The same list a person's "Pick another ProPresenter song" chooser reads.
//! * `get_propresenter_playlist_items {playlist_id}`: the names and arrangements of the items now in one ProPresenter playlist.
//! * `preview_add_songs_to_propresenter {...the add step's arguments}`: what `add_songs_to_propresenter_playlist` would do, song
//!   by song, with the file's group names, and what needs a person. Writes nothing.
//! * `get_playback_gap_report {plan_id?, expected_date}`: for one plan, what Playback has that Planning Center or
//!   ProPresenter lacks or has differently, song by song. It reads what the Song order section and the Auto-Presenter page
//!   already read; it never reads a lyrics body, a credential or a file's contents.
//!
//! The Auto-Presenter's per-song state is part of `get_auto_presenter_status` (`auto_presenter_songs` below), not a second tool.

use crate::{
    agent_order::{longest_rising, partner, same_key, status_word},
    agent_tools::{library_configured, Bounds, NO_FOLLOW, NO_LIBRARY, NO_PP},
    pco_order::{plan_for, resolve_named, Named},
    playback_library::{effective_settings, plan_song_key},
    propresenter_add_songs::{find_titles, library_song_files, playlist_value, read_playlists},
    Runtime,
};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::registry::{Caller, ToolError, ToolSpec};
use stagepilot_core::state::ServicePlan;
use stagepilot_playback::library::{
    LibraryPlan, LibrarySong, LibraryState, MatchConfidence, PlanMatch,
};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const LIBRARY_SONGS: &str = "list_propresenter_library_songs";
pub(crate) const PLAYLIST_ITEMS: &str = "get_propresenter_playlist_items";
pub(crate) const GAP_REPORT: &str = "get_playback_gap_report";
pub(crate) const PREVIEW_ADD: &str = "preview_add_songs_to_propresenter";
pub(crate) const NAMES: [&str; 4] = [LIBRARY_SONGS, PLAYLIST_ITEMS, GAP_REPORT, PREVIEW_ADD];

/// Names per answer of the library list, items per playlist answer, songs per gap report.
const SONGS_SHOWN: usize = 100;
const ITEMS_SHOWN: usize = 150;
const ROWS_SHOWN: usize = 60;
const OTHERS_SHOWN: usize = 30;
const AUTO_SHOWN: usize = 60;
const TITLES_CHECKED: usize = 25;

pub(crate) fn specs() -> Vec<ToolSpec> {
    let schema = |properties: Value, required: Value| json!({"type": "object", "additionalProperties": false, "required": required, "properties": properties});
    let mut songs = ToolSpec::read(
        LIBRARY_SONGS,
        "ProPresenter Songs library",
        "Read the file names in ProPresenter's Songs library (names only, such as \"Songs / Firm Foundation.pro\"), sorted, 100 per answer: send contains to narrow the list and offset to see the next 100. Says how many more are not shown. Never reads a file's contents and changes nothing.",
        |ctx, caller, args| ctx.act(caller, LIBRARY_SONGS, args),
    );
    songs.input_schema = schema(
        json!({"contains": {"type": "string", "maxLength": 80}, "offset": {"type": "integer", "minimum": 0, "maximum": 100000}}),
        json!([]),
    );
    let mut items = ToolSpec::read(
        PLAYLIST_ITEMS,
        "ProPresenter playlist items",
        "Read the names and kinds (header, song or other) of the items now in one ProPresenter playlist, in order, up to 150. Send a playlist_id from list_propresenter_playlists. Changes nothing.",
        |ctx, caller, args| ctx.act(caller, PLAYLIST_ITEMS, args),
    );
    items.input_schema = schema(
        json!({"playlist_id": {"type": "string", "minLength": 1, "maxLength": 80}}),
        json!(["playlist_id"]),
    );
    let mut gap = ToolSpec::read(
        GAP_REPORT,
        "Playback gap report",
        "Start here before you propose a setup. For one plan, song by song: what Playback has that Planning Center or ProPresenter lacks or has differently (length, key, tempo, arrangement and sections, the place in the plan, whether the song is in the plan, in ProPresenter's Songs library, paired or skipped by a person, its Auto-Presenter state and the Lyrics Bus template that fits it), plus the Playback songs the plan lacks and a count of each kind of difference. Send expected_date (the plan's date, YYYY-MM-DD) and, for a plan other than the loaded one, its plan_id. Reads only; no lyrics, no credentials; at most 60 songs, and it says how many more are not shown.",
        |ctx, caller, args| ctx.act(caller, GAP_REPORT, args),
    );
    gap.input_schema = schema(
        json!({"plan_id": {"type": "string", "minLength": 1, "maxLength": 128}, "expected_date": {"type": "string", "minLength": 10, "maxLength": 10}}),
        json!(["expected_date"]),
    );
    let mut preview = ToolSpec::read(
        PREVIEW_ADD,
        "Preview adding songs to a ProPresenter playlist",
        "Look before you load a service. Takes the SAME arguments as the step that adds songs to a playlist (playlist_id; one of titles, setlist_song_ids, content_ids or use_song_order; after_header or place: end; sources?; fallbacks?; arrangements?) and says, song by song, what would happen (reuse a copy, make a copy, import then copy, add as it is, or why not), the ProPresenter file choices, the order the song's arrangement plays, the group names of the song's file (use them for arrangements: {\"<song number or title>\": {name?, groups: [\"Verse 1\", \"Chorus\", ...]}} to play a different order, for example a plan note \"2 verses\"), and what needs a person (a file to pick, a blocked song, a screen that is not ready). Also says whether the add step would be refused right now (step_would_be_refused). Order of work to load a service: 1 this preview, 2 the step that adds the songs, in plan order (the instructions name the steps), 3 the step that arranges the playlist if its order needs fixing, 4 get_propresenter_playlist_items to check. Reads ProPresenter's files and playlist only; writes nothing and shows nothing.",
        |ctx, caller, args| ctx.act(caller, PREVIEW_ADD, args),
    );
    preview.input_schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["playlist_id"],
        "properties": {
            "playlist_id": {"type": "string", "minLength": 1, "maxLength": 80},
            "titles": {"type": "array", "minItems": 1, "maxItems": 60, "items": {"type": "string", "maxLength": 120}},
            "setlist_song_ids": {"type": "array", "minItems": 1, "maxItems": 60, "items": {"type": "integer", "minimum": 1}},
            "content_ids": {"type": "array", "minItems": 1, "maxItems": 60, "items": {"type": "integer", "minimum": 1}},
            "use_song_order": {"type": "boolean"},
            "after_header": {"type": "string", "maxLength": 120},
            "place": {"type": "string", "enum": ["end"]},
            "sources": {"type": "object", "additionalProperties": {"type": "string", "maxLength": 240}},
            "fallbacks": {"type": "object"},
            "arrangements": {"type": "object", "additionalProperties": {"type": "object", "additionalProperties": false, "required": ["groups"], "properties": {"name": {"type": "string", "maxLength": 60}, "groups": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "string", "maxLength": 120}}}}}
        }
    });
    vec![songs, items, gap, preview]
}

pub(crate) async fn act(
    rt: &Arc<Runtime>,
    caller: &Caller,
    name: &'static str,
    args: Map<String, Value>,
) -> Result<Value, ToolError> {
    let mut b = Bounds::for_scope(caller.scope);
    let mut answer = match name {
        LIBRARY_SONGS => library_songs(rt, args, &mut b).await?,
        PLAYLIST_ITEMS => playlist_items(rt, args, &mut b).await?,
        GAP_REPORT => gap_report(rt, args, &mut b).await?,
        PREVIEW_ADD => preview_add(rt, args, &mut b).await?,
        _ => return Err(ToolError::NotFound),
    };
    if name == GAP_REPORT {
        fit_rows(&mut answer, "songs", "more_songs_not_shown", &mut b);
        fit_rows(
            &mut answer,
            "in_playback_not_in_plan",
            "more_playback_songs_not_shown",
            &mut b,
        );
    } else {
        fit_rows(
            &mut answer,
            match name {
                LIBRARY_SONGS => "files",
                PREVIEW_ADD => "songs",
                _ => "items",
            },
            "more_not_shown",
            &mut b,
        );
    }
    if b.truncated {
        answer["truncated"] = Value::Bool(true);
    }
    Ok(answer)
}

/// Keep enough room for JSON escaping, the shared redactor and the rest of the answer. Keep a count even for unusually
/// long names, rather than letting the registry's last-resort cap replace the whole report.
fn fit_rows(answer: &mut Value, rows_key: &str, more_key: &str, b: &mut Bounds) {
    let shown = answer[rows_key].as_array().map_or(0, Vec::len);
    let Some(rows) = answer.get_mut(rows_key).and_then(Value::as_array_mut) else {
        return;
    };
    let mut bytes = 0;
    let keep = rows
        .iter()
        .take_while(|row| {
            bytes += row.to_string().len() + 1;
            bytes <= 60 * 1024
        })
        .count();
    if keep < shown {
        rows.truncate(keep);
        answer[more_key] = json!(answer[more_key].as_u64().unwrap_or(0) + (shown - keep) as u64);
        b.truncated = true;
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Map<String, Value>) -> Result<T, ToolError> {
    serde_json::from_value(Value::Object(args)).map_err(|_| ToolError::InvalidArguments)
}

fn unavailable(reason: &str, b: &mut Bounds) -> Value {
    json!({"available": false, "reason": b.text(reason)})
}

fn answer_words(answer: &crate::validation::Json) -> String {
    stagepilot_agent::proposals::clean_text(
        answer.1["detail"]
            .as_str()
            .or_else(|| answer.1["message"].as_str())
            .unwrap_or("ProPresenter could not be read just now."),
        300,
        false,
    )
}

// ---- the Songs library -------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LibraryArgs {
    contains: Option<String>,
    offset: Option<usize>,
}

async fn library_songs(
    rt: &Arc<Runtime>,
    args: Map<String, Value>,
    b: &mut Bounds,
) -> Result<Value, ToolError> {
    let a: LibraryArgs = parse(args)?;
    if a.contains.as_ref().is_some_and(|v| v.chars().count() > 80)
        || a.offset.is_some_and(|n| n > 100_000)
    {
        return Err(ToolError::InvalidArguments);
    }
    if !crate::agent_tools::pp_configured(rt) {
        return Ok(unavailable(NO_PP, b));
    }
    let files = match library_song_files(rt).await {
        Ok(files) => files,
        Err(error) => return Ok(unavailable(&answer_words(&error), b)),
    };
    let needle = a
        .contains
        .as_deref()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty());
    let matching: Vec<&String> = files
        .iter()
        .filter(|f| needle.as_ref().is_none_or(|n| f.to_lowercase().contains(n)))
        .collect();
    let offset = a.offset.unwrap_or(0).min(matching.len());
    let shown: Vec<Value> = matching
        .iter()
        .skip(offset)
        .take(SONGS_SHOWN)
        .map(|f| json!(b.text(f)))
        .collect();
    let more = matching.len() - offset - shown.len();
    b.truncated |= more > 0;
    Ok(json!({
        "available": true,
        "total_in_library": files.len(),
        "matching": matching.len(),
        "offset": offset,
        "files": shown,
        "more_not_shown": more,
    }))
}

// ---- one playlist's items ------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaylistArgs {
    playlist_id: String,
}

async fn playlist_items(
    rt: &Arc<Runtime>,
    args: Map<String, Value>,
    b: &mut Bounds,
) -> Result<Value, ToolError> {
    let a: PlaylistArgs = parse(args)?;
    if stagepilot_propresenter::link::api::plain_id(&a.playlist_id).is_err() {
        return Err(ToolError::InvalidArguments);
    }
    if !crate::agent_tools::pp_configured(rt) {
        return Ok(unavailable(NO_PP, b));
    }
    // Only a playlist ProPresenter itself lists: never an id the AI made up.
    let known = match read_playlists(rt).await {
        Ok(list) => list,
        Err(error) => return Ok(unavailable(&answer_words(&error), b)),
    };
    let Some(listed) = known.iter().find(|p| p.id == a.playlist_id) else {
        return Err(ToolError::Rejected(
            "ProPresenter has no playlist with that id. Use an id from list_propresenter_playlists.".into(),
        ));
    };
    let name = listed.name.clone();
    let value = match playlist_value(rt, &a.playlist_id).await {
        Ok(value) => value,
        Err(error) => return Ok(unavailable(&answer_words(&error), b)),
    };
    let all = value["items"].as_array().map_or(&[][..], Vec::as_slice);
    let rows: Vec<Value> = all
        .iter()
        .take(ITEMS_SHOWN)
        .enumerate()
        .map(|(index, item)| {
            let kind = match item["type"].as_str() {
                Some("header") => "header",
                Some("presentation") => "song",
                _ => "other",
            };
            let mut row = json!({
                "position": index + 1,
                "kind": kind,
                "name": b.text(item["id"]["name"].as_str().unwrap_or("")),
            });
            if kind == "song" {
                // The arrangement the item plays; null when ProPresenter gives none.
                row["arrangement"] = item["presentation_info"]["arrangement_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map_or(Value::Null, |a| json!(b.text(a)));
            }
            row
        })
        .collect();
    let more = all.len().saturating_sub(rows.len());
    b.truncated |= more > 0;
    Ok(json!({
        "available": true,
        "playlist": {"id": b.text(&a.playlist_id), "name": b.text(&name)},
        "item_count": all.len(),
        "items": rows,
        "more_not_shown": more,
    }))
}

// ---- what adding songs would do ------------------------------------------------------------------------------------

/// The plain sentence for what happens to one song.
fn what_happens(song: &stagepilot_propresenter::link::add_songs::SongPlan) -> String {
    use stagepilot_propresenter::link::add_songs::SongAction as A;
    if song.already_in_playlist {
        return "Already on the playlist; it is left where it is.".into();
    }
    match song.action {
        A::Reuse => "A copy in the Playback library already plays this arrangement; it is used and nothing new is made.".into(),
        A::Copy => format!(
            "A new file is made in the Playback library from {} with the arrangement \"{}\"; the source file is not edited.",
            song.source.as_deref().unwrap_or("the song's file"),
            song.arrangement_name.as_deref().unwrap_or("Playback")
        ),
        A::ImportThenCopy => "ProPresenter does not have the song: it is imported through ProPresenter's own screen, then a copy is made.".into(),
        A::AsIs => "The existing Songs library file goes into the playlist as it is; nothing is copied or changed.".into(),
        A::NeedsChoice => "More than one ProPresenter file could be this song; a person must choose (send sources).".into(),
        A::NeedsFallback => "No usable ProPresenter file for this song; it waits for a way out.".into(),
        A::Blocked => "Cannot be added.".into(),
        A::NotASong => "Not a song; nothing is added.".into(),
    }
}

async fn preview_add(
    rt: &Arc<Runtime>,
    args: Map<String, Value>,
    b: &mut Bounds,
) -> Result<Value, ToolError> {
    use stagepilot_propresenter::link::add_songs::SongAction as A;
    if !crate::agent_tools::pp_configured(rt) {
        return Ok(unavailable(NO_PP, b));
    }
    let ready = if args.contains_key("use_song_order") {
        if args.get("use_song_order") != Some(&json!(true))
            || ["setlist_song_ids", "content_ids", "titles"]
                .iter()
                .any(|k| args.contains_key(*k))
        {
            return Err(ToolError::Rejected("use_song_order is true and is sent instead of setlist_song_ids, content_ids or titles.".into()));
        }
        crate::agent_setup::with_song_order(rt, &args)
            .await
            .map_err(|e| ToolError::Rejected(b.text(&e.0)))?
    } else {
        args
    };
    crate::propresenter_add_songs::validate_agent_add(&ready)
        .map_err(|e| ToolError::Rejected(b.text(&e.0)))?;
    let (plan, refused) = match crate::propresenter_add_songs::agent_read_plan(rt, &ready).await {
        Ok(read) => read,
        Err((true, error)) => return Err(ToolError::Rejected(b.text(&error.0))),
        Err((false, error)) => return Ok(unavailable(&error.0, b)),
    };
    let mut needs: Vec<Value> = Vec::new();
    let songs: Vec<Value> = plan
        .songs
        .iter()
        .map(|song| {
            let action = serde_json::to_value(song.action).unwrap_or(Value::Null);
            let person = match song.action {
                A::NeedsChoice => Some(format!(
                    "Choose one of these files and send it in sources as {{\"{}\": \"<file>\"}}: {}.",
                    song.ref_id,
                    song.choices.join("; ")
                )),
                A::NeedsFallback | A::Blocked => Some(
                    song.reason
                        .clone()
                        .unwrap_or_else(|| "A person must look at this song in ProPresenter.".into()),
                ),
                _ => None,
            };
            if let Some(what) = &person {
                needs.push(json!({"ref_id": b.text(&song.ref_id), "title": b.text(&song.title), "what": b.text(what)}));
            }
            json!({
                "ref_id": b.text(&song.ref_id),
                "title": b.text(&song.title),
                "position": song.position,
                "action": action,
                "what_happens": b.text(&what_happens(song)),
                "already_in_playlist": song.already_in_playlist,
                "file": song.file.as_deref().map(|t| b.text(t)),
                "source": song.source.as_deref().map(|t| b.text(t)),
                "file_choices": song.choices.iter().take(10).map(|c| b.text(c)).collect::<Vec<_>>(),
                "chosen_file": song.chosen_file.as_deref().map(|t| b.text(t)),
                "key": song.key.as_deref().map(|t| b.text(t)),
                "arrangement_name": song.arrangement_name.as_deref().map(|t| b.text(t)),
                "arrangement_order": song.arrangement.iter().take(80).map(|g| b.text(g)).collect::<Vec<_>>(),
                "group_names": song.groups.iter().take(80).map(|g| b.text(g)).collect::<Vec<_>>(),
                "guesses": song.guesses.iter().take(10).map(|g| b.text(&g.text)).collect::<Vec<_>>(),
                "notes": song.notes.iter().take(8).map(|n| b.text(n)).collect::<Vec<_>>(),
                "reason": song.reason.as_deref().map(|t| b.text(t)),
                "needs_a_person": person.map(|t| b.text(&t)),
                "auto_presenter": b.text(&song.auto_presenter.code),
            })
        })
        .collect();
    let screen_problem = plan
        .preflight
        .as_ref()
        .and_then(|p| p.first_problem())
        .map(|p| b.text(&p.text));
    Ok(json!({
        "available": true,
        "playlist": {
            "id": b.text(&plan.playlist.id),
            "name": b.text(&plan.playlist.name),
            "place": b.text(&plan.playlist.place),
            "insert_at": plan.playlist.insert_at,
            "total_items": plan.playlist.total_items,
            "blocked": plan.playlist.blocked.as_deref().map(|t| b.text(t)),
        },
        "would_add": plan.to_add,
        "songs": songs,
        "needs_a_person": needs,
        "screen_not_ready": screen_problem,
        "step_would_be_refused": refused.map(|why| b.text(&why)),
        "warnings": plan.warnings.iter().take(10).map(|w| b.text(w)).collect::<Vec<_>>(),
        "writes": false,
        "more_not_shown": 0,
    }))
}

// ---- Auto-Presenter, song by song (part of get_auto_presenter_status) ------------------------------------------------

/// The songs the Auto-Presenter page lists, with only the fields it shows: whether the song is followed and why not, how
/// the song file is laid out, and the Lyrics Bus template that fits it. Capped.
pub(crate) fn auto_presenter_songs(rt: &Runtime, b: &mut Bounds) -> Value {
    let status = rt.propresenter_follow.status_json(rt);
    let songs = status["songs"].as_array().map_or(&[][..], Vec::as_slice);
    let rows: Vec<Value> = songs
        .iter()
        .take(AUTO_SHOWN)
        .map(|s| auto_row(s, b))
        .collect();
    b.truncated |= songs.len() > AUTO_SHOWN;
    let mut answer = json!({
        "songs": rows,
        "more_songs_not_shown": songs.len().saturating_sub(AUTO_SHOWN),
        "summary": {
            "total": status["summary"]["total"].as_u64(),
            "followable": status["summary"]["followable"].as_u64(),
        },
    });
    fit_rows(&mut answer, "songs", "more_songs_not_shown", b);
    answer
}

fn auto_row(song: &Value, b: &mut Bounds) -> Value {
    let text = |key: &str, b: &mut Bounds| song[key].as_str().map(|t| b.text(t));
    json!({
        "key": text("key", b),
        "title": text("title", b),
        // `cues`, `lines` or null; null means the song cannot be followed (see `reason`).
        "following": song["following"].as_str().filter(|s| *s == "cues"),
        "state": text("code", b),
        "reason": text("text", b),
        "fix_words": text("advice", b),
        "not_authorised": song["not_authorised"] == json!(true),
        "lines_per_slide": song["lines_per_slide"].as_u64(),
        "template_that_fits": text("template", b),
        "playback_lines": song["playback_lines"].as_u64(),
        "extra_slides": song["extra_slides"].as_bool().unwrap_or(false),
    })
}

// ---- the gap report -----------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GapArgs {
    plan_id: Option<String>,
    expected_date: String,
}

fn rejected<T>(text: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Rejected(text.into()))
}

fn seconds(value: Option<f64>) -> Option<i64> {
    value.map(|s| s.round() as i64)
}

async fn gap_report(
    rt: &Arc<Runtime>,
    args: Map<String, Value>,
    b: &mut Bounds,
) -> Result<Value, ToolError> {
    let a: GapArgs = parse(args)?;
    let Ok(date) = NaiveDate::parse_from_str(&a.expected_date, "%Y-%m-%d") else {
        return rejected("expected_date must look like 2026-12-20.");
    };
    if let Some(id) = &a.plan_id {
        if !crate::agent_setup::id_ok(id) {
            return rejected("An id may use only letters, digits, '_' and '-' (at most 128).");
        }
    }
    let loaded = rt.store.snapshot().plan;
    let uses_loaded = match (&a.plan_id, &loaded) {
        (None, Some(_)) => true,
        (None, None) => return Ok(unavailable("No service plan is loaded; send plan_id.", b)),
        (Some(id), Some(plan)) => plan.id == *id,
        (Some(_), None) => false,
    };
    let (plan, label): (ServicePlan, String) = if uses_loaded {
        let plan = loaded.expect("checked above");
        if plan.date != date {
            return rejected(format!(
                "The loaded plan is dated {}, not {date}. Nothing was read.",
                plan.date
            ));
        }
        let label = format!("{}, {}", b.text(&plan.title), plan.date);
        (plan, label)
    } else {
        let named = Named {
            plan_id: a.plan_id.clone().unwrap_or_default(),
            expected_date: date,
            expected_service_type: None,
            expected_title: None,
        };
        let resolved = resolve_named(rt, &named, false)
            .await
            .map_err(ToolError::Rejected)?;
        let failed =
            || ToolError::Rejected("Planning Center could not read that plan's items.".into());
        let client = (rt.pco.factory)(&rt.pco.effective()).map_err(|_| failed())?;
        let read = client
            .list_plan_items(&resolved.target.service_type_id, &resolved.target.plan_id)
            .await;
        client.close().await;
        let items = read.map_err(|_| failed())?;
        let keys: BTreeMap<_, _> = items
            .iter()
            .filter_map(|item| Some((item.id.as_str(), item.attributes.key_name.as_ref()?)))
            .collect();
        let mut plan = plan_for(&resolved, &stagepilot_pco::order::items_of(&items));
        for song in &mut plan.songs {
            song.key_name = keys.get(song.id.as_str()).map(|k| (*k).clone());
        }
        let label = format!("{}, {}", b.text(&resolved.title), resolved.date);
        (plan, label)
    };
    let config = rt.playback.config();
    let settings = effective_settings(rt);
    let library: Option<LibraryPlan> = if library_configured(&settings) {
        Some(
            rt.playback_library
                .plan(&settings, Some(&plan), false)
                .await,
        )
    } else {
        None
    };
    let ready = library
        .as_ref()
        .filter(|l| l.state == LibraryState::Ready && l.setlist.is_some());

    // ProPresenter: which of the plan's titles its Songs library has (one read, at most 25 titles).
    let mut titles: Vec<String> = Vec::new();
    let setlist_only = ready.into_iter().flat_map(|l| l.playback_only.iter());
    let titles_to_check = plan
        .songs
        .iter()
        .take(ROWS_SHOWN)
        .map(|s| s.title.as_str())
        .chain(setlist_only.take(OTHERS_SHOWN).map(|s| s.title.as_str()));
    for title in titles_to_check {
        let title = title.trim().to_string();
        if !title.is_empty()
            && title.chars().count() <= 120
            && !titles.iter().any(|t| t.eq_ignore_ascii_case(&title))
            && titles.len() < TITLES_CHECKED
        {
            titles.push(title);
        }
    }
    let (found, pp_note) = if !crate::agent_tools::pp_configured(rt) {
        (BTreeMap::new(), Some(NO_PP.to_string()))
    } else if titles.is_empty() {
        (BTreeMap::new(), None)
    } else {
        let answer = find_titles(rt, Some(&json!(titles)), 25).await;
        if answer.0.is_success() {
            let map: BTreeMap<String, String> = answer.1["titles"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|m| {
                            Some((
                                m["title"].as_str()?.trim().to_lowercase(),
                                m["state"].as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            (map, None)
        } else {
            (BTreeMap::new(), Some(answer_words(&answer)))
        }
    };

    // For a title with no file of exactly that name, the files that look like it, so nobody is told a song is missing when it is
    // only named a little differently ("Hark! The Herald", "Silent Night 2").
    let similar: BTreeMap<String, Vec<String>> = if found.values().any(|state| state == "missing") {
        let files = crate::propresenter_add_songs::library_song_files(rt)
            .await
            .unwrap_or_default();
        found
            .iter()
            .filter(|(_, state)| *state == "missing")
            .map(|(title, _)| (title.clone(), similar_files(title, &files)))
            .filter(|(_, files)| !files.is_empty())
            .collect()
    } else {
        BTreeMap::new()
    };

    // Auto-Presenter, per song: only for the loaded plan (it follows the loaded plan).
    let follow_on = uses_loaded
        && crate::agent_tools::pp_configured(rt)
        && rt
            .settings_service
            .with_persistent(|p| p.propresenter.presenter_follow.enabled);
    let follow = uses_loaded.then(|| rt.propresenter_follow.status_json(rt));
    let follow_songs = follow
        .as_ref()
        .and_then(|f| f["songs"].as_array())
        .map_or(&[][..], Vec::as_slice);

    // Which songs sit in another order in Playback (the Song order section's "check the order").
    let mut moved: Vec<bool> = vec![false; plan.songs.len()];
    if let Some(lib) = ready {
        let paired: Vec<usize> = lib
            .songs
            .iter()
            .enumerate()
            .filter(|(_, e)| partner(e).is_some())
            .map(|(i, _)| i)
            .collect();
        let rising = longest_rising(
            &paired
                .iter()
                .map(|i| partner(&lib.songs[*i]).map_or(0, |p| p.position))
                .collect::<Vec<_>>(),
        );
        for (at, i) in paired.iter().enumerate() {
            if !rising.contains(&at) && *i < moved.len() {
                moved[*i] = true;
            }
        }
    }

    let pp_state = |title: &str| {
        found
            .get(&title.trim().to_lowercase())
            .map_or("not_checked", String::as_str)
    };
    let mut counts = BTreeMap::<&str, usize>::new();
    let mut rows: Vec<Value> = Vec::new();
    for (index, song) in plan.songs.iter().enumerate() {
        let entry = ready.and_then(|l| l.songs.get(index));
        let skipped = config.skipped_plan_song_ids.contains(&song.id);
        let p = entry.and_then(partner);
        let state = match (entry, skipped) {
            (_, true) => "skipped".to_string(),
            (Some(e), _) => status_word(e),
            (None, _) => "unknown".to_string(),
        };
        let matched = entry.is_some_and(|e| e.status == PlanMatch::Matched);
        let mut differs: Vec<&str> = Vec::new();
        if entry.is_some() && !skipped {
            match state.as_str() {
                "missing" => differs.push("not_in_playback"),
                "uncertain" => differs.push("title_only_alike"),
                "duplicate_in_plan" | "duplicate_in_playback" => differs.push("duplicate_title"),
                _ => {}
            }
        }
        let plan_seconds = entry.and_then(|e| e.plan_seconds).or(song.duration_seconds);
        let playback_seconds = if matched {
            p.and_then(|p| seconds(p.countdown_length_s))
        } else {
            None
        };
        let plan_key = song.key_name.as_ref();
        if matched && !skipped {
            match (plan_seconds, playback_seconds) {
                (Some(x), Some(y)) if i64::from(x) != y => differs.push("length"),
                (None, Some(_)) => differs.push("length_missing_in_planning_center"),
                _ => {}
            }
            match (plan_key, p.and_then(|p| p.key.as_ref())) {
                (Some(pk), Some(k)) if !same_key(pk, k) => differs.push("key"),
                (None, Some(_)) => differs.push("key_missing_in_planning_center"),
                _ => {}
            }
            if moved[index] {
                differs.push("order");
            }
        }
        let pp = pp_state(&song.title);
        if pp == "missing" {
            differs.push("not_in_propresenter_library");
        }
        let key = plan_song_key(song);
        let auto = follow_songs
            .iter()
            .find(|s| s["key"].as_str() == Some(key.as_str()))
            .map(|s| auto_row(s, b));
        if auto.as_ref().is_some_and(|s| s["following"].is_null()) && !skipped {
            differs.push("auto_presenter_not_following");
        }
        for d in &differs {
            *counts.entry(d).or_default() += 1;
        }
        if rows.len() < ROWS_SHOWN {
            rows.push(json!({
                "position": index + 1,
                "plan_item_id": b.text(&song.id),
                "plan_song_key": b.text(&key),
                "title": b.text(&song.title),
                "in_plan": true,
                "match": state,
                "paired_by_hand": entry.is_some_and(|e| e.confidence == Some(MatchConfidence::ByHand)),
                "skipped": skipped,
                "planning_center": {"seconds": plan_seconds, "key": plan_key.map(|k| b.text(k))},
                "playback": p.map(|p| playback_fields(p, b, !matched)),
                "propresenter_library": pp,
                "similar_in_propresenter": similar.get(&song.title.trim().to_lowercase()).map(|files| files.iter().map(|f| b.text(f)).collect::<Vec<_>>()),
                "auto_presenter": auto,
                "differs": differs,
            }));
        }
    }
    b.truncated |= plan.songs.len() > ROWS_SHOWN;
    let playback_only: Vec<Value> = ready
        .map(|l| {
            l.playback_only
                .iter()
                .take(OTHERS_SHOWN)
                .map(|s| {
                    let mut row = playback_fields(s, b, false);
                    row["in_plan"] = json!(false);
                    row["skipped"] = json!(s
                        .setlist_song_id
                        .is_some_and(|id| config.skipped_song_ids.contains(&id)));
                    row["propresenter_library"] = json!(pp_state(&s.title));
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    let playback_only_total = ready.map_or(0, |l| l.playback_only.len());
    let playback_only_actionable = ready.map_or(0, |l| {
        l.playback_only
            .iter()
            .filter(|s| {
                !s.setlist_song_id
                    .is_some_and(|id| config.skipped_song_ids.contains(&id))
            })
            .count()
    });
    b.truncated |= playback_only_total > OTHERS_SHOWN;
    if playback_only_actionable > 0 {
        counts.insert("in_playback_not_in_plan", playback_only_actionable);
    }
    let consider = if ready.is_some_and(|l| l.stale) {
        vec![]
    } else {
        steps_to_consider(&counts)
    };
    let library_view = match (&library, ready) {
        (None, _) => json!({"state": "not_set_up", "message": NO_LIBRARY}),
        (Some(l), _) => json!({
            "state": serde_json::to_value(l.state).unwrap_or(Value::Null),
            "message": l.message.as_ref().map(|m| b.text(m)),
            "setlist": l.setlist.as_ref().map(|s| json!({"id": s.id, "title": b.text(&s.title), "date": s.date, "songs": s.songs})),
            "chosen_by_person": l.chosen,
            "stale": l.stale,
        }),
    };
    Ok(json!({
        "available": true,
        "plan": {"id": b.text(&plan.id), "label": label, "date": plan.date.to_string(), "is_loaded_plan": uses_loaded, "songs": plan.songs.len()},
        "playback_library": library_view,
        "propresenter": {"checked_titles": found.len(), "note": pp_note.map(|n| b.text(&n))},
        "auto_presenter": {"on": follow_on, "note": if uses_loaded { Value::Null } else { json!("Auto-Presenter follows the loaded plan; its state is shown only for that plan.") }},
        "differences": counts,
        "songs": rows,
        "more_songs_not_shown": plan.songs.len().saturating_sub(ROWS_SHOWN),
        "in_playback_not_in_plan": playback_only,
        "more_playback_songs_not_shown": playback_only_total.saturating_sub(OTHERS_SHOWN),
        "consider_steps": consider,
        "note": "Reads only. Tempo and sections describe Playback; StagePilot does not compare unavailable Planning Center or ProPresenter tempo and arrangement values. ProPresenter presence is a title lookup, not proof of the same recording. Ask before changing anything.",
        "auto_presenter_hint": if follow_on { Value::Null } else { json!(NO_FOLLOW) },
    }))
}

/// A title without its bracketed parts, letters and digits only.
fn loose(title: &str) -> String {
    let mut depth = 0u32;
    title
        .chars()
        .filter(|c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0 && c.is_alphanumeric(),
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// Up to three files whose names read like this title: the same, or one inside the other when both are long enough to mean something.
fn similar_files(title: &str, files: &[String]) -> Vec<String> {
    const LONG: usize = 10;
    let wanted = loose(title);
    if wanted.is_empty() {
        return Vec::new();
    }
    files
        .iter()
        .filter(|file| {
            let name = file.rsplit('/').next().unwrap_or(file).trim();
            let name = loose(name.strip_suffix(".pro").unwrap_or(name));
            name == wanted
                || (name.len().min(wanted.len()) >= LONG
                    && (name.contains(&wanted) || wanted.contains(&name)))
        })
        .take(3)
        .cloned()
        .collect()
}

fn playback_fields(song: &LibrarySong, b: &mut Bounds, only_alike: bool) -> Value {
    let max_sections = 8;
    let sections: Vec<_> = song
        .sections
        .iter()
        .take(max_sections)
        .map(|s| stagepilot_agent::proposals::clean_text(&s.name, 40, false))
        .collect();
    let more = song.sections.len().saturating_sub(max_sections);
    b.truncated |= more > 0;
    json!({
        "setlist_song_id": song.setlist_song_id,
        "position": song.position,
        "title": b.text(&song.title),
        "seconds": seconds(song.countdown_length_s),
        "key": song.key.as_ref().map(|k| b.text(k)),
        "original_key": song.key_original.as_ref().map(|k| b.text(k)),
        "tempo_bpm": song.bpm,
        "arrangement": song.arrangement.as_ref().map(|name| b.text(name)),
        "section_count": song.section_count,
        "sections": sections,
        "more_sections_not_shown": more,
        "lyric_cues": song.lyric_cue_count,
        "only_alike": only_alike,
    })
}

/// The steps an AI may propose for the differences found (names only; the AI still checks each one with propose_setup).
fn steps_to_consider(counts: &BTreeMap<&str, usize>) -> Vec<&'static str> {
    let has = |k: &str| counts.get(k).is_some_and(|n| *n > 0);
    let mut steps = Vec::new();
    if has("length") || has("length_missing_in_planning_center") {
        steps.push(crate::agent_setup::UPDATE_LENGTHS);
    }
    if has("order") {
        steps.push(crate::agent_pco_order::REORDER);
    }
    if has("in_playback_not_in_plan") {
        steps.push(crate::agent_pco_order::ADD);
    }
    if has("not_in_playback") || has("title_only_alike") {
        steps.push(crate::agent_order::SET_PAIR);
    }
    if has("not_in_propresenter_library") {
        steps.push(crate::agent_setup::ADD_SONGS);
    }
    if has("auto_presenter_not_following") {
        steps.push(crate::agent_setup::AUTO_PRESENTER);
    }
    steps
}

#[cfg(test)]
mod similar_tests {
    use super::similar_files;

    #[test]
    fn a_title_named_a_little_differently_is_offered_and_an_unrelated_one_is_not() {
        let files: Vec<String> = [
            "Songs / Hark! The Herald Angels Sing.pro",
            "Songs / Silent Night 2.pro",
            "Songs / Joy To The World (Joyful, Joyful).pro",
            "Songs / The First Noel.pro",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            similar_files("Hark The Herald Angels Sing", &files),
            files[..1]
        );
        assert_eq!(
            similar_files("Silent Night (Stille Nacht)", &files),
            files[1..2]
        );
        assert_eq!(similar_files("Joy To The World", &files), files[2..3]);
        assert!(similar_files("Noel (He Is Born)", &files).is_empty());
        assert!(similar_files("O Little Town Of Bethlehem", &files).is_empty());
    }
}
