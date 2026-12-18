//! Planning Center plan items for the AI: put a plan's items in the order of Playback's setlist, add the items Playback's
//! setlist has and the plan lacks, and put an earlier reorder back. Setup steps used inside `propose_setup`, so they are
//! checked, previewed, digested and re-checked before they run, exactly like the other setup steps.
//!
//! This is the same code a person's `/api/v1/playback-api/planning-center-order/*` routes use (`pco_order`,
//! `stagepilot_pco::order`). What it will not do: delete anything (there is no delete call in the Planning Center
//! client at all, and a test reads the source to prove it), change a plan, a service type, a person, a team, a time, an
//! attachment or any setting, write an item's description, notes or key (a later task decides that), or change the
//! shared song library. It only ever changes the plan the caller names by id AND date (and by service type or title
//! when the day has more than one plan), and only the loaded plan or one the dashboard's list shows.

use crate::{
    pco_order::{
        check_reorder, ensure_quiet, explain, id_text_ok, library_for, reload_if_loaded, resolve,
        row_lines, write_guard, Named, ReorderArgs, Resolved,
    },
    propresenter_add_songs::AgentGate,
    Runtime,
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{Planned, StepError, StepOutcome},
    proposals::{clean_text, sha, Preview},
};
use stagepilot_pco::{
    models::{NewItemKind, NewPlanItem},
    order::{canonical, ids_of, OrderItem, OrderRecord, Outcome},
};
use stagepilot_playback::library::normalise_title;
use std::sync::Arc;

pub(crate) const REORDER: &str = "reorder_planning_center_plan_items";
pub(crate) const ADD: &str = "add_planning_center_plan_items";
pub(crate) const RESTORE: &str = "restore_planning_center_plan_items";
pub(crate) const STEPS: [&str; 6] = [
    REORDER,
    ADD,
    RESTORE,
    crate::agent_pco_notes::NOTES,
    crate::agent_pco_notes::KEY,
    crate::agent_pco_titles::TITLES,
];
/// Everything an AI may propose about a Planning Center plan: the lengths update (`agent_setup`) and these.
pub(crate) const PROPOSES: [&str; 8] = [
    crate::agent_setup::UPDATE_LENGTHS,
    crate::agent_setup::RESTORE_LENGTHS,
    REORDER,
    ADD,
    RESTORE,
    crate::agent_pco_notes::NOTES,
    crate::agent_pco_notes::KEY,
    crate::agent_pco_titles::TITLES,
];

pub(crate) const CHANGED: &str = "The Planning Center plan changed since this was checked. Read the plan again and ask the AI to propose again.";
/// Said by a step whose check has to wait for an earlier step of the same request; the executor then checks it again
/// strictly when it runs.
pub(crate) const PLACEHOLDER: &str =
    "This is checked again when the step runs, because an earlier step of this request changes what it looks at.";
pub(crate) const NOTHING_DELETED: &str = "Nothing is deleted from Planning Center.";
const ADD_NOTE: &str = "StagePilot cannot remove an item it added. A person removes it in Planning Center; the new items are listed by id in the result.";
const MAX_ADD: usize = 15;
const MAX_TITLE: usize = 120;
const PREVIEW_LINES: usize = 60;

pub(crate) fn err<T>(text: impl Into<String>) -> Result<T, StepError> {
    Err(StepError(text.into()))
}

pub(crate) fn strict<T: serde::de::DeserializeOwned>(
    args: Map<String, Value>,
) -> Result<T, StepError> {
    serde_json::from_value(Value::Object(args)).map_err(|e| {
        let text = e.to_string();
        let first = text.split(" at line").next().unwrap_or("");
        StepError(clean_text(
            &format!("Those arguments are not accepted by this step: {first}."),
            190,
            false,
        ))
    })
}

pub(crate) fn to_map<T: Serialize>(value: &T) -> Map<String, Value> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub(crate) fn label_digest(label: &str, parts: &[&str]) -> String {
    sha(&format!("{label}\n{}", parts.join("\n")))
}

