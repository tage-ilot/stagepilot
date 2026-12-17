//! Routines: a request a person approved before, saved so an AI can ask for it again each week, and
//! the guarded auto-run that lets it go ahead without asking.
//!
//! Who may do what is the point of this module:
//! * Only a person (an admin route) creates, edits, enables, disables or deletes a routine, or turns
//!   auto-run on. No AI tool reaches any function here that writes a routine.
//! * Whether a request runs without asking is decided HERE, by [`Store::auto_approve`], after the
//!   request exists and inside one transaction. The caller (the AI) passes nothing that influences it.
//! * Every doubt leaves the request waiting in the inbox, with the reason recorded.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::{
    journal::{
        ADD_SONGS, AUTO_PRESENTER, CHOOSE_SETLIST, RELOAD_PLAN, SELECT_PLAN, UPDATE_LENGTHS,
    },
    proposals::{
        approve_in, canonical, clean_text, event, expire, load, new_id, paused, sha, Actor,
        ProposalView,
    },
    store::Store,
};

pub const MAX_ROUTINES: usize = 20;
pub const NAME_CHARS: usize = 60;
/// Earlier finished runs of this version, in a row, each approved as shown, before auto-run may act.
pub const CLEAN_RUNS_NEEDED: usize = 3;
pub const AUTO_COOLDOWN_SECONDS: i64 = 6 * 60 * 60;
pub const AUTO_DAY_SECONDS: i64 = 24 * 60 * 60;
pub const AUTO_PER_DAY: i64 = 3;
pub const SAME_REQUEST_SECONDS: i64 = 24 * 60 * 60;
pub const HISTORY_DOTS: usize = 8;
const MAX_VALUE_ITEMS: usize = 50;

/// The only tools a routine may run without asking. `update_planning_center_song_lengths` writes to
/// Planning Center and is deliberately absent: it always waits for a person.
pub const AUTO_TOOLS: [&str; 5] = [
    SELECT_PLAN,
    RELOAD_PLAN,
    AUTO_PRESENTER,
    CHOOSE_SETLIST,
    ADD_SONGS,
];

/// A part of a step that a person may let the AI fill in each time. Everything else is fixed at
/// the approved value. This is code, not data.
pub struct Group {
    pub name: &'static str,
    pub tool: &'static str,
    pub words: &'static str,
    /// The argument names this group stands for; exactly one of them is supplied per run.
    pub fields: &'static [&'static str],
}

pub const GROUPS: [Group; 3] = [
    Group {
        name: "plan",
        tool: SELECT_PLAN,
        words: "the plan",
        fields: &["plan_id", "date"],
    },
    Group {
        name: "songs",
        tool: ADD_SONGS,
        words: "the songs",
        fields: &["titles", "setlist_song_ids", "content_ids"],
    },
    Group {
        name: "setlist",
        tool: CHOOSE_SETLIST,
        words: "the setlist",
        fields: &["setlist_id"],
    },
];

fn group(name: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.name == name)
}

/// Warnings a tool's check always carries and that are not news. Passed in by the server (the texts
/// live where the checks are written); any other warning keeps a run waiting.
pub struct Policy {
    pub standing: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Debug)]
pub struct RoutineRef {
    pub id: String,
    pub version: i64,
    pub name: String,
}

#[derive(Serialize)]
pub struct RoutineNote {
    pub id: String,
    pub name: String,
    pub version: i64,
    /// True when the routine approved this request by itself.
    pub auto: bool,
    /// Why it is waiting for a person even though it came from a routine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RoutineError {
    NotFound,
    Invalid(String),
    Conflict(String),
    Store,
}

