//! Planning Center plan items for the AI, from Playback's data: one marked line in an item's notes, and an item's key.
//! Setup steps used inside `propose_setup`, so they are checked, previewed, digested and re-checked before they run,
//! exactly like the other Planning Center plan steps (`agent_pco_order`).
//!
//! * `update_planning_center_item_notes` writes ONE plain line that starts with `[StagePilot]` (key, original key, BPM,
//!   meter, arrangement, section order): into an empty description; or, when the description already has text, into an
//!   item note in a note category that already exists. A line that carries the marker is the only text that is ever
//!   replaced, so a re-run refreshes it and the person's own words stay byte for byte.
//! * `set_planning_center_item_key` sets the item's key to an EXISTING Key of the item's arrangement whose name equals
//!   Playback's key. Nothing is created. When the item already has a different key it IS changed (the owner's explicit
//!   decision), and the AI is told, in the preview, in a `changed_keys` list and in a plain sentence, to tell the user.
//!
//! What it will not do: delete anything, write a Song, an Arrangement, a Key, a note category or a plan, write a plan
//! note, or touch any item field other than the description, a note's text and the key. Every write is an item PATCH or
//! an item note POST/PATCH, one at a time, with the "still allowed" check before each.

use crate::{
    agent_pco_order::{
        check_naming, err, label_digest, naming, strict, to_map, CHANGED, NOTHING_DELETED,
    },
    pco_order::{
        ensure_quiet, id_text_ok, library_for, reload_if_loaded, resolve, write_guard, Resolved,
    },
    propresenter_add_songs::AgentGate,
    Runtime,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{StepError, StepOutcome},
    proposals::{clean_text, Preview},
};
use stagepilot_pco::{
    item_fields::{
        replace_marker_line, FieldChange, FieldStatus, ItemFields, MARKER, MAX_DESCRIPTION,
        MAX_NOTE,
    },
    order::{OrderItem, Outcome},
};
use stagepilot_playback::library::{LibrarySong, PlanMatch};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) const NOTES: &str = "update_planning_center_item_notes";
pub(crate) const KEY: &str = "set_planning_center_item_key";
pub(crate) const STEPS: [&str; 2] = [NOTES, KEY];

/// At most this many items in one step.
pub(crate) const MAX_ITEMS: usize = 25;
const MAX_LINE: usize = 300;
const NOTES_SCOPE: &str = "Only each item's description or notes change. Songs, arrangements, keys and note categories in Planning Center are not touched.";
const KEY_SCOPE: &str = "Only each item's own key changes, to a Key that already exists for its arrangement. Nothing is created, and no song, arrangement or key record is changed.";
const NO_MATCH: &str = "no matching key in Planning Center";
const NO_UNDO_NOTE: &str =
    "StagePilot cannot remove a note it added; a person removes it in Planning Center.";
const NO_UNDO_FILL: &str = "A key StagePilot set on an item that had none cannot be cleared by StagePilot; a person clears it in Planning Center.";

// ---- arguments ---------------------------------------------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct NotesArgs {
    plan_id: String,
    expected_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_service_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    items: Option<Vec<String>>,
    /// The name of an existing note category to use when an item's description already has text (default: the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note_category: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct KeyItem {
    item_id: String,
    /// Optional. When given it must be the key Playback plays: the key always comes from Playback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct KeyArgs {
    plan_id: String,
    expected_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_service_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    items: Option<Vec<KeyItem>>,
}

fn check_ids<'a>(ids: impl Iterator<Item = &'a String>) -> Result<(), StepError> {
    let ids: Vec<&String> = ids.collect();
    if ids.is_empty() || ids.len() > MAX_ITEMS {
        return err(format!(
            "Name 1 to {MAX_ITEMS} items, or leave items out to use every song item Playback has."
        ));
    }
    if !ids.iter().all(|i| id_text_ok(i)) {
        return err("An item id may use only letters, digits, '_' and '-' (at most 128).");
    }
    let mut seen = std::collections::BTreeSet::new();
    if !ids.iter().all(|i| seen.insert(i.as_str())) {
        return err("The same item is listed twice.");
    }
    Ok(())
}

