//! Agent projection of the dashboard's Planning Center lengths workflow. Prepared previews
//! never replace the dashboard token, and undo is scoped to one approved proposal.

use crate::{
    agent_pco_order::NamedArgs,
    pco_order::{resolve_fresh, Resolved},
    playback_routes::{length_input, length_write_guard, LengthsRunning},
    Runtime,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{result_value, StepError, StepOutcome},
    proposals::{clean_text, sha, Preview},
};
use stagepilot_core::settings::PlanningCenterLengthUndo;
use stagepilot_pco::lengths::{
    ItemStatus, LengthError, LengthUndo, LengthUpdateResult, PreparedLengths, ReloadOutcome,
    RunStatus, DENIED_MESSAGE,
};
use std::sync::Arc;

const MAX_ITEMS: usize = 60;
pub(crate) const CHANGED: &str = "The Planning Center plan or its lengths changed. Check the changes and ask the AI to propose again.";
const WRITE_WARNING: &str = "This changes the lengths saved in Planning Center.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    category_id: Option<String>,
}

pub(crate) fn category(args: &Map<String, Value>) -> Result<Option<String>, StepError> {
    let Args { category_id } = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| StepError("Send only an optional category_id.".into()))?;
    if category_id
        .as_deref()
        .is_some_and(|id| !crate::agent_setup::id_ok(id))
    {
        return Err(StepError(
            "Send a valid Planning Center category id.".into(),
        ));
    }
    Ok(category_id)
}

fn explain(error: LengthError) -> StepError {
    use stagepilot_pco::errors::PcoError;
    StepError(match error {
        LengthError::Value(message) => message,
        LengthError::Pco(
            PcoError::Permission(_)
            | PcoError::Authentication(_)
            | PcoError::Api { status: 401 | 403 },
        ) => DENIED_MESSAGE.into(),
        LengthError::Pco(_) => "Planning Center could not read this plan. Try again later.".into(),
    })
}

async fn prepare(rt: &Runtime, category_id: Option<String>) -> Result<PreparedLengths, StepError> {
    let (category, lengths, signature) = length_input(rt, category_id).map_err(explain)?;
    rt.lengths
        .prepare_lengths(&category, &lengths, &signature)
        .await
        .map_err(explain)
}

fn digest(prepared: &PreparedLengths) -> String {
    let p = &prepared.preview;
    // The one-use token and preview timestamp are not the content the human approved.
    sha(&json!([
        prepared.service_type_id,
        prepared.plan_id,
        prepared.scan_signature,
        p.category,
        p.plan_title,
        p.plan_date,
        p.items
    ])
    .to_string())
}

#[derive(Serialize)]
struct Row<'a> {
    title: String,
    old_seconds: Option<i64>,
    new_seconds: Option<i64>,
    status: ItemStatus,
    reason: Option<&'a str>,
}

fn rows(items: &[stagepilot_pco::lengths::LengthItemResult], only_changes: bool) -> Vec<Row<'_>> {
    items
        .iter()
        .filter(|i| !only_changes || i.status == ItemStatus::Updated)
        .take(MAX_ITEMS)
        .map(|i| Row {
            title: clean_text(&i.title, 120, false),
            old_seconds: i.old_length,
            new_seconds: i.new_length,
            status: i.status,
            reason: i.reason.as_deref(),
        })
        .collect()
}

#[derive(Serialize)]
struct ReadPreview<'a> {
    available: bool,
    message: String,
    plan: Option<String>,
    date: Option<String>,
    change_count: usize,
    items: Vec<Row<'a>>,
    truncated: bool,
}

fn change_count(prepared: &PreparedLengths) -> usize {
    prepared
        .preview
        .items
        .iter()
        .filter(|i| i.status == ItemStatus::Updated)
        .count()
}

pub(crate) async fn status(rt: &Runtime) -> Value {
    let result = prepare(rt, None).await;
    let view = match &result {
        Ok(prepared) => {
            let count = change_count(prepared);
            ReadPreview {
                available: count > 0,
                message: if count > 0 {
                    WRITE_WARNING.into()
                } else {
                    prepared.preview.message.clone()
                },
                plan: Some(clean_text(&prepared.preview.plan_title, 120, false)),
                date: Some(prepared.preview.plan_date.clone()),
                change_count: count,
                items: rows(&prepared.preview.items, count > 0),
                truncated: if count > 0 {
                    count > MAX_ITEMS
                } else {
                    prepared.preview.items.len() > MAX_ITEMS
                },
            }
        }
        Err(error) => ReadPreview {
            available: false,
            message: error.0.clone(),
            plan: None,
            date: None,
            change_count: 0,
            items: vec![],
            truncated: false,
        },
    };
    let mut answer = serde_json::to_value(view).expect("preview serializes");
    answer["restore_available"] = json!(rt.lengths.undo_available());
    result_value(&answer)
}

