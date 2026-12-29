//! Proposal storage: what an AI asked for, what the human decided, and what happened.
//!
//! Everything stored here is allow-listed, redacted text. Agent text (title, reason, sources, why)
//! is cleaned by [`clean_text`] BEFORE it is stored, so every later read is already inert.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{registry::safe_text, store::Store};

pub const PROPOSAL_TTL_SECONDS: i64 = 24 * 60 * 60;
pub const PROPOSAL_RETENTION_SECONDS: i64 = 90 * 24 * 60 * 60;
pub const EVENT_RETENTION_SECONDS: i64 = 30 * 24 * 60 * 60;
pub const MAX_PENDING_PER_TOKEN: i64 = 20;
pub const MAX_LISTED: usize = 100;
pub const MAX_EVENTS_SHOWN: usize = 60;
pub const TITLE_CHARS: usize = 120;
pub const REASON_CHARS: usize = 1000;
pub const LABEL_CHARS: usize = 120;
pub const WHEN_CHARS: usize = 60;
pub const EXCERPT_CHARS: usize = 300;
pub const WHY_CHARS: usize = 300;
pub const NOTE_CHARS: usize = 300;
pub const RESULT_CHARS: usize = 400;

/// The plain sentence a human and an AI read when a step no longer matches what was approved.
pub const STALE_MESSAGE: &str = "It changed since your AI proposed it; ask it to propose again.";
pub const INTERRUPTED_MESSAGE: &str =
    "StagePilot restarted while this was running. Check the result (including the ProPresenter playlist if adding songs) before retrying; nothing was run again.";

/// Cap and neutralise untrusted text. Credential-shaped text is redacted first so a boundary
/// cannot hide a match; control characters never survive (a line break only when `multiline`).
pub fn clean_text(input: &str, max_chars: usize, multiline: bool) -> String {
    let safe = safe_text(input);
    let out: String = safe
        .chars()
        .take(max_chars)
        .map(|ch| match ch {
            '\n' | '\r' if multiline => '\n',
            c if c.is_control() => ' ',
            // Bidirectional overrides can reorder text on screen; zero-width marks hide it.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' => ' ',
            c => c,
        })
        .collect();
    out.trim().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub summary: String,
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
    pub writes_external: bool,
    /// Hash of the complete, stable target, including details not suitable for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub label: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub excerpt: Option<String>,
}

pub struct NewStep {
    pub tool: String,
    pub args: Map<String, Value>,
    pub why: String,
    pub preview: Preview,
}

/// What happens to a proposal the moment it is made. `Wait` leaves it for a person (the old path, still used by
/// the tests of the approval routes). `Setting` is the only way an AI's request can run without a person: the
/// same transaction that makes it checks that "Allow MCP actions" is on and approves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Wait,
    Setting,
    /// Live proposal with the MCP switch check, but still requires a person's approval.
    Person,
}

pub struct NewProposal {
    pub token_id: i64,
    pub agent_name: String,
    pub title: String,
    pub reason: String,
    pub sources: Vec<Source>,
    pub steps: Vec<NewStep>,
    /// Set only by `run_routine`: the routine (and its version) this request was made from.
    pub routine: Option<crate::routines::RoutineRef>,
}

fn sort(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sort(&map[k])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sort).collect()),
        other => other.clone(),
    }
}