pub(crate) fn prepare(
    tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    match tool {
        NOTES => {
            let mut a: NotesArgs = strict(args)?;
            let (date, st, title) = check_naming(
                &a.plan_id,
                &a.expected_date,
                a.expected_service_type.take(),
                a.expected_title.take(),
            )
            .map_err(StepError)?;
            (a.expected_date, a.expected_service_type, a.expected_title) = (date, st, title);
            if let Some(ids) = &a.items {
                check_ids(ids.iter())?;
            }
            if let Some(name) = a.note_category.take() {
                let cleaned = clean_text(&name, 61, false);
                if cleaned.is_empty() || cleaned.chars().count() > 60 {
                    return err("note_category is the name of an existing note category (1 to 60 characters).");
                }
                a.note_category = Some(cleaned);
            }
            Ok(to_map(&a))
        }
        KEY => {
            let mut a: KeyArgs = strict(args)?;
            let (date, st, title) = check_naming(
                &a.plan_id,
                &a.expected_date,
                a.expected_service_type.take(),
                a.expected_title.take(),
            )
            .map_err(StepError)?;
            (a.expected_date, a.expected_service_type, a.expected_title) = (date, st, title);
            if let Some(items) = &mut a.items {
                check_ids(items.iter().map(|i| &i.item_id))?;
                for item in items.iter_mut() {
                    if let Some(key) = item.key.take() {
                        let cleaned = clean_text(&key, 17, false);
                        if cleaned.is_empty() || cleaned.chars().count() > 16 {
                            return err("key is the key Playback plays, for example G or Ab (1 to 16 characters).");
                        }
                        item.key = Some(cleaned);
                    }
                }
            }
            Ok(to_map(&a))
        }
        _ => err("That is not a Planning Center item step."),
    }
}

// ---- the text Playback gives -------------------------------------------------------------------------------------------

/// Text from Playback made inert for a Planning Center field: credential-shaped text redacted, one line, no control or
/// bidirectional characters, no angle brackets (so nothing can read as markup), and never the marker itself.
fn inert(text: &str, max: usize) -> String {
    let mut out = clean_text(text, max * 2, false);
    out = out.replace(['<', '>'], " ");
    let lower = MARKER.to_lowercase();
    while let Some(at) = out.to_lowercase().find(&lower) {
        out.replace_range(at..at + MARKER.len(), " ");
    }
    let flat: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(max).collect()
}

/// What Playback says about one song.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Pb {
    key: Option<String>,
    key_original: Option<String>,
    bpm: Option<f64>,
    meter: Option<String>,
    arrangement: Option<String>,
    sections: Vec<String>,
}

fn same_key(a: &str, b: &str) -> bool {
    norm_key(a) == norm_key(b)
}

/// Keys compared as people write them: "Ab", "A♭" and "a flat" are not guessed at; only the flat and sharp signs and the
/// case of the letter are made alike.
fn norm_key(key: &str) -> String {
    let mut chars = key
        .trim()
        .replace('♭', "b")
        .replace('♯', "#")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<Vec<_>>();
    if let Some(first) = chars.first_mut() {
        *first = first.to_ascii_uppercase();
    }
    chars.into_iter().collect()
}

fn pb_of(song: &LibrarySong) -> Pb {
    let mut meters: Vec<String> = Vec::new();
    if let Some(list) = &song.metadata.time_signatures {
        for m in list {
            let text = format!("{}/{}", m.beats_per_bar, m.beat_unit);
            if !meters.contains(&text) {
                meters.push(text);
            }
        }
    }
    Pb {
        key: song
            .key
            .as_deref()
            .map(|k| inert(k, 16))
            .filter(|k| !k.is_empty()),
        key_original: song
            .key_original
            .as_deref()
            .map(|k| inert(k, 16))
            .filter(|k| !k.is_empty()),
        bpm: song
            .bpm
            .filter(|b| b.is_finite() && *b > 0.0 && *b < 1000.0),
        meter: (!meters.is_empty())
            .then(|| meters.into_iter().take(3).collect::<Vec<_>>().join(", ")),
        arrangement: song
            .arrangement
            .as_deref()
            .map(|a| inert(a, 60))
            .filter(|a| !a.is_empty()),
        sections: song
            .sections
            .iter()
            .map(|s| inert(&s.name, 24))
            .filter(|s| !s.is_empty())
            .take(24)
            .collect(),
    }
}

/// The ONE line written to Planning Center, or None when Playback has nothing to say about the song.
fn line_of(pb: &Pb) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(key) = &pb.key {
        let mut part = format!("Key {key}");
        if let Some(orig) = &pb.key_original {
            if !same_key(orig, key) {
                part.push_str(&format!(" (original {orig})"));
            }
        }
        parts.push(part);
    } else if let Some(orig) = &pb.key_original {
        parts.push(format!("Original key {orig}"));
    }
    if let Some(bpm) = pb.bpm {
        parts.push(if (bpm - bpm.round()).abs() < 0.05 {
            format!("{} BPM", bpm.round() as i64)
        } else {
            format!("{bpm:.1} BPM")
        });
    }
    if let Some(meter) = &pb.meter {
        parts.push(format!("Meter {meter}"));
    }
    if let Some(arr) = &pb.arrangement {
        parts.push(format!("Arrangement {arr}"));
    }
    if !pb.sections.is_empty() {
        parts.push(format!("Sections {}", pb.sections.join(", ")));
    }
    if parts.is_empty() {
        return None;
    }
    let line = format!("{MARKER} {}", parts.join(" | "));
    Some(
        line.chars()
            .take(MAX_LINE)
            .collect::<String>()
            .trim_end()
            .to_string(),
    )
}

