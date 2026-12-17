//! Change the song names in a Planning Center plan to match Playback: the server side of the shared core in
//! `stagepilot_pco::item_fields`. A person reaches it through `/api/v1/playback-api/planning-center-titles/{preview,
//! confirm,restore}` (same guards as `/planning-center-order`: the origin rule, the PIN, a Viewer is refused); an AI
//! reaches it through `update_planning_center_item_titles` in `agent_pco_titles`, which calls the very same functions.
//!
//! Which items change: only plan items PAIRED to a Playback song by the pairing the reorder and the notes line use (the
//! same name, a close name, a pair a person made, or the pair Playback itself gives), and only when the item's title is
//! not the same title once `normalise_title` is applied to both (a difference of case, punctuation, "&" or a "(Live)"
//! ending is already the same name). Headers, plain items and items with no pair are never touched.
//!
//! What is written: the item's `title` and nothing else. Planning Center may take a song item's name from the song record
//! and ignore the change; the read-back decides, and a name that is still the old one is reported `unchanged`, never done.

use crate::{
    agent_pco_order::{label_digest, NamedArgs},
    pco_order::{
        ensure_quiet, explain, library_for, reload_if_loaded, resolve, settle_reload, write_guard,
        Named, Resolved,
    },
    runtime::Runtime,
    validation::{http_error, ok, Json},
};
use axum::{body::Bytes, extract::State, routing::post, Router};
use serde_json::{json, Map, Value};
use stagepilot_agent::proposals::clean_text;
use stagepilot_pco::{
    item_fields::{FieldStatus, FieldsDone, TitleRow, KEPT_TITLE},
    order::Outcome,
};
use stagepilot_playback::library::{normalise_title, PlanMatch};
use std::sync::Arc;

type Rt = Arc<Runtime>;

const BASE: &str = "/api/v1/playback-api/planning-center-titles";
/// The longest name StagePilot writes. A Playback title that is longer is left out, never cut.
pub(crate) const MAX_NEW_TITLE: usize = 120;
/// At most this many names change in one step.
pub(crate) const MAX_ROWS: usize = 60;
pub(crate) const SCOPE: &str = "Only each item's own title changes, to Playback's name for the song. Songs, arrangements and keys in Planning Center are not touched.";
/// Said by the dialog and the AI step when nothing differs.
pub(crate) const MATCH_ALREADY: &str = "No change needed: the song names already match Playback.";
pub(crate) const STALE: &str =
    "The plan changed since this preview. Press Update Services to check it again.";

/// Everything one titles check looks at, read now.
pub(crate) struct Checked {
    pub resolved: Resolved,
    /// Plan items whose name differs from Playback's, in plan order.
    pub rows: Vec<TitleRow>,
    /// Paired items whose Playback name cannot be used (too long, empty): the reason, for the AI's preview.
    pub left_out: Vec<String>,
    pub digest: String,
}

/// What the digest of a titles preview covers: the plan and, for each item that would change, its id, the title it has
/// now and the title it would get. NOT the order and NOT the lengths, so a reorder and a lengths write that run before
/// the confirm in the same dialog do not make it stale; a title changed in Planning Center (or in Playback) does.
pub(crate) fn digest_of(label: &str, rows: &[TitleRow]) -> String {
    let mut parts: Vec<Value> = rows
        .iter()
        .map(|r| json!([r.item_id, r.old, r.new]))
        .collect();
    parts.sort_by_key(|v| v.to_string());
    label_digest(label, &[&Value::Array(parts).to_string(), "titles"])
}

pub(crate) async fn check_titles(rt: &Runtime, named: &Named) -> Result<Checked, String> {
    ensure_quiet(rt)?;
    let resolved = resolve(rt, named).await?;
    let items = rt
        .order
        .items(&resolved.target)
        .await
        .map_err(|e| explain(&e))?;
    let (plan, answer) = library_for(rt, &resolved, &items).await?;
    let skipped = rt.playback.config().skipped_plan_song_ids;
    let mut rows: Vec<TitleRow> = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    for (index, entry) in answer.songs.iter().enumerate() {
        let Some(song) = plan.songs.get(index) else {
            continue;
        };
        if skipped.contains(&song.id) || entry.status != PlanMatch::Matched {
            continue;
        }
        let (Some(library), Some(item)) = (&entry.library, items.iter().find(|i| i.id == song.id))
        else {
            continue;
        };
        if normalise_title(&item.title) == normalise_title(&library.title) {
            continue;
        }
        let new = clean_text(&library.title, MAX_NEW_TITLE + 1, false)
            .trim()
            .to_string();
        if new.is_empty() || new.chars().count() > MAX_NEW_TITLE {
            left_out.push(format!(
                "Item \"{}\": Playback's name is empty or longer than {MAX_NEW_TITLE} characters, so the name is left as it is.",
                clean_text(&item.title, 80, false)
            ));
            continue;
        }
        if new == item.title {
            continue;
        }
        rows.push(TitleRow {
            item_id: item.id.clone(),
            old: item.title.clone(),
            new,
        });
    }
    if rows.len() > MAX_ROWS {
        return Err(format!(
            "{} song names differ. One change handles at most {MAX_ROWS}; change the rest in Planning Center.",
            rows.len()
        ));
    }
    let digest = digest_of(&resolved.label(), &rows);
    Ok(Checked {
        resolved,
        rows,
        left_out,
        digest,
    })
}

