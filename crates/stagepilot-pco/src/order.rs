//! Planning Center plan items, edited the way `lengths.rs` edits a length: ONE core that a person's routes and an AI's
//! setup steps both call. It puts a plan's items in a new order and adds items; it never deletes anything and writes no
//! item field other than the order and a new item's own title, link and length.
//!
//! * Reorder is a pure permutation: the wanted list must be exactly the plan's items (nothing added, nothing removed).
//!   Planning Center is asked once (`item_reorder`), then read back; the answer is only "done" when the read-back is
//!   the wanted order.
//! * A write-ahead record (the old order and the order written) is kept BEFORE the request, so a crash or an uncertain
//!   answer still leaves the way back. A restore puts the old order back only when the plan still is in the order that
//!   was written; otherwise it says so and leaves the plan as it is.
//! * Adds are one request per item, with the "still allowed" check before each one; the first failure stops the rest.
//!   What was created is reported by id. A person removes an added item in Planning Center: nothing here can.
//! * 401/403 are ordinary permission answers, 429 is waited out once (see `client.rs`), nothing is retried after an
//!   uncertain failure, and no error carries a response body, URL or credential.

use crate::client::{PcoApi, PcoClientFactory};
use crate::errors::PcoError;
use crate::models::{ItemResource, NewPlanItem, PcoSettings};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stagepilot_core::state::ConnectionStatus;
use stagepilot_core::store::StateStore;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use crate::lengths::DENIED_MESSAGE;

/// The most items one reorder or one read handles. A bigger plan is left to a person.
pub const MAX_ITEMS: usize = 300;
/// Most records of earlier reorders kept for a restore (the oldest go first).
pub const MAX_RECORDS: usize = 20;
/// How long a person's preview may be confirmed.
pub(crate) const PREVIEW_SECONDS: u64 = 300;

pub const NOT_CONNECTED: &str = "Connect Planning Center first.";
pub const PLAYING: &str = "Playback started; stop it before changing the plan.";

/// `Ok` while the write may go on; the text is why not. Asked before every request.
pub type WriteAllowed = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// A failure the routes and steps translate.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum OrderError {
    /// A precondition a person can fix (HTTP 409 in the routes).
    #[error("{0}")]
    Value(String),
    #[error(transparent)]
    Pco(#[from] PcoError),
}

fn value<T>(text: impl Into<String>) -> Result<T, OrderError> {
    Err(OrderError::Value(text.into()))
}

/// Which plan: both ids are checked by the caller against what the person or AI named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub service_type_id: String,
    pub plan_id: String,
}

/// One item of a plan, as far as ordering cares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderItem {
    pub id: String,
    pub title: String,
    pub item_type: String,
    pub sequence: i64,
    pub length: Option<i64>,
    pub song_id: Option<String>,
}

/// The plan's items in the order Planning Center keeps them (by `sequence`, ties by the order they came in).
pub fn items_of(resources: &[ItemResource]) -> Vec<OrderItem> {
    let mut ordered: Vec<(usize, &ItemResource)> = resources.iter().enumerate().collect();
    ordered.sort_by_key(|(index, r)| (r.attributes.sequence, *index));
    ordered
        .into_iter()
        .map(|(_, r)| OrderItem {
            id: r.id.clone(),
            title: r.attributes.title.trim().to_string(),
            item_type: r.attributes.item_type.to_lowercase(),
            sequence: r.attributes.sequence,
            length: r.attributes.length,
            song_id: r.relationships.song.data.as_ref().map(|s| s.id.clone()),
        })
        .collect()
}

/// The text a digest is made of: ids, order, kinds, titles and lengths. Anything that changes it changes the plan.
pub fn canonical(items: &[OrderItem]) -> String {
    serde_json::to_string(
        &items
            .iter()
            .map(|i| {
                serde_json::json!([i.id, i.item_type, i.title, i.length, i.song_id, i.sequence])
            })
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default()
}

pub fn ids_of(items: &[OrderItem]) -> Vec<String> {
    items.iter().map(|i| i.id.clone()).collect()
}

// ---- the permutation ----------------------------------------------------------------------------------------------

/// One item's place before and after (1-based).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveRow {
    pub id: String,
    pub title: String,
    pub item_type: String,
    pub from: usize,
    pub to: usize,
}