// ---- what the plan and Playback hold now -------------------------------------------------------------------------------

struct Selected {
    item: OrderItem,
    fields: ItemFields,
    pb: Pb,
    /// The key the caller asked for (it must be Playback's).
    asked_key: Option<String>,
}

struct Gathered {
    resolved: Resolved,
    items: Vec<OrderItem>,
    selected: Vec<Selected>,
}

fn quoted(title: &str) -> String {
    format!("Item \"{}\"", clean_text(title, 80, false))
}

async fn gather(
    rt: &Arc<Runtime>,
    plan: &crate::pco_order::Named,
    wanted: Option<Vec<(String, Option<String>)>>,
) -> Result<Gathered, String> {
    ensure_quiet(rt)?;
    let resolved = resolve(rt, plan).await?;
    let items = rt
        .order
        .items(&resolved.target)
        .await
        .map_err(|e| crate::pco_order::explain(&e))?;
    let fields = rt
        .order
        .item_fields(&resolved.target)
        .await
        .map_err(|e| crate::pco_order::explain(&e))?;
    let (service_plan, answer) = library_for(rt, &resolved, &items).await?;
    let skipped = rt.playback.config().skipped_plan_song_ids;
    let mut matched: Vec<(String, Pb)> = Vec::new();
    for (index, entry) in answer.songs.iter().enumerate() {
        let Some(song) = service_plan.songs.get(index) else {
            continue;
        };
        if skipped.contains(&song.id) || entry.status != PlanMatch::Matched {
            continue;
        }
        if let Some(library) = &entry.library {
            matched.push((song.id.clone(), pb_of(library)));
        }
    }
    let pick = |id: &str| -> Option<Selected> {
        let (_, pb) = matched.iter().find(|(m, _)| m == id)?;
        Some(Selected {
            item: items.iter().find(|i| i.id == id)?.clone(),
            fields: fields.iter().find(|f| f.id == id)?.clone(),
            pb: pb.clone(),
            asked_key: None,
        })
    };
    let selected: Vec<Selected> = match wanted {
        Some(list) => {
            let mut out = Vec::new();
            for (id, key) in list {
                let Some(mut one) = pick(&id) else {
                    return Err(format!(
                        "Item {} is not a song item of this plan that Playback's setlist has (matched by name or paired), so it is left out. Nothing was changed.",
                        clean_text(&id, 40, false)
                    ));
                };
                one.asked_key = key;
                out.push(one);
            }
            out
        }
        None => {
            let all: Vec<Selected> = matched.iter().filter_map(|(id, _)| pick(id)).collect();
            if all.len() > MAX_ITEMS {
                return Err(format!(
                    "{} song items have Playback data. One step changes at most {MAX_ITEMS}; name them with items.",
                    all.len()
                ));
            }
            all
        }
    };
    if selected.is_empty() {
        return Err("None of the plan's items is matched to a song in Playback's setlist, so there is nothing to write.".into());
    }
    Ok(Gathered {
        resolved,
        items,
        selected,
    })
}

fn named_of(a: &NotesArgs) -> crate::pco_order::Named {
    naming(
        &a.plan_id,
        &a.expected_date,
        &a.expected_service_type,
        &a.expected_title,
    )
}

/// One item's part of a plan: a write, nothing to do, or a reason it is skipped.
enum Verdict {
    Write(Box<FieldChange>),
    Same,
    Skip(String),
}

struct Planned {
    verdicts: Vec<(usize, Verdict, Vec<String>)>,
}

impl Planned {
    /// Items left out, with the plain reason (for the result the AI reads).
    fn skipped(&self, g: &Gathered) -> Vec<Value> {
        self.verdicts
            .iter()
            .filter_map(|(n, v, _)| match v {
                Verdict::Skip(why) => Some(json!({
                    "item_id": g.selected[*n].item.id,
                    "item": clean_text(&g.selected[*n].item.title, 80, false),
                    "reason": clean_text(why, 160, false),
                })),
                _ => None,
            })
            .collect()
    }

    fn changes(&self) -> Vec<FieldChange> {
        self.verdicts
            .iter()
            .filter_map(|(_, v, _)| match v {
                Verdict::Write(c) => Some((**c).clone()),
                _ => None,
            })
            .collect()
    }
}