/// Canonical JSON text: keys in byte order, no whitespace.
pub fn canonical(value: &Value) -> String {
    serde_json::to_string(&sort(value)).expect("JSON value serializes")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

/// What a step does and what the human was shown for it. Volatile ids are never part of it.
pub fn step_digest(tool: &str, args: &Map<String, Value>, preview: &Preview) -> String {
    sha(&canonical(
        &json!({"v": 1, "tool": tool, "args": args, "preview": preview}),
    ))
}

pub fn proposal_digest(
    title: &str,
    reason: &str,
    sources: &[Source],
    steps: &[(String, Map<String, Value>, String, String)],
) -> String {
    let steps: Vec<_> = steps
        .iter()
        .enumerate()
        .map(|(idx, (tool, args, why, digest))| {
            json!({"idx": idx, "tool": tool, "args": args, "why": why, "digest": digest})
        })
        .collect();
    sha(&canonical(&json!({
        "v": 1, "title": title, "reason": reason, "sources": sources, "steps": steps
    })))
}

fn same_digest(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

pub fn new_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    Ok(hex(&bytes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalStatus {
    Pending,
    Approved,
    Running,
    Done,
    Partial,
    Failed,
    Rejected,
    Expired,
    Cancelled,
    Interrupted,
}

impl ProposalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Running => "running",
            Self::Done => "done",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "running" => Self::Running,
            "done" => Self::Done,
            "partial" => Self::Partial,
            "failed" => Self::Failed,
            "rejected" => Self::Rejected,
            "expired" => Self::Expired,
            "cancelled" => Self::Cancelled,
            "interrupted" => Self::Interrupted,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Removed,
    Running,
    Done,
    Failed,
    Stale,
    NotRun,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Removed => "removed",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Stale => "stale",
            Self::NotRun => "not_run",
        }
    }
}

#[derive(Serialize)]
pub struct StepView {
    pub idx: i64,
    pub tool: String,
    #[serde(serialize_with = "display_args")]
    pub args: Value,
    pub why: String,
    pub preview: Preview,
    pub status: String,
    pub result: Option<Value>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

fn display_args<S: serde::Serializer>(args: &Value, serializer: S) -> Result<S::Ok, S::Error> {
    fn clean_keys(value: &mut Value) {
        match value {
            Value::Object(map) => {
                *map = std::mem::take(map)
                    .into_iter()
                    .map(|(key, mut child)| {
                        clean_keys(&mut child);
                        (clean_text(&key, 240, false), child)
                    })
                    .collect();
            }
            Value::Array(items) => items.iter_mut().for_each(clean_keys),
            _ => {}
        }
    }
    let mut display = crate::engine::result_value(args);
    clean_keys(&mut display);
    display.serialize(serializer)
}

#[derive(Serialize)]
pub struct EventView {
    pub ts: i64,
    pub kind: String,
    pub detail: String,
}

/// What the human sees: everything, including the step arguments and the previews.
#[derive(Serialize)]
pub struct ProposalView {
    pub id: String,
    pub token_id: i64,
    pub agent_name: String,
    pub title: String,
    pub reason: String,
    pub sources: Vec<Source>,
    pub created_at: i64,
    pub expires_at: i64,
    pub status: String,
    pub digest: String,
    pub decided_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    pub steps: Vec<StepView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventView>,
    /// "From your routine: ...": which routine made this request, and whether it ran by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine: Option<crate::routines::RoutineNote>,
}

#[derive(Serialize)]
pub struct ProposalRow {
    pub id: String,
    pub agent_name: String,
    pub title: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub decided_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    pub steps: i64,
    pub routine: Option<String>,
    pub auto: bool,
}

#[derive(Serialize)]
pub struct AgentStepView {
    pub idx: i64,
    pub tool: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    pub warnings: Vec<String>,
    pub status: String,
    pub result: Option<Value>,
}

/// What the AI that made the proposal sees: statuses and per-step results, never arguments.
#[derive(Serialize)]
pub struct AgentProposalView {
    pub id: String,
    pub title: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub decided_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    pub steps: Vec<AgentStepView>,
}

impl ProposalView {
    pub fn for_agent(self) -> AgentProposalView {
        AgentProposalView {
            id: self.id,
            title: self.title,
            status: self.status,
            created_at: self.created_at,
            expires_at: self.expires_at,
            decided_at: self.decided_at,
            finished_at: self.finished_at,
            summary: self.summary,
            steps: self
                .steps
                .into_iter()
                .map(|s| AgentStepView {
                    idx: s.idx,
                    tool: s.tool,
                    summary: s.preview.summary,
                    changes: if s.preview.writes_external {
                        s.preview.changes
                    } else {
                        vec![]
                    },
                    warnings: s.preview.warnings,
                    status: s.status,
                    result: s.result,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
pub struct QueueSummary {
    pub pending: i64,
    pub running: i64,
    pub paused: bool,
    /// Routine runs that started by themselves since a person last looked.
    pub auto_unseen: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CreateError {
    TooMany,
    /// "Allow MCP actions" is off: nothing was made.
    Off,
    /// A routine's run, and "Allow agentic routines" is off: nothing was made.
    RoutinesOff,
    /// AI actions are paused: nothing was made.
    Paused,
    Store,
}

impl From<rusqlite::Error> for CreateError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

impl From<getrandom::Error> for CreateError {
    fn from(_: getrandom::Error) -> Self {
        Self::Store
    }
}

pub struct Created {
    pub id: String,
    pub digest: String,
    pub expires_at: i64,
    pub duplicate: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecideError {
    NotFound,
    /// The digest is missing or is not the one of the proposal as it is stored.
    Digest,
    Expired,
    /// Already decided or finished in a way that approving cannot continue; carries the status.
    NotPending(String),
    /// A step number that does not exist, a repeated one, or no step left to run.
    Steps,
    Paused,
    TokenRevoked,
    /// A setting-approval was asked for while "Allow MCP actions" is off.
    McpOff,
    Store,
}

impl From<rusqlite::Error> for DecideError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Decided {
    pub status: String,
    /// True when this request only repeated an approval that already took effect.
    pub repeated: bool,
}

pub struct RunStep {
    pub idx: i64,
    pub tool: String,
    pub args: Map<String, Value>,
    pub step_digest: String,
    pub status: String,
}

pub struct Run {
    pub id: String,
    pub steps: Vec<RunStep>,
    /// The switch approved it (nobody else did): it stops before the next step if the switch goes off.
    pub by_setting: bool,
    /// The AI that asked is a web AI app's connection: it also stops when "Allow web AI apps" goes off.
    pub web_app: bool,
}

const SELECT: &str = "SELECT id,token_id,agent_name,title,reason,sources_json,created_at,expires_at,status,digest,decided_at,finished_at,summary FROM proposals";

pub(crate) fn event(
    db: &Connection,
    ts: i64,
    id: &str,
    kind: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO proposal_events(ts,proposal_id,kind,detail) VALUES (?1,?2,?3,?4)",
        params![ts, id, kind, detail],
    )?;
    Ok(())
}

fn bad_data() -> rusqlite::Error {
    rusqlite::Error::InvalidQuery
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|_| bad_data())
}

fn load_steps(db: &Connection, id: &str) -> rusqlite::Result<Vec<StepView>> {
    let mut stmt = db.prepare_cached("SELECT idx,tool,args_json,why,preview_json,status,result_json,started_at,finished_at FROM proposal_steps WHERE proposal_id=?1 ORDER BY idx")?;
    let rows = stmt.query_map([id], |r| {
        let result: Option<String> = r.get(6)?;
        Ok(StepView {
            idx: r.get(0)?,
            tool: r.get(1)?,
            args: parse(&r.get::<_, String>(2)?)?,
            why: r.get(3)?,
            preview: parse(&r.get::<_, String>(4)?)?,
            status: r.get(5)?,
            result: result.as_deref().map(parse).transpose()?,
            started_at: r.get(7)?,
            finished_at: r.get(8)?,
        })
    })?;
    rows.collect()
}

pub(crate) fn load(db: &Connection, id: &str) -> rusqlite::Result<Option<ProposalView>> {
    let head = db
        .query_row(&format!("{SELECT} WHERE id=?1"), [id], |r| {
            Ok(ProposalView {
                id: r.get(0)?,
                token_id: r.get(1)?,
                agent_name: r.get(2)?,
                title: r.get(3)?,
                reason: r.get(4)?,
                sources: parse(&r.get::<_, String>(5)?)?,
                created_at: r.get(6)?,
                expires_at: r.get(7)?,
                status: r.get(8)?,
                digest: r.get(9)?,
                decided_at: r.get(10)?,
                finished_at: r.get(11)?,
                summary: r.get(12)?,
                steps: vec![],
                events: vec![],
                routine: None,
            })
        })
        .optional()?;
    let Some(mut view) = head else {
        return Ok(None);
    };
    view.steps = load_steps(db, id)?;
    view.routine = crate::routines::note(db, id)?;
    Ok(Some(view))
}

pub(crate) fn expire(db: &Connection, now: i64) -> rusqlite::Result<usize> {
    let mut stmt =
        db.prepare("SELECT id FROM proposals WHERE status='pending' AND expires_at<=?1")?;
    let ids: Vec<String> = stmt
        .query_map([now], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &ids {
        db.execute(
            "UPDATE proposals SET status='expired', finished_at=?2 WHERE id=?1 AND status='pending'",
            params![id, now],
        )?;
        db.execute(
            "UPDATE proposal_steps SET status='not_run' WHERE proposal_id=?1 AND status='pending'",
            [id],
        )?;
        event(db, now, id, "expired", "Nobody decided in time.")?;
        crate::journal::proposal_decided(db, id, crate::journal::Decision::Expired, now);
        crate::routines::run_broken(
            db,
            id,
            "a request from this routine expired with nobody deciding",
            now,
        )?;
    }
    Ok(ids.len())
}

pub(crate) fn migrate_v2(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE proposals (id TEXT PRIMARY KEY CHECK(length(id)=32), token_id INTEGER NOT NULL,
           agent_name TEXT NOT NULL, title TEXT NOT NULL, reason TEXT NOT NULL, sources_json TEXT NOT NULL,
           created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
           status TEXT NOT NULL CHECK(status IN ('pending','approved','running','done','partial','failed','rejected','expired','cancelled','interrupted')),
           digest TEXT NOT NULL CHECK(length(digest)=64), dedupe TEXT NOT NULL,
           decided_at INTEGER, finished_at INTEGER, summary TEXT);
         CREATE INDEX proposals_status ON proposals(status, created_at);
         CREATE INDEX proposals_token ON proposals(token_id, status);
         CREATE TABLE proposal_steps (proposal_id TEXT NOT NULL, idx INTEGER NOT NULL, tool TEXT NOT NULL,
           args_json TEXT NOT NULL, why TEXT NOT NULL, preview_json TEXT NOT NULL,
           step_digest TEXT NOT NULL CHECK(length(step_digest)=64),
           status TEXT NOT NULL CHECK(status IN ('pending','removed','running','done','failed','stale','not_run')),
           result_json TEXT, started_at INTEGER, finished_at INTEGER, PRIMARY KEY(proposal_id, idx));
         CREATE TABLE proposal_events (id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, proposal_id TEXT NOT NULL,
           kind TEXT NOT NULL, detail TEXT NOT NULL);
         CREATE INDEX proposal_events_ts ON proposal_events(ts);
         CREATE INDEX proposal_events_proposal ON proposal_events(proposal_id, id);
         CREATE TABLE agent_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO schema_version VALUES (2);",
    )
}

pub(crate) fn migrate_v3(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE proposal_undo (proposal_id TEXT PRIMARY KEY, idx INTEGER NOT NULL, receipt TEXT NOT NULL);
                      INSERT INTO schema_version VALUES (3);")
}

/// Which proposals the switch approved (as opposed to a person or a routine): those, and only those, are
/// stopped before the next step when "Allow MCP actions" is switched off.
pub(crate) fn migrate_v7(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch(
        "ALTER TABLE proposals ADD COLUMN by_setting INTEGER NOT NULL DEFAULT 0;
         INSERT INTO schema_version VALUES (7);",
    )
}

/// Runs inside the opening transaction. Nothing that was approved or running before a restart is
/// ever run again: a person must look and ask again.
pub(crate) fn recover_and_trim(tx: &Connection, now: i64) -> rusqlite::Result<()> {
    interrupt(tx, now, "'approved','running'")?;
    retention(tx, now)
}

fn interrupt(tx: &Connection, now: i64, statuses: &str) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(&format!(
        "SELECT id FROM proposals WHERE status IN ({statuses})"
    ))?;
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for id in &ids {
        tx.execute(
            "UPDATE proposal_steps SET status='failed', finished_at=?2, result_json=?3 WHERE proposal_id=?1 AND status='running'",
            params![id, now, json!({"message": INTERRUPTED_MESSAGE}).to_string()],
        )?;
        tx.execute(
            "UPDATE proposal_steps SET status='not_run' WHERE proposal_id=?1 AND status='pending'",
            [id],
        )?;
        tx.execute(
            "UPDATE proposals SET status='interrupted', finished_at=?2, summary=?3 WHERE id=?1",
            params![id, now, INTERRUPTED_MESSAGE],
        )?;
        event(tx, now, id, "interrupted", "StagePilot restarted.")?;
        crate::routines::run_broken(
            tx,
            id,
            "StagePilot restarted during one of this routine's runs",
            now,
        )?;
    }
    Ok(())
}

fn retention(db: &Connection, now: i64) -> rusqlite::Result<()> {
    let cutoff = now - PROPOSAL_RETENTION_SECONDS;
    let finished = "status NOT IN ('pending','approved','running')";
    db.execute(
        &format!("DELETE FROM proposal_undo WHERE proposal_id IN (SELECT id FROM proposals WHERE created_at<=?1 AND {finished})"),
        [cutoff],
    )?;
    db.execute(
        &format!("DELETE FROM proposal_steps WHERE proposal_id IN (SELECT id FROM proposals WHERE created_at<=?1 AND {finished})"),
        [cutoff],
    )?;
    db.execute(
        &format!("DELETE FROM proposal_events WHERE proposal_id IN (SELECT id FROM proposals WHERE created_at<=?1 AND {finished})"),
        [cutoff],
    )?;
    db.execute(
        &format!("DELETE FROM proposals WHERE created_at<=?1 AND {finished}"),
        [cutoff],
    )?;
    db.execute(
        "DELETE FROM proposal_events WHERE ts<=?1",
        [now - EVENT_RETENTION_SECONDS],
    )?;
    crate::journal::retention(db, now);
    Ok(())
}

fn dedupe_key(token_id: i64, steps: &[NewStep]) -> String {
    let steps: Vec<_> = steps
        .iter()
        .map(|s| {
            let mut key = json!({"tool": s.tool, "args": s.args});
            if let Some(digest) = &s.preview.content_digest {
                key["content_digest"] = json!(digest);
            }
            key
        })
        .collect();
    sha(&canonical(&json!({"token": token_id, "steps": steps})))
}

impl Store {
    pub fn create_proposal(&self, proposal: NewProposal, now: i64) -> Result<Created, CreateError> {
        self.create_proposal_with(proposal, Approval::Wait, None, now)
    }

    /// Make the proposal. With `Approval::Setting` the check of the switch, the proposal, its steps, its
    /// context and its approval all happen in ONE transaction: if the switch is off (or anything fails) nothing
    /// exists afterwards, and nothing that already existed is approved.
    pub fn create_proposal_with(
        &self,
        proposal: NewProposal,
        approval: Approval,
        context: Option<&crate::journal::Context>,
        now: i64,
    ) -> Result<Created, CreateError> {
        let id = new_id()?;
        let dedupe = dedupe_key(proposal.token_id, &proposal.steps);
        let mut parts = Vec::new();
        let rows: Vec<_> = proposal
            .steps
            .iter()
            .map(|s| (s.tool.clone(), s.args.clone(), s.why.clone()))
            .collect();
        for (step, (tool, args, why)) in proposal.steps.iter().zip(rows) {
            parts.push((
                tool.clone(),
                args.clone(),
                why,
                step_digest(&tool, &args, &step.preview),
            ));
        }
        let digest = proposal_digest(&proposal.title, &proposal.reason, &proposal.sources, &parts);
        let expires_at = now + PROPOSAL_TTL_SECONDS;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        if approval != Approval::Wait {
            if !mcp_actions_on(&tx)? {
                return Err(CreateError::Off);
            }
            if paused(&tx)? {
                return Err(CreateError::Paused);
            }
            if proposal.routine.is_some() && !crate::routines::global_on(&tx) {
                return Err(CreateError::RoutinesOff);
            }
        }
        // A request that runs at once is the same as one already queued or running; one that waits is the same
        // as one already waiting. An old waiting request is never approved by the switch.
        let live = match approval {
            Approval::Wait | Approval::Person => "status='pending'",
            Approval::Setting => "status IN ('approved','running')",
        };
        let same: Option<(String, String, i64)> = tx
            .query_row(
                &format!("SELECT id,digest,expires_at FROM proposals WHERE token_id=?1 AND {live} AND dedupe=?2 ORDER BY created_at DESC LIMIT 1"),
                params![proposal.token_id, dedupe],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((id, digest, expires_at)) = same {
            return Ok(Created {
                id,
                digest,
                expires_at,
                duplicate: true,
            });
        }
        let pending: i64 = tx.query_row(
            &format!("SELECT COUNT(*) FROM proposals WHERE token_id=?1 AND {live}"),
            [proposal.token_id],
            |r| r.get(0),
        )?;
        if pending >= MAX_PENDING_PER_TOKEN {
            return Err(CreateError::TooMany);
        }
        tx.execute(
            "INSERT INTO proposals(id,token_id,agent_name,title,reason,sources_json,created_at,expires_at,status,digest,dedupe) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9,?10)",
            params![
                id,
                proposal.token_id,
                proposal.agent_name,
                proposal.title,
                proposal.reason,
                serde_json::to_string(&proposal.sources).expect("sources serialize"),
                now,
                expires_at,
                digest,
                dedupe
            ],
        )?;
        for (idx, step) in proposal.steps.iter().enumerate() {
            tx.execute(
                "INSERT INTO proposal_steps(proposal_id,idx,tool,args_json,why,preview_json,step_digest,status) VALUES (?1,?2,?3,?4,?5,?6,?7,'pending')",
                params![
                    id,
                    idx as i64,
                    step.tool,
                    Value::Object(step.args.clone()).to_string(),
                    step.why,
                    serde_json::to_string(&step.preview).expect("preview serializes"),
                    parts[idx].3
                ],
            )?;
        }
        event(&tx, now, &id, "created", "An AI proposed this.")?;
        if let Some(routine) = &proposal.routine {
            crate::routines::link(&tx, &id, routine, now)?;
        }
        if let Some(context) = context {
            crate::journal::put_context(&tx, &id, context);
        }
        if approval == Approval::Setting {
            approve_in(&tx, &id, Some(&digest), &[], now, Actor::Setting).map_err(|e| match e {
                DecideError::McpOff => CreateError::Off,
                DecideError::Paused => CreateError::Paused,
                _ => CreateError::Store,
            })?;
            tx.execute(
                "INSERT INTO audit(ts,token_id,tool,ok,status,bytes) VALUES (?1,?2,'mcp_auto_run',1,200,0)",
                params![now, proposal.token_id],
            )?;
        }
        tx.commit()?;
        Ok(Created {
            id,
            digest,
            expires_at,
            duplicate: false,
        })
    }

    /// `owner`: only that token's proposal, as the AI that made it may see it. `None` is the human.
    pub fn proposal(
        &self,
        id: &str,
        owner: Option<i64>,
        now: i64,
    ) -> rusqlite::Result<Option<ProposalView>> {
        let db = self.db();
        expire(&db, now)?;
        let Some(mut view) = load(&db, id)? else {
            return Ok(None);
        };
        if owner.is_some_and(|token| token != view.token_id) {
            return Ok(None);
        }
        if owner.is_none() {
            let mut stmt = db.prepare_cached("SELECT ts,kind,detail FROM proposal_events WHERE proposal_id=?1 ORDER BY id DESC LIMIT ?2")?;
            let mut events: Vec<EventView> = stmt
                .query_map(params![id, MAX_EVENTS_SHOWN as i64], |r| {
                    Ok(EventView {
                        ts: r.get(0)?,
                        kind: r.get(1)?,
                        detail: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            events.reverse();
            view.events = events;
        }
        Ok(Some(view))
    }

    pub fn proposals(
        &self,
        owner: Option<i64>,
        status: Option<ProposalStatus>,
        limit: usize,
        now: i64,
    ) -> rusqlite::Result<Vec<ProposalRow>> {
        let db = self.db();
        expire(&db, now)?;
        let mut stmt = db.prepare_cached(
            "SELECT id,agent_name,title,status,created_at,expires_at,decided_at,finished_at,summary,
               (SELECT COUNT(*) FROM proposal_steps s WHERE s.proposal_id=proposals.id),
               (SELECT routine_name FROM routine_runs r WHERE r.proposal_id=proposals.id),
               COALESCE((SELECT auto FROM routine_runs r WHERE r.proposal_id=proposals.id),0)
             FROM proposals WHERE (?1 IS NULL OR token_id=?1) AND (?2 IS NULL OR status=?2)
             ORDER BY created_at DESC, rowid DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                owner,
                status.map(ProposalStatus::as_str),
                limit.clamp(1, MAX_LISTED) as i64
            ],
            |r| {
                Ok(ProposalRow {
                    id: r.get(0)?,
                    agent_name: r.get(1)?,
                    title: r.get(2)?,
                    status: r.get(3)?,
                    created_at: r.get(4)?,
                    expires_at: r.get(5)?,
                    decided_at: r.get(6)?,
                    finished_at: r.get(7)?,
                    summary: r.get(8)?,
                    steps: r.get(9)?,
                    routine: r.get(10)?,
                    auto: r.get::<_, i64>(11)? != 0,
                })
            },
        )?;
        rows.collect()
    }

    pub fn queue_summary(&self, now: i64) -> rusqlite::Result<QueueSummary> {
        let db = self.db();
        expire(&db, now)?;
        let count = |status: &str| -> rusqlite::Result<i64> {
            db.query_row(
                "SELECT COUNT(*) FROM proposals WHERE status=?1",
                [status],
                |r| r.get(0),
            )
        };
        Ok(QueueSummary {
            pending: count("pending")?,
            running: count("running")? + count("approved")?,
            paused: paused(&db)?,
            auto_unseen: crate::routines::auto_unseen(&db)?,
        })
    }

    /// An agent may cancel only its own proposal, and only while it still waits.
    pub fn cancel(&self, id: &str, owner: i64, now: i64) -> Result<bool, DecideError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM proposals WHERE id=?1 AND token_id=?2",
                params![id, owner],
                |r| r.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => return Err(DecideError::NotFound),
            Some("pending") => {}
            Some("cancelled") => return Ok(false),
            Some(other) => return Err(DecideError::NotPending(other.to_string())),
        }
        finish_unrun(&tx, id, "cancelled", "The AI withdrew this request.", now)?;
        event(&tx, now, id, "cancelled", "The AI withdrew this request.")?;
        tx.commit()?;
        Ok(true)
    }

    pub fn reject(&self, id: &str, note: Option<&str>, now: i64) -> Result<Decided, DecideError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let status: Option<String> = tx
            .query_row("SELECT status FROM proposals WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        match status.as_deref() {
            None => return Err(DecideError::NotFound),
            Some("pending") => {}
            Some("rejected") => {
                return Ok(Decided {
                    status: "rejected".into(),
                    repeated: true,
                })
            }
            Some(other) => return Err(DecideError::NotPending(other.to_string())),
        }
        let note = note
            .map(|n| clean_text(n, NOTE_CHARS, false))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "The person said no.".into());
        finish_unrun(&tx, id, "rejected", &note, now)?;
        tx.execute(
            "UPDATE proposals SET decided_at=?2 WHERE id=?1",
            params![id, now],
        )?;
        event(&tx, now, id, "rejected", "The person said no.")?;
        crate::journal::proposal_decided(&tx, id, crate::journal::Decision::Rejected, now);
        crate::routines::run_broken(
            &tx,
            id,
            "you said no to one of this routine's requests",
            now,
        )?;
        tx.commit()?;
        Ok(Decided {
            status: "rejected".into(),
            repeated: false,
        })
    }

    /// The human approves exactly what they saw (`digest`), minus the steps they removed.
    pub fn approve(
        &self,
        id: &str,
        digest: Option<&str>,
        remove: &[i64],
        now: i64,
    ) -> Result<Decided, DecideError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let decided = approve_in(&tx, id, digest, remove, now, Actor::Person)?;
        tx.commit()?;
        Ok(decided)
    }

    /// Take the oldest approved proposal, unless one is already running.
    pub fn claim_next(&self, now: i64) -> rusqlite::Result<Option<Run>> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A run a routine approved by itself is checked again at the last moment: if auto-run was
        // switched off, paused or the routine changed since, it goes back to waiting for a person.
        crate::routines::return_unallowed(&tx, None, now)?;
        let busy: i64 = tx.query_row(
            "SELECT COUNT(*) FROM proposals WHERE status='running'",
            [],
            |r| r.get(0),
        )?;
        if busy > 0 {
            tx.commit()?;
            return Ok(None);
        }
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM proposals WHERE status='approved' ORDER BY decided_at, rowid LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            tx.commit()?;
            return Ok(None);
        };
        tx.execute(
            "UPDATE proposals SET status='running' WHERE id=?1 AND status='approved'",
            [&id],
        )?;
        let steps = {
            let mut stmt = tx.prepare("SELECT idx,tool,args_json,step_digest,status FROM proposal_steps WHERE proposal_id=?1 ORDER BY idx")?;
            let rows = stmt.query_map([&id], |r| {
                let args: Value = parse(&r.get::<_, String>(2)?)?;
                Ok(RunStep {
                    idx: r.get(0)?,
                    tool: r.get(1)?,
                    args: args.as_object().cloned().ok_or_else(bad_data)?,
                    step_digest: r.get(3)?,
                    status: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        event(&tx, now, &id, "started", "Running the approved steps.")?;
        let by_setting: bool =
            tx.query_row("SELECT by_setting FROM proposals WHERE id=?1", [&id], |r| {
                r.get::<_, i64>(0).map(|v| v != 0)
            })?;
        let web_app = via_web_app_in(&tx, &id)?;
        tx.commit()?;
        Ok(Some(Run {
            id,
            steps,
            by_setting,
            web_app,
        }))
    }

    /// Why this proposal must NOT execute another step right now, read at this moment (never remembered):
    /// the AI that asked was revoked ("Revoke MCP Access", or its own access ended), or the switch that approved
    /// it is off now ("Allow MCP actions" for a request the switch approved; "Allow agentic routines" for a
    /// routine's run that the switch or the routine approved). A request a person approved is not stopped by
    /// a switch (a person decided), only by the revocation. The engine asks before every step and again right
    /// before each step executes; a job's own guard asks between its parts.
    pub fn stop_reason(&self, id: &str) -> rusqlite::Result<Option<&'static str>> {
        stop_reason_in(&self.db(), id)
    }

    /// Which access (token id) made this request; `None` when there is no such request.
    pub fn proposal_token(&self, id: &str) -> rusqlite::Result<Option<i64>> {
        self.db()
            .query_row("SELECT token_id FROM proposals WHERE id=?1", [id], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .optional()
            .map(Option::flatten)
    }

    /// Was this request made by a web AI app's connection (an OAuth grant)?
    pub fn via_web_app(&self, id: &str) -> rusqlite::Result<bool> {
        via_web_app_in(&self.db(), id)
    }

    pub fn step_begin(&self, id: &str, idx: i64, now: i64) -> rusqlite::Result<()> {
        let db = self.db();
        db.execute(
            "UPDATE proposal_steps SET status='running', started_at=?3 WHERE proposal_id=?1 AND idx=?2 AND status='pending'",
            params![id, idx, now],
        )?;
        let tool: String = db.query_row(
            "SELECT tool FROM proposal_steps WHERE proposal_id=?1 AND idx=?2",
            params![id, idx],
            |r| r.get(0),
        )?;
        event(
            &db,
            now,
            id,
            "step_started",
            &format!("Step {} ({tool}).", idx + 1),
        )
    }

    /// A progress note for a step that is still running (for example a background job's id).
    pub fn step_progress(&self, id: &str, idx: i64, result: &Value) -> rusqlite::Result<()> {
        self.db().execute(
            "UPDATE proposal_steps SET result_json=?3 WHERE proposal_id=?1 AND idx=?2 AND status='running'",
            params![id, idx, result.to_string()],
        )?;
        Ok(())
    }

    pub fn step_end(
        &self,
        id: &str,
        idx: i64,
        status: StepStatus,
        result: &Value,
        now: i64,
    ) -> rusqlite::Result<()> {
        self.end_step(id, idx, status, result, now, None)
    }

    pub(crate) fn end_step(
        &self,
        id: &str,
        idx: i64,
        status: StepStatus,
        result: &Value,
        now: i64,
        undo: Option<&Value>,
    ) -> rusqlite::Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE proposal_steps SET status=?3, result_json=?4, finished_at=?5 WHERE proposal_id=?1 AND idx=?2",
            params![id, idx, status.as_str(), result.to_string(), now],
        )?;
        let kind = match status {
            StepStatus::Done => "step_done",
            StepStatus::Stale => "step_stale",
            _ => "step_failed",
        };
        event(&tx, now, id, kind, &format!("Step {}.", idx + 1))?;
        if let Some(receipt) = undo {
            tx.execute(
                "INSERT INTO proposal_undo VALUES (?1,?2,?3)",
                params![id, idx, receipt.to_string()],
            )?;
        }
        tx.commit()
    }

    /// Claim the private receipt exactly once, only for a finished proposal. Never serialize it in views.
    pub fn claim_undo(&self, id: &str, tool: &str, now: i64) -> rusqlite::Result<Option<Value>> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(i64, String)> = tx
            .query_row(
                "SELECT u.idx,u.receipt FROM proposal_undo u JOIN proposals p ON p.id=u.proposal_id
             JOIN proposal_steps s ON s.proposal_id=p.id AND s.idx=u.idx
             WHERE p.id=?1 AND p.status IN ('done','partial','failed','interrupted') AND s.tool=?2",
                params![id, tool],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((idx, receipt)) = row else {
            return Ok(None);
        };
        let receipt = serde_json::from_str(&receipt).map_err(|_| rusqlite::Error::InvalidQuery)?;
        tx.execute("DELETE FROM proposal_undo WHERE proposal_id=?1", [id])?;
        tx.execute("UPDATE proposal_steps SET result_json=json_set(result_json, '$.undo_available', json('false')) WHERE proposal_id=?1 AND idx=?2", params![id,idx])?;
        event(
            &tx,
            now,
            id,
            "undo_requested",
            "A person requested undo for the Planning Center lengths.",
        )?;
        crate::journal::step_undone(&tx, id, tool);
        crate::routines::run_undone(&tx, id, now)?;
        tx.commit()?;
        Ok(Some(receipt))
    }

    /// Everything not yet started and not removed will not run.
    pub fn skip_rest(&self, id: &str) -> rusqlite::Result<()> {
        self.db().execute(
            "UPDATE proposal_steps SET status='not_run' WHERE proposal_id=?1 AND status='pending'",
            [id],
        )?;
        Ok(())
    }

    pub fn finish(
        &self,
        id: &str,
        status: ProposalStatus,
        summary: &str,
        now: i64,
    ) -> rusqlite::Result<()> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE proposals SET status=?2, finished_at=?3, summary=?4 WHERE id=?1 AND status='running'",
            params![id, status.as_str(), now, clean_text(summary, RESULT_CHARS, false)],
        )?;
        event(&tx, now, id, "finished", status.as_str())?;
        if matches!(status, ProposalStatus::Failed | ProposalStatus::Partial) {
            crate::routines::run_broken(
                &tx,
                id,
                "this routine's last run did not finish cleanly",
                now,
            )?;
        }
        tx.commit()
    }

    /// Something a person approved that has not started yet.
    pub fn approved_waiting(&self) -> rusqlite::Result<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS(SELECT 1 FROM proposals WHERE status='approved')",
            [],
            |r| r.get::<_, i64>(0),
        )? == 1)
    }

    /// After a crash inside a step: whatever was running is `interrupted`, never run again.
    pub fn interrupt_running(&self, now: i64) -> rusqlite::Result<()> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        interrupt(&tx, now, "'running'")?;
        tx.commit()
    }

    pub fn paused(&self) -> rusqlite::Result<bool> {
        paused(&self.db())
    }

    /// Is "Allow MCP actions" on? A store that cannot answer counts as off.
    pub fn mcp_actions(&self) -> rusqlite::Result<bool> {
        mcp_actions_on(&self.db())
    }

    /// A person's choice (the admin route; no tool reaches this). Turning it ON approves nothing that exists;
    /// turning it OFF is read before every step of a running proposal. `by` is a fixed label of how the person
    /// proved who they are.
    pub fn set_mcp_actions(&self, on: bool, by: &str, now: i64) -> rusqlite::Result<()> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO agent_state(key,value) VALUES ('mcp_actions',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [if on { "1" } else { "0" }],
        )?;
        let (kind, detail) = if on {
            ("mcp_actions_on", "A person switched Allow MCP actions on")
        } else {
            ("mcp_actions_off", "A person switched Allow MCP actions off")
        };
        tx.execute(
            "INSERT INTO proposal_events(ts,proposal_id,kind,detail) VALUES (?1,'-',?2,?3)",
            params![
                now,
                kind,
                format!("{detail} ({}).", clean_text(by, 40, false))
            ],
        )?;
        tx.execute(
            "INSERT INTO audit(ts,token_id,tool,ok,status,bytes) VALUES (?1,NULL,?2,1,200,0)",
            params![now, kind],
        )?;
        tx.commit()
    }

    pub fn set_paused(&self, value: bool, now: i64) -> rusqlite::Result<()> {
        let mut db = self.db();
        let db = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        db.execute(
            "INSERT INTO agent_state(key,value) VALUES ('paused',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [if value { "1" } else { "0" }],
        )?;
        db.execute(
            "INSERT INTO proposal_events(ts,proposal_id,kind,detail) VALUES (?1,'-',?2,?3)",
            params![
                now,
                if value { "paused" } else { "resumed" },
                if value {
                    "A person paused AI actions."
                } else {
                    "A person resumed AI actions."
                }
            ],
        )?;
        if value {
            // A run a routine approved that has not started waits for a person instead.
            crate::routines::return_unallowed(&db, None, now)?;
        }
        db.commit()
    }

    /// Lazy expiry on a timer, plus retention.
    pub fn maintain(&self, now: i64) -> rusqlite::Result<usize> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired = expire(&tx, now)?;
        retention(&tx, now)?;
        crate::oauth::purge(&tx, now)?;
        tx.commit()?;
        Ok(expired)
    }

    pub fn events(&self, id: &str) -> rusqlite::Result<Vec<EventView>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT ts,kind,detail FROM proposal_events WHERE proposal_id=?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok(EventView {
                ts: r.get(0)?,
                kind: r.get(1)?,
                detail: r.get(2)?,
            })
        })?;
        rows.collect()
    }
}