/// What a reorder would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderPlan {
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// Every item, in the NEW order.
    pub rows: Vec<MoveRow>,
    pub moved: usize,
}

/// `wanted` must be exactly the plan's items: no id twice, none that is not in the plan, none missing. Nothing is added
/// or removed by a reorder, so a list that is not exactly that is refused with a plain reason.
pub fn plan_reorder(items: &[OrderItem], wanted: &[String]) -> Result<ReorderPlan, OrderError> {
    if items.len() > MAX_ITEMS {
        return value(format!(
            "This plan has more than {MAX_ITEMS} items. Reorder it in Planning Center."
        ));
    }
    let have: BTreeSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for id in wanted {
        if !seen.insert(id.as_str()) {
            return value("The list names an item twice. A reorder lists every item of the plan exactly once.");
        }
    }
    let unknown = wanted
        .iter()
        .filter(|id| !have.contains(id.as_str()))
        .count();
    let missing = items
        .iter()
        .filter(|i| !seen.contains(i.id.as_str()))
        .count();
    if unknown > 0 || missing > 0 {
        return value(format!(
            "The list is not exactly the plan's items ({unknown} not in this plan, {missing} of the plan's items missing). A reorder only changes the order: nothing is added or removed."
        ));
    }
    let by_id: BTreeMap<&str, &OrderItem> = items.iter().map(|i| (i.id.as_str(), i)).collect();
    let from: BTreeMap<&str, usize> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (item.id.as_str(), i + 1))
        .collect();
    let rows: Vec<MoveRow> = wanted
        .iter()
        .enumerate()
        .map(|(to, id)| {
            let item = by_id[id.as_str()];
            MoveRow {
                id: id.clone(),
                title: item.title.clone(),
                item_type: item.item_type.clone(),
                from: from[id.as_str()],
                to: to + 1,
            }
        })
        .collect();
    let moved = rows.iter().filter(|r| r.from != r.to).count();
    Ok(ReorderPlan {
        before: ids_of(items),
        after: wanted.to_vec(),
        rows,
        moved,
    })
}

/// The plan's items in Playback's order. `positions` holds Playback's place for the items Playback has. Those items go
/// into the places the Playback-known items hold now, in Playback's order; every other item keeps its place, so the
/// items Playback does not have stay where they are relative to each other.
pub fn playback_order(items: &[OrderItem], positions: &BTreeMap<String, u32>) -> Vec<String> {
    let slots: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, i)| positions.contains_key(&i.id))
        .map(|(n, _)| n)
        .collect();
    let mut known: Vec<&OrderItem> = slots.iter().map(|n| &items[*n]).collect();
    // Stable: two items with the same Playback place keep the order they have.
    known.sort_by_key(|i| positions[&i.id]);
    let mut out = ids_of(items);
    for (slot, item) in slots.iter().zip(known) {
        out[*slot] = item.id.clone();
    }
    out
}

// ---- the write-ahead record ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRecord {
    pub service_type_id: String,
    pub plan_id: String,
    /// The plan's title and date, for a person reading the file. Never used to decide anything.
    #[serde(default)]
    pub plan_label: String,
    /// The order before the write, then the order that was written.
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub written_at: DateTime<Utc>,
    /// Set until the write is read back as done (a crash or an uncertain answer leaves it set).
    #[serde(default)]
    pub pending: bool,
    /// The AI request that made it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
    /// Item fields an AI request wrote (description line, note line, key), with what each one held before. Empty for
    /// an order record. A record holds order OR fields, never both (`order` and `before`/`after` are empty here).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<crate::item_fields::FieldUndo>,
}

/// Where the records live. The server keeps them in a small file beside the settings.
pub trait OrderRecords: Send + Sync {
    fn load(&self) -> Vec<OrderRecord>;
    fn save(&self, records: &[OrderRecord]) -> Result<(), String>;
}

/// Records held in memory only (tests, demo).
#[derive(Default)]
pub struct MemoryRecords(Mutex<Vec<OrderRecord>>);

impl OrderRecords for MemoryRecords {
    fn load(&self) -> Vec<OrderRecord> {
        lk(&self.0).clone()
    }
    fn save(&self, records: &[OrderRecord]) -> Result<(), String> {
        *lk(&self.0) = records.to_vec();
        Ok(())
    }
}