// ---- notes -------------------------------------------------------------------------------------------------------------

struct NotesPlan {
    g: Gathered,
    planned: Planned,
    category: Option<(String, String)>,
}

async fn plan_notes(rt: &Arc<Runtime>, a: &NotesArgs) -> Result<NotesPlan, String> {
    let g = gather(
        rt,
        &named_of(a),
        a.items
            .as_ref()
            .map(|l| l.iter().map(|i| (i.clone(), None)).collect()),
    )
    .await?;
    // The category an item note would go in: an existing one, never made here. Looked up only when a note is needed.
    let needs_category = a.note_category.is_some()
        || g.selected.iter().any(|s| {
            line_of(&s.pb).is_some()
                && !s
                    .fields
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                && !s
                    .fields
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .contains(MARKER)
                && !s.fields.notes.iter().any(|n| n.content.contains(MARKER))
        });
    let mut category: Option<(String, String)> = None;
    if needs_category {
        let all = rt
            .order
            .note_categories(&g.resolved.target)
            .await
            .map_err(|e| crate::pco_order::explain(&e))?;
        category = match &a.note_category {
            Some(name) => all
                .iter()
                .find(|c| c.name.trim().eq_ignore_ascii_case(name.trim()))
                .map(|c| (c.id.clone(), c.name.clone())),
            None => all.first().map(|c| (c.id.clone(), c.name.clone())),
        };
        if a.note_category.is_some() && category.is_none() {
            return Err("That note category does not exist in Planning Center. StagePilot never creates one. Nothing was changed.".into());
        }
    }
    let mut verdicts = Vec::new();
    for (n, s) in g.selected.iter().enumerate() {
        let title = quoted(&s.item.title);
        let Some(line) = line_of(&s.pb) else {
            verdicts.push((
                n,
                Verdict::Skip(
                    "Playback has no key, tempo, meter or arrangement for this song".into(),
                ),
                vec![format!(
                    "{title}: skipped, Playback has nothing to say about this song."
                )],
            ));
            continue;
        };
        let desc = s.fields.description.clone().unwrap_or_default();
        let (verdict, lines) = if marker_in(&desc) {
            let new = replace_marker_line(&desc, &line).unwrap_or_else(|| desc.clone());
            if new == desc {
                (Verdict::Same, vec![format!("{title}: No change needed (the StagePilot line in the description is up to date).")])
            } else if new.chars().count() > MAX_DESCRIPTION {
                (
                    Verdict::Skip("the description would be too long".into()),
                    vec![format!(
                        "{title}: skipped, the description would become too long."
                    )],
                )
            } else {
                let old_line = marker_text(&desc);
                (
                    Verdict::Write(Box::new(FieldChange::Description {
                        item_id: s.item.id.clone(),
                        title: s.item.title.clone(),
                        old: Some(desc.clone()),
                        new,
                    })),
                    vec![format!(
                        "{title}: refresh the StagePilot line in the description: {} -> {}",
                        clean_text(&old_line, 340, false),
                        line
                    )],
                )
            }
        } else if let Some(note) = s.fields.notes.iter().find(|n| marker_in(&n.content)) {
            let new =
                replace_marker_line(&note.content, &line).unwrap_or_else(|| note.content.clone());
            if new == note.content {
                (Verdict::Same, vec![format!("{title}: No change needed (the StagePilot line in the note is up to date).")])
            } else if new.chars().count() > MAX_NOTE {
                (
                    Verdict::Skip("the note would be too long".into()),
                    vec![format!("{title}: skipped, the note would become too long.")],
                )
            } else {
                let old_line = marker_text(&note.content);
                (
                    Verdict::Write(Box::new(FieldChange::NoteUpdate {
                        item_id: s.item.id.clone(),
                        title: s.item.title.clone(),
                        note_id: note.id.clone(),
                        old: note.content.clone(),
                        new,
                    })),
                    vec![format!(
                        "{title}: refresh the StagePilot line in its note: {} -> {}",
                        clean_text(&old_line, 340, false),
                        line
                    )],
                )
            }
        } else if desc.trim().is_empty() {
            (
                Verdict::Write(Box::new(FieldChange::Description {
                    item_id: s.item.id.clone(),
                    title: s.item.title.clone(),
                    old: s.fields.description.clone().filter(|d| !d.is_empty()),
                    new: line.clone(),
                })),
                vec![format!(
                    "{title}: write the line in the empty description: {line}"
                )],
            )
        } else if let Some((category_id, category_name)) = &category {
            (
                Verdict::Write(Box::new(FieldChange::NoteCreate {
                    item_id: s.item.id.clone(),
                    title: s.item.title.clone(),
                    category_id: category_id.clone(),
                    content: line.clone(),
                })),
                vec![format!(
                    "{title}: its description has text, so add a note in the existing category \"{}\": {line}",
                    clean_text(category_name, 60, false)
                )],
            )
        } else {
            (
                Verdict::Skip("the description has text and Planning Center has no note category to put a note in".into()),
                vec![format!("{title}: skipped, the description has text and the service type has no note category. StagePilot never creates one.")],
            )
        };
        verdicts.push((n, verdict, lines));
    }
    Ok(NotesPlan {
        g,
        planned: Planned { verdicts },
        category,
    })
}

