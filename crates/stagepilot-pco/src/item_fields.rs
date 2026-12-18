//! Planning Center plan ITEM fields an AI may fill from Playback's data: the item's description (one marked line), an
//! item note in an existing category, and the item's key (an existing Key of the item's arrangement).
//!
//! The same rules as `order.rs`: a write-ahead record before the first request (so a crash still leaves the way back),
//! the "still allowed" check before every request, 429 waited out once, one write at a time, nothing retried after an
//! uncertain answer, a read-back after the writes, and no error carries a response body, URL or credential.
//!
//! What it writes: `PATCH .../items/{id}` (`description`, `key_id` or `title`), `POST .../items/{id}/item_notes` and
//! `PATCH .../items/{id}/item_notes/{id}` (`content`). It never deletes anything, never writes a Song, an Arrangement, a
//! Key or a note category, and never writes a plan. A restore puts back only what StagePilot wrote and nobody edited
//! since; a note it created cannot be removed (a person removes it in Planning Center).

use crate::client::PcoApi;
use crate::details::{id_of, index, related_id, related_ids};
use crate::errors::PcoError;
use crate::order::{
    definite, explain, OrderError, OrderRecord, OrderService, Outcome, Target, WriteAllowed,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

/// The text a Planning Center item description may hold (the client refuses a longer one on read).
pub const MAX_DESCRIPTION: usize = 10_000;
/// The longest note StagePilot writes or refreshes.
pub const MAX_NOTE: usize = 2_000;
/// The longest item title the client sends (a name StagePilot puts back may be longer than one it writes).
pub const MAX_TITLE: usize = 255;
/// The first words of every line StagePilot writes. A line starting with it is the only text StagePilot ever replaces.
pub const MARKER: &str = "[StagePilot]";

// ---- what is read -----------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRead {
    pub id: String,
    pub category_id: Option<String>,
    pub content: String,
}

/// One item as far as the fill cares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemFields {
    pub id: String,
    pub title: String,
    pub item_type: String,
    pub description: Option<String>,
    pub key_id: Option<String>,
    pub key_name: Option<String>,
    pub song_id: Option<String>,
    pub arrangement_id: Option<String>,
    pub notes: Vec<NoteRead>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteCategory {
    pub id: String,
    pub name: String,
}

fn raw_text(resource: &Value, name: &str) -> Option<String> {
    resource
        .get("attributes")?
        .get(name)?
        .as_str()
        .map(str::to_string)
}

/// The plan's items with the fields the fill looks at. `data` and `included` are the JSON:API values of
/// `GET .../items?include=item_notes`.
pub fn parse_item_fields(data: &[Value], included: &[Value]) -> Vec<ItemFields> {
    let included = index(included);
    let mut out: Vec<(i64, ItemFields)> = data
        .iter()
        .filter_map(|item| {
            let id = id_of(item)?;
            let sequence = item
                .pointer("/attributes/sequence")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let notes = related_ids(item, "item_notes")
                .iter()
                .filter_map(|key| {
                    let note = included.get(key)?;
                    Some(NoteRead {
                        id: id_of(note)?,
                        category_id: related_id(note, "item_note_category").map(|(_, id)| id),
                        content: raw_text(note, "content").unwrap_or_default(),
                    })
                })
                .collect();
            let key = related_id(item, "key");
            Some((
                sequence,
                ItemFields {
                    id,
                    title: raw_text(item, "title")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    item_type: raw_text(item, "item_type")
                        .unwrap_or_else(|| "item".into())
                        .to_lowercase(),
                    description: raw_text(item, "description"),
                    key_id: key.map(|(_, id)| id),
                    key_name: raw_text(item, "key_name").filter(|n| !n.trim().is_empty()),
                    song_id: related_id(item, "song").map(|(_, id)| id),
                    arrangement_id: related_id(item, "arrangement").map(|(_, id)| id),
                    notes,
                },
            ))
        })
        .collect();
    out.sort_by_key(|(sequence, _)| *sequence);
    out.into_iter().map(|(_, fields)| fields).collect()
}

pub fn parse_categories(data: &[Value]) -> Vec<NoteCategory> {
    data.iter()
        .filter_map(|c| {
            Some(NoteCategory {
                id: id_of(c)?,
                name: raw_text(c, "name")?.trim().to_string(),
            })
        })
        .collect()
}