impl From<rusqlite::Error> for RoutineError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Auto {
    Approved,
    /// Stays in the inbox; the reason is recorded and shown.
    Waiting(String),
    /// Not a routine's request, or already decided: nothing to evaluate.
    Skipped,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct SavedStep {
    tool: String,
    args: Map<String, Value>,
    why: String,
    writes_external: bool,
}

struct Routine {
    id: String,
    name: String,
    version: i64,
    enabled: bool,
    auto_run: bool,
    auto_by: Option<String>,
    auto_at: Option<i64>,
    notice: Option<String>,
    steps: Vec<SavedStep>,
    variable: Vec<String>,
    created_at: i64,
    updated_at: i64,
}

const SELECT: &str = "SELECT id,name,version,enabled,auto_run,auto_by,auto_at,notice,steps_json,variable_json,created_at,updated_at FROM routines";

fn bad_data() -> rusqlite::Error {
    rusqlite::Error::InvalidQuery
}

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Routine> {
    let steps: String = r.get(8)?;
    let variable: String = r.get(9)?;
    Ok(Routine {
        id: r.get(0)?,
        name: r.get(1)?,
        version: r.get(2)?,
        enabled: r.get::<_, i64>(3)? != 0,
        auto_run: r.get::<_, i64>(4)? != 0,
        auto_by: r.get(5)?,
        auto_at: r.get(6)?,
        notice: r.get(7)?,
        steps: serde_json::from_str(&steps).map_err(|_| bad_data())?,
        variable: serde_json::from_str(&variable).map_err(|_| bad_data())?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

fn find(db: &Connection, id: &str) -> rusqlite::Result<Option<Routine>> {
    db.query_row(&format!("{SELECT} WHERE id=?1"), [id], read)
        .optional()
}

pub(crate) fn migrate_v5(tx: &Connection) -> rusqlite::Result<()> {
    // Additive only: new tables, and one new column with a default on the journal.
    tx.execute_batch(
        "CREATE TABLE routines (id TEXT PRIMARY KEY CHECK(length(id)=32), name TEXT NOT NULL,
           version INTEGER NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, auto_run INTEGER NOT NULL DEFAULT 0,
           auto_by TEXT, auto_at INTEGER, notice TEXT, steps_json TEXT NOT NULL, variable_json TEXT NOT NULL,
           created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, source_proposal TEXT);
         CREATE TABLE routine_runs (proposal_id TEXT PRIMARY KEY, routine_id TEXT NOT NULL,
           routine_name TEXT NOT NULL, version INTEGER NOT NULL, created_at INTEGER NOT NULL,
           auto INTEGER NOT NULL DEFAULT 0, auto_at INTEGER, waiting TEXT, undone INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX routine_runs_routine ON routine_runs(routine_id, created_at);
         ALTER TABLE habit_journal ADD COLUMN auto INTEGER NOT NULL DEFAULT 0;
         INSERT INTO schema_version VALUES (5);",
    )
}

// ---- the link between a request and its routine --------------------------------------------------------

pub(crate) fn link(
    db: &Connection,
    proposal_id: &str,
    routine: &RoutineRef,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO routine_runs(proposal_id,routine_id,routine_name,version,created_at) VALUES (?1,?2,?3,?4,?5)",
        params![proposal_id, routine.id, routine.name, routine.version, now],
    )?;
    Ok(())
}

struct Link {
    routine_id: String,
    version: i64,
}

fn link_of(db: &Connection, proposal_id: &str) -> rusqlite::Result<Option<Link>> {
    db.query_row(
        "SELECT routine_id,version FROM routine_runs WHERE proposal_id=?1",
        [proposal_id],
        |r| {
            Ok(Link {
                routine_id: r.get(0)?,
                version: r.get(1)?,
            })
        },
    )
    .optional()
}

pub(crate) fn note(db: &Connection, proposal_id: &str) -> rusqlite::Result<Option<RoutineNote>> {
    db.query_row(
        "SELECT routine_id,routine_name,version,auto,waiting FROM routine_runs WHERE proposal_id=?1",
        [proposal_id],
        |r| {
            Ok(RoutineNote {
                id: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                auto: r.get::<_, i64>(3)? != 0,
                waiting: r.get(4)?,
            })
        },
    )
    .optional()
}

/// "Allow agentic routines": OFF until a person switches it on.
pub(crate) fn global_on(db: &Connection) -> bool {
    db.query_row(
        "SELECT value FROM agent_state WHERE key='routines_global'",
        [],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .is_some_and(|v| v == "1")
}

pub(crate) fn auto_unseen(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT COUNT(*) FROM routine_runs WHERE auto=1 AND auto_at > COALESCE((SELECT CAST(value AS INTEGER) FROM agent_state WHERE key='routines_seen_at'),0)",
        [],
        |r| r.get(0),
    )
}

/// Why a routine may NOT run by itself right now (switch, pause, or the routine itself), or `None`.
fn unallowed_reason(
    db: &Connection,
    routine_id: &str,
    version: i64,
) -> rusqlite::Result<Option<String>> {
    if !global_on(db) {
        return Ok(Some(
            "running routines without asking is switched off".into(),
        ));
    }
    if paused(db)? {
        return Ok(Some("AI actions are paused".into()));
    }
    let Some(routine) = find(db, routine_id)? else {
        return Ok(Some("the routine was removed".into()));
    };
    Ok(if !routine.enabled {
        Some("the routine is turned off".into())
    } else if routine.version != version {
        Some("the routine was changed after this request was made".into())
    } else if !routine.auto_run {
        Some("running this routine without asking is not switched on".into())
    } else {
        None
    })
}

/// A run a routine approved by itself that has not started goes back to waiting for a person when
/// it is no longer allowed (switch off, paused, routine changed or removed). Never touches a run
/// that already started, and never anything a person approved.
pub(crate) fn return_unallowed(
    db: &Connection,
    only: Option<&str>,
    now: i64,
) -> rusqlite::Result<()> {
    let mut stmt = db.prepare(
        "SELECT p.id,r.routine_id,r.version FROM routine_runs r JOIN proposals p ON p.id=r.proposal_id
         WHERE r.auto=1 AND p.status='approved' AND (?1 IS NULL OR r.routine_id=?1)",
    )?;
    let queued: Vec<(String, String, i64)> = stmt
        .query_map([only], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (id, routine, version) in queued {
        let Some(reason) = unallowed_reason(db, &routine, version)? else {
            continue;
        };
        db.execute(
            "UPDATE proposals SET status='pending', decided_at=NULL WHERE id=?1 AND status='approved'",
            [&id],
        )?;
        db.execute(
            "UPDATE routine_runs SET auto=0, auto_at=NULL, waiting=?2 WHERE proposal_id=?1",
            params![id, clean_text(&reason, 200, false)],
        )?;
        event(
            db,
            now,
            &id,
            "returned",
            &format!("Waiting for you: {reason}."),
        )?;
        crate::journal::proposal_unapproved(db, &id);
    }
    Ok(())
}

/// A run of this routine did not go as approved: it breaks the streak, and switches auto-run off
/// with a notice until a person turns it on again.
pub(crate) fn run_broken(
    db: &Connection,
    proposal_id: &str,
    why: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let Some(link) = link_of(db, proposal_id)? else {
        return Ok(());
    };
    let changed = db.execute(
        "UPDATE routines SET auto_run=0, auto_by=NULL, auto_at=NULL, notice=?3, updated_at=?4
         WHERE id=?1 AND version=?2 AND auto_run=1",
        params![
            link.routine_id,
            link.version,
            format!("Stopped running without asking because {why}."),
            now
        ],
    )?;
    if changed == 1 {
        event(
            db,
            now,
            proposal_id,
            "auto_off",
            "Running this routine without asking was switched off.",
        )?;
        return_unallowed(db, Some(&link.routine_id), now)?;
    }
    Ok(())
}

pub(crate) fn run_undone(db: &Connection, proposal_id: &str, now: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE routine_runs SET undone=1 WHERE proposal_id=?1",
        [proposal_id],
    )?;
    run_broken(db, proposal_id, "you undid one of its steps", now)
}

// ---- how a finished run counts -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RunResult {
    AsShown,
    Changed,
    NotNow,
    Failed,
    Waiting,
    Neutral,
}

impl RunResult {
    fn word(self) -> &'static str {
        match self {
            Self::AsShown => "as_shown",
            Self::Changed => "changed",
            Self::NotNow => "not_now",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Neutral => "withdrawn",
        }
    }
}

fn classify(status: &str, removed: i64, undone: bool) -> RunResult {
    match status {
        "pending" | "approved" | "running" => RunResult::Waiting,
        "done" if removed == 0 && !undone => RunResult::AsShown,
        "done" => RunResult::Changed,
        "rejected" | "expired" => RunResult::NotNow,
        "failed" | "partial" | "interrupted" => RunResult::Failed,
        _ => RunResult::Neutral,
    }
}

struct RunRow {
    proposal_id: String,
    at: i64,
    auto: bool,
    result: RunResult,
}

fn runs(
    db: &Connection,
    routine_id: &str,
    version: Option<i64>,
    except: Option<&str>,
    limit: usize,
) -> rusqlite::Result<Vec<RunRow>> {
    let mut stmt = db.prepare(
        "SELECT r.proposal_id,r.created_at,r.auto,p.status,
           (SELECT COUNT(*) FROM proposal_steps s WHERE s.proposal_id=p.id AND s.status='removed'),r.undone
         FROM routine_runs r JOIN proposals p ON p.id=r.proposal_id
         WHERE r.routine_id=?1 AND (?2 IS NULL OR r.version=?2) AND (?3 IS NULL OR r.proposal_id<>?3)
         ORDER BY r.created_at DESC, r.rowid DESC LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![routine_id, version, except, limit as i64], |r| {
        Ok(RunRow {
            proposal_id: r.get(0)?,
            at: r.get(1)?,
            auto: r.get::<_, i64>(2)? != 0,
            result: classify(&r.get::<_, String>(3)?, r.get(4)?, r.get::<_, i64>(5)? != 0),
        })
    })?;
    rows.collect()
}

// ---- the decision ---------------------------------------------------------------------------------------------------

fn fixed_part(tool: &str, args: &Map<String, Value>, variable: &[String]) -> String {
    let mut fixed = args.clone();
    for name in variable {
        if let Some(group) = group(name).filter(|g| g.tool == tool) {
            for field in group.fields {
                fixed.remove(*field);
            }
        }
    }
    canonical(&Value::Object(fixed))
}

fn tool_words(tool: &str) -> &'static str {
    match tool {
        SELECT_PLAN => "choose the plan",
        RELOAD_PLAN => "reload the plan",
        AUTO_PRESENTER => "set Auto-Presenter",
        CHOOSE_SETLIST => "choose the Playback setlist",
        ADD_SONGS => "add songs to a playlist",
        UPDATE_LENGTHS => "update Planning Center song lengths",
        _ => "an unknown step",
    }
}