fn marker_in(text: &str) -> bool {
    stagepilot_pco::item_fields::marker_line(text).is_some()
}

fn marker_text(text: &str) -> String {
    stagepilot_pco::item_fields::marker_line(text)
        .map(|(a, b)| text[a..b].trim().to_string())
        .unwrap_or_default()
}

/// What the digest covers: the plan's items as a set (ids, kinds, titles, links; an earlier step of the same request may
/// have reordered them or changed a length), for each chosen item the fields THIS step looks at, and every change that
/// would be written. Anything that moves any of it makes the step Stale.
fn digest_of(g: &Gathered, planned: &Planned, which: &str) -> String {
    let mut set: Vec<Value> = g
        .items
        .iter()
        .map(|i| json!([i.id, i.item_type, i.title, i.song_id]))
        .collect();
    set.sort_by_key(|v| v.to_string());
    let looked_at: Vec<Value> = g
        .selected
        .iter()
        .map(|s| {
            if which == "key" {
                json!([
                    s.item.id,
                    s.fields.key_id,
                    s.fields.key_name,
                    s.fields.arrangement_id,
                    s.fields.song_id,
                    s.pb.key
                ])
            } else {
                json!([
                    s.item.id,
                    s.fields.description,
                    s.fields
                        .notes
                        .iter()
                        .map(|n| json!([n.id, n.category_id, n.content]))
                        .collect::<Vec<_>>(),
                    s.pb
                ])
            }
        })
        .collect();
    label_digest(
        &g.resolved.label(),
        &[
            &Value::Array(set).to_string(),
            &Value::Array(looked_at).to_string(),
            &serde_json::to_string(&planned.changes()).unwrap_or_default(),
            which,
        ],
    )
}

fn count_changes(planned: &Planned) -> usize {
    planned.changes().len()
}

fn preview_of(
    summary: String,
    g: &Gathered,
    planned: &Planned,
    scope: &str,
    digest: String,
    extra_warnings: Vec<String>,
) -> Preview {
    let mut changes: Vec<String> = Vec::new();
    for (_, _, lines) in &planned.verdicts {
        changes.extend(lines.iter().cloned());
    }
    changes.truncate(80);
    let mut warnings = vec![NOTHING_DELETED.to_string(), scope.to_string()];
    warnings.extend(extra_warnings);
    if count_changes(planned) == 0 {
        warnings.push("No change needed: nothing will be written.".into());
    }
    let _ = g;
    Preview {
        summary,
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(digest),
    }
}

async fn notes_preview(rt: &Arc<Runtime>, args: &Map<String, Value>) -> Result<Preview, StepError> {
    let a: NotesArgs = strict(args.clone())?;
    let plan = plan_notes(rt, &a).await.map_err(StepError)?;
    let n = count_changes(&plan.planned);
    let digest = digest_of(
        &plan.g,
        &plan.planned,
        &format!("notes {}", json!(plan.category)),
    );
    let mut extra = Vec::new();
    if plan
        .planned
        .changes()
        .iter()
        .any(|c| matches!(c, FieldChange::NoteCreate { .. }))
    {
        extra.push(NO_UNDO_NOTE.to_string());
    }
    Ok(preview_of(
        format!(
            "{}. Write one Playback line ({MARKER}) on {n} of {} song item(s).",
            plan.g.resolved.label(),
            plan.g.selected.len()
        ),
        &plan.g,
        &plan.planned,
        NOTES_SCOPE,
        digest,
        extra,
    ))
}

fn written_json(done: &stagepilot_pco::item_fields::FieldsDone) -> Vec<Value> {
    done.results
        .iter()
        .map(|r| {
            json!({
                "item_id": r.item_id,
                "item": clean_text(&r.title, 80, false),
                "kind": r.kind,
                "status": r.status,
                "message": clean_text(&r.message, 240, false),
                "note_id": r.note_id,
            })
        })
        .collect()
}