pub(crate) fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// ---- results ------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Written and read back as asked.
    Done,
    /// Nothing needed writing (already in that order).
    Unchanged,
    /// Left as it is, with the reason in `message` (a restore that found the plan changed since).
    Skipped,
    /// Planning Center's answer could not be confirmed: check the plan.
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderDone {
    pub outcome: Outcome,
    pub message: String,
    pub moved: usize,
    /// The order read back from Planning Center after the write.
    pub order_now: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedItem {
    pub id: String,
    pub title: String,
    pub item_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddDone {
    pub created: Vec<CreatedItem>,
    /// Set when the rest was not added: why.
    pub stopped: Option<String>,
    /// Every created id was found again when the plan was read back.
    pub verified: bool,
}

/// A person's preview: what a reorder would do, tied to one plan and one order, single use, five minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPreview {
    pub token: String,
    pub plan_label: String,
    pub rows: Vec<MoveRow>,
    pub moved: usize,
    pub message: String,
}

struct Held {
    preview: OrderPreview,
    target: Target,
    before: Vec<String>,
    after: Vec<String>,
    created: Instant,
}

pub struct OrderService {
    pub(crate) state: StateStore,
    pub(crate) factory: PcoClientFactory,
    pub(crate) effective: Arc<dyn Fn() -> PcoSettings + Send + Sync>,
    pub is_playing: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(crate) records: Arc<dyn OrderRecords>,
    pub(crate) lock: tokio::sync::Mutex<()>,
    held: Mutex<Option<Held>>,
    pub(crate) held_titles: Mutex<Option<crate::item_fields::HeldTitles>>,
}

fn sha(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn explain(error: &PcoError) -> String {
    match error {
        PcoError::Permission(_) | PcoError::Authentication(_) | PcoError::Api { status: 401 | 403 } => {
            DENIED_MESSAGE.into()
        }
        PcoError::RateLimit { .. } => {
            "Planning Center is rate limiting changes. Stopped after one Retry-After wait.".into()
        }
        PcoError::Configuration(text) => text.clone(),
        PcoError::Timeout(_) | PcoError::Transport(_) => {
            "Planning Center did not answer; the change may not be confirmed. Check the plan before trying again."
                .into()
        }
        PcoError::Api { status } => format!(
            "Planning Center returned HTTP {status}; this change was not confirmed."
        ),
        _ => "Planning Center could not make or confirm this change. Check the plan before trying again.".into(),
    }
}

/// A refusal Planning Center made on purpose: nothing was written.
pub(crate) fn definite(error: &PcoError) -> bool {
    matches!(
        error,
        PcoError::Permission(_)
            | PcoError::Authentication(_)
            | PcoError::RateLimit { .. }
            | PcoError::Configuration(_)
            | PcoError::Api { status: 400..=499 }
    )
}

impl OrderService {
    pub fn new(
        state: StateStore,
        factory: PcoClientFactory,
        effective: Arc<dyn Fn() -> PcoSettings + Send + Sync>,
        records: Arc<dyn OrderRecords>,
    ) -> Self {
        Self {
            state,
            factory,
            effective,
            is_playing: Arc::new(|| false),
            records,
            lock: tokio::sync::Mutex::new(()),
            held: Mutex::new(None),
            held_titles: Mutex::new(None),
        }
    }

    pub(crate) fn client(&self) -> Result<Arc<dyn PcoApi>, PcoError> {
        (self.factory)(&(self.effective)())
    }

    pub(crate) fn connected(&self) -> Result<(), OrderError> {
        if self.state.snapshot().planning_center_status != ConnectionStatus::Connected {
            return value(NOT_CONNECTED);
        }
        Ok(())
    }

    pub fn records(&self) -> Vec<OrderRecord> {
        self.records.load()
    }

    pub(crate) fn save_records(&self, records: Vec<OrderRecord>) -> Result<(), OrderError> {
        let mut records = records;
        if records.len() > MAX_RECORDS {
            records.drain(..records.len() - MAX_RECORDS);
        }
        self.records.save(&records).map_err(|_| {
            OrderError::Value(
                "StagePilot could not keep the copy of the old order, so nothing was changed."
                    .into(),
            )
        })
    }

    /// The plan's items now (a fresh read).
    pub async fn items(&self, target: &Target) -> Result<Vec<OrderItem>, OrderError> {
        let client = self.client()?;
        let read = client
            .list_plan_items(&target.service_type_id, &target.plan_id)
            .await;
        client.close().await;
        Ok(items_of(&read?))
    }

    /// A short code for "these exact items in this exact order" (what a preview's digest covers).
    pub fn digest(items: &[OrderItem]) -> String {
        sha(&canonical(items))
    }

    // ---- reorder --------------------------------------------------------------------------------------------------

    /// Put the plan's items in `wanted` order. `expected_before` is the order the preview showed: a plan that is in
    /// another order now is not touched (the preview is out of date). The old order is recorded BEFORE the request.
    pub async fn reorder(
        &self,
        target: &Target,
        plan_label: &str,
        wanted: &[String],
        expected_before: &[String],
        allowed: &WriteAllowed,
        proposal_id: Option<&str>,
    ) -> Result<ReorderDone, OrderError> {
        let _guard = self.lock.lock().await;
        self.connected()?;
        let client = self.client()?;
        let outcome = self
            .reorder_locked(
                client.as_ref(),
                target,
                plan_label,
                wanted,
                expected_before,
                allowed,
                proposal_id,
            )
            .await;
        client.close().await;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn reorder_locked(
        &self,
        client: &dyn PcoApi,
        target: &Target,
        plan_label: &str,
        wanted: &[String],
        expected_before: &[String],
        allowed: &WriteAllowed,
        proposal_id: Option<&str>,
    ) -> Result<ReorderDone, OrderError> {
        allowed().map_err(OrderError::Value)?;
        let now = items_of(
            &client
                .list_plan_items(&target.service_type_id, &target.plan_id)
                .await?,
        );
        let current = ids_of(&now);
        if current != expected_before {
            return value(
                "The plan's items changed since this was checked. Check the plan and ask again.",
            );
        }
        let plan = plan_reorder(&now, wanted)?;
        if plan.moved == 0 {
            return Ok(ReorderDone {
                outcome: Outcome::Unchanged,
                message: "The plan is already in that order; nothing was written.".into(),
                moved: 0,
                order_now: current,
            });
        }
        // Record first: a crash, or an answer that never arrives, still leaves the way back.
        let mut records = self.records.load();
        let record = OrderRecord {
            service_type_id: target.service_type_id.clone(),
            plan_id: target.plan_id.clone(),
            plan_label: plan_label.chars().take(160).collect(),
            before: current.clone(),
            after: wanted.to_vec(),
            written_at: Utc::now(),
            pending: true,
            proposal_id: proposal_id.map(str::to_string),
            fields: vec![],
        };
        records.push(record.clone());
        self.save_records(records)?;
        allowed().map_err(|why| {
            self.forget(&record);
            OrderError::Value(why)
        })?;
        let sent = client
            .reorder_plan_items(&target.service_type_id, &target.plan_id, wanted, &|| {
                allowed()
            })
            .await;
        if let Err(error) = &sent {
            if definite(error) {
                self.forget(&record);
                return Err(OrderError::Pco(error.clone()));
            }
        }
        // Read back: the answer alone is never believed.
        let read = client
            .list_plan_items(&target.service_type_id, &target.plan_id)
            .await;
        let after_now = match read {
            Ok(r) => ids_of(&items_of(&r)),
            Err(error) => {
                return Ok(ReorderDone {
                    outcome: Outcome::Unconfirmed,
                    message: format!(
                        "{} Planning Center's order could not be read back; check the plan. The old order is kept so it can be put back.",
                        explain(&error)
                    ),
                    moved: plan.moved,
                    order_now: vec![],
                })
            }
        };
        if after_now == wanted {
            self.settle(&record);
            let note = if sent.is_err() {
                " Planning Center answered with an error, but the plan is in the wanted order."
            } else {
                ""
            };
            return Ok(ReorderDone {
                outcome: Outcome::Done,
                message: format!(
                    "Put the plan's items in the new order ({} moved).{note}",
                    plan.moved
                ),
                moved: plan.moved,
                order_now: after_now,
            });
        }
        if after_now == current {
            // Not applied: nothing to put back.
            self.forget(&record);
            return Err(match sent {
                Err(error) => OrderError::Pco(error),
                Ok(()) => OrderError::Value(
                    "Planning Center accepted the request but the order did not change. Nothing was changed."
                        .into(),
                ),
            });
        }
        Ok(ReorderDone {
            outcome: Outcome::Unconfirmed,
            message: "The plan is in a different order from the one asked for. It may have been edited at the same moment; check the plan. The old order is kept so it can be put back."
                .into(),
            moved: plan.moved,
            order_now: after_now,
        })
    }

    pub(crate) fn forget(&self, record: &OrderRecord) {
        let kept: Vec<OrderRecord> = self
            .records
            .load()
            .into_iter()
            .filter(|r| r != record)
            .collect();
        let _ = self.records.save(&kept);
    }

    fn settle(&self, record: &OrderRecord) {
        let kept: Vec<OrderRecord> = self
            .records
            .load()
            .into_iter()
            .map(|r| {
                if &r == record {
                    OrderRecord {
                        pending: false,
                        ..r
                    }
                } else {
                    r
                }
            })
            .collect();
        let _ = self.records.save(&kept);
    }

    // ---- restore --------------------------------------------------------------------------------------------------

    /// Put the old order of one record back, when the plan still is in the order that was written. Otherwise nothing
    /// is written and the reason is the answer. The record is dropped when it is put back, or when it is plainly out of
    /// date (the plan was changed since), and kept when Planning Center could not be asked.
    pub async fn restore_record(
        &self,
        record: &OrderRecord,
        allowed: &WriteAllowed,
    ) -> Result<ReorderDone, OrderError> {
        let _guard = self.lock.lock().await;
        self.connected()?;
        let client = self.client()?;
        let outcome = self.restore_locked(client.as_ref(), record, allowed).await;
        client.close().await;
        outcome
    }

    async fn restore_locked(
        &self,
        client: &dyn PcoApi,
        record: &OrderRecord,
        allowed: &WriteAllowed,
    ) -> Result<ReorderDone, OrderError> {
        allowed().map_err(OrderError::Value)?;
        let current = ids_of(&items_of(
            &client
                .list_plan_items(&record.service_type_id, &record.plan_id)
                .await?,
        ));
        if current == record.before {
            self.forget(record);
            return Ok(ReorderDone {
                outcome: Outcome::Unchanged,
                message: "The plan already is in the old order; nothing was written.".into(),
                moved: 0,
                order_now: current,
            });
        }
        let was_written = current == record.after;
        // A reorder that never read back as done may have landed half-way: only the exact written order is trusted,
        // except for a pending record whose plan still shows the old order (handled above).
        if !was_written {
            self.forget(record);
            return Ok(ReorderDone {
                outcome: Outcome::Skipped,
                message: "The plan's order was changed since, so it was left as it is.".into(),
                moved: 0,
                order_now: current,
            });
        }
        let now = items_of(
            &client
                .list_plan_items(&record.service_type_id, &record.plan_id)
                .await?,
        );
        let plan = plan_reorder(&now, &record.before).map_err(|_| {
            OrderError::Value(
                "Items were added to or removed from the plan since, so the old order cannot be put back as it was."
                    .into(),
            )
        })?;
        allowed().map_err(OrderError::Value)?;
        let sent = client
            .reorder_plan_items(
                &record.service_type_id,
                &record.plan_id,
                &record.before,
                &|| allowed(),
            )
            .await;
        if let Err(error) = &sent {
            if definite(error) {
                return Err(OrderError::Pco(error.clone()));
            }
        }
        let back = ids_of(&items_of(
            &client
                .list_plan_items(&record.service_type_id, &record.plan_id)
                .await?,
        ));
        if back == record.before {
            self.forget(record);
            return Ok(ReorderDone {
                outcome: Outcome::Done,
                message: format!(
                    "Put the plan's items back in the old order ({} moved).",
                    plan.moved
                ),
                moved: plan.moved,
                order_now: back,
            });
        }
        Ok(ReorderDone {
            outcome: Outcome::Unconfirmed,
            message: "Planning Center did not confirm the old order. Check the plan; the old order is kept."
                .into(),
            moved: plan.moved,
            order_now: back,
        })
    }

    // ---- adding items ---------------------------------------------------------------------------------------------

    /// Add `items` at the end of the plan, one at a time. `expected` is the plan's item ids as the preview saw them:
    /// a plan that changed since is not touched. The first failure (or "no longer allowed") stops the rest; what was
    /// created is reported by id.
    pub async fn add_items(
        &self,
        target: &Target,
        items: &[NewPlanItem],
        expected: &[String],
        allowed: &WriteAllowed,
    ) -> Result<AddDone, OrderError> {
        let _guard = self.lock.lock().await;
        self.connected()?;
        let client = self.client()?;
        let outcome = self
            .add_locked(client.as_ref(), target, items, expected, allowed)
            .await;
        client.close().await;
        outcome
    }

    async fn add_locked(
        &self,
        client: &dyn PcoApi,
        target: &Target,
        items: &[NewPlanItem],
        expected: &[String],
        allowed: &WriteAllowed,
    ) -> Result<AddDone, OrderError> {
        allowed().map_err(OrderError::Value)?;
        let now = ids_of(&items_of(
            &client
                .list_plan_items(&target.service_type_id, &target.plan_id)
                .await?,
        ));
        // The same items, in whatever order: an earlier step of the same request may have reordered them.
        let (mut now_sorted, mut expected_sorted) = (now.clone(), expected.to_vec());
        now_sorted.sort();
        expected_sorted.sort();
        if now_sorted != expected_sorted {
            return value(
                "The plan's items changed since this was checked. Check the plan and ask again.",
            );
        }
        let mut created: Vec<CreatedItem> = Vec::new();
        let mut stopped: Option<String> = None;
        for item in items {
            // The "still allowed" check before EVERY item, and again between the writes inside the client.
            if let Err(why) = allowed() {
                stopped = Some(why);
                break;
            }
            match client
                .create_plan_item(&target.service_type_id, &target.plan_id, item, &|| {
                    allowed()
                })
                .await
            {
                Ok(made) => created.push(CreatedItem {
                    id: made.id.clone(),
                    title: made.attributes.title.trim().to_string(),
                    item_type: made.attributes.item_type.to_lowercase(),
                }),
                Err(error) => {
                    stopped = Some(explain(&error));
                    break;
                }
            }
        }
        let verified = if created.is_empty() {
            true
        } else {
            match client
                .list_plan_items(&target.service_type_id, &target.plan_id)
                .await
            {
                Ok(read) => {
                    let found: BTreeSet<String> = read.into_iter().map(|r| r.id).collect();
                    created.iter().all(|c| found.contains(&c.id))
                }
                Err(_) => false,
            }
        };
        Ok(AddDone {
            created,
            stopped,
            verified,
        })
    }

    // ---- a person's preview, confirm and restore ------------------------------------------------------------------

    /// Hold a preview of `wanted` for a person to confirm. Single use, five minutes; a new preview replaces the old.
    pub async fn preview(
        &self,
        target: &Target,
        plan_label: &str,
        wanted: &[String],
    ) -> Result<OrderPreview, OrderError> {
        let _guard = self.lock.lock().await;
        *lk(&self.held) = None;
        self.connected()?;
        let now = self.items(target).await?;
        let plan = plan_reorder(&now, wanted)?;
        let preview = OrderPreview {
            token: uuid::Uuid::new_v4().simple().to_string(),
            plan_label: plan_label.to_string(),
            rows: plan.rows.clone(),
            moved: plan.moved,
            message: if plan.moved == 0 {
                "The plan is already in that order.".into()
            } else {
                String::new()
            },
        };
        *lk(&self.held) = Some(Held {
            preview: preview.clone(),
            target: target.clone(),
            before: plan.before,
            after: plan.after,
            created: Instant::now(),
        });
        Ok(preview)
    }

    /// The plan a held preview is about (nothing is consumed).
    pub fn held_target(&self, token: &str) -> Option<Target> {
        lk(&self.held)
            .as_ref()
            .filter(|h| h.preview.token == token)
            .map(|h| h.target.clone())
    }

    /// Write what the held preview showed, once. A wrong or old token, or a plan that changed, is refused.
    pub async fn confirm(
        &self,
        token: &str,
        allowed: &WriteAllowed,
    ) -> Result<ReorderDone, OrderError> {
        let held = {
            let mut slot = lk(&self.held);
            match slot.take() {
                Some(h)
                    if h.preview.token == token
                        && h.created.elapsed() <= Duration::from_secs(PREVIEW_SECONDS) =>
                {
                    h
                }
                Some(_) | None => {
                    return value("Preview the order again before changing it.");
                }
            }
        };
        self.reorder(
            &held.target,
            &held.preview.plan_label,
            &held.after,
            &held.before,
            allowed,
            None,
        )
        .await
    }

    /// Put back every order a person's reorder recorded and that still can be put back (newest first). An AI's
    /// reorder is put back by its own step, not here.
    pub async fn restore_all(
        &self,
        allowed: &WriteAllowed,
    ) -> Result<Vec<ReorderDone>, OrderError> {
        let mut records: Vec<OrderRecord> = self
            .records
            .load()
            .into_iter()
            .filter(|r| r.proposal_id.is_none() && r.fields.is_empty())
            .collect();
        records.reverse();
        if records.is_empty() {
            return value("There is no earlier order to put back.");
        }
        let mut done = Vec::new();
        for record in records {
            done.push(self.restore_record(&record, allowed).await?);
        }
        Ok(done)
    }

    pub fn has_person_records(&self) -> bool {
        self.records
            .load()
            .iter()
            .any(|r| r.proposal_id.is_none() && r.fields.is_empty())
    }

    /// The record an AI request made, for its restore step.
    /// The item-field record an AI request made (notes line, key), for its restore step.
    pub fn field_record_for(&self, proposal_id: &str) -> Option<OrderRecord> {
        self.records
            .load()
            .into_iter()
            .rev()
            .find(|r| r.proposal_id.as_deref() == Some(proposal_id) && !r.fields.is_empty())
    }

    pub fn record_for(&self, proposal_id: &str, target: Option<&Target>) -> Option<OrderRecord> {
        self.records.load().into_iter().rev().find(|r| {
            r.proposal_id.as_deref() == Some(proposal_id)
                && r.fields.is_empty()
                && target.is_none_or(|t| {
                    r.service_type_id == t.service_type_id && r.plan_id == t.plan_id
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: &str) -> OrderItem {
        OrderItem {
            id: id.into(),
            title: format!("T{id}"),
            item_type: kind.into(),
            sequence: 0,
            length: None,
            song_id: None,
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_reorder_is_a_pure_permutation() {
        let items = vec![item("1", "header"), item("2", "song"), item("3", "song")];
        let ok = plan_reorder(&items, &ids(&["1", "3", "2"])).unwrap();
        assert_eq!(ok.moved, 2);
        assert_eq!(ok.rows[1].from, 3);
        assert_eq!(ok.rows[1].to, 2);
        // Added, removed, repeated and unknown ids are all refused.
        for bad in [
            ids(&["1", "2"]),
            ids(&["1", "2", "3", "4"]),
            ids(&["1", "2", "2"]),
            ids(&["1", "2", "9"]),
            ids(&[]),
        ] {
            assert!(plan_reorder(&items, &bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            plan_reorder(&items, &ids(&["1", "2", "3"])).unwrap().moved,
            0
        );
    }

    #[test]
    fn the_playback_order_leaves_items_playback_does_not_have_where_they_are() {
        // H1 A X B H2 C : Playback has A B C in the order C A B.
        let items = vec![
            item("H1", "header"),
            item("A", "song"),
            item("X", "item"),
            item("B", "song"),
            item("H2", "header"),
            item("C", "song"),
        ];
        let positions: BTreeMap<String, u32> = [("C", 1), ("A", 2), ("B", 3)]
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
        let out = playback_order(&items, &positions);
        assert_eq!(out, ids(&["H1", "C", "X", "A", "H2", "B"]));
        // The items Playback does not have keep their places and their order among themselves.
        let without = |list: &[String]| -> Vec<String> {
            list.iter()
                .filter(|i| !positions.contains_key(*i))
                .cloned()
                .collect()
        };
        assert_eq!(without(&out), without(&ids_of(&items)));
        // Already in Playback's order: nothing moves.
        let same: BTreeMap<String, u32> = [("A", 1), ("B", 2), ("C", 3)]
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
        assert_eq!(playback_order(&items, &same), ids_of(&items));
        // Nothing known to Playback: nothing moves.
        assert_eq!(playback_order(&items, &BTreeMap::new()), ids_of(&items));
    }
}