/// The first reason this request may not run by itself, or `None` when every condition holds. Run
/// inside the transaction that would approve it.
fn doubt(
    db: &Connection,
    view: &ProposalView,
    link: &Link,
    policy: &Policy,
    now: i64,
) -> rusqlite::Result<Option<String>> {
    // (a) auto-run is on for this routine at this version; global switch and pause are off; the AI
    // behind the request may still propose.
    if let Some(reason) = unallowed_reason(db, &link.routine_id, link.version)? {
        return Ok(Some(reason));
    }
    let token: Option<(String, Option<i64>, Option<i64>)> = db
        .query_row(
            "SELECT scopes,revoked_at,expires_at FROM tokens WHERE id=?1",
            [view.token_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match token {
        Some((scope, None, expires)) if expires.is_none_or(|at| at > now) => {
            if scope != "propose" {
                return Ok(Some("that AI may only read, not propose".into()));
            }
        }
        _ => return Ok(Some("that AI's access was removed or has expired".into())),
    }
    let Some(routine) = find(db, &link.routine_id)? else {
        return Ok(Some("the routine was removed".into()));
    };
    // (b) the same tools, the same count, the same order; every fixed value exactly as approved.
    if view.steps.len() != routine.steps.len() {
        return Ok(Some(
            "the steps are not the same as the ones you approved".into(),
        ));
    }
    for (step, saved) in view.steps.iter().zip(&routine.steps) {
        if step.tool != saved.tool {
            return Ok(Some(
                "the steps are not the same as the ones you approved".into(),
            ));
        }
        let args = step.args.as_object().cloned().unwrap_or_default();
        if fixed_part(&step.tool, &args, &routine.variable)
            != fixed_part(&saved.tool, &saved.args, &routine.variable)
        {
            return Ok(Some("a value you fixed in the routine is different".into()));
        }
        for name in routine.variable.iter() {
            if let Some(group) = group(name).filter(|g| g.tool == step.tool) {
                if group
                    .fields
                    .iter()
                    .filter(|f| args.contains_key(**f))
                    .count()
                    != 1
                {
                    return Ok(Some("the part the AI fills in is not as expected".into()));
                }
            }
        }
    }
    // (c) only tools that may run without asking.
    for step in &view.steps {
        if !AUTO_TOOLS.contains(&step.tool.as_str()) {
            return Ok(Some(format!(
                "it would {}, which always waits for you",
                tool_words(&step.tool)
            )));
        }
    }
    // (d) the fresh check shows nothing new: no warning beyond the standing ones, and it writes to
    // the outside world exactly as before.
    for (step, saved) in view.steps.iter().zip(&routine.steps) {
        if step.preview.writes_external != saved.writes_external {
            return Ok(Some(
                "this step now changes a different kind of thing than before".into(),
            ));
        }
        for warning in &step.preview.warnings {
            let standing = policy
                .standing
                .iter()
                .any(|(tool, text)| *tool == step.tool && text == warning);
            if !standing {
                return Ok(Some(format!(
                    "the check shows something new: {}",
                    clean_text(warning, 120, false)
                )));
            }
        }
    }
    // (e) the last three finished runs of this version were all approved as shown.
    let earlier: Vec<RunRow> = runs(db, &link.routine_id, Some(link.version), Some(&view.id), 50)?
        .into_iter()
        .filter(|r| !matches!(r.result, RunResult::Waiting | RunResult::Neutral))
        .take(CLEAN_RUNS_NEEDED)
        .collect();
    if earlier.len() < CLEAN_RUNS_NEEDED || earlier.iter().any(|r| r.result != RunResult::AsShown) {
        return Ok(Some(format!(
            "its last {CLEAN_RUNS_NEEDED} runs were not all approved as shown"
        )));
    }
    // (f) rate limits, and the same request is never run by itself twice.
    let count = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> rusqlite::Result<i64> {
        db.query_row(sql, args, |r| r.get(0))
    };
    if count(
        "SELECT COUNT(*) FROM routine_runs WHERE routine_id=?1 AND auto=1 AND auto_at>?2",
        &[&link.routine_id, &(now - AUTO_COOLDOWN_SECONDS)],
    )? > 0
    {
        return Ok(Some("it already ran by itself in the last 6 hours".into()));
    }
    if count(
        "SELECT COUNT(*) FROM routine_runs WHERE auto=1 AND auto_at>?1",
        &[&(now - AUTO_DAY_SECONDS)],
    )? >= AUTO_PER_DAY
    {
        return Ok(Some(
            "routines already ran by themselves three times in the last day".into(),
        ));
    }
    if count(
        "SELECT COUNT(*) FROM routine_runs r JOIN proposals p ON p.id=r.proposal_id
         WHERE r.routine_id=?1 AND r.auto=1 AND r.auto_at>?2 AND p.digest=?3 AND p.id<>?4",
        &[
            &link.routine_id,
            &(now - SAME_REQUEST_SECONDS),
            &view.digest,
            &view.id,
        ],
    )? > 0
    {
        return Ok(Some(
            "the same request already ran by itself in the last day".into(),
        ));
    }
    Ok(None)
}

impl Store {
    /// Decide, after the request exists, whether it runs without asking. Everything is read and
    /// changed inside one transaction, so two calls at once cannot both pass. The caller supplies
    /// nothing but the request's id.
    pub fn auto_approve(&self, id: &str, policy: &Policy, now: i64) -> rusqlite::Result<Auto> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let Some(link) = link_of(&tx, id)? else {
            return Ok(Auto::Skipped);
        };
        let Some(view) = load(&tx, id)? else {
            return Ok(Auto::Skipped);
        };
        if view.status != "pending" {
            return Ok(Auto::Skipped);
        }
        let reason = match doubt(&tx, &view, &link, policy, now)? {
            Some(reason) => reason,
            None => {
                match approve_in(
                    &tx,
                    id,
                    Some(&view.digest),
                    &[],
                    now,
                    Actor::Routine(&link.routine_id),
                ) {
                    Ok(_) => {
                        tx.execute(
                            "UPDATE routine_runs SET auto=1, auto_at=?2, waiting=NULL WHERE proposal_id=?1",
                            params![id, now],
                        )?;
                        tx.execute(
                            "INSERT INTO audit(ts,token_id,tool,ok,status,bytes) VALUES (?1,?2,'routine_auto_run',1,200,0)",
                            params![now, view.token_id],
                        )?;
                        tx.commit()?;
                        return Ok(Auto::Approved);
                    }
                    Err(crate::proposals::DecideError::Store) => return Err(bad_data()),
                    Err(_) => "StagePilot could not approve it safely".to_string(),
                }
            }
        };
        let reason = clean_text(&reason, 200, false);
        tx.execute(
            "UPDATE routine_runs SET waiting=?2 WHERE proposal_id=?1",
            params![id, reason],
        )?;
        event(
            &tx,
            now,
            id,
            "waiting",
            &format!("Waiting for you: {reason}."),
        )?;
        tx.commit()?;
        Ok(Auto::Waiting(reason))
    }

    // ---- a person's controls ---------------------------------------------------------------------------------

    pub fn create_routine(
        &self,
        proposal_id: &str,
        name: &str,
        variable: &[String],
        now: i64,
    ) -> Result<String, RoutineError> {
        let name = clean_text(name, NAME_CHARS, false);
        if name.is_empty() || name.chars().count() > NAME_CHARS {
            return Err(RoutineError::Invalid(format!(
                "Give the routine a name of up to {NAME_CHARS} characters."
            )));
        }
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let Some(view) = load(&tx, proposal_id)? else {
            return Err(RoutineError::NotFound);
        };
        if view.status != "done" {
            return Err(RoutineError::Conflict(
                "Only a request that was approved and finished can be saved as a routine.".into(),
            ));
        }
        if note(&tx, proposal_id)?.is_some_and(|n| n.auto) {
            return Err(RoutineError::Conflict(
                "That run was started by a routine; save a request you approved yourself.".into(),
            ));
        }
        let steps: Vec<SavedStep> = view
            .steps
            .iter()
            .filter(|s| s.status == "done")
            .map(|s| SavedStep {
                tool: s.tool.clone(),
                args: s.args.as_object().cloned().unwrap_or_default(),
                why: s.why.clone(),
                writes_external: s.preview.writes_external,
            })
            .collect();
        if steps.is_empty() {
            return Err(RoutineError::Conflict("That request ran no steps.".into()));
        }
        let variable = check_variable(variable, &steps)?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM routines", [], |r| r.get(0))?;
        if count as usize >= MAX_ROUTINES {
            return Err(RoutineError::Conflict(format!(
                "StagePilot already holds {MAX_ROUTINES} routines; delete one first."
            )));
        }
        let taken: i64 = tx.query_row(
            "SELECT COUNT(*) FROM routines WHERE lower(name)=lower(?1)",
            [&name],
            |r| r.get(0),
        )?;
        if taken > 0 {
            return Err(RoutineError::Conflict(
                "A routine with that name already exists.".into(),
            ));
        }
        let id = new_id().map_err(|_| RoutineError::Store)?;
        tx.execute(
            "INSERT INTO routines(id,name,version,enabled,auto_run,steps_json,variable_json,created_at,updated_at,source_proposal)
             VALUES (?1,?2,1,1,0,?3,?4,?5,?5,?6)",
            params![
                id,
                name,
                serde_json::to_string(&steps).map_err(|_| RoutineError::Store)?,
                serde_json::to_string(&variable).map_err(|_| RoutineError::Store)?,
                now,
                proposal_id
            ],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_routine(&self, id: &str, name: &str, now: i64) -> Result<(), RoutineError> {
        let name = clean_text(name, NAME_CHARS, false);
        if name.is_empty() {
            return Err(RoutineError::Invalid("Give the routine a name.".into()));
        }
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let taken: i64 = tx.query_row(
            "SELECT COUNT(*) FROM routines WHERE lower(name)=lower(?1) AND id<>?2",
            params![name, id],
            |r| r.get(0),
        )?;
        if taken > 0 {
            return Err(RoutineError::Conflict(
                "A routine with that name already exists.".into(),
            ));
        }
        if tx.execute(
            "UPDATE routines SET name=?2, updated_at=?3 WHERE id=?1",
            params![id, name, now],
        )? == 0
        {
            return Err(RoutineError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    /// Turning a routine off also stops running it without asking.
    pub fn set_routine_enabled(
        &self,
        id: &str,
        enabled: bool,
        now: i64,
    ) -> Result<(), RoutineError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(routine) = find(&tx, id)? else {
            return Err(RoutineError::NotFound);
        };
        if routine.enabled == enabled {
            return Ok(());
        }
        if enabled {
            tx.execute(
                "UPDATE routines SET enabled=1, updated_at=?2 WHERE id=?1",
                params![id, now],
            )?;
        } else {
            tx.execute(
                "UPDATE routines SET enabled=0, auto_run=0, auto_by=NULL, auto_at=NULL, notice=NULL, updated_at=?2 WHERE id=?1",
                params![id, now],
            )?;
            return_unallowed(&tx, Some(id), now)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A new version: what the AI fills in changed, so earlier runs no longer count and
    /// auto-run goes back to off.
    pub fn set_routine_variable(
        &self,
        id: &str,
        variable: &[String],
        now: i64,
    ) -> Result<(), RoutineError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(routine) = find(&tx, id)? else {
            return Err(RoutineError::NotFound);
        };
        let variable = check_variable(variable, &routine.steps)?;
        tx.execute(
            "UPDATE routines SET version=version+1, variable_json=?2, auto_run=0, auto_by=NULL, auto_at=NULL,
               notice=?3, updated_at=?4 WHERE id=?1",
            params![
                id,
                serde_json::to_string(&variable).map_err(|_| RoutineError::Store)?,
                "Running without asking was switched off because you changed what your AI fills in.",
                now
            ],
        )?;
        return_unallowed(&tx, Some(id), now)?;
        tx.commit()?;
        Ok(())
    }

    /// Turning it ON needs the digest of the exact list the person was shown; the server records
    /// when. Turning it OFF is immediate and needs nothing.
    pub fn set_auto_run(
        &self,
        id: &str,
        on: bool,
        confirm_digest: Option<&str>,
        by: &str,
        now: i64,
    ) -> Result<(), RoutineError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(routine) = find(&tx, id)? else {
            return Err(RoutineError::NotFound);
        };
        if on {
            if !routine.enabled {
                return Err(RoutineError::Conflict(
                    "Turn the routine on before letting it run without asking.".into(),
                ));
            }
            let shown = confirm_of(&routine).digest;
            if confirm_digest.is_none_or(|d| d != shown) {
                return Err(RoutineError::Conflict(
                    "The routine changed, or the list was not confirmed. Review it and confirm again.".into(),
                ));
            }
            tx.execute(
                "UPDATE routines SET auto_run=1, auto_by=?2, auto_at=?3, notice=NULL, updated_at=?3 WHERE id=?1",
                params![id, clean_text(by, 40, false), now],
            )?;
        } else {
            tx.execute(
                "UPDATE routines SET auto_run=0, auto_by=NULL, auto_at=NULL, notice=NULL, updated_at=?2 WHERE id=?1",
                params![id, now],
            )?;
            return_unallowed(&tx, Some(id), now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_routine(&self, id: &str, now: i64) -> Result<(), RoutineError> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("DELETE FROM routines WHERE id=?1", [id])? == 0 {
            return Err(RoutineError::NotFound);
        }
        return_unallowed(&tx, Some(id), now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn routines_global(&self) -> bool {
        global_on(&self.db())
    }

    pub fn set_routines_global(&self, on: bool, now: i64) -> rusqlite::Result<()> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO agent_state(key,value) VALUES ('routines_global',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [if on { "1" } else { "0" }],
        )?;
        tx.execute(
            "INSERT INTO proposal_events(ts,proposal_id,kind,detail) VALUES (?1,'-',?2,?3)",
            params![
                now,
                if on {
                    "routines_allowed"
                } else {
                    "routines_stopped"
                },
                if on {
                    "A person allowed routines to run without asking."
                } else {
                    "A person stopped routines from running without asking."
                }
            ],
        )?;
        if !on {
            return_unallowed(&tx, None, now)?;
        }
        tx.commit()
    }

    pub fn mark_auto_seen(&self, now: i64) -> rusqlite::Result<()> {
        self.db().execute(
            "INSERT INTO agent_state(key,value) VALUES ('routines_seen_at',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [now.to_string()],
        )?;
        Ok(())
    }

    /// Tests only: every row of every table that could hold text about a routine or a request.
    #[doc(hidden)]
    pub fn dump_for_test(&self) -> String {
        let db = self.db();
        let mut out = String::new();
        for table in [
            "routines",
            "routine_runs",
            "proposals",
            "proposal_steps",
            "proposal_events",
            "audit",
            "habit_journal",
            "preferences",
        ] {
            let Ok(mut stmt) = db.prepare(&format!("SELECT * FROM {table}")) else {
                continue;
            };
            let columns = stmt.column_count();
            let Ok(rows) = stmt.query_map([], |r| {
                (0..columns)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            }) else {
                continue;
            };
            for row in rows.flatten() {
                out.push_str(&format!("{table}: {}\n", row.join(" | ")));
            }
        }
        out
    }

    /// Tests only: change a routine's switch behind the store's back, as a crash or a bug might.
    #[doc(hidden)]
    pub fn routines_sql_for_test(&self, sql: &str) {
        let _ = self.db().execute_batch(sql);
    }

    // ---- views -------------------------------------------------------------------------------------------------

    pub fn routines(&self, now: i64) -> rusqlite::Result<RoutinesView> {
        let db = self.db();
        expire(&db, now)?;
        let mut stmt = db.prepare(&format!(
            "{SELECT} ORDER BY created_at, rowid LIMIT {MAX_ROUTINES}"
        ))?;
        let list: Vec<Routine> = stmt.query_map([], read)?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut routines = Vec::new();
        for routine in &list {
            let history = runs(&db, &routine.id, None, None, HISTORY_DOTS)?;
            routines.push(view_of(routine, &history));
        }
        Ok(RoutinesView {
            global: global_on(&db),
            groups: GROUPS
                .iter()
                .map(|g| GroupView {
                    name: g.name,
                    tool: g.tool,
                    words: g.words,
                })
                .collect(),
            routines,
        })
    }

    /// What the AI sees: names, steps in words, what it must supply, whether auto-run is on, and
    /// how the last run went. No ids of anything but the routine, no fixed values.
    pub fn agent_routines(&self, now: i64) -> rusqlite::Result<Vec<AgentRoutine>> {
        let db = self.db();
        expire(&db, now)?;
        let mut stmt = db.prepare(&format!(
            "{SELECT} WHERE enabled=1 ORDER BY created_at, rowid LIMIT {MAX_ROUTINES}"
        ))?;
        let list: Vec<Routine> = stmt.query_map([], read)?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut out = Vec::new();
        for routine in list {
            let last = runs(&db, &routine.id, None, None, 1)?;
            out.push(AgentRoutine {
                id: routine.id.clone(),
                name: routine.name.clone(),
                version: routine.version,
                steps: routine
                    .steps
                    .iter()
                    .map(|s| describe(&s.tool, &s.args, &routine.variable))
                    .collect(),
                needs: needs_of(&routine),
                auto_run: routine.auto_run,
                last_run: last.first().map(|r| LastRun {
                    at: r.at,
                    result: r.result.word(),
                }),
            });
        }
        Ok(out)
    }

    /// The steps for one run: the saved ones, with the values the AI supplied in the variable
    /// parts only. The result goes through the same proposal path as `propose_setup`.
    pub fn plan_run(
        &self,
        routine_id: &str,
        version: Option<i64>,
        values: &Map<String, Value>,
        now: i64,
    ) -> rusqlite::Result<Result<RunPlan, RunRefusal>> {
        let db = self.db();
        expire(&db, now)?;
        let Some(routine) = find(&db, routine_id)? else {
            return Ok(Err(RunRefusal::Unavailable(
                "There is no routine with that id. Call list_routines to see the current ones."
                    .into(),
            )));
        };
        if !routine.enabled {
            return Ok(Err(RunRefusal::Unavailable(
                "That routine is turned off. Ask the user to turn it on in StagePilot.".into(),
            )));
        }
        if version.is_some_and(|v| v != routine.version) {
            return Ok(Err(RunRefusal::Unavailable(
                "That routine was changed. Call list_routines again to see what it needs.".into(),
            )));
        }
        let variable_fields: Vec<&str> = routine
            .variable
            .iter()
            .filter_map(|n| group(n))
            .flat_map(|g| g.fields.iter().copied())
            .collect();
        for (key, value) in values {
            if !variable_fields.contains(&key.as_str()) {
                let known = GROUPS.iter().any(|g| g.fields.contains(&key.as_str()));
                return Ok(Err(RunRefusal::Invalid(if known {
                    "That value is fixed in this routine and cannot be changed. Send only the values list_routines asks for.".into()
                } else {
                    "That is not a value this routine takes. Send only the values list_routines asks for.".into()
                })));
            }
            if let Err(why) = check_value(key, value) {
                return Ok(Err(RunRefusal::Invalid(why)));
            }
        }
        let mut steps = Vec::new();
        for saved in &routine.steps {
            let mut args = saved.args.clone();
            for name in &routine.variable {
                let Some(group) = group(name).filter(|g| g.tool == saved.tool) else {
                    continue;
                };
                let given: Vec<&str> = group
                    .fields
                    .iter()
                    .copied()
                    .filter(|f| values.contains_key(*f))
                    .collect();
                if given.len() != 1 {
                    return Ok(Err(RunRefusal::Invalid(format!(
                        "Send exactly one of {} for {}.",
                        group.fields.join(", "),
                        group.words
                    ))));
                }
                for field in group.fields {
                    args.remove(*field);
                }
                args.insert(given[0].to_string(), values[given[0]].clone());
            }
            steps.push((saved.tool.clone(), args, saved.why.clone()));
        }
        Ok(Ok(RunPlan {
            routine: RoutineRef {
                id: routine.id,
                version: routine.version,
                name: routine.name,
            },
            steps,
        }))
    }
}

pub struct RunPlan {
    pub routine: RoutineRef,
    pub steps: Vec<(String, Map<String, Value>, String)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunRefusal {
    /// The routine is missing, turned off or changed: a plain answer, not an error.
    Unavailable(String),
    /// The values are wrong: refused with the reason.
    Invalid(String),
}

fn check_variable(names: &[String], steps: &[SavedStep]) -> Result<Vec<String>, RoutineError> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let Some(group) = group(name) else {
            return Err(RoutineError::Invalid(
                "That is not a part the AI can fill in. Choose from the plan, the songs and the setlist.".into(),
            ));
        };
        if !steps.iter().any(|s| s.tool == group.tool) {
            return Err(RoutineError::Invalid(format!(
                "This routine has no step where {} can change.",
                group.words
            )));
        }
        if !out.contains(name) {
            out.push(name.clone());
        }
    }
    out.sort();
    Ok(out)
}

fn check_value(field: &str, value: &Value) -> Result<(), String> {
    let wrong = || format!("{field} is not in the shape this routine expects.");
    let text = |v: &Value, cap: usize| {
        v.as_str()
            .is_some_and(|s| !s.is_empty() && s.chars().count() <= cap)
    };
    let ok = match field {
        "plan_id" => text(value, 128),
        "date" => text(value, 10),
        "titles" => value.as_array().is_some_and(|a| {
            !a.is_empty() && a.len() <= MAX_VALUE_ITEMS && a.iter().all(|t| text(t, 120))
        }),
        "setlist_song_ids" | "content_ids" => value.as_array().is_some_and(|a| {
            !a.is_empty() && a.len() <= MAX_VALUE_ITEMS && a.iter().all(|n| n.as_u64().is_some())
        }),
        "setlist_id" => value.is_null() || value.as_u64().is_some(),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(wrong())
    }
}

// ---- the words a person and an AI read -----------------------------------------------------------------

fn describe(tool: &str, args: &Map<String, Value>, variable: &[String]) -> String {
    let is_variable = |name: &str| variable.iter().any(|v| v == name);
    match tool {
        SELECT_PLAN if is_variable("plan") => "Choose the plan (your AI picks it each time)".into(),
        SELECT_PLAN => "Choose the same plan every time".into(),
        RELOAD_PLAN => "Reload the service plan".into(),
        AUTO_PRESENTER if args.get("enabled").is_none() => match args.get("offset_ms") {
            Some(ms) => format!("Set the Auto-Presenter timing offset to {ms} ms"),
            None => "Change Auto-Presenter".into(),
        },
        AUTO_PRESENTER => format!(
            "Turn Auto-Presenter {}",
            if args
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "on"
            } else {
                "off"
            }
        ),
        CHOOSE_SETLIST if is_variable("setlist") => {
            "Choose the Playback setlist (your AI picks it each time)".into()
        }
        CHOOSE_SETLIST => "Choose the same Playback setlist every time".into(),
        ADD_SONGS => {
            let place = match args.get("after_header").and_then(Value::as_str) {
                Some(header) => format!("after \"{}\"", clean_text(header, 40, false)),
                None => "at the end of the playlist".into(),
            };
            if is_variable("songs") {
                format!("Add the songs {place} (your AI picks them each time)")
            } else {
                format!("Add the same songs {place}")
            }
        }
        UPDATE_LENGTHS => "Update the song lengths in Planning Center".into(),
        "restore_planning_center_song_lengths" => {
            "Restore saved song lengths for the same named Planning Center plan".into()
        }
        _ => "A step StagePilot does not know".into(),
    }
}

#[derive(Serialize)]
pub struct GroupView {
    pub name: &'static str,
    pub tool: &'static str,
    pub words: &'static str,
}

#[derive(Serialize)]
pub struct Confirm {
    pub digest: String,
    pub runs_without_asking: Vec<String>,
    pub still_waits: Vec<String>,
}

fn confirm_of(routine: &Routine) -> Confirm {
    let steps: Vec<String> = routine
        .steps
        .iter()
        .map(|s| describe(&s.tool, &s.args, &routine.variable))
        .collect();
    let all_ok = routine
        .steps
        .iter()
        .all(|s| AUTO_TOOLS.contains(&s.tool.as_str()));
    let mut waits = vec![
        "Anything that differs from what you approved, or that shows a new warning.".to_string(),
        format!("The first {CLEAN_RUNS_NEEDED} runs, until you have approved {CLEAN_RUNS_NEEDED} in a row exactly as shown."),
        "A second run within 6 hours, or a fourth run of any routine in a day.".to_string(),
        "Anything while AI actions are paused.".to_string(),
    ];
    if !all_ok {
        waits.insert(
            0,
            "Every run: it updates Planning Center song lengths, which always waits for you."
                .to_string(),
        );
    }
    let runs = if all_ok { steps } else { vec![] };
    let digest = sha(&canonical(&json!({
        "v": 1, "id": routine.id, "version": routine.version, "runs": runs, "waits": waits,
    })));
    Confirm {
        digest,
        runs_without_asking: runs,
        still_waits: waits,
    }
}

#[derive(Serialize)]
pub struct RunDot {
    pub proposal_id: String,
    pub at: i64,
    pub auto: bool,
    pub result: &'static str,
}

#[derive(Serialize)]
pub struct VariableView {
    pub name: &'static str,
    pub tool: &'static str,
    pub words: &'static str,
}

#[derive(Serialize)]
pub struct FillableView {
    pub name: &'static str,
    pub words: &'static str,
    pub chosen: bool,
}

#[derive(Serialize)]
pub struct RoutineView {
    pub id: String,
    pub name: String,
    pub version: i64,
    pub enabled: bool,
    pub auto_run: bool,
    pub auto_by: Option<String>,
    pub auto_at: Option<i64>,
    pub notice: Option<String>,
    pub summary: String,
    pub steps: Vec<String>,
    pub variable: Vec<VariableView>,
    /// Every part of this routine a person may let an AI fill in, and whether they have.
    pub fillable: Vec<FillableView>,
    pub runs: Vec<RunDot>,
    pub confirm: Confirm,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Serialize)]
pub struct RoutinesView {
    pub global: bool,
    pub groups: Vec<GroupView>,
    pub routines: Vec<RoutineView>,
}

fn view_of(routine: &Routine, history: &[RunRow]) -> RoutineView {
    let steps: Vec<String> = routine
        .steps
        .iter()
        .map(|s| describe(&s.tool, &s.args, &routine.variable))
        .collect();
    RoutineView {
        id: routine.id.clone(),
        name: routine.name.clone(),
        version: routine.version,
        enabled: routine.enabled,
        auto_run: routine.auto_run,
        auto_by: routine.auto_by.clone(),
        auto_at: routine.auto_at,
        notice: routine.notice.clone(),
        summary: steps.join(", "),
        steps,
        variable: routine
            .variable
            .iter()
            .filter_map(|n| group(n))
            .map(|g| VariableView {
                name: g.name,
                tool: g.tool,
                words: g.words,
            })
            .collect(),
        fillable: GROUPS
            .iter()
            .filter(|g| routine.steps.iter().any(|s| s.tool == g.tool))
            .map(|g| FillableView {
                name: g.name,
                words: g.words,
                chosen: routine.variable.iter().any(|v| v == g.name),
            })
            .collect(),
        runs: history
            .iter()
            .map(|r| RunDot {
                proposal_id: r.proposal_id.clone(),
                at: r.at,
                auto: r.auto,
                result: r.result.word(),
            })
            .collect(),
        confirm: confirm_of(routine),
        created_at: routine.created_at,
        updated_at: routine.updated_at,
    }
}

#[derive(Serialize)]
pub struct Need {
    pub name: &'static str,
    pub words: &'static str,
    /// Send exactly one of these.
    pub accepts: Vec<Accepts>,
    /// What it was the first time, as an example only.
    pub example: Value,
}

#[derive(Serialize)]
pub struct Accepts {
    pub field: &'static str,
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Serialize)]
pub struct LastRun {
    pub at: i64,
    pub result: &'static str,
}

#[derive(Serialize)]
pub struct AgentRoutine {
    pub id: String,
    pub name: String,
    pub version: i64,
    pub steps: Vec<String>,
    pub needs: Vec<Need>,
    pub auto_run: bool,
    pub last_run: Option<LastRun>,
}

fn field_type(field: &str) -> &'static str {
    match field {
        "plan_id" => "text",
        "date" => "date as YYYY-MM-DD",
        "titles" => "list of song titles",
        "setlist_song_ids" | "content_ids" => "list of whole numbers",
        _ => "whole number, or null for the setlist on the plan's date",
    }
}

fn needs_of(routine: &Routine) -> Vec<Need> {
    let mut out = Vec::new();
    for name in &routine.variable {
        let Some(group) = group(name) else { continue };
        let Some(step) = routine.steps.iter().find(|s| s.tool == group.tool) else {
            continue;
        };
        let mut example = Map::new();
        for field in group.fields {
            if let Some(value) = step.args.get(*field) {
                example.insert((*field).to_string(), value.clone());
            }
        }
        out.push(Need {
            name: group.name,
            words: group.words,
            accepts: group
                .fields
                .iter()
                .map(|f| Accepts {
                    field: f,
                    kind: field_type(f),
                })
                .collect(),
            example: crate::engine::result_value(&Value::Object(example)),
        });
    }
    out
}

#[cfg(test)]
mod tests;