/// The event text of a request the switch approved.
pub const MCP_APPROVED: &str = "Approved automatically because Allow MCP actions was on.";
/// What a run says when the switch was turned off while it ran.
pub const MCP_STOPPED: &str = "MCP actions were switched off; the remaining steps did not run.";
/// What a run says when the person revoked the AI's access (Revoke MCP Access) before or while it ran.
pub const REVOKED_STOPPED: &str =
    "Access for this AI was revoked; the remaining steps did not run.";
/// What a run says when "Allow web AI apps" was switched off while a web app's request was waiting or running.
pub const WEB_STOPPED: &str =
    "Allow web AI apps was switched off; the remaining steps did not run.";
/// What a routine's run says when "Allow agentic routines" was switched off before or while it ran.
pub const ROUTINES_STOPPED: &str =
    "Allow agentic routines was switched off; the remaining steps did not run.";

fn via_web_app_in(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(db
        .query_row(
            "SELECT COALESCE(t.source='oauth',0) FROM proposals p LEFT JOIN tokens t ON t.id=p.token_id WHERE p.id=?1",
            [id],
            |r| r.get::<_, i64>(0).map(|v| v != 0),
        )
        .optional()?
        .unwrap_or(false))
}

pub(crate) fn stop_reason_in(db: &Connection, id: &str) -> rusqlite::Result<Option<&'static str>> {
    // A routine-linked row has `auto` (0/1); no row means the request is not a routine's run.
    let row: Option<(bool, bool, Option<i64>)> = db
        .query_row(
            "SELECT p.by_setting<>0, COALESCE(t.revoked_at IS NOT NULL, 1), r.auto
             FROM proposals p LEFT JOIN tokens t ON t.id=p.token_id
             LEFT JOIN routine_runs r ON r.proposal_id=p.id WHERE p.id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((by_setting, revoked, routine_auto)) = row else {
        return Ok(None);
    };
    if revoked {
        return Ok(Some(REVOKED_STOPPED));
    }
    if by_setting && !mcp_actions_on(db)? {
        return Ok(Some(MCP_STOPPED));
    }
    if routine_auto.is_some_and(|auto| (by_setting || auto != 0) && !crate::routines::global_on(db))
    {
        return Ok(Some(ROUTINES_STOPPED));
    }
    Ok(None)
}