// ---- add: the arguments --------------------------------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct ItemIn {
    title: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    song_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arrangement_id: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct AddArgs {
    plan_id: String,
    expected_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_service_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_title: Option<String>,
    items: Vec<ItemIn>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    proposal_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NamedArgs {
    plan_id: String,
    expected_date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_service_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_title: Option<String>,
}

impl NamedArgs {
    pub fn parse(args: Map<String, Value>) -> Result<Self, StepError> {
        let mut a: Self = strict(args)?;
        (a.expected_date, a.expected_service_type, a.expected_title) = check_naming(
            &a.plan_id,
            &a.expected_date,
            a.expected_service_type.take(),
            a.expected_title.take(),
        )
        .map_err(StepError)?;
        Ok(a)
    }

    pub fn named(&self) -> Named {
        naming(
            &self.plan_id,
            &self.expected_date,
            &self.expected_service_type,
            &self.expected_title,
        )
    }

    pub fn as_map(&self) -> Map<String, Value> {
        to_map(self)
    }
}

pub(crate) fn naming(
    plan_id: &str,
    date: &str,
    service_type: &Option<String>,
    title: &Option<String>,
) -> Named {
    Named {
        plan_id: plan_id.to_string(),
        expected_date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap_or_default(),
        expected_service_type: service_type.clone(),
        expected_title: title.clone(),
    }
}

/// The plan named, checked for shape: the part every step shares. Returns the normalised pieces.
pub(crate) fn check_naming(
    plan_id: &str,
    date: &str,
    service_type: Option<String>,
    title: Option<String>,
) -> Result<(String, Option<String>, Option<String>), String> {
    // ReorderArgs::checked holds the one copy of these rules.
    let probe = ReorderArgs {
        plan_id: plan_id.to_string(),
        expected_date: date.to_string(),
        expected_service_type: service_type,
        expected_title: title,
        match_: Some("playback_order".into()),
        item_ids_in_order: None,
    }
    .checked()?;
    Ok((
        probe.expected_date,
        probe.expected_service_type,
        probe.expected_title,
    ))
}

fn is_proposal_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn prepare(
    tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    match tool {
        REORDER => {
            let a: ReorderArgs = strict(args)?;
            Ok(to_map(&a.checked().map_err(StepError)?))
        }
        ADD => {
            let mut a: AddArgs = strict(args)?;
            let (date, service_type, title) = check_naming(
                &a.plan_id,
                &a.expected_date,
                a.expected_service_type.take(),
                a.expected_title.take(),
            )
            .map_err(StepError)?;
            a.expected_date = date;
            a.expected_service_type = service_type;
            a.expected_title = title;
            if a.items.is_empty() || a.items.len() > MAX_ADD {
                return err(format!("Send 1 to {MAX_ADD} items to add."));
            }
            for item in &mut a.items {
                let cleaned = clean_text(&item.title, MAX_TITLE + 1, false);
                if cleaned.trim().is_empty() || cleaned.chars().count() > MAX_TITLE {
                    return err(format!(
                        "An item's title must be 1 to {MAX_TITLE} plain characters."
                    ));
                }
                item.title = cleaned.trim().to_string();
                if !matches!(item.kind.as_str(), "song" | "item" | "header") {
                    return err("An item's kind is song, item or header.");
                }
                if item.kind != "song" && (item.song_id.is_some() || item.arrangement_id.is_some())
                {
                    return err("Only a song item can name a Planning Center song.");
                }
                if item.arrangement_id.is_some() && item.song_id.is_none() {
                    return err("arrangement_id needs song_id.");
                }
                for id in [&item.song_id, &item.arrangement_id].into_iter().flatten() {
                    if !id_text_ok(id) {
                        return err("A Planning Center id may use only letters, digits, '_' and '-' (at most 128).");
                    }
                }
            }
            let mut seen = std::collections::BTreeSet::new();
            if !a
                .items
                .iter()
                .all(|i| seen.insert((i.kind.clone(), normalise_title(&i.title))))
            {
                return err("The same item is listed twice.");
            }
            Ok(to_map(&a))
        }
        RESTORE => {
            let a: RestoreArgs = strict(args)?;
            if !is_proposal_id(&a.proposal_id) {
                return err("proposal_id is the id propose_setup gave for the request to undo (32 characters).");
            }
            Ok(to_map(&a))
        }
        t if crate::agent_pco_notes::STEPS.contains(&t) => crate::agent_pco_notes::prepare(t, args),
        t if crate::agent_pco_titles::STEPS.contains(&t) => {
            crate::agent_pco_titles::prepare(t, args)
        }
        _ => err("That is not a Planning Center plan step."),
    }
}

// ---- reorder -------------------------------------------------------------------------------------------------------

fn same_plan(args: &Map<String, Value>, plan_id: &str) -> bool {
    args.get("plan_id").and_then(Value::as_str) == Some(plan_id)
}

async fn reorder_preview(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    earlier: &[Planned],
) -> Result<Preview, StepError> {
    let a: ReorderArgs = strict(args.clone())?;
    if earlier
        .iter()
        .any(|p| p.tool == REORDER && same_plan(&p.args, &a.plan_id))
    {
        return err("One request reorders a plan once. Put the second reorder in a new request.");
    }
    if earlier.iter().any(|p| {
        (p.tool == ADD || p.tool == crate::agent_pco_titles::TITLES)
            && same_plan(&p.args, &a.plan_id)
    }) {
        // The items it will order do not exist yet (or are about to be renamed, which its check covers): the plan is
        // named and checked now, the order when the step runs.
        ensure_quiet(rt).map_err(StepError)?;
        let resolved = resolve(rt, &a.named()).await.map_err(StepError)?;
        return Ok(Preview {
            summary: format!(
                "{}. Put the plan's items in Playback's order after the items above are added.",
                resolved.label()
            ),
            changes: vec![],
            warnings: vec![NOTHING_DELETED.into(), PLACEHOLDER.into()],
            writes_external: true,
            content_digest: None,
        });
    }
    let checked = check_reorder(rt, &a).await.map_err(StepError)?;
    let label = checked.resolved.label();
    let how = if a.match_.is_some() {
        "to match Playback's setlist"
    } else {
        "in the order given"
    };
    let mut warnings = vec![NOTHING_DELETED.into(), checked.order_note.clone()];
    if checked.plan.moved == 0 {
        warnings.push("The plan is already in that order; nothing will be written.".into());
    }
    let digest = label_digest(
        &label,
        &[
            &canonical(&checked.items),
            &json!(checked.plan.after).to_string(),
        ],
    );
    let mut changes = vec![format!(
        "{} of {} items move.",
        checked.plan.moved,
        checked.plan.rows.len()
    )];
    changes.extend(row_lines(&checked.plan, PREVIEW_LINES));
    Ok(Preview {
        summary: format!(
            "{label}. Reorder the plan's items {how} ({} move).",
            checked.plan.moved
        ),
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(digest),
    })
}

async fn reorder_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let a: ReorderArgs = strict(args.clone())?;
    let checked = check_reorder(rt, &a).await.map_err(StepError)?;
    let label = checked.resolved.label();
    let digest = label_digest(
        &label,
        &[
            &canonical(&checked.items),
            &json!(checked.plan.after).to_string(),
        ],
    );
    match approved.content_digest.as_deref() {
        Some(seen) if seen != digest => return err(CHANGED),
        None if !approved.warnings.iter().any(|w| w == PLACEHOLDER) => return err(CHANGED),
        _ => {}
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let done = rt
        .order
        .reorder(
            &checked.resolved.target,
            &label,
            &checked.plan.after,
            &checked.plan.before,
            &guard,
            Some(run),
        )
        .await
        .map_err(|e| StepError(explain(&e)))?;
    if done.outcome == Outcome::Done {
        reload_if_loaded(rt, &checked.resolved.target.plan_id).await;
    }
    let kept = done.outcome == Outcome::Done;
    let result = json!({
        "message": clean_text(&done.message, 400, false),
        "outcome": done.outcome,
        "moved": done.moved,
        "order_now": done.order_now,
        "nothing_deleted": true,
        "restore": if kept {
            json!({"proposal_id": run, "restore_with": RESTORE,
                "note": "Puts the old order back only if nobody changed the plan's order since."})
        } else { Value::Null },
    });
    Ok(if done.outcome == Outcome::Unconfirmed {
        StepOutcome::Failed(result)
    } else {
        StepOutcome::Done(result)
    })
}

// ---- add -----------------------------------------------------------------------------------------------------------

struct AddPlan {
    resolved: Resolved,
    items: Vec<OrderItem>,
    new: Vec<NewPlanItem>,
    lines: Vec<String>,
    notes: Vec<String>,
}

pub(crate) fn clock(seconds: i64) -> String {
    format!("{}:{:02}", seconds.div_euclid(60), seconds.rem_euclid(60))
}

async fn plan_add(rt: &Arc<Runtime>, a: &AddArgs) -> Result<AddPlan, String> {
    ensure_quiet(rt)?;
    let resolved = resolve(
        rt,
        &naming(
            &a.plan_id,
            &a.expected_date,
            &a.expected_service_type,
            &a.expected_title,
        ),
    )
    .await?;
    let items = rt
        .order
        .items(&resolved.target)
        .await
        .map_err(|e| explain(&e))?;
    if items.len() + a.items.len() > stagepilot_pco::order::MAX_ITEMS {
        return Err(
            "The plan would have more items than StagePilot changes. Add them in Planning Center."
                .into(),
        );
    }
    let wants_playback = a.items.iter().any(|i| i.kind != "header");
    let only = if wants_playback {
        let (_, answer) = library_for(rt, &resolved, &items).await?;
        answer.playback_only
    } else {
        vec![]
    };
    let mut new = Vec::new();
    let mut lines = Vec::new();
    let mut notes = Vec::new();
    let client =
        if a.items.iter().any(|i| i.song_id.is_some()) {
            Some((rt.pco.factory)(&rt.pco.effective()).map_err(|_| {
                "The Planning Center connection is not set up correctly.".to_string()
            })?)
        } else {
            None
        };
    for item in &a.items {
        let title = clean_text(&item.title, MAX_TITLE, false);
        if item.kind == "header" {
            lines.push(format!(
                "Add the header \"{title}\" at the end of the plan."
            ));
            new.push(NewPlanItem {
                title,
                kind: NewItemKind::Header,
                length: None,
            });
            continue;
        }
        let key = normalise_title(&item.title);
        let Some(song) = only.iter().find(|s| normalise_title(&s.title) == key) else {
            return Err(format!(
                "\"{title}\" is not a song in Playback's setlist for {} that the plan lacks, so it is not added. Add a header with kind header, or add the song in Planning Center.",
                resolved.date
            ));
        };
        let length = song
            .countdown_length_s
            .map(|s| s.round() as i64)
            .filter(|l| (1..=86_400).contains(l));
        let mut kind = NewItemKind::Plain;
        let mut linked = String::from("a plain item");
        if let (Some(song_id), Some(client)) = (&item.song_id, &client) {
            let read = client.read_song(song_id).await;
            match read {
                Ok(details)
                    if normalise_title(&details.song.title) == key
                        && item
                            .arrangement_id
                            .as_ref()
                            .is_none_or(|id| details.arrangements.iter().any(|x| &x.id == id)) =>
                {
                    kind = NewItemKind::Song {
                        song_id: song_id.clone(),
                        arrangement_id: item.arrangement_id.clone(),
                    };
                    linked = format!("linked to Planning Center song {song_id}");
                }
                Ok(_) => notes.push(format!(
                    "\"{title}\": the Planning Center song {song_id} does not have the same title as Playback's song (or no such arrangement), so it is added as a plain item, not linked."
                )),
                Err(_) => {
                    client.close().await;
                    return Err("Planning Center could not be asked about that song just now. Try again later.".into());
                }
            }
        } else if item.kind == "song" {
            notes.push(format!(
                "\"{title}\": no Planning Center song was named, so it is added as a plain item, not linked."
            ));
        }
        lines.push(format!(
            "Add \"{title}\" at the end of the plan as {linked}{}.",
            length.map_or(String::new(), |l| format!(", length {}", clock(l)))
        ));
        new.push(NewPlanItem {
            title,
            kind,
            length,
        });
    }
    if let Some(client) = &client {
        client.close().await;
    }
    Ok(AddPlan {
        resolved,
        items,
        new,
        lines,
        notes,
    })
}

type ItemKey = (String, String, String, Option<i64>, Option<String>);

fn add_digest(plan: &AddPlan) -> String {
    // The items as a set (an earlier step of the same request may have reordered them): ids, kinds, titles, lengths.
    let mut set: Vec<ItemKey> = plan
        .items
        .iter()
        .map(|i| {
            (
                i.id.clone(),
                i.item_type.clone(),
                i.title.clone(),
                i.length,
                i.song_id.clone(),
            )
        })
        .collect();
    set.sort();
    label_digest(
        &plan.resolved.label(),
        &[
            &serde_json::to_string(&set).unwrap_or_default(),
            &serde_json::to_string(&plan.new).unwrap_or_default(),
        ],
    )
}

async fn add_preview(rt: &Arc<Runtime>, args: &Map<String, Value>) -> Result<Preview, StepError> {
    let a: AddArgs = strict(args.clone())?;
    let plan = plan_add(rt, &a).await.map_err(StepError)?;
    let mut warnings = vec![NOTHING_DELETED.into(), ADD_NOTE.into()];
    warnings.extend(plan.notes.iter().cloned());
    Ok(Preview {
        summary: format!(
            "{}. Add {} item(s) at the end of the plan.",
            plan.resolved.label(),
            plan.new.len()
        ),
        changes: plan.lines.clone(),
        warnings,
        writes_external: true,
        content_digest: Some(add_digest(&plan)),
    })
}

async fn add_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let a: AddArgs = strict(args.clone())?;
    let plan = plan_add(rt, &a).await.map_err(StepError)?;
    if approved.content_digest.as_deref() != Some(&add_digest(&plan)) {
        return err(CHANGED);
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let done = rt
        .order
        .add_items(
            &plan.resolved.target,
            &plan.new,
            &ids_of(&plan.items),
            &guard,
        )
        .await
        .map_err(|e| StepError(explain(&e)))?;
    if !done.created.is_empty() {
        reload_if_loaded(rt, &plan.resolved.target.plan_id).await;
    }
    let complete = done.stopped.is_none() && done.created.len() == plan.new.len();
    let result = json!({
        "message": match (&done.stopped, done.created.len()) {
            (None, n) => format!("Added {n} item(s) to the plan. {ADD_NOTE}"),
            (Some(why), n) => format!("Added {n} of {} item(s), then stopped: {} {ADD_NOTE}", plan.new.len(), clean_text(why, 300, false)),
        },
        "created": done.created.iter().map(|c| json!({
            "id": c.id, "title": clean_text(&c.title, MAX_TITLE, false), "item_type": c.item_type,
        })).collect::<Vec<_>>(),
        "verified_in_plan": done.verified,
        "nothing_deleted": true,
        "no_undo": "StagePilot cannot remove added items; a person removes them in Planning Center.",
    });
    Ok(if complete && done.verified {
        StepOutcome::Done(result)
    } else {
        StepOutcome::Failed(result)
    })
}

// ---- restore -------------------------------------------------------------------------------------------------------

struct RestorePlan {
    /// The order a reorder of that request wrote, and the order now.
    order: Option<(OrderRecord, Vec<String>)>,
    /// The item fields (a notes line, a key) that request wrote, and what those items hold now.
    fields: Option<(OrderRecord, Vec<stagepilot_pco::item_fields::ItemFields>)>,
}

async fn plan_restore(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<RestorePlan, StepError> {
    let a: RestoreArgs = strict(args.clone())?;
    ensure_quiet(rt).map_err(StepError)?;
    let order = rt.order.record_for(&a.proposal_id, None);
    let fields = rt.order.field_record_for(&a.proposal_id);
    if order.is_none() && fields.is_none() {
        return err("StagePilot kept no earlier plan change for that request (it was a different kind of request, it changed nothing, or it is older than the copy is kept).");
    }
    let order = match order {
        Some(record) => {
            let target = stagepilot_pco::order::Target {
                service_type_id: record.service_type_id.clone(),
                plan_id: record.plan_id.clone(),
            };
            let current = ids_of(
                &rt.order
                    .items(&target)
                    .await
                    .map_err(|e| StepError(explain(&e)))?,
            );
            Some((record, current))
        }
        None => None,
    };
    let fields = match fields {
        Some(record) => {
            let target = stagepilot_pco::order::Target {
                service_type_id: record.service_type_id.clone(),
                plan_id: record.plan_id.clone(),
            };
            let now = rt
                .order
                .item_fields(&target)
                .await
                .map_err(|e| StepError(explain(&e)))?;
            Some((record, now))
        }
        None => None,
    };
    Ok(RestorePlan { order, fields })
}

/// What the fields restore looks at: for every item it would touch, what Planning Center holds now.
fn fields_state(record: &OrderRecord, now: &[stagepilot_pco::item_fields::ItemFields]) -> Value {
    json!(record
        .fields
        .iter()
        .map(|u| {
            let item = now.iter().find(|i| i.id == u.item_id());
            json!([
                u,
                item.map(|i| (
                    &i.description,
                    &i.key_id,
                    i.notes
                        .iter()
                        .map(|n| (&n.id, &n.content))
                        .collect::<Vec<_>>()
                )),
                // The name only matters to a restore of a name.
                match u {
                    stagepilot_pco::item_fields::FieldUndo::Title { .. } => item.map(|i| &i.title),
                    _ => None,
                }
            ])
        })
        .collect::<Vec<_>>())
}

fn restore_digest(plan: &RestorePlan) -> String {
    let mut parts = String::new();
    if let Some((record, current)) = &plan.order {
        parts.push_str(&format!(
            "{}\n{}\n{}",
            json!(record.before),
            json!(record.after),
            json!(current)
        ));
    }
    if let Some((record, now)) = &plan.fields {
        parts.push_str(&format!("\nfields {}", fields_state(record, now)));
    }
    sha(&parts)
}

fn field_lines(
    record: &OrderRecord,
    now: &[stagepilot_pco::item_fields::ItemFields],
) -> (Vec<String>, Vec<String>) {
    use stagepilot_pco::item_fields::FieldUndo;
    let mut lines = Vec::new();
    let mut warnings = Vec::new();
    for undo in record.fields.iter().rev() {
        let title = format!("Item \"{}\"", clean_text(undo.title(), 80, false));
        let item = now.iter().find(|i| i.id == undo.item_id());
        let Some(item) = item else {
            lines.push(format!("{title}: no longer in the plan, left as it is."));
            continue;
        };
        match undo {
            FieldUndo::Description { old, new, .. } => {
                let held = item.description.as_deref().unwrap_or("");
                lines.push(if held == old {
                    format!("{title}: the description already is what it was.")
                } else if held == new {
                    format!("{title}: put the description back.")
                } else {
                    format!("{title}: the description was edited since, so it is left as it is.")
                });
            }
            FieldUndo::Note {
                note_id, old, new, ..
            } => {
                let held = item
                    .notes
                    .iter()
                    .find(|n| &n.id == note_id)
                    .map(|n| n.content.as_str());
                lines.push(if held == Some(old.as_str()) {
                    format!("{title}: the note already is what it was.")
                } else if held == Some(new.as_str()) {
                    format!("{title}: put the note back.")
                } else {
                    format!("{title}: the note was edited since, so it is left as it is.")
                });
            }
            FieldUndo::Title { old, new, .. } => {
                let held = item.title.as_str();
                lines.push(if held == old.trim() {
                    format!("{title}: the name already is what it was.")
                } else if held == new.trim() {
                    format!(
                        "\"{}\" -> \"{}\"",
                        clean_text(new, 120, false),
                        clean_text(old, 120, false)
                    )
                } else {
                    format!("{title}: the name was changed since, so it is left as it is.")
                });
            }
            FieldUndo::Key {
                old_key_id,
                old_key_name,
                new_key_id,
                new_key_name,
                ..
            } => {
                let held = item.key_id.as_deref();
                lines.push(match old_key_id {
                    None => format!("{title}: it had no key before; StagePilot cannot clear a key, so a person clears it in Planning Center."),
                    Some(old) if held == Some(old.as_str()) => format!("{title}: the key already is what it was."),
                    Some(_) if held == Some(new_key_id.as_str()) => format!(
                        "{title}: key {} -> {}",
                        clean_text(new_key_name, 16, false),
                        clean_text(old_key_name.as_deref().unwrap_or("the old key"), 16, false)
                    ),
                    Some(_) => format!("{title}: the key was changed since, so it is left as it is."),
                });
            }
        }
    }
    warnings.push("A note StagePilot added cannot be removed by StagePilot; a person removes it in Planning Center.".to_string());
    (lines, warnings)
}

async fn restore_preview(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    let plan = plan_restore(rt, args).await?;
    let mut warnings = vec![NOTHING_DELETED.into()];
    let mut changes: Vec<String> = Vec::new();
    let mut label = String::new();
    if let Some((record, current)) = &plan.order {
        label = clean_text(&record.plan_label, 160, false);
        if current == &record.before {
            warnings.push("The plan already is in the old order; nothing will be written.".into());
        } else if current != &record.after {
            warnings.push(
                "The plan's order was changed since that request, so it will be left as it is."
                    .into(),
            );
        }
        changes.push(
            "Only the order is put back. Items added by that request stay (StagePilot cannot remove them).".into(),
        );
    }
    if let Some((record, now)) = &plan.fields {
        if label.is_empty() {
            label = clean_text(&record.plan_label, 160, false);
        }
        let (lines, more) = field_lines(record, now);
        changes.extend(lines);
        warnings.extend(more);
    }
    Ok(Preview {
        summary: format!(
            "{label}: put back what that request changed (the order, a notes line, a key, a song name)."
        ),
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(restore_digest(&plan)),
    })
}

async fn restore_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let plan = plan_restore(rt, args).await?;
    if approved.content_digest.as_deref() != Some(&restore_digest(&plan)) {
        return err(CHANGED);
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let mut result = json!({"nothing_deleted": true});
    let mut messages: Vec<String> = Vec::new();
    let mut unconfirmed = false;
    let mut reload: Option<String> = None;
    if let Some((record, _)) = &plan.order {
        let done = rt
            .order
            .restore_record(record, &guard)
            .await
            .map_err(|e| StepError(explain(&e)))?;
        if done.outcome == Outcome::Done {
            reload = Some(record.plan_id.clone());
        }
        unconfirmed |= done.outcome == Outcome::Unconfirmed;
        messages.push(clean_text(&done.message, 400, false));
        result["outcome"] = json!(done.outcome);
        result["moved"] = json!(done.moved);
        result["order_now"] = json!(done.order_now);
    }
    if let Some((record, _)) = &plan.fields {
        let done = rt
            .order
            .restore_item_fields(record, &guard)
            .await
            .map_err(|e| StepError(explain(&e)))?;
        if done.outcome == Outcome::Done {
            reload = Some(record.plan_id.clone());
        }
        unconfirmed |= done.outcome == Outcome::Unconfirmed;
        let put_back = done
            .results
            .iter()
            .filter(|r| r.status == stagepilot_pco::item_fields::FieldStatus::Written)
            .count();
        messages.push(format!(
            "Put back {put_back} item field(s); the rest were already as they were, edited since, or cannot be undone by StagePilot."
        ));
        result["fields"] = json!(done
            .results
            .iter()
            .map(|r| json!({
                "item_id": r.item_id,
                "item": clean_text(&r.title, 80, false),
                "kind": r.kind,
                "status": r.status,
                "message": clean_text(&r.message, 240, false),
            }))
            .collect::<Vec<_>>());
        if plan.order.is_none() {
            result["outcome"] = json!(done.outcome);
        }
    }
    if let Some(plan_id) = reload {
        reload_if_loaded(rt, &plan_id).await;
    }
    result["message"] = json!(messages.join(" "));
    Ok(if unconfirmed {
        StepOutcome::Failed(result)
    } else {
        StepOutcome::Done(result)
    })
}

// ---- the step interface ----------------------------------------------------------------------------------------------

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    earlier: &[Planned],
) -> Result<Preview, StepError> {
    match tool {
        REORDER => reorder_preview(rt, args, earlier).await,
        ADD => add_preview(rt, args).await,
        RESTORE => restore_preview(rt, args).await,
        t if crate::agent_pco_notes::STEPS.contains(&t) => {
            crate::agent_pco_notes::dry_run(rt, t, args).await
        }
        t if crate::agent_pco_titles::STEPS.contains(&t) => {
            crate::agent_pco_titles::dry_run(rt, t, args).await
        }
        _ => err("That is not a Planning Center plan step."),
    }
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    preview: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    match tool {
        REORDER => reorder_execute(rt, args, preview, run).await,
        ADD => add_execute(rt, args, preview, run).await,
        RESTORE => restore_execute(rt, args, preview, run).await,
        t if crate::agent_pco_notes::STEPS.contains(&t) => {
            crate::agent_pco_notes::execute(rt, t, args, preview, run).await
        }
        t if crate::agent_pco_titles::STEPS.contains(&t) => {
            crate::agent_pco_titles::execute(rt, t, args, preview, run).await
        }
        _ => err("That is not a Planning Center plan step."),
    }
}