fn validate(prepared: &PreparedLengths) -> Result<usize, StepError> {
    let count = change_count(prepared);
    if count == 0 {
        return Err(StepError(
            prepared
                .preview
                .items
                .iter()
                .filter_map(|i| i.reason.as_ref())
                .find(|r| r.contains("Someone changed"))
                .unwrap_or(&prepared.preview.message)
                .clone(),
        ));
    }
    if count > MAX_ITEMS {
        return Err(StepError(format!("More than {MAX_ITEMS} songs would change. Review this update in the dashboard instead.")));
    }
    Ok(count)
}

pub(crate) async fn preview(
    rt: &Runtime,
    args: &Map<String, Value>,
    earlier: &[stagepilot_agent::engine::Planned],
) -> Result<Preview, StepError> {
    category(args)?;
    if crate::agent_order::follows_order_change(earlier) {
        // The song order (or the plan's order) is about to change in this same request: the lengths are worked out from
        // it when the step runs, strictly.
        return Ok(Preview {
            summary: "Update the song lengths in Planning Center from the song order set above."
                .into(),
            changes: vec![],
            warnings: vec![WRITE_WARNING.into(), crate::agent_order::PLACEHOLDER.into()],
            writes_external: true,
            content_digest: None,
        });
    }
    let prepared = prepare(rt, category(args)?).await?;
    let count = validate(&prepared)?;
    Ok(Preview {
        summary: format!(
            "{WRITE_WARNING} Update {count} song length(s) in '{}' ({}).",
            clean_text(&prepared.preview.plan_title, 90, false),
            prepared.preview.plan_date
        ),
        changes: rows(&prepared.preview.items, true)
            .into_iter()
            .map(|r| {
                format!(
                    "{}: {} -> {} seconds.",
                    r.title,
                    r.old_seconds.unwrap_or_default(),
                    r.new_seconds.unwrap_or_default()
                )
            })
            .collect(),
        warnings: vec![WRITE_WARNING.into()],
        writes_external: true,
        content_digest: Some(digest(&prepared)),
    })
}

#[derive(Serialize)]
struct Report<'a> {
    message: &'a str,
    status: RunStatus,
    reload: ReloadOutcome,
    items: Vec<Row<'a>>,
    undo_available: bool,
}

fn report(result: &LengthUpdateResult, undo_available: bool, changes_first: bool) -> Value {
    let mut items = result.items.clone();
    if changes_first {
        // The service puts preview skips first. Keep every actual change or conflict visible.
        items.sort_by_key(|i| {
            i.status == ItemStatus::Skipped
                && i.reason
                    .as_deref()
                    .is_some_and(|r| !r.contains("Someone changed"))
        });
    }
    serde_json::to_value(Report {
        message: &result.message,
        status: result.status,
        reload: result.reload,
        items: rows(&items, false),
        undo_available,
    })
    .expect("report serializes")
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
) -> Result<StepOutcome, StepError> {
    let prepared = prepare(rt, category(args)?).await?;
    let count = validate(&prepared)?;
    if !crate::agent_order::is_placeholder(approved)
        && approved.content_digest.as_deref() != Some(&digest(&prepared))
    {
        return Err(StepError(CHANGED.into()));
    }
    let allowed = length_write_guard(rt, prepared.scan_signature.clone());
    let _running = LengthsRunning::start(rt);
    let (result, undo) = rt
        .lengths
        .confirm_prepared(prepared, allowed)
        .await
        .map_err(explain)?;
    let success = result.status == RunStatus::Done
        && result
            .items
            .iter()
            .filter(|i| i.status == ItemStatus::Updated)
            .count()
            == count;
    let public = report(&result, !undo.is_empty(), true);
    Ok(if undo.is_empty() {
        if success {
            StepOutcome::Done(public)
        } else {
            StepOutcome::Failed(public)
        }
    } else {
        StepOutcome::WithUndo {
            success,
            result: public,
            receipt: serde_json::to_value(undo).expect("receipt serializes"),
        }
    })
}

pub(crate) async fn restore(rt: &Runtime, receipt: Value) -> Result<Value, StepError> {
    let undo: Vec<LengthUndo> = serde_json::from_value(receipt)
        .map_err(|_| StepError("StagePilot could not read the private restore record.".into()))?;
    let _running = LengthsRunning::start(rt);
    let result = rt.lengths.restore_scoped(&undo).await.map_err(explain)?;
    Ok(result_value(&report(&result, false, false)))
}

// ---- restore_planning_center_song_lengths (one plan's "Restore Services times") -----------------------------------