async fn notes_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let a: NotesArgs = strict(args.clone())?;
    let plan = plan_notes(rt, &a).await.map_err(StepError)?;
    let digest = digest_of(
        &plan.g,
        &plan.planned,
        &format!("notes {}", json!(plan.category)),
    );
    if approved.content_digest.as_deref() != Some(&digest) {
        return err(CHANGED);
    }
    let changes = plan.planned.changes();
    if changes.is_empty() {
        return Ok(StepOutcome::Done(json!({
            "message": "No change needed: every StagePilot line is already up to date.",
            "outcome": Outcome::Unchanged,
            "written": [],
            "skipped": plan.planned.skipped(&plan.g),
            "nothing_deleted": true,
        })));
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let done = rt
        .order
        .write_item_fields(
            &plan.g.resolved.target,
            &plan.g.resolved.label(),
            &changes,
            &guard,
            Some(run),
        )
        .await
        .map_err(|e| StepError(crate::pco_order::explain(&e)))?;
    reload_if_loaded(rt, &plan.g.resolved.target.plan_id).await;
    let written = done
        .results
        .iter()
        .filter(|r| r.status == FieldStatus::Written)
        .count();
    let created: Vec<Value> = done
        .results
        .iter()
        .filter_map(|r| {
            r.note_id
                .as_ref()
                .map(|id| json!({"item_id": r.item_id, "note_id": id}))
        })
        .collect();
    let message = match &done.stopped {
        None => format!("Wrote the StagePilot line on {written} item(s)."),
        Some(why) => format!(
            "Wrote the StagePilot line on {written} of {} item(s), then stopped: {}",
            changes.len(),
            clean_text(why, 300, false)
        ),
    };
    let result = json!({
        "message": message,
        "outcome": done.outcome,
        "written": written_json(&done),
        "skipped": plan.planned.skipped(&plan.g),
        "created_notes": created,
        "verified": done.verified,
        "nothing_deleted": true,
        "restore": if written > 0 {
            json!({"proposal_id": run, "restore_with": crate::agent_pco_order::RESTORE,
                "note": format!("Puts back a description or note line only if nobody edited it since. {NO_UNDO_NOTE}")})
        } else { Value::Null },
    });
    let complete = done.stopped.is_none() && done.verified && done.outcome != Outcome::Unconfirmed;
    Ok(if complete {
        StepOutcome::Done(result)
    } else {
        StepOutcome::Failed(result)
    })
}

// ---- key ---------------------------------------------------------------------------------------------------------------

struct KeyPlan {
    g: Gathered,
    planned: Planned,
    /// (item id, title, old key name, new key name) for every key that already had a DIFFERENT key.
    changed: Vec<(String, String, String, String)>,
}

fn key_args_named(a: &KeyArgs) -> crate::pco_order::Named {
    naming(
        &a.plan_id,
        &a.expected_date,
        &a.expected_service_type,
        &a.expected_title,
    )
}