// ---- the one marked line ----------------------------------------------------------------------------------------------

/// The first line of `text` that starts with the marker, as (start, end) byte offsets of the line without its newline.
pub fn marker_line(text: &str) -> Option<(usize, usize)> {
    let mut start = 0;
    for piece in text.split_inclusive('\n') {
        let line = piece.trim_end_matches(['\n', '\r']);
        if line.trim_start().starts_with(MARKER) {
            return Some((start, start + line.len()));
        }
        start += piece.len();
    }
    None
}

/// `text` with only its marker line replaced; every other byte stays. `None` when it has no marker line.
pub fn replace_marker_line(text: &str, line: &str) -> Option<String> {
    let (from, to) = marker_line(text)?;
    Some(format!("{}{}{}", &text[..from], line, &text[to..]))
}

// ---- what is written --------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "write", rename_all = "snake_case")]
pub enum FieldChange {
    /// Fill the description (`old` None: it was empty) or refresh the marker line in it (`old` is the whole text).
    Description {
        item_id: String,
        title: String,
        old: Option<String>,
        new: String,
    },
    /// Add a note in an existing category.
    NoteCreate {
        item_id: String,
        title: String,
        category_id: String,
        content: String,
    },
    /// Refresh the marker line of a note StagePilot (or anyone) wrote earlier.
    NoteUpdate {
        item_id: String,
        title: String,
        note_id: String,
        old: String,
        new: String,
    },
    /// Set the item's key to an existing Key of its arrangement.
    Key {
        item_id: String,
        title: String,
        old_key_id: Option<String>,
        old_key_name: Option<String>,
        new_key_id: String,
        new_key_name: String,
    },
    /// Change the item's own title (the song name shown in the plan) to Playback's. Nothing else of the item.
    Title {
        item_id: String,
        old: String,
        new: String,
    },
}

impl FieldChange {
    pub fn item_id(&self) -> &str {
        match self {
            Self::Description { item_id, .. }
            | Self::NoteCreate { item_id, .. }
            | Self::NoteUpdate { item_id, .. }
            | Self::Key { item_id, .. }
            | Self::Title { item_id, .. } => item_id,
        }
    }
    pub fn title(&self) -> &str {
        match self {
            Self::Description { title, .. }
            | Self::NoteCreate { title, .. }
            | Self::NoteUpdate { title, .. }
            | Self::Key { title, .. } => title,
            Self::Title { old, .. } => old,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Description { .. } => "description",
            Self::NoteCreate { .. } => "note_created",
            Self::NoteUpdate { .. } => "note_refreshed",
            Self::Key { .. } => "key",
            Self::Title { .. } => "title",
        }
    }
}

/// What one write held before, kept before the request so it can be put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case")]
pub enum FieldUndo {
    Description {
        item_id: String,
        title: String,
        /// The whole description before ("" when it was empty).
        old: String,
        new: String,
    },
    Note {
        item_id: String,
        title: String,
        note_id: String,
        old: String,
        new: String,
    },
    Key {
        item_id: String,
        title: String,
        /// None: the item had no key (StagePilot cannot clear a key, so there is nothing to put back).
        old_key_id: Option<String>,
        old_key_name: Option<String>,
        new_key_id: String,
        new_key_name: String,
    },
    /// The item's title before (put back only while it still is `new`).
    Title {
        item_id: String,
        old: String,
        new: String,
    },
}

impl FieldUndo {
    pub fn item_id(&self) -> &str {
        match self {
            Self::Description { item_id, .. }
            | Self::Note { item_id, .. }
            | Self::Key { item_id, .. }
            | Self::Title { item_id, .. } => item_id,
        }
    }
    /// What a person calls the item now (a title undo: the name StagePilot wrote).
    pub fn title(&self) -> &str {
        match self {
            Self::Description { title, .. }
            | Self::Note { title, .. }
            | Self::Key { title, .. } => title,
            Self::Title { new, .. } => new,
        }
    }
}