pub(crate) const RESTORE_PLAN: &str = "restore_planning_center_song_lengths";
const MAX_RESTORE_ITEMS: usize = 25;
const NOTHING_TO_RESTORE: &str =
    "StagePilot holds no changed Planning Center times to put back for this plan (none were changed, or they were already restored).";
const EDITED_SINCE: &str = "A length someone changed in Planning Center since StagePilot wrote it is left alone and reported as skipped.";

fn restore_digest(plan: &Resolved, records: &[PlanningCenterLengthUndo]) -> String {
    sha(&json!([
        plan.target,
        plan.date,
        plan.title,
        plan.service_type,
        records
    ])
    .to_string())
}

/// Nothing is written while the timer runs, Playback plays, or a scan or another Planning Center change is running:
/// the same stop the person's button has, plus the timer.
fn restore_quiet(rt: &Runtime) -> Result<(), StepError> {
    if !crate::pco_order::timer_idle(rt) {
        return Err(StepError(crate::pco_order::TIMER_RUNNING.into()));
    }
    crate::playback_routes::restore_allowed(rt).map_err(|why| StepError(why.into()))
}

fn restore_candidates(
    rt: &Runtime,
    plan: &Resolved,
) -> Result<Vec<PlanningCenterLengthUndo>, StepError> {
    let records = rt.lengths.restore_candidates(&plan.target);
    if records.is_empty() {
        return Err(StepError(NOTHING_TO_RESTORE.into()));
    }
    if records.len() > MAX_RESTORE_ITEMS {
        return Err(StepError(format!("More than {MAX_RESTORE_ITEMS} saved times could change in this plan. Review Restore Services times in the dashboard instead.")));
    }
    Ok(records)
}

pub(crate) async fn restore_plan_preview(
    rt: &Runtime,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    let named = NamedArgs::parse(args.clone())?.named();
    restore_quiet(rt)?;
    let plan = resolve_fresh(rt, &named).await.map_err(StepError)?;
    let records = restore_candidates(rt, &plan)?;
    let changes = records
        .iter()
        .map(|r| {
            format!(
                "{}: {} -> {} seconds.",
                clean_text(&r.title, 100, false),
                r.new_length,
                r.old_length
            )
        })
        .collect();
    Ok(Preview {
        summary: format!(
            "{}. {WRITE_WARNING} Put back the earlier length of {} song(s) that StagePilot changed in this plan.",
            plan.label(), records.len()
        ),
        changes,
        warnings: vec![WRITE_WARNING.into(), EDITED_SINCE.into()],
        writes_external: true,
        content_digest: Some(restore_digest(&plan, &records)),
    })
}

pub(crate) async fn restore_plan_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let named = NamedArgs::parse(args.clone())?.named();
    restore_quiet(rt)?;
    let plan = resolve_fresh(rt, &named).await.map_err(StepError)?;
    let records = restore_candidates(rt, &plan)?;
    if approved.content_digest.as_deref() != Some(&restore_digest(&plan, &records)) {
        return Err(StepError(CHANGED.into()));
    }
    restore_quiet(rt)?;
    let weak = Arc::downgrade(rt);
    let gate = crate::propresenter_add_songs::AgentGate::new(rt, run);
    // Asked before every write: the timer, Playback, a scan, and the owner's cut-off (Revoke MCP Access, a switch the
    // request depended on).
    let allowed: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        weak.upgrade()
            .is_some_and(|rt| crate::pco_order::ensure_quiet(&rt).is_ok() && gate.check().is_ok())
    });
    // This future is only polled after taking the length lock. Compare the live target before
    // LengthService re-reads the selected candidates and starts issuing requests.
    let revalidate = async {
        let current = resolve_fresh(rt, &named)
            .await
            .map_err(LengthError::Value)?;
        if current != plan {
            return Err(LengthError::Value(CHANGED.into()));
        }
        Ok(())
    };
    let _running = LengthsRunning::start(rt);
    let result = rt
        .lengths
        .restore_guarded(&plan.target, &records, revalidate, allowed)
        .await
        .map_err(explain)?;
    let restored = result
        .items
        .iter()
        .filter(|i| i.status == ItemStatus::Restored)
        .count();
    let skipped = result
        .items
        .iter()
        .filter(|i| i.status == ItemStatus::Skipped)
        .count();
    let mut public = report(
        &result,
        !rt.lengths.restore_candidates(&plan.target).is_empty(),
        false,
    );
    let mut message = clean_text(&result.message, 300, false);
    if skipped > 0 {
        message.push_str(&format!(
            " {skipped} song(s) were left alone because someone changed their length in Planning Center since."
        ));
    }
    public["message"] = json!(message);
    public["restored"] = json!(restored);
    public["skipped"] = json!(skipped);
    Ok(if result.status == RunStatus::Done {
        StepOutcome::Done(public)
    } else {
        StepOutcome::Failed(public)
    })
}