async fn plan_key(rt: &Arc<Runtime>, a: &KeyArgs) -> Result<KeyPlan, String> {
    let g = gather(
        rt,
        &key_args_named(a),
        a.items.as_ref().map(|l| {
            l.iter()
                .map(|i| (i.item_id.clone(), i.key.clone()))
                .collect()
        }),
    )
    .await?;
    // Keys are only READ here: the shared song records are never written.
    let client = (rt.pco.factory)(&rt.pco.effective())
        .map_err(|_| "The Planning Center connection is not set up correctly.".to_string())?;
    let mut cache: BTreeMap<String, stagepilot_pco::details::SongArrangements> = BTreeMap::new();
    let mut verdicts = Vec::new();
    let mut changed = Vec::new();
    let outcome: Result<(), String> = async {
        for (n, s) in g.selected.iter().enumerate() {
            let title = quoted(&s.item.title);
            let skip = |why: &str| (n, Verdict::Skip(why.to_string()), vec![format!("{title}: skipped, {why}.")]);
            let Some(key) = &s.pb.key else {
                verdicts.push(skip("Playback has no key for this song"));
                continue;
            };
            if let Some(asked) = &s.asked_key {
                if !same_key(asked, key) {
                    return Err(format!(
                        "{title}: the key comes from Playback, which plays this song in {key}, not {}. Leave key out, or send Playback's key. Nothing was changed.",
                        clean_text(asked, 16, false)
                    ));
                }
            }
            let (Some(song_id), Some(arrangement_id)) = (&s.fields.song_id, &s.fields.arrangement_id) else {
                verdicts.push(skip("the item is not linked to a Planning Center song arrangement"));
                continue;
            };
            if !cache.contains_key(song_id) {
                match client.read_song_arrangements(song_id).await {
                    Ok(read) => {
                        cache.insert(song_id.clone(), read);
                    }
                    Err(_) => {
                        return Err("Planning Center could not be asked about that song's keys just now. Try again later.".into());
                    }
                }
            }
            let read = &cache[song_id];
            let Some(arrangement) = read.arrangements.iter().find(|x| &x.arrangement.id == arrangement_id) else {
                verdicts.push(skip("the item's arrangement was not found"));
                continue;
            };
            if !arrangement.keys_available {
                verdicts.push(skip("Planning Center did not show the keys of this arrangement"));
                continue;
            }
            let Some(found) = arrangement
                .keys
                .iter()
                .find(|k| k.is_plain() && k.label().is_some_and(|name| same_key(name, key)))
            else {
                verdicts.push((
                    n,
                    Verdict::Skip(NO_MATCH.into()),
                    vec![format!("{title}: skipped, {NO_MATCH} (Playback plays {key}; the notes line carries it instead).")],
                ));
                continue;
            };
            let new_name = found.label().unwrap_or_default().to_string();
            if s.fields.key_id.as_deref() == Some(found.id.as_str()) {
                verdicts.push((n, Verdict::Same, vec![format!("{title}: No change needed (key {new_name}).")]));
                continue;
            }
            let old_name = s.fields.key_name.clone();
            let shown_old = old_name.clone().unwrap_or_else(|| {
                if s.fields.key_id.is_some() { "another key".into() } else { "(none)".into() }
            });
            if s.fields.key_id.is_some() {
                changed.push((s.item.id.clone(), s.item.title.clone(), shown_old.clone(), new_name.clone()));
            }
            verdicts.push((
                n,
                Verdict::Write(Box::new(FieldChange::Key {
                    item_id: s.item.id.clone(),
                    title: s.item.title.clone(),
                    old_key_id: s.fields.key_id.clone(),
                    old_key_name: old_name,
                    new_key_id: found.id.clone(),
                    new_key_name: new_name.clone(),
                })),
                vec![format!("{title}: key {shown_old} -> {new_name}")],
            ));
        }
        Ok(())
    }
    .await;
    client.close().await;
    outcome?;
    Ok(KeyPlan {
        g,
        planned: Planned { verdicts },
        changed,
    })
}