/// "Allow MCP actions": OFF unless a person switched it on.
pub(crate) fn mcp_actions_on(db: &Connection) -> rusqlite::Result<bool> {
    Ok(db
        .query_row(
            "SELECT value FROM agent_state WHERE key='mcp_actions'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|v| v == "1"))
}

pub(crate) fn paused(db: &Connection) -> rusqlite::Result<bool> {
    Ok(db
        .query_row(
            "SELECT value FROM agent_state WHERE key='paused'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|v| v == "1"))
}

/// Who approves. A routine is never a person and never an AI token: it is recorded as such.
#[derive(Clone, Copy)]
pub(crate) enum Actor<'a> {
    Person,
    Routine(&'a str),
    /// "Allow MCP actions" is on: nobody decided this one, the person's switch did.
    Setting,
}

/// The one approval path, for a person and for a routine's guarded auto-run alike: the stored
/// text must still hash to the digest, the token must still be valid, and nothing is paused.
pub(crate) fn approve_in(
    tx: &Connection,
    id: &str,
    digest: Option<&str>,
    remove: &[i64],
    now: i64,
    actor: Actor<'_>,
) -> Result<Decided, DecideError> {
    expire(tx, now)?;
    let Some(view) = load(tx, id)? else {
        return Err(DecideError::NotFound);
    };
    // The stored text must still hash to the digest the human saw.
    let parts: Vec<_> = view
        .steps
        .iter()
        .map(|s| {
            let args = s.args.as_object().cloned().unwrap_or_default();
            let digest = step_digest(&s.tool, &args, &s.preview);
            (s.tool.clone(), args, s.why.clone(), digest)
        })
        .collect();
    let recomputed = proposal_digest(&view.title, &view.reason, &view.sources, &parts);
    let supplied = digest.unwrap_or("");
    if !same_digest(supplied, &view.digest) || !same_digest(&recomputed, &view.digest) {
        return Err(DecideError::Digest);
    }
    match view.status.as_str() {
        "pending" => {}
        "approved" | "running" | "done" | "partial" | "failed" => {
            return Ok(Decided {
                status: view.status,
                repeated: true,
            })
        }
        "expired" => return Err(DecideError::Expired),
        other => return Err(DecideError::NotPending(other.to_string())),
    }
    if paused(tx)? {
        return Err(DecideError::Paused);
    }
    if matches!(actor, Actor::Setting) && !mcp_actions_on(tx)? {
        return Err(DecideError::McpOff);
    }
    let active: i64 = tx.query_row(
        "SELECT COUNT(*) FROM tokens WHERE id=?1 AND revoked_at IS NULL",
        [view.token_id],
        |r| r.get(0),
    )?;
    if active == 0 {
        return Err(DecideError::TokenRevoked);
    }
    let mut remove = remove.to_vec();
    remove.sort_unstable();
    let before = remove.len();
    remove.dedup();
    if before != remove.len()
        || remove
            .iter()
            .any(|idx| !view.steps.iter().any(|s| s.idx == *idx))
        || remove.len() >= view.steps.len()
    {
        return Err(DecideError::Steps);
    }
    for idx in &remove {
        tx.execute(
            "UPDATE proposal_steps SET status='removed' WHERE proposal_id=?1 AND idx=?2",
            params![id, idx],
        )?;
    }
    tx.execute(
        "UPDATE proposals SET status='approved', decided_at=?2 WHERE id=?1 AND status='pending'",
        params![id, now],
    )?;
    if matches!(actor, Actor::Setting) {
        tx.execute("UPDATE proposals SET by_setting=1 WHERE id=?1", [id])?;
    }
    let detail = match actor {
        Actor::Routine(routine) => {
            format!(
                "Approved automatically by your routine ({}).",
                routine_label(tx, routine)
            )
        }
        Actor::Setting => MCP_APPROVED.to_string(),
        Actor::Person if remove.is_empty() => "Approved as proposed.".to_string(),
        Actor::Person => format!("Approved with {} step(s) removed.", remove.len()),
    };
    event(tx, now, id, "approved", &detail)?;
    match actor {
        Actor::Person => {
            crate::journal::proposal_decided(
                tx,
                id,
                crate::journal::Decision::Approved { removed: &remove },
                now,
            );
            if !remove.is_empty() {
                crate::routines::run_broken(
                    tx,
                    id,
                    "you removed a step from one of this routine's requests",
                    now,
                )?;
            }
        }
        Actor::Routine(_) | Actor::Setting => {
            crate::journal::proposal_decided(tx, id, crate::journal::Decision::Auto, now);
        }
    }
    Ok(Decided {
        status: "approved".into(),
        repeated: false,
    })
}

fn routine_label(db: &Connection, id: &str) -> String {
    db.query_row("SELECT name FROM routines WHERE id=?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .unwrap_or_else(|_| "removed".into())
}

fn finish_unrun(
    db: &Connection,
    id: &str,
    status: &str,
    summary: &str,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE proposal_steps SET status='not_run' WHERE proposal_id=?1 AND status='pending'",
        [id],
    )?;
    db.execute(
        "UPDATE proposals SET status=?2, finished_at=?3, summary=?4 WHERE id=?1",
        params![id, status, now, summary],
    )?;
    Ok(())
}