fn undo_of(change: &FieldChange) -> Option<FieldUndo> {
    match change {
        FieldChange::Description {
            item_id,
            title,
            old,
            new,
        } => Some(FieldUndo::Description {
            item_id: item_id.clone(),
            title: title.clone(),
            old: old.clone().unwrap_or_default(),
            new: new.clone(),
        }),
        FieldChange::NoteCreate { .. } => None,
        FieldChange::NoteUpdate {
            item_id,
            title,
            note_id,
            old,
            new,
        } => Some(FieldUndo::Note {
            item_id: item_id.clone(),
            title: title.clone(),
            note_id: note_id.clone(),
            old: old.clone(),
            new: new.clone(),
        }),
        FieldChange::Key {
            item_id,
            title,
            old_key_id,
            old_key_name,
            new_key_id,
            new_key_name,
        } => Some(FieldUndo::Key {
            item_id: item_id.clone(),
            title: title.clone(),
            old_key_id: old_key_id.clone(),
            old_key_name: old_key_name.clone(),
            new_key_id: new_key_id.clone(),
            new_key_name: new_key_name.clone(),
        }),
        FieldChange::Title { item_id, old, new } => Some(FieldUndo::Title {
            item_id: item_id.clone(),
            old: old.clone(),
            new: new.clone(),
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldStatus {
    Written,
    /// Left as it is, with the reason (the item changed since the check; a restore found it edited).
    Skipped,
    /// Planning Center refused, or the write was stopped before it was sent.
    NotWritten,
    /// Planning Center answered but, read back, still shows the old value (it kept the song's own name).
    Unchanged,
    /// Planning Center's answer could not be confirmed.
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldResult {
    pub item_id: String,
    pub title: String,
    pub kind: &'static str,
    pub status: FieldStatus,
    pub message: String,
    /// Set for a note this run created: the only handle for a person to remove it.
    pub note_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldsDone {
    pub results: Vec<FieldResult>,
    /// Set when the rest was not written: why.
    pub stopped: Option<String>,
    /// Every written value was found again when the plan was read back.
    pub verified: bool,
    pub outcome: Outcome,
}

fn result(change: &FieldChange, status: FieldStatus, message: &str) -> FieldResult {
    FieldResult {
        item_id: change.item_id().to_string(),
        title: change.title().to_string(),
        kind: change.kind(),
        status,
        message: message.to_string(),
        note_id: None,
    }
}

const CHANGED_SINCE: &str =
    "Changed in Planning Center since it was checked, so it was left as it is.";

fn current<'a>(now: &'a [ItemFields], id: &str) -> Option<&'a ItemFields> {
    now.iter().find(|i| i.id == id)
}

fn description_of(item: &ItemFields) -> &str {
    item.description.as_deref().unwrap_or("")
}

/// Is `change` still what Planning Center holds? (the value it was worked out from)
fn still_current(change: &FieldChange, now: &[ItemFields]) -> bool {
    let Some(item) = current(now, change.item_id()) else {
        return false;
    };
    match change {
        FieldChange::Description { old, .. } => {
            description_of(item) == old.as_deref().unwrap_or("")
        }
        FieldChange::NoteCreate { .. } => true,
        FieldChange::NoteUpdate { note_id, old, .. } => item
            .notes
            .iter()
            .any(|n| &n.id == note_id && &n.content == old),
        FieldChange::Key { old_key_id, .. } => item.key_id == *old_key_id,
        FieldChange::Title { old, .. } => item.title == old.trim(),
    }
}

/// Did the write land? (read back)
fn landed(change: &FieldChange, now: &[ItemFields]) -> bool {
    let Some(item) = current(now, change.item_id()) else {
        return false;
    };
    match change {
        FieldChange::Description { new, .. } => description_of(item) == new,
        FieldChange::NoteCreate {
            content,
            category_id,
            ..
        } => item.notes.iter().any(|n| {
            &n.content == content && n.category_id.as_deref().is_none_or(|c| c == category_id)
        }),
        FieldChange::NoteUpdate { note_id, new, .. } => item
            .notes
            .iter()
            .any(|n| &n.id == note_id && &n.content == new),
        FieldChange::Key { new_key_id, .. } => item.key_id.as_deref() == Some(new_key_id.as_str()),
        FieldChange::Title { new, .. } => item.title == new.trim(),
    }
}

/// Said when a title was sent, Planning Center answered, and the read-back still shows the old one.
pub const KEPT_TITLE: &str =
    "Planning Center kept the song's own name; change it in Planning Center's song.";

impl OrderService {
    /// The plan's items with their description, notes and key now (a fresh read).
    pub async fn item_fields(&self, target: &Target) -> Result<Vec<ItemFields>, OrderError> {
        let client = self.client()?;
        let read = client
            .read_item_fields(&target.service_type_id, &target.plan_id)
            .await;
        client.close().await;
        Ok(read?)
    }

    /// The service type's existing item note categories (never created here).
    pub async fn note_categories(&self, target: &Target) -> Result<Vec<NoteCategory>, OrderError> {
        let client = self.client()?;
        let read = client
            .list_item_note_categories(&target.service_type_id)
            .await;
        client.close().await;
        Ok(read?)
    }

    /// Write `changes`, one at a time. The undo record is kept BEFORE the first request; each change is checked against
    /// what Planning Center holds now (a changed item is left alone); the first failure or "no longer allowed" stops the
    /// rest. What was written is read back.
    pub async fn write_item_fields(
        &self,
        target: &Target,
        plan_label: &str,
        changes: &[FieldChange],
        allowed: &WriteAllowed,
        proposal_id: Option<&str>,
    ) -> Result<FieldsDone, OrderError> {
        let _guard = self.lock.lock().await;
        self.connected()?;
        let client = self.client()?;
        let outcome = self
            .write_locked(
                client.as_ref(),
                target,
                plan_label,
                changes,
                allowed,
                proposal_id,
            )
            .await;
        client.close().await;
        outcome
    }

    async fn write_locked(
        &self,
        client: &dyn PcoApi,
        target: &Target,
        plan_label: &str,
        changes: &[FieldChange],
        allowed: &WriteAllowed,
        proposal_id: Option<&str>,
    ) -> Result<FieldsDone, OrderError> {
        allowed().map_err(OrderError::Value)?;
        let now = client
            .read_item_fields(&target.service_type_id, &target.plan_id)
            .await?;
        let mut results: Vec<Option<FieldResult>> = vec![None; changes.len()];
        let mut todo: Vec<usize> = Vec::new();
        for (n, change) in changes.iter().enumerate() {
            if still_current(change, &now) {
                todo.push(n);
            } else {
                results[n] = Some(result(change, FieldStatus::Skipped, CHANGED_SINCE));
            }
        }
        // Record first: a crash, or an answer that never arrives, still leaves the way back.
        let undo: Vec<FieldUndo> = todo.iter().filter_map(|n| undo_of(&changes[*n])).collect();
        let record = OrderRecord {
            service_type_id: target.service_type_id.clone(),
            plan_id: target.plan_id.clone(),
            plan_label: plan_label.chars().take(160).collect(),
            before: vec![],
            after: vec![],
            written_at: Utc::now(),
            pending: true,
            proposal_id: proposal_id.map(str::to_string),
            fields: undo,
        };
        let kept = !record.fields.is_empty();
        if kept {
            let mut records = self.records.load();
            records.push(record.clone());
            self.save_records(records)?;
        }
        let mut stopped: Option<String> = None;
        let mut sent: Vec<usize> = Vec::new();
        for n in todo {
            let change = &changes[n];
            if let Err(why) = allowed() {
                stopped = Some(why);
                break;
            }
            let write = write_one(client, target, change, allowed).await;
            match write {
                Ok(note_id) => {
                    sent.push(n);
                    let mut r = result(change, FieldStatus::Written, "Written.");
                    r.note_id = note_id;
                    results[n] = Some(r);
                }
                Err(error) => {
                    let text = explain(&error);
                    if definite(&error) {
                        results[n] = Some(result(change, FieldStatus::NotWritten, &text));
                    } else {
                        sent.push(n);
                        results[n] = Some(result(change, FieldStatus::Unconfirmed, &text));
                    }
                    stopped = Some(text);
                    break;
                }
            }
        }
        // Read back: the answer alone is never believed.
        let back = client
            .read_item_fields(&target.service_type_id, &target.plan_id)
            .await;
        let mut verified = true;
        let mut refused_titles: Vec<usize> = Vec::new();
        for n in &sent {
            let ok = match &back {
                Ok(read) => landed(&changes[*n], read),
                Err(_) => false,
            };
            if !ok {
                // A title Planning Center answered for but still shows as it was: it kept the song's own name. That is
                // not a failure to confirm; it is "unchanged", and there is nothing to put back.
                let refused = matches!(&changes[*n], FieldChange::Title { .. })
                    && results[*n]
                        .as_ref()
                        .is_some_and(|r| r.status == FieldStatus::Written)
                    && back
                        .as_ref()
                        .is_ok_and(|read| still_current(&changes[*n], read));
                if refused {
                    refused_titles.push(*n);
                    if let Some(r) = results[*n].as_mut() {
                        r.status = FieldStatus::Unchanged;
                        r.message = KEPT_TITLE.into();
                    }
                    continue;
                }
                verified = false;
                if let Some(r) = results[*n].as_mut() {
                    if r.status == FieldStatus::Written {
                        r.status = FieldStatus::Unconfirmed;
                        r.message = "Planning Center did not show the new value when the plan was read back. Check the item.".into();
                    }
                }
            }
        }
        // The record keeps only what may have been written.
        if kept {
            let written: Vec<FieldUndo> = sent
                .iter()
                .filter(|n| !refused_titles.contains(n))
                .filter_map(|n| undo_of(&changes[*n]))
                .collect();
            let all = self.records.load();
            let rest: Vec<OrderRecord> = all.into_iter().filter(|r| r != &record).collect();
            let mut next = rest;
            if !written.is_empty() {
                next.push(OrderRecord {
                    fields: written,
                    pending: !verified,
                    ..record.clone()
                });
            }
            let _ = self.records.save(&next);
        }
        let landed_count = sent.len() - refused_titles.len();
        let outcome = if sent.is_empty() || (landed_count == 0 && verified && stopped.is_none()) {
            Outcome::Unchanged
        } else if verified && stopped.is_none() && refused_titles.is_empty() {
            Outcome::Done
        } else {
            Outcome::Unconfirmed
        };
        let results: Vec<FieldResult> = changes
            .iter()
            .zip(results)
            .map(|(change, r)| {
                r.unwrap_or_else(|| {
                    result(
                        change,
                        FieldStatus::NotWritten,
                        stopped.as_deref().unwrap_or("Not written."),
                    )
                })
            })
            .collect();
        Ok(FieldsDone {
            results,
            stopped,
            verified,
            outcome,
        })
    }

    /// Put back what one record holds: a value is written back only when Planning Center still holds exactly what
    /// StagePilot wrote. Anything edited since is left alone and said so. Nothing is deleted.
    pub async fn restore_item_fields(
        &self,
        record: &OrderRecord,
        allowed: &WriteAllowed,
    ) -> Result<FieldsDone, OrderError> {
        let _guard = self.lock.lock().await;
        self.connected()?;
        let client = self.client()?;
        let outcome = self
            .restore_fields_locked(client.as_ref(), record, allowed)
            .await;
        client.close().await;
        outcome
    }

    async fn restore_fields_locked(
        &self,
        client: &dyn PcoApi,
        record: &OrderRecord,
        allowed: &WriteAllowed,
    ) -> Result<FieldsDone, OrderError> {
        allowed().map_err(OrderError::Value)?;
        let st = &record.service_type_id;
        let plan = &record.plan_id;
        let now = client.read_item_fields(st, plan).await?;
        let mut results: Vec<FieldResult> = Vec::new();
        let mut stopped: Option<String> = None;
        let mut put_back: Vec<(usize, FieldUndo)> = Vec::new();
        let mut settled: Vec<bool> = vec![false; record.fields.len()];
        for (n, undo) in record.fields.iter().enumerate().rev() {
            let base = |status: FieldStatus, message: &str, kind: &'static str| FieldResult {
                item_id: undo.item_id().to_string(),
                title: undo.title().to_string(),
                kind,
                status,
                message: message.to_string(),
                note_id: None,
            };
            let Some(item) = current(&now, undo.item_id()) else {
                results.push(base(
                    FieldStatus::Skipped,
                    "The item is no longer in the plan, so nothing was put back.",
                    "restore",
                ));
                settled[n] = true;
                continue;
            };
            if stopped.is_some() {
                results.push(base(
                    FieldStatus::NotWritten,
                    "Not put back: the restore stopped earlier.",
                    "restore",
                ));
                continue;
            }
            if let Err(why) = allowed() {
                stopped = Some(why.clone());
                results.push(base(FieldStatus::NotWritten, &why, "restore"));
                continue;
            }
            match undo {
                FieldUndo::Description { old, new, .. } => {
                    let held = description_of(item);
                    if held == old {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "The description already is what it was.",
                            "description",
                        ));
                    } else if held != new {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "Someone edited the description since, so it was left as it is.",
                            "description",
                        ));
                    } else {
                        match client
                            .patch_plan_item(
                                st,
                                plan,
                                &item.id,
                                &ItemPatch::description(old),
                                &|| allowed(),
                            )
                            .await
                        {
                            Ok(()) => {
                                put_back.push((n, undo.clone()));
                                results.push(base(
                                    FieldStatus::Written,
                                    "Put the description back.",
                                    "description",
                                ));
                            }
                            Err(error) => {
                                stopped = Some(explain(&error));
                                results.push(base(
                                    FieldStatus::NotWritten,
                                    &explain(&error),
                                    "description",
                                ));
                                if !definite(&error) {
                                    put_back.push((n, undo.clone()));
                                }
                            }
                        }
                    }
                }
                FieldUndo::Note {
                    note_id, old, new, ..
                } => {
                    let held = item
                        .notes
                        .iter()
                        .find(|x| &x.id == note_id)
                        .map(|x| x.content.as_str());
                    if held == Some(old.as_str()) {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "The note already is what it was.",
                            "note",
                        ));
                    } else if held != Some(new.as_str()) {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "Someone edited or removed the note since, so it was left as it is.",
                            "note",
                        ));
                    } else {
                        match client
                            .update_item_note(st, plan, &item.id, note_id, old, &|| allowed())
                            .await
                        {
                            Ok(()) => {
                                put_back.push((n, undo.clone()));
                                results.push(base(
                                    FieldStatus::Written,
                                    "Put the note back.",
                                    "note",
                                ));
                            }
                            Err(error) => {
                                stopped = Some(explain(&error));
                                results.push(base(
                                    FieldStatus::NotWritten,
                                    &explain(&error),
                                    "note",
                                ));
                                if !definite(&error) {
                                    put_back.push((n, undo.clone()));
                                }
                            }
                        }
                    }
                }
                FieldUndo::Title { old, new, .. } => {
                    let held = item.title.as_str();
                    if held == old.trim() {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "The name already is what it was.",
                            "title",
                        ));
                    } else if held != new.trim() {
                        settled[n] = true;
                        results.push(base(
                            FieldStatus::Skipped,
                            "Someone changed the name since, so it was left as it is.",
                            "title",
                        ));
                    } else {
                        match client
                            .patch_plan_item(st, plan, &item.id, &ItemPatch::title(old), &|| {
                                allowed()
                            })
                            .await
                        {
                            Ok(()) => {
                                put_back.push((n, undo.clone()));
                                results.push(base(
                                    FieldStatus::Written,
                                    "Put the name back.",
                                    "title",
                                ));
                            }
                            Err(error) => {
                                stopped = Some(explain(&error));
                                results.push(base(
                                    FieldStatus::NotWritten,
                                    &explain(&error),
                                    "title",
                                ));
                                if !definite(&error) {
                                    put_back.push((n, undo.clone()));
                                }
                            }
                        }
                    }
                }
                FieldUndo::Key {
                    old_key_id,
                    old_key_name,
                    new_key_id,
                    ..
                } => {
                    let held = item.key_id.as_deref();
                    match old_key_id {
                        None => {
                            settled[n] = true;
                            results.push(base(
                                FieldStatus::Skipped,
                                "The item had no key before. StagePilot cannot clear a key; a person clears it in Planning Center.",
                                "key",
                            ));
                        }
                        Some(old_id) if held == Some(old_id.as_str()) => {
                            settled[n] = true;
                            results.push(base(
                                FieldStatus::Skipped,
                                "The key already is what it was.",
                                "key",
                            ));
                        }
                        Some(_) if held != Some(new_key_id.as_str()) => {
                            settled[n] = true;
                            results.push(base(
                                FieldStatus::Skipped,
                                "Someone changed the key since, so it was left as it is.",
                                "key",
                            ));
                        }
                        Some(old_id) => {
                            let _ = old_key_name;
                            match client
                                .patch_plan_item(
                                    st,
                                    plan,
                                    &item.id,
                                    &ItemPatch::key(old_id),
                                    &|| allowed(),
                                )
                                .await
                            {
                                Ok(()) => {
                                    put_back.push((n, undo.clone()));
                                    results.push(base(
                                        FieldStatus::Written,
                                        "Put the key back.",
                                        "key",
                                    ));
                                }
                                Err(error) => {
                                    stopped = Some(explain(&error));
                                    results.push(base(
                                        FieldStatus::NotWritten,
                                        &explain(&error),
                                        "key",
                                    ));
                                    if !definite(&error) {
                                        put_back.push((n, undo.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Read back what was put back.
        let back = client.read_item_fields(st, plan).await;
        let mut verified = true;
        for (n, undo) in &put_back {
            let ok = match &back {
                Ok(read) => match (undo, current(read, undo.item_id())) {
                    (FieldUndo::Description { old, .. }, Some(i)) => description_of(i) == old,
                    (FieldUndo::Note { note_id, old, .. }, Some(i)) => i
                        .notes
                        .iter()
                        .any(|x| &x.id == note_id && &x.content == old),
                    (FieldUndo::Key { old_key_id, .. }, Some(i)) => i.key_id == *old_key_id,
                    (FieldUndo::Title { old, .. }, Some(i)) => i.title == old.trim(),
                    _ => false,
                },
                Err(_) => false,
            };
            if ok {
                settled[*n] = true;
            } else {
                verified = false;
            }
        }
        if !verified {
            for r in results.iter_mut() {
                if r.status == FieldStatus::Written {
                    r.status = FieldStatus::Unconfirmed;
                    r.message = "Planning Center did not show the old value when the plan was read back. Check the item.".into();
                }
            }
        }
        // The record stays while anything in it is not settled.
        let rest: Vec<FieldUndo> = record
            .fields
            .iter()
            .enumerate()
            .filter(|(n, _)| !settled[*n])
            .map(|(_, u)| u.clone())
            .collect();
        let all = self.records.load();
        let mut next: Vec<OrderRecord> = all.into_iter().filter(|r| r != record).collect();
        if !rest.is_empty() {
            next.push(OrderRecord {
                fields: rest,
                ..record.clone()
            });
        }
        let _ = self.records.save(&next);
        let outcome = if put_back.is_empty() {
            Outcome::Skipped
        } else if verified && stopped.is_none() {
            Outcome::Done
        } else {
            Outcome::Unconfirmed
        };
        Ok(FieldsDone {
            results,
            stopped,
            verified,
            outcome,
        })
    }
}

async fn write_one(
    client: &dyn PcoApi,
    target: &Target,
    change: &FieldChange,
    allowed: &WriteAllowed,
) -> Result<Option<String>, PcoError> {
    let st = &target.service_type_id;
    let plan = &target.plan_id;
    let ask = || allowed();
    match change {
        FieldChange::Description { item_id, new, .. } => client
            .patch_plan_item(st, plan, item_id, &ItemPatch::description(new), &ask)
            .await
            .map(|()| None),
        FieldChange::Key {
            item_id,
            new_key_id,
            ..
        } => client
            .patch_plan_item(st, plan, item_id, &ItemPatch::key(new_key_id), &ask)
            .await
            .map(|()| None),
        FieldChange::NoteCreate {
            item_id,
            category_id,
            content,
            ..
        } => client
            .create_item_note(st, plan, item_id, category_id, content, &ask)
            .await
            .map(Some),
        FieldChange::NoteUpdate {
            item_id,
            note_id,
            new,
            ..
        } => client
            .update_item_note(st, plan, item_id, note_id, new, &ask)
            .await
            .map(|()| None),
        FieldChange::Title { item_id, new, .. } => client
            .patch_plan_item(st, plan, item_id, &ItemPatch::title(new), &ask)
            .await
            .map(|()| None),
    }
}

/// The item fields a PATCH may carry: the description, the key or the title, one at a time. Nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemPatch {
    pub description: Option<String>,
    pub key_id: Option<String>,
    pub title: Option<String>,
}

impl ItemPatch {
    pub fn description(text: &str) -> Self {
        Self {
            description: Some(text.to_string()),
            ..Self::default()
        }
    }
    pub fn key(id: &str) -> Self {
        Self {
            key_id: Some(id.to_string()),
            ..Self::default()
        }
    }
    pub fn title(text: &str) -> Self {
        Self {
            title: Some(text.to_string()),
            ..Self::default()
        }
    }
}

// ---- a person's titles preview, confirm and restore -----------------------------------------------------------------

/// One item whose title would change to Playback's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TitleRow {
    pub item_id: String,
    pub old: String,
    pub new: String,
}

impl TitleRow {
    pub fn change(&self) -> FieldChange {
        FieldChange::Title {
            item_id: self.item_id.clone(),
            old: self.old.clone(),
            new: self.new.clone(),
        }
    }
}

/// A person's titles preview held for confirming: one plan, the rows, the digest they were shown with; single use, five
/// minutes; a new preview replaces the old.
#[derive(Debug, Clone)]
pub struct HeldTitles {
    pub token: String,
    pub target: Target,
    pub plan_label: String,
    /// What the caller asked for (the plan named), kept so confirm can check the same plan again.
    pub request: Value,
    pub rows: Vec<TitleRow>,
    pub digest: String,
    created: Instant,
}

impl OrderService {
    pub fn hold_titles(
        &self,
        target: &Target,
        plan_label: &str,
        request: Value,
        rows: Vec<TitleRow>,
        digest: String,
    ) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        *crate::order::lk(&self.held_titles) = Some(HeldTitles {
            token: token.clone(),
            target: target.clone(),
            plan_label: plan_label.to_string(),
            request,
            rows,
            digest,
            created: Instant::now(),
        });
        token
    }

    /// The plan a held titles preview is about (nothing is consumed).
    pub fn held_titles_target(&self, token: &str) -> Option<Target> {
        crate::order::lk(&self.held_titles)
            .as_ref()
            .filter(|h| h.token == token)
            .map(|h| h.target.clone())
    }

    /// The held preview, once. A wrong, used or old token is refused.
    pub fn take_titles(&self, token: &str) -> Result<HeldTitles, OrderError> {
        let mut slot = crate::order::lk(&self.held_titles);
        match slot.take() {
            Some(h)
                if h.token == token
                    && h.created.elapsed()
                        <= Duration::from_secs(crate::order::PREVIEW_SECONDS) =>
            {
                Ok(h)
            }
            _ => Err(OrderError::Value(
                "Preview the names again before changing them.".into(),
            )),
        }
    }

    /// Does a person's titles change wait to be put back?
    pub fn has_person_titles(&self) -> bool {
        self.records
            .load()
            .iter()
            .any(|r| r.proposal_id.is_none() && !r.fields.is_empty())
    }

    /// Put back every name a person's Update Services wrote and that still can be put back (newest first). An AI's
    /// change is put back by its own step.
    pub async fn restore_all_fields(
        &self,
        allowed: &WriteAllowed,
    ) -> Result<Vec<FieldsDone>, OrderError> {
        let mut records: Vec<OrderRecord> = self
            .records
            .load()
            .into_iter()
            .filter(|r| r.proposal_id.is_none() && !r.fields.is_empty())
            .collect();
        records.reverse();
        if records.is_empty() {
            return Err(OrderError::Value(
                "There are no earlier names to put back.".into(),
            ));
        }
        let mut done = Vec::new();
        for record in records {
            done.push(self.restore_item_fields(&record, allowed).await?);
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_marker_line_is_replaced_and_the_rest_stays_byte_for_byte() {
        let text = "Intro by Sam\r\n[StagePilot] Key G | 72 BPM\nBand: tacet at the end  \n";
        let out = replace_marker_line(text, "[StagePilot] Key A | 72 BPM").unwrap();
        assert_eq!(
            out,
            "Intro by Sam\r\n[StagePilot] Key A | 72 BPM\nBand: tacet at the end  \n"
        );
        assert_eq!(
            replace_marker_line("no marker here", "[StagePilot] x"),
            None
        );
        // A marker in the middle of a line is not a marker line.
        assert_eq!(marker_line("see [StagePilot] later"), None);
        // Only the first marker line is the one StagePilot refreshes.
        let two = "[StagePilot] a\n[StagePilot] b";
        assert_eq!(
            replace_marker_line(two, "[StagePilot] c").unwrap(),
            "[StagePilot] c\n[StagePilot] b"
        );
    }
}