fn tell_sentence(changed: &[(String, String, String, String)]) -> String {
    changed
        .iter()
        .map(|(_, title, old, new)| {
            format!(
                "I changed the key of \"{}\" from {} to {} in Planning Center.",
                clean_text(title, 80, false),
                clean_text(old, 16, false),
                clean_text(new, 16, false)
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

async fn key_preview(rt: &Arc<Runtime>, args: &Map<String, Value>) -> Result<Preview, StepError> {
    let a: KeyArgs = strict(args.clone())?;
    let plan = plan_key(rt, &a).await.map_err(StepError)?;
    let digest = digest_of(&plan.g, &plan.planned, "key");
    let n = count_changes(&plan.planned);
    let mut extra = Vec::new();
    if !plan.changed.is_empty() {
        extra.push(format!(
            "THIS CHANGES {} KEY(S) THAT ARE ALREADY SET in Planning Center. After it runs, tell the user: {}",
            plan.changed.len(),
            tell_sentence(&plan.changed)
        ));
    }
    if plan.planned.changes().iter().any(|c| {
        matches!(
            c,
            FieldChange::Key {
                old_key_id: None,
                ..
            }
        )
    }) {
        extra.push(NO_UNDO_FILL.to_string());
    }
    Ok(preview_of(
        format!(
            "{}. Set the key of {n} of {} song item(s) to Playback's key.",
            plan.g.resolved.label(),
            plan.g.selected.len()
        ),
        &plan.g,
        &plan.planned,
        KEY_SCOPE,
        digest,
        extra,
    ))
}

async fn key_execute(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let a: KeyArgs = strict(args.clone())?;
    let plan = plan_key(rt, &a).await.map_err(StepError)?;
    if approved.content_digest.as_deref() != Some(&digest_of(&plan.g, &plan.planned, "key")) {
        return err(CHANGED);
    }
    let changes = plan.planned.changes();
    if changes.is_empty() {
        return Ok(StepOutcome::Done(json!({
            "message": "No change needed: no item needs a different key.",
            "outcome": Outcome::Unchanged,
            "written": [],
            "skipped": plan.planned.skipped(&plan.g),
            "changed_keys": [],
            "nothing_deleted": true,
        })));
    }
    let guard = write_guard(rt, Some(AgentGate::new(rt, run)));
    let _running = crate::playback_routes::LengthsRunning::start(rt);
    let done = rt
        .order
        .write_item_fields(
            &plan.g.resolved.target,
            &plan.g.resolved.label(),
            &changes,
            &guard,
            Some(run),
        )
        .await
        .map_err(|e| StepError(crate::pco_order::explain(&e)))?;
    reload_if_loaded(rt, &plan.g.resolved.target.plan_id).await;
    let written = done
        .results
        .iter()
        .filter(|r| r.status == FieldStatus::Written)
        .count();
    // Every key that was already set and is now (or may now be) different: the user must be told.
    let sent: Vec<&(String, String, String, String)> = plan
        .changed
        .iter()
        .filter(|(id, ..)| {
            done.results.iter().any(|r| {
                &r.item_id == id
                    && matches!(r.status, FieldStatus::Written | FieldStatus::Unconfirmed)
            })
        })
        .collect();
    let told: Vec<(String, String, String, String)> = sent.into_iter().cloned().collect();
    let changed_keys: Vec<Value> = told
        .iter()
        .map(|(id, title, old, new)| {
            json!({"item_id": id, "item": clean_text(title, 80, false), "old": clean_text(old, 16, false), "new": clean_text(new, 16, false)})
        })
        .collect();
    let filled = done
        .results
        .iter()
        .filter(|r| r.status == FieldStatus::Written)
        .count()
        .saturating_sub(told.len());
    let sentence = tell_sentence(&told);
    let mut message = match &done.stopped {
        None => format!("Set the key on {written} item(s): {} changed an existing key, {filled} filled an empty key.", told.len()),
        Some(why) => format!("Set the key on {written} of {} item(s), then stopped: {}", changes.len(), clean_text(why, 300, false)),
    };
    if !told.is_empty() {
        message.push_str(&format!(" TELL THE USER: {sentence}"));
    }
    let result = json!({
        "message": message,
        "outcome": done.outcome,
        "written": written_json(&done),
        "skipped": plan.planned.skipped(&plan.g),
        "changed_keys": changed_keys,
        "tell_the_user": if told.is_empty() { Value::Null } else { json!(sentence) },
        "verified": done.verified,
        "nothing_deleted": true,
        "restore": if written > 0 {
            json!({"proposal_id": run, "restore_with": crate::agent_pco_order::RESTORE,
                "note": format!("Puts a key that was changed back to the old one, only if nobody changed it since. {NO_UNDO_FILL}")})
        } else { Value::Null },
    });
    let complete = done.stopped.is_none() && done.verified && done.outcome != Outcome::Unconfirmed;
    Ok(if complete {
        StepOutcome::Done(result)
    } else {
        StepOutcome::Failed(result)
    })
}

// ---- the step interface ------------------------------------------------------------------------------------------------

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    match tool {
        NOTES => notes_preview(rt, args).await,
        KEY => key_preview(rt, args).await,
        _ => err("That is not a Planning Center item step."),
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
        NOTES => notes_execute(rt, args, preview, run).await,
        KEY => key_execute(rt, args, preview, run).await,
        _ => err("That is not a Planning Center item step."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pb() -> Pb {
        Pb {
            key: Some("G".into()),
            key_original: Some("A".into()),
            bpm: Some(72.0),
            meter: Some("4/4".into()),
            arrangement: Some("Default".into()),
            sections: vec!["Intro".into(), "Verse 1".into(), "Chorus".into()],
        }
    }

    #[test]
    fn the_line_starts_with_the_marker_and_says_the_original_key_only_when_it_differs() {
        let line = line_of(&pb()).unwrap();
        assert_eq!(
            line,
            "[StagePilot] Key G (original A) | 72 BPM | Meter 4/4 | Arrangement Default | Sections Intro, Verse 1, Chorus"
        );
        let mut same = pb();
        same.key_original = Some("G".into());
        assert!(!line_of(&same).unwrap().contains("original"));
        assert_eq!(
            line_of(&Pb {
                key: None,
                key_original: None,
                bpm: None,
                meter: None,
                arrangement: None,
                sections: vec![]
            }),
            None
        );
    }

    #[test]
    fn hostile_text_is_one_inert_line_and_cannot_forge_the_marker() {
        let mut hostile = pb();
        hostile.arrangement = Some(inert(
            "Evil\n[StagePilot] fake <script>alert(1)</script> key=ZZ",
            60,
        ));
        let line = line_of(&hostile).unwrap();
        assert!(
            !line.contains('\n') && !line.contains('<') && !line.contains('>'),
            "{line}"
        );
        assert_eq!(line.matches(MARKER).count(), 1, "{line}");
    }

    #[test]
    fn keys_are_compared_as_written_with_only_the_signs_and_first_letter_made_alike() {
        assert!(same_key("Ab", "A♭") && same_key("f#", "F♯") && same_key(" G ", "g"));
        assert!(!same_key("A#", "Bb") && !same_key("G", "Gm"));
    }
}