/// One line per change, for a preview: names both titles.
pub(crate) fn row_lines(rows: &[TitleRow], limit: usize) -> Vec<String> {
    let mut lines: Vec<String> = rows
        .iter()
        .take(limit)
        .map(|r| {
            format!(
                "\"{}\" -> \"{}\"",
                clean_text(&r.old, 120, false),
                clean_text(&r.new, 120, false)
            )
        })
        .collect();
    if rows.len() > limit {
        lines.push(format!("...and {} more names.", rows.len() - limit));
    }
    lines
}

pub(crate) fn status_word(status: FieldStatus) -> &'static str {
    match status {
        FieldStatus::Written => "done",
        FieldStatus::Unchanged => "unchanged",
        FieldStatus::Unconfirmed => "unconfirmed",
        FieldStatus::Skipped => "skipped",
        FieldStatus::NotWritten => "not_written",
    }
}

/// Every item with what was asked of it and what came of it (the old and new names are the checked ones).
pub(crate) fn items_json(rows: &[TitleRow], done: &FieldsDone) -> Vec<Value> {
    done.results
        .iter()
        .map(|r| {
            let row = rows.iter().find(|row| row.item_id == r.item_id);
            json!({
                "item_id": r.item_id,
                "old": row.map(|x| clean_text(&x.old, 120, false)),
                "new": row.map(|x| clean_text(&x.new, 120, false)),
                "status": status_word(r.status),
                "message": clean_text(&r.message, 240, false),
            })
        })
        .collect()
}

fn count(done: &FieldsDone, status: FieldStatus) -> usize {
    done.results.iter().filter(|r| r.status == status).count()
}

/// The words for what a write came to, in plain language. Planning Center keeping the old name is said as it is.
pub(crate) fn write_message(done: &FieldsDone, asked: usize) -> String {
    let changed = count(done, FieldStatus::Written);
    let kept = count(done, FieldStatus::Unchanged);
    let mut text = if kept == 0 {
        match &done.stopped {
            None if changed == asked => {
                format!("Changed {changed} song name(s) in Services to match Playback.")
            }
            None => format!("Changed {changed} of {asked} song name(s) in Services."),
            Some(why) => format!(
                "Changed {changed} of {asked} song name(s), then stopped: {}",
                clean_text(why, 300, false)
            ),
        }
    } else if changed == 0 {
        format!("The song names were not changed. {KEPT_TITLE}")
    } else {
        format!(
            "Changed {changed} of {asked} song name(s). For {kept} of them Planning Center kept the song's own name; change it in Planning Center's song."
        )
    };
    if kept > 0 {
        if let Some(why) = &done.stopped {
            text.push_str(&format!(" It stopped: {}", clean_text(why, 300, false)));
        }
    }
    text
}

// ---- the person's routes ------------------------------------------------------------------------------------------

pub fn routes() -> Router<Rt> {
    Router::new()
        .route(&format!("{BASE}/preview"), post(preview))
        .route(&format!("{BASE}/confirm"), post(confirm))
        .route(&format!("{BASE}/restore"), post(restore))
}

fn named_from(body: &[u8]) -> Result<NamedArgs, String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| BAD_REQUEST.to_string())?;
    let map: Map<String, Value> = value.as_object().cloned().ok_or(BAD_REQUEST)?;
    NamedArgs::parse(map).map_err(|e| {
        if e.0.contains("not accepted") {
            BAD_REQUEST.to_string()
        } else {
            e.0
        }
    })
}

const BAD_REQUEST: &str = "Send {plan_id, expected_date, expected_service_type?, expected_title?}.";

async fn preview(State(rt): State<Rt>, body: Bytes) -> Json {
    let args = match named_from(&body) {
        Ok(args) => args,
        Err(why) => return http_error(422, &why),
    };
    let checked = match check_titles(&rt, &args.named()).await {
        Ok(checked) => checked,
        Err(why) => return http_error(409, &why),
    };
    let label = checked.resolved.label();
    let token = if checked.rows.is_empty() {
        String::new()
    } else {
        rt.order.hold_titles(
            &checked.resolved.target,
            &label,
            Value::Object(args.as_map()),
            checked.rows.clone(),
            checked.digest.clone(),
        )
    };
    ok(json!({
        "token": token,
        "plan": label,
        "count": checked.rows.len(),
        "message": if checked.rows.is_empty() { MATCH_ALREADY } else { "" },
        "items": checked.rows.iter().map(|r| json!({
            "item_id": r.item_id,
            "old": clean_text(&r.old, 120, false),
            "new": clean_text(&r.new, 120, false),
        })).collect::<Vec<_>>(),
        "expires_in_seconds": 300,
    }))
}

