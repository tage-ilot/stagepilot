//! The same name change for an AI: `update_planning_center_item_titles` changes the song names of a plan's items to the
//! names Playback gives them. A setup step used inside `propose_setup`, so it is checked, previewed, digested and
//! re-checked before it runs, like the other Planning Center plan steps (`agent_pco_order`, `agent_pco_notes`). It calls
//! the very functions a person's Update Services window calls (`pco_titles`).
//!
//! Only the item title is written. A name that Planning Center keeps (it may take a song item's name from the song) is
//! read back, reported `unchanged`, and the AI is told in plain words; it is never reported as done.

use crate::{
    agent_pco_order::{err, NamedArgs, CHANGED, NOTHING_DELETED, RESTORE},
    pco_order::{reload_if_loaded, settle_reload, write_guard},
    pco_titles::{
        check_titles, items_json, row_lines, status_word, write_message, MATCH_ALREADY, SCOPE,
    },
    propresenter_add_songs::AgentGate,
    Runtime,
};
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{StepError, StepOutcome},
    proposals::{clean_text, Preview},
};
use stagepilot_pco::{
    item_fields::{FieldStatus, TitleRow},
    order::Outcome,
};
use std::sync::Arc;

pub(crate) const TITLES: &str = "update_planning_center_item_titles";
pub(crate) const STEPS: [&str; 1] = [TITLES];
const LINES: usize = 80;
const MAY_KEEP: &str = "Planning Center may keep a song item's own name instead of the new one. The result says so, and the old name stays.";

pub(crate) fn prepare(
    tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    match tool {
        TITLES => Ok(NamedArgs::parse(args)?.as_map()),
        _ => err("That is not a Planning Center names step."),
    }
}

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    if tool != TITLES {
        return err("That is not a Planning Center names step.");
    }
    let a = NamedArgs::parse(args.clone())?;
    let checked = check_titles(rt, &a.named()).await.map_err(StepError)?;
    let label = checked.resolved.label();
    let n = checked.rows.len();
    let mut changes = row_lines(&checked.rows, LINES);
    changes.extend(checked.left_out.iter().cloned());
    let mut warnings = vec![NOTHING_DELETED.to_string(), SCOPE.to_string()];
    if n == 0 {
        warnings.push(MATCH_ALREADY.to_string());
        warnings.push("No change needed: nothing will be written.".into());
    } else {
        warnings.push(MAY_KEEP.into());
        warnings.push(
            "After it runs, tell the user which names you changed (the result lists every old and new name)."
                .into(),
        );
    }
    Ok(Preview {
        summary: format!("{label}. Change the name of {n} song item(s) to match Playback."),
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(checked.digest),
    })
}

fn told(rows: &[TitleRow], done: &stagepilot_pco::item_fields::FieldsDone) -> (Vec<Value>, String) {
    let changed: Vec<Value> = done
        .results
        .iter()
        .filter(|r| matches!(r.status, FieldStatus::Written | FieldStatus::Unconfirmed))
        .filter_map(|r| {
            let row = rows.iter().find(|x| x.item_id == r.item_id)?;
            Some(json!({
                "item_id": r.item_id,
                "old": clean_text(&row.old, 120, false),
                "new": clean_text(&row.new, 120, false),
                "status": status_word(r.status),
            }))
        })
        .collect();
    let sentence = changed
        .iter()
        .map(|c| {
            format!(
                "I changed the name \"{}\" to \"{}\" in Planning Center.",
                c["old"].as_str().unwrap_or_default(),
                c["new"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    (changed, sentence)
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    if tool != TITLES {
        return err("That is not a Planning Center names step.");
    }
    let a = NamedArgs::parse(args.clone())?;
    // An earlier step of the same request (a reorder) has the plan reading again: wait for that.
    settle_reload(rt).await;
    let checked = check_titles(rt, &a.named()).await.map_err(StepError)?;
    if approved.content_digest.as_deref() != Some(&checked.digest) {
        return err(CHANGED);
    }
    if checked.rows.is_empty() {
        return Ok(StepOutcome::Done(json!({
            "message": MATCH_ALREADY,
            "outcome": Outcome::Unchanged,
            "items": [],
            "changed_names": [],
            "nothing_deleted": true,
        })));
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let changes: Vec<_> = checked.rows.iter().map(TitleRow::change).collect();
    let done = rt
        .order
        .write_item_fields(
            &checked.resolved.target,
            &checked.resolved.label(),
            &changes,
            &guard,
            Some(run),
        )
        .await
        .map_err(|e| StepError(crate::pco_order::explain(&e)))?;
    let written = done
        .results
        .iter()
        .filter(|r| r.status == FieldStatus::Written)
        .count();
    if written > 0 {
        reload_if_loaded(rt, &checked.resolved.target.plan_id).await;
        settle_reload(rt).await;
    }
    let (changed_names, sentence) = told(&checked.rows, &done);
    let mut message = write_message(&done, checked.rows.len());
    if !sentence.is_empty() {
        message.push_str(&format!(" TELL THE USER: {sentence}"));
    }
    let result = json!({
        "message": message,
        "outcome": done.outcome,
        "items": items_json(&checked.rows, &done),
        "changed_names": changed_names,
        "tell_the_user": if sentence.is_empty() { Value::Null } else { json!(sentence) },
        "verified": done.verified,
        "nothing_deleted": true,
        "restore": if written > 0 {
            json!({"proposal_id": run, "restore_with": RESTORE,
                "note": "Puts a name back only if nobody changed it since."})
        } else { Value::Null },
    });
    let complete = done.stopped.is_none() && done.verified && done.outcome != Outcome::Unconfirmed;
    Ok(if complete {
        StepOutcome::Done(result)
    } else {
        StepOutcome::Failed(result)
    })
}