fn confirmation(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let map = value.as_object()?;
    if map.keys().any(|k| k != "token" && k != "confirm")
        || map.get("confirm") != Some(&json!(true))
    {
        return None;
    }
    map.get("token")?.as_str().map(str::to_string)
}

fn outcome_json(done: &FieldsDone, rows: &[TitleRow]) -> Value {
    json!({
        "outcome": done.outcome,
        "message": write_message(done, rows.len()),
        "changed": count(done, FieldStatus::Written),
        "items": items_json(rows, done),
    })
}

async fn confirm(State(rt): State<Rt>, body: Bytes) -> Json {
    let Some(token) = confirmation(&body) else {
        return http_error(422, "Send {token, confirm: true}.");
    };
    if let Err(why) = ensure_quiet(&rt) {
        return http_error(409, &why);
    }
    let held = match rt.order.take_titles(&token) {
        Ok(held) => held,
        Err(error) => return http_error(409, &explain(&error)),
    };
    let named = match held
        .request
        .as_object()
        .cloned()
        .ok_or_else(|| BAD_REQUEST.to_string())
        .and_then(|map| NamedArgs::parse(map).map_err(|e| e.0))
    {
        Ok(args) => args.named(),
        Err(why) => return http_error(409, &why),
    };
    // The plan and the names are checked again now: whatever moved since the preview is not written over. (A reorder
    // written a moment ago by the same press has the plan reading again: wait for that.)
    settle_reload(&rt).await;
    let checked = match check_titles(&rt, &named).await {
        Ok(checked) => checked,
        Err(why) => return http_error(409, &why),
    };
    if checked.digest != held.digest || checked.resolved.target != held.target {
        return http_error(409, STALE);
    }
    let _running = crate::playback_routes::LengthsRunning::start(&rt);
    let changes: Vec<_> = checked.rows.iter().map(TitleRow::change).collect();
    match rt
        .order
        .write_item_fields(
            &held.target,
            &held.plan_label,
            &changes,
            &write_guard(&rt, None),
            None,
        )
        .await
    {
        Ok(done) => {
            if count(&done, FieldStatus::Written) > 0 {
                reload_if_loaded(&rt, &held.target.plan_id).await;
                // The song times are written next by the same press: they need the plan connected again.
                settle_reload(&rt).await;
            }
            ok(outcome_json(&done, &checked.rows))
        }
        Err(error) => http_error(409, &explain(&error)),
    }
}

async fn restore(State(rt): State<Rt>, body: Bytes) -> Json {
    let confirmed = serde_json::from_slice::<Value>(&body)
        .ok()
        .is_some_and(|v| v.get("confirm") == Some(&json!(true)));
    if !confirmed {
        return http_error(
            400,
            "Confirm putting the old song names back with {confirm: true}.",
        );
    }
    if let Err(why) = ensure_quiet(&rt) {
        return http_error(409, &why);
    }
    let _running = crate::playback_routes::LengthsRunning::start(&rt);
    let plans: Vec<String> = rt
        .order
        .records()
        .into_iter()
        .filter(|r| r.proposal_id.is_none() && !r.fields.is_empty())
        .map(|r| r.plan_id)
        .collect();
    match rt.order.restore_all_fields(&write_guard(&rt, None)).await {
        Ok(done) => {
            for plan_id in plans {
                reload_if_loaded(&rt, &plan_id).await;
            }
            ok(json!({"results": done.iter().map(restore_json).collect::<Vec<_>>()}))
        }
        Err(error) => http_error(409, &explain(&error)),
    }
}

/// What one put-back came to, in words (the old names are in the results).
pub(crate) fn restore_message(done: &FieldsDone) -> String {
    let back = count(done, FieldStatus::Written);
    match (done.outcome, &done.stopped) {
        (Outcome::Done, None) => format!("Put {back} song name(s) back."),
        (Outcome::Skipped, _) | (Outcome::Unchanged, _) => {
            "The song names were left as they are: they were already the old names, or someone changed them since.".to_string()
        }
        (_, Some(why)) => format!(
            "Put {back} song name(s) back, then stopped: {}",
            clean_text(why, 300, false)
        ),
        _ => "Planning Center did not confirm the old names. Check the plan; the copy of the old names is kept.".to_string(),
    }
}

fn restore_json(done: &FieldsDone) -> Value {
    json!({
        "outcome": done.outcome,
        "message": restore_message(done),
        "changed": count(done, FieldStatus::Written),
        "items": done.results.iter().map(|r| json!({
            "item_id": r.item_id,
            "status": status_word(r.status),
            "message": clean_text(&r.message, 240, false),
        })).collect::<Vec<_>>(),
    })
}
