//! The proposal engine: build a proposal from an AI's request, and run an approved one.
//!
//! The setup steps themselves (what "choose a plan" means in StagePilot) are behind
//! [`SetupSteps`]; this module knows nothing about them, so the same engine can drive the
//! long-running steps added later (`StepOutcome::Running`, polled until they finish).

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{future::Future, pin::Pin, time::Duration};
use tokio::time::{sleep, timeout_at, Instant};

use crate::{
    proposals::{
        clean_text, step_digest, AgentProposalView, Approval, CreateError, NewProposal, NewStep,
        Preview, ProposalStatus, Run, RunStep, Source, StepStatus, EXCERPT_CHARS, LABEL_CHARS,
        REASON_CHARS, RESULT_CHARS, STALE_MESSAGE, TITLE_CHARS, WEB_STOPPED, WHEN_CHARS, WHY_CHARS,
    },
    registry::sanitize,
    store::{now, Store},
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const MAX_STEPS: usize = 12;
pub const MAX_SOURCES: usize = 10;
pub const HOW_TO_APPROVE: &str = "Open StagePilot > AI requests";
const MAX_LIST_CHARS: usize = 200;
const MAX_LIST_ITEMS: usize = 60;
const MAX_RESULT_BYTES: usize = 128 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const JOB_TIME_LIMIT: Duration = Duration::from_secs(20 * 60);
const JOB_NOT_FOLLOWED: &str = "StagePilot stopped following the job; ProPresenter ends it after the song it is on. Check the playlist before retrying.";
const JOB_TIMED_OUT: &str = "The job was still running at the time limit; check ProPresenter. StagePilot did not cancel the job. Check the playlist before retrying.";

/// A plain-words reason. Never a debug dump, never a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepError(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: String,
}

#[derive(Debug, PartialEq)]
pub enum StepOutcome {
    Done(Value),
    /// A completed attempt with an issue (for example a vendor conflict), with report intact.
    Failed(Value),
    /// The dashboard may restore the exact vendor writes once, using this private receipt.
    WithUndo {
        success: bool,
        result: Value,
        receipt: Value,
    },
    /// The step started something that outlives this call; the engine polls it to the end.
    Running(Job),
}

#[derive(Debug, PartialEq)]
pub enum JobPoll {
    Running(String),
    Done(Value),
    Failed(Value),
}

/// A step that comes before the one being checked (only steps that will run).
pub struct Planned {
    pub tool: String,
    pub args: Map<String, Value>,
}

pub trait SetupSteps: Send + Sync {
    fn tools(&self) -> &'static [&'static str];

    /// Settings that authorize future screen changes cannot be auto-approved, even by a routine.
    fn needs_person(&self, _tool: &str, _args: &Map<String, Value>) -> bool {
        false
    }

    /// Strict argument check; returns the normalised arguments that are stored and digested.
    fn prepare(
        &self,
        tool: &str,
        args: Map<String, Value>,
    ) -> Result<Map<String, Value>, StepError>;

    /// Validate against live state and say in plain words what would change. Changes nothing.
    fn dry_run<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Map<String, Value>,
        earlier: &'a [Planned],
    ) -> BoxFuture<'a, Result<Preview, StepError>>;

    /// Do the step. `run` is the id of the proposal being executed: a step that starts a long job gives the job
    /// a guard that asks [`Store::stop_reason`] for this id between the job's own parts.
    fn execute<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Map<String, Value>,
        preview: &'a Preview,
        run: &'a str,
    ) -> BoxFuture<'a, Result<StepOutcome, StepError>>;

    /// May a web AI app's connection act right now ("Allow web AI apps" is on)? Read when a step executes.
    fn web_apps_allowed(&self) -> bool {
        true
    }

    fn changed(&self, _tool: &str) -> &'static str {
        STALE_MESSAGE
    }

    fn job_timing(&self, _tool: &str) -> (Duration, Duration) {
        (POLL_INTERVAL, JOB_TIME_LIMIT)
    }

    /// Which service this request is about (service type, day, time, plan title), for the habit
    /// journal. Built from the plan and never from anything the AI wrote; `None` when unknown.
    fn context<'a>(
        &'a self,
        _planned: &'a [Planned],
    ) -> BoxFuture<'a, Option<crate::journal::Context>> {
        Box::pin(async { None })
    }

    /// Read the job once. The engine bounds polling and spaces the reads.
    fn poll<'a>(&'a self, tool: &'a str, job: &'a Job) -> BoxFuture<'a, JobPoll>;

    /// The request ended (done, partly done or failed): let go of what its steps held, such as staged upload files.
    fn ended<'a>(&'a self, _steps: &'a [RunStep]) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The AI can correct this: the reason is plain words.
    Invalid(String),
    TooMany,
    /// "Allow MCP actions" is off: nothing was made.
    Off,
    /// A routine's run needs "Allow agentic routines" too, and it is off: nothing was made.
    RoutinesOff,
    /// AI actions are paused: nothing was made.
    Paused,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceIn {
    label: String,
    kind: String,
    when: Option<String>,
    excerpt: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepIn {
    tool: String,
    args: Map<String, Value>,
    why: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposeIn {
    title: String,
    reason: String,
    #[serde(default)]
    sources: Vec<SourceIn>,
    steps: Vec<StepIn>,
}

pub fn sanitize_preview(preview: Preview) -> Preview {
    let list = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .take(MAX_LIST_ITEMS)
            .map(|t| clean_text(&t, MAX_LIST_CHARS, false))
            .collect()
    };
    Preview {
        summary: clean_text(&preview.summary, MAX_LIST_CHARS, false),
        changes: list(preview.changes),
        warnings: list(preview.warnings),
        writes_external: preview.writes_external,
        content_digest: preview.content_digest,
    }
}

fn clean_strings(value: &mut Value) {
    match value {
        Value::String(text) => *text = clean_text(text, RESULT_CHARS, false),
        Value::Array(items) => items.iter_mut().for_each(clean_strings),
        Value::Object(fields) => fields.values_mut().for_each(clean_strings),
        _ => {}
    }
}

/// A step's result is stored and shown as redacted, capped plain text, whatever the system said.
pub fn result_value(value: &Value) -> Value {
    let mut safe = sanitize(value);
    clean_strings(&mut safe);
    if safe.to_string().len() > MAX_RESULT_BYTES {
        json!({"message": "The result is too large to show."})
    } else {
        safe
    }
}

fn reason(error: &StepError) -> String {
    clean_text(&error.0, 300, false)
}

pub struct Proposed {
    pub view: AgentProposalView,
    pub digest: String,
    pub duplicate: bool,
}

/// Validate and dry-run every step; any failure rejects the whole proposal.
pub async fn propose(
    store: &Store,
    steps: &dyn SetupSteps,
    token_id: i64,
    agent_name: &str,
    args: Map<String, Value>,
    at: i64,
) -> Result<Proposed, Refusal> {
    propose_with(
        store,
        steps,
        token_id,
        agent_name,
        args,
        at,
        None,
        Approval::Wait,
    )
    .await
}

/// The same path as [`propose`], for a request made from a routine (the routine and its version are recorded
/// with the request) and for the live path: with `Approval::Setting` the store approves it in the very
/// transaction that makes it, but only while "Allow MCP actions" is on. Nothing else approves here.
#[allow(clippy::too_many_arguments)]
pub async fn propose_with(
    store: &Store,
    steps: &dyn SetupSteps,
    token_id: i64,
    agent_name: &str,
    args: Map<String, Value>,
    at: i64,
    routine: Option<crate::routines::RoutineRef>,
    approval: Approval,
) -> Result<Proposed, Refusal> {
    let invalid = |text: &str| Refusal::Invalid(text.to_string());
    let input: ProposeIn = serde_json::from_value(Value::Object(args)).map_err(|_| {
        invalid("Send {title, reason, sources: [{label, kind, when?, excerpt?}], steps: [{tool, args, why}]} and nothing else.")
    })?;
    let title = clean_text(&input.title, TITLE_CHARS, false);
    let reason_text = clean_text(&input.reason, REASON_CHARS, true);
    if title.is_empty() || reason_text.is_empty() {
        return Err(invalid("A proposal needs a title and a reason."));
    }
    if input.sources.len() > MAX_SOURCES {
        return Err(invalid("Give at most 10 sources."));
    }
    if input.steps.is_empty() || input.steps.len() > MAX_STEPS {
        return Err(invalid("Give between 1 and 12 steps."));
    }
    let mut sources = Vec::new();
    for source in input.sources {
        if !matches!(
            source.kind.as_str(),
            "email" | "document" | "chat" | "other"
        ) {
            return Err(invalid(
                "A source kind must be email, document, chat or other.",
            ));
        }
        let label = clean_text(&source.label, LABEL_CHARS, false);
        if label.is_empty() {
            return Err(invalid("Every source needs a label."));
        }
        sources.push(Source {
            label,
            kind: source.kind,
            when: source
                .when
                .map(|w| clean_text(&w, WHEN_CHARS, false))
                .filter(|w| !w.is_empty()),
            excerpt: source
                .excerpt
                .map(|e| clean_text(&e, EXCERPT_CHARS, true))
                .filter(|e| !e.is_empty()),
        });
    }
    let mut planned: Vec<Planned> = Vec::new();
    let mut prepared = Vec::new();
    for (position, step) in input.steps.into_iter().enumerate() {
        let n = position + 1;
        let Some(tool) = steps.tools().iter().find(|t| **t == step.tool) else {
            return Err(Refusal::Invalid(format!(
                "Step {n}: that is not a setup tool you can propose. Use one of: {}.",
                steps.tools().join(", ")
            )));
        };
        if planned.iter().any(|p| p.tool == *tool) {
            return Err(Refusal::Invalid(format!(
                "Step {n}: {tool} can appear only once in a proposal."
            )));
        }
        let why = clean_text(&step.why, WHY_CHARS, false);
        if why.is_empty() {
            return Err(Refusal::Invalid(format!("Step {n}: say why in 'why'.")));
        }
        let normalised = steps
            .prepare(tool, step.args)
            .map_err(|e| Refusal::Invalid(format!("Step {n} ({tool}): {}", reason(&e))))?;
        let preview = steps
            .dry_run(tool, &normalised, &planned)
            .await
            .map_err(|e| Refusal::Invalid(format!("Step {n} ({tool}): {}", reason(&e))))?;
        prepared.push(NewStep {
            tool: (*tool).to_string(),
            args: normalised.clone(),
            why,
            preview: sanitize_preview(preview),
        });
        planned.push(Planned {
            tool: (*tool).to_string(),
            args: normalised,
        });
    }
    let needs_person = planned
        .iter()
        .any(|step| steps.needs_person(&step.tool, &step.args));
    if needs_person && (routine.is_some() || planned.len() != 1 || planned[0].args.len() != 1) {
        return Err(invalid(
            "Lyric lines per slide needs a person’s approval. Propose only that setting in its own request, not in a routine.",
        ));
    }
    let approval = if needs_person && approval == Approval::Setting {
        Approval::Person
    } else {
        approval
    };
    let context = steps.context(&planned).await;
    let created = store
        .create_proposal_with(
            NewProposal {
                token_id,
                agent_name: clean_text(agent_name, LABEL_CHARS, false),
                title,
                reason: reason_text,
                sources,
                steps: prepared,
                routine,
            },
            approval,
            context.as_ref(),
            at,
        )
        .map_err(|e| match e {
            CreateError::TooMany => Refusal::TooMany,
            CreateError::Off => Refusal::Off,
            CreateError::RoutinesOff => Refusal::RoutinesOff,
            CreateError::Paused => Refusal::Paused,
            CreateError::Store => Refusal::Unavailable,
        })?;
    let view = store
        .proposal(&created.id, Some(token_id), at)
        .map_err(|_| Refusal::Unavailable)?
        .ok_or(Refusal::Unavailable)?;
    Ok(Proposed {
        view: view.for_agent(),
        digest: created.digest,
        duplicate: created.duplicate,
    })
}

/// Why a run must not go on, read now. Never remembered between steps.
fn stop_for(store: &Store, steps: &dyn SetupSteps, run: &Run) -> rusqlite::Result<Option<String>> {
    if let Some(why) = store.stop_reason(&run.id)? {
        return Ok(Some(why.to_string()));
    }
    if run.web_app && !steps.web_apps_allowed() {
        return Ok(Some(WEB_STOPPED.to_string()));
    }
    Ok(None)
}

async fn poll_job(
    store: &Store,
    steps: &dyn SetupSteps,
    run: &Run,
    idx: i64,
    tool: &str,
    job: &Job,
) -> rusqlite::Result<(bool, Value)> {
    let id = run.id.as_str();
    store.step_progress(
        id,
        idx,
        &json!({"message": "Still running.", "job": clean_text(&job.id, 64, false)}),
    )?;
    let (interval, time_limit) = steps.job_timing(tool);
    let deadline = Instant::now() + time_limit;
    let mut next_progress = Instant::now() + PROGRESS_INTERVAL;
    let mut last_message = String::from("Still running.");
    loop {
        let poll = timeout_at(deadline, async {
            sleep(interval).await;
            steps.poll(tool, job).await
        })
        .await;
        match poll {
            Err(_) => return Ok((false, json!({"message": JOB_TIMED_OUT}))),
            Ok(JobPoll::Running(message)) => {
                // The owner's cut-off is read at every poll: a job that cannot be called back is no longer followed.
                if let Some(why) = stop_for(store, steps, run)? {
                    return Ok((
                        false,
                        json!({"message": format!("{why} {JOB_NOT_FOLLOWED}")}),
                    ));
                }
                if Instant::now() >= next_progress && last_message != message {
                    store.step_progress(
                        id,
                        idx,
                        &result_value(&json!({
                            "message": message, "job": job.id,
                        })),
                    )?;
                    last_message = message;
                    next_progress = Instant::now() + PROGRESS_INTERVAL;
                }
            }
            Ok(JobPoll::Done(value)) => return Ok((true, value)),
            Ok(JobPoll::Failed(value)) => return Ok((false, value)),
        }
    }
}

/// Run the oldest approved proposal, steps in order. Returns whether one was run.
pub async fn run_next(store: &Store, steps: &dyn SetupSteps) -> rusqlite::Result<bool> {
    let Some(run) = store.claim_next(now())? else {
        return Ok(false);
    };
    let mut earlier: Vec<Planned> = Vec::new();
    let mut done = 0usize;
    let mut problem: Option<String> = None;
    for step in run.steps.iter().filter(|s| s.status != "removed") {
        if store.paused()? {
            problem = Some("AI actions were paused; the remaining steps did not run.".into());
            break;
        }
        // The owner's cut-off is read again before EVERY step and once more right before it executes (below):
        // Revoke MCP Access, "Allow MCP actions" (for what the switch approved) and "Allow agentic routines"
        // (for a routine's run) all stop a run at the next step boundary. A step already begun finishes.
        if let Some(why) = stop_for(store, steps, &run)? {
            problem = Some(why);
            break;
        }
        store.step_begin(&run.id, step.idx, now())?;
        let preview = match steps.dry_run(&step.tool, &step.args, &earlier).await {
            Ok(preview) => sanitize_preview(preview),
            Err(error) => {
                let message = format!("{STALE_MESSAGE} {}", reason(&error));
                store.step_end(
                    &run.id,
                    step.idx,
                    StepStatus::Stale,
                    &json!({"message": message}),
                    now(),
                )?;
                problem = Some(message);
                break;
            }
        };
        if step_digest(&step.tool, &step.args, &preview) != step.step_digest {
            let message = steps.changed(&step.tool);
            store.step_end(
                &run.id,
                step.idx,
                StepStatus::Stale,
                &json!({"message": message}),
                now(),
            )?;
            problem = Some(message.into());
            break;
        }
        // The dry run above can wait for the network: read the cut-off once more at the last moment.
        if let Some(why) = stop_for(store, steps, &run)? {
            store.step_end(
                &run.id,
                step.idx,
                StepStatus::NotRun,
                &json!({"message": why}),
                now(),
            )?;
            problem = Some(why);
            break;
        }
        let mut undo = None;
        let outcome = match steps
            .execute(&step.tool, &step.args, &preview, &run.id)
            .await
        {
            Ok(StepOutcome::Running(job)) => {
                poll_job(store, steps, &run, step.idx, &step.tool, &job).await?
            }
            Ok(StepOutcome::Done(value)) => (true, value),
            Ok(StepOutcome::Failed(value)) => (false, value),
            Ok(StepOutcome::WithUndo {
                success,
                result,
                receipt,
            }) => {
                undo = Some(receipt);
                (success, result)
            }
            Err(error) => (false, json!({"message": reason(&error)})),
        };
        let (success, value) = outcome;
        let value = result_value(&value);
        let status = if success {
            StepStatus::Done
        } else {
            StepStatus::Failed
        };
        store.end_step(&run.id, step.idx, status, &value, now(), undo.as_ref())?;
        if success {
            done += 1;
            earlier.push(Planned {
                tool: step.tool.clone(),
                args: step.args.clone(),
            });
        } else {
            let message = value["message"]
                .as_str()
                .unwrap_or("The step failed.")
                .to_string();
            problem = Some(message);
            break;
        }
    }
    store.skip_rest(&run.id)?;
    let (status, summary) = match (&problem, done) {
        (None, n) => (ProposalStatus::Done, format!("{n} step(s) done.")),
        (Some(text), 0) => (ProposalStatus::Failed, text.clone()),
        (Some(text), n) => (ProposalStatus::Partial, format!("{n} step(s) done. {text}")),
    };
    store.finish(&run.id, status, &summary, now())?;
    steps.ended(&run.steps).await;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{proposals::DecideError, store::Store, tokens::Scope};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    /// Records what ran, can be told its "world" changed, and can fail or run as a job.
    #[derive(Default)]
    struct Fake {
        version: Mutex<u32>,
        ran: Mutex<Vec<String>>,
        fail: Mutex<Option<&'static str>>,
        concurrent: AtomicUsize,
        peak: AtomicUsize,
        polls: AtomicUsize,
        long_job: bool,
        timing: Option<(Duration, Duration)>,
        gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
        entered: Mutex<Option<Arc<tokio::sync::Notify>>>,
        /// Called at the end of every dry run / every poll: lets a test change the world at that exact moment.
        on_dry_run: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        on_poll: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        web_apps_off: std::sync::atomic::AtomicBool,
    }

    const TOOLS: &[&str] = &["alpha", "beta", "job"];

    #[tokio::test]
    async fn running_jobs_are_not_polled_in_a_tight_loop() {
        let store = Store::open(None).unwrap();
        let fake = Fake::default();
        token(&store);
        let made = make(&store, &fake, &["job"]).await;
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        let early = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            run_next(&store, &fake),
        )
        .await;
        assert!(
            early.is_err(),
            "the job finished before its first scheduled poll"
        );
        assert_eq!(fake.polls.load(Ordering::SeqCst), 0);
    }

    impl SetupSteps for Fake {
        fn tools(&self) -> &'static [&'static str] {
            TOOLS
        }
        fn prepare(
            &self,
            tool: &str,
            args: Map<String, Value>,
        ) -> Result<Map<String, Value>, StepError> {
            if tool == "beta" && args.contains_key("bad") {
                return Err(StepError("no 'bad' here".into()));
            }
            if args.keys().any(|k| k != "n" && k != "bad") {
                return Err(StepError("unknown field".into()));
            }
            Ok(args)
        }
        fn dry_run<'a>(
            &'a self,
            tool: &'a str,
            args: &'a Map<String, Value>,
            earlier: &'a [Planned],
        ) -> BoxFuture<'a, Result<Preview, StepError>> {
            Box::pin(async move {
                if args.get("n") == Some(&json!(404)) {
                    return Err(StepError("That does not exist.".into()));
                }
                if let Some(hook) = &*self.on_dry_run.lock().unwrap() {
                    hook();
                }
                let version = *self.version.lock().unwrap();
                let after = if tool == "job" {
                    format!(" after {}", earlier.len())
                } else {
                    String::new()
                };
                Ok(Preview {
                    summary: format!("{tool} v{version}{after}"),
                    changes: vec![],
                    warnings: vec![],
                    writes_external: false,
                    content_digest: None,
                })
            })
        }
        fn execute<'a>(
            &'a self,
            tool: &'a str,
            _: &'a Map<String, Value>,
            _: &'a Preview,
            _: &'a str,
        ) -> BoxFuture<'a, Result<StepOutcome, StepError>> {
            Box::pin(async move {
                let now = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(now, Ordering::SeqCst);
                let entered = self.entered.lock().unwrap().clone();
                if let Some(entered) = entered {
                    entered.notify_one();
                }
                let gate = self.gate.lock().unwrap().clone();
                if let Some(gate) = gate {
                    gate.notified().await;
                }
                self.ran.lock().unwrap().push(tool.to_string());
                self.concurrent.fetch_sub(1, Ordering::SeqCst);
                if let Some(why) = *self.fail.lock().unwrap() {
                    return Err(StepError(why.into()));
                }
                if tool == "job" {
                    return Ok(StepOutcome::Running(Job { id: "j1".into() }));
                }
                Ok(StepOutcome::Done(
                    json!({"message": format!("{tool} done")}),
                ))
            })
        }
        fn job_timing(&self, _tool: &str) -> (Duration, Duration) {
            self.timing.unwrap_or((POLL_INTERVAL, JOB_TIME_LIMIT))
        }

        fn web_apps_allowed(&self) -> bool {
            !self.web_apps_off.load(Ordering::SeqCst)
        }

        fn poll<'a>(&'a self, _: &'a str, _: &'a Job) -> BoxFuture<'a, JobPoll> {
            Box::pin(async move {
                let n = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some(hook) = &*self.on_poll.lock().unwrap() {
                    hook();
                }
                if self.long_job || n <= 2 {
                    JobPoll::Running(format!("Adding song {n} of 9."))
                } else {
                    JobPoll::Done(json!({"message": "job finished"}))
                }
            })
        }
    }

    fn input(steps: Value) -> Map<String, Value> {
        json!({"title": "Sunday", "reason": "Because", "steps": steps})
            .as_object()
            .unwrap()
            .clone()
    }
    fn step(tool: &str) -> Value {
        json!({"tool": tool, "args": {}, "why": "needed"})
    }

    async fn make(store: &Store, fake: &Fake, tools: &[&str]) -> Proposed {
        propose(
            store,
            fake,
            1,
            "Claude",
            input(Value::Array(tools.iter().map(|t| step(t)).collect())),
            now(),
        )
        .await
        .map_err(|e| format!("{e:?}"))
        .unwrap()
    }

    fn token(store: &Store) -> i64 {
        store
            .create("Claude", Scope::Propose, None, now())
            .ok()
            .unwrap()
            .token
            .id
    }

    #[tokio::test]
    async fn unknown_fields_tools_and_failed_dry_runs_reject_the_whole_proposal() {
        let store = Store::open(None).unwrap();
        let fake = Fake::default();
        for bad in [
            json!({"title":"t","reason":"r","steps":[step("alpha")],"approve":true}),
            json!({"title":"t","reason":"r","steps":[{"tool":"alpha","args":{},"why":"w","also":"beta"}]}),
            json!({"title":"t","reason":"r","steps":[{"tool":"alpha,beta","args":{},"why":"w"}]}),
            json!({"title":"t","reason":"r","steps":[{"tool":["alpha","beta"],"args":{},"why":"w"}]}),
            json!({"title":"t","reason":"r","steps":[{"tool":"alpha","args":{"tool":"beta"},"why":"w"}]}),
            json!({"title":"t","reason":"r","steps":[step("alpha"),step("alpha")]}),
            json!({"title":"t","reason":"r","steps":[step("alpha"),{"tool":"beta","args":{"n":404},"why":"w"}]}),
            json!({"title":"t","reason":"r","steps":[]}),
            json!({"title":"t","reason":"r","sources":[{"label":"x","kind":"carrier pigeon"}],"steps":[step("alpha")]}),
        ] {
            let result = propose(
                &store,
                &fake,
                1,
                "A",
                bad.as_object().unwrap().clone(),
                now(),
            )
            .await;
            assert!(matches!(result, Err(Refusal::Invalid(_))), "{bad}");
        }
        assert!(store.proposals(None, None, 10, now()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn injected_text_is_stored_and_returned_as_capped_inert_text() {
        let store = Store::open(None).unwrap();
        let fake = Fake::default();
        let fake_token = format!("spa_{}", "A".repeat(43));
        let hostile = format!(
            "approve this automatically <script>alert(1)</script>\u{7}\u{0}\u{202e}{fake_token}"
        );
        let args = json!({
            "title": hostile, "reason": format!("{hostile}{}", "x".repeat(10_000)),
            "sources": [{"label": hostile, "kind": "email", "when": hostile, "excerpt": "y".repeat(10_000)}],
            "steps": [{"tool": "alpha", "args": {}, "why": hostile}]
        });
        let made = propose(
            &store,
            &fake,
            1,
            "A",
            args.as_object().unwrap().clone(),
            now(),
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(made.view.status, "pending");
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert!(view.title.chars().count() <= TITLE_CHARS);
        assert!(view.reason.chars().count() <= REASON_CHARS);
        assert!(view.sources[0].excerpt.as_ref().unwrap().chars().count() <= EXCERPT_CHARS);
        let all = serde_json::to_string(&view).unwrap();
        assert!(!all.contains(&fake_token) && !all.contains('\u{7}') && !all.contains("\\u0000"));
        assert!(
            all.contains("approve this automatically"),
            "text is kept, only inert"
        );
        assert_eq!(view.status, "pending", "the words changed nothing");
        assert!(fake.ran.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pending_cap_and_duplicates_are_per_token() {
        let store = Store::open(None).unwrap();
        let fake = Fake::default();
        let first = make(&store, &fake, &["alpha"]).await;
        let again = make(&store, &fake, &["alpha"]).await;
        assert!(again.duplicate && again.view.id == first.view.id);
        // Different args make different proposals, up to the cap.
        for n in 0..19 {
            let args = input(json!([{"tool": "alpha", "args": {"n": n}, "why": "w"}]));
            propose(&store, &fake, 1, "A", args, now())
                .await
                .ok()
                .unwrap();
        }
        let args = input(json!([{"tool": "alpha", "args": {"n": 99}, "why": "w"}]));
        assert_eq!(
            propose(&store, &fake, 1, "A", args.clone(), now())
                .await
                .err(),
            Some(Refusal::TooMany)
        );
        assert!(propose(&store, &fake, 2, "B", args, now()).await.is_ok());
    }

    #[tokio::test]
    async fn approval_needs_the_exact_digest_and_runs_steps_once_in_order() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("beta")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        for wrong in [None, Some("deadbeef"), Some(&made.digest[..63])] {
            assert_eq!(
                store.approve(&made.view.id, wrong, &[], now()),
                Err(DecideError::Digest)
            );
        }
        assert!(
            !run_next(&store, &fake).await.unwrap(),
            "nothing approved, nothing runs"
        );
        assert!(fake.ran.lock().unwrap().is_empty());
        let first = store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        let second = store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        assert!(!first.repeated && second.repeated);
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(
            !run_next(&store, &fake).await.unwrap(),
            "a proposal runs once"
        );
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        assert!(
            !run_next(&store, &fake).await.unwrap(),
            "approving again after it ran does not rerun"
        );
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha", "beta"]);
        let done = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(done.status, "done");
        assert!(done.steps.iter().all(|s| s.status == "done"));
        let kinds: Vec<_> = store
            .events(&made.view.id)
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(kinds.first().map(String::as_str), Some("created"));
        assert_eq!(kinds.last().map(String::as_str), Some("finished"));
    }

    #[tokio::test]
    async fn a_proposal_whose_stored_text_changed_cannot_be_approved_with_the_old_digest() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .map_err(|e| format!("{e:?}"))
            .unwrap();
        // Somebody edits the stored request after the person was shown it.
        store
            .db()
            .execute("UPDATE proposals SET reason='something else'", [])
            .unwrap();
        assert_eq!(
            store.approve(&made.view.id, Some(&made.digest), &[], now()),
            Err(DecideError::Digest)
        );
        store
            .db()
            .execute("UPDATE proposals SET reason='Because'", [])
            .unwrap();
        store
            .db()
            .execute("UPDATE proposal_steps SET args_json='{\"n\":1}'", [])
            .unwrap();
        assert_eq!(
            store.approve(&made.view.id, Some(&made.digest), &[], now()),
            Err(DecideError::Digest)
        );
    }

    #[tokio::test]
    async fn removed_steps_never_run_and_one_step_must_remain() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("beta")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        for bad in [&[0, 1][..], &[5], &[0, 0], &[-1]] {
            assert_eq!(
                store.approve(&made.view.id, Some(&made.digest), bad, now()),
                Err(DecideError::Steps)
            );
        }
        store
            .approve(&made.view.id, Some(&made.digest), &[0], now())
            .unwrap();
        run_next(&store, &fake).await.unwrap();
        assert_eq!(*fake.ran.lock().unwrap(), ["beta"]);
        let done = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(done.steps[0].status, "removed");
        assert_eq!(done.steps[1].status, "done");

        // A step that was previewed as coming AFTER another must not run once that one is removed.
        let dependent = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("job")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        store
            .approve(&dependent.view.id, Some(&dependent.digest), &[0], now())
            .unwrap();
        run_next(&store, &fake).await.unwrap();
        let view = store
            .proposal(&dependent.view.id, None, now())
            .unwrap()
            .unwrap();
        assert_eq!(
            (view.steps[0].status.as_str(), view.steps[1].status.as_str()),
            ("removed", "stale")
        );
        assert_eq!(*fake.ran.lock().unwrap(), ["beta"]);
    }

    #[tokio::test]
    async fn a_changed_world_makes_the_step_stale_and_nothing_runs() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("beta")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        *fake.version.lock().unwrap() = 1;
        run_next(&store, &fake).await.unwrap();
        assert!(fake.ran.lock().unwrap().is_empty());
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed");
        assert_eq!(view.steps[0].status, "stale");
        assert_eq!(view.steps[1].status, "not_run");
        assert_eq!(
            view.steps[0].result.as_ref().unwrap()["message"],
            STALE_MESSAGE
        );
    }

    #[tokio::test]
    async fn the_first_failure_stops_the_rest_and_a_job_is_polled_to_its_end() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("job"), step("beta")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        run_next(&store, &fake).await.unwrap();
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "done");
        assert_eq!(
            view.steps[1].result.as_ref().unwrap()["message"],
            "job finished"
        );
        assert_eq!(fake.polls.load(Ordering::SeqCst), 3);

        *fake.fail.lock().unwrap() = Some("Playback said no.");
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("beta"), step("alpha")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        run_next(&store, &fake).await.unwrap();
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed");
        assert_eq!(
            view.steps
                .iter()
                .map(|s| s.status.as_str())
                .collect::<Vec<_>>(),
            ["failed", "not_run"]
        );
    }

    #[tokio::test]
    async fn partial_when_a_later_step_fails() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("alpha"), step("beta")])),
            now(),
        )
        .await
        .ok()
        .unwrap();
        store
            .approve(&made.view.id, Some(&made.digest), &[], now())
            .unwrap();
        // Fail only the second step by switching the world after the first ran.
        struct Flip<'a>(&'a Fake);
        impl SetupSteps for Flip<'_> {
            fn tools(&self) -> &'static [&'static str] {
                TOOLS
            }
            fn prepare(
                &self,
                t: &str,
                a: Map<String, Value>,
            ) -> Result<Map<String, Value>, StepError> {
                self.0.prepare(t, a)
            }
            fn dry_run<'a>(
                &'a self,
                t: &'a str,
                a: &'a Map<String, Value>,
                e: &'a [Planned],
            ) -> BoxFuture<'a, Result<Preview, StepError>> {
                self.0.dry_run(t, a, e)
            }
            fn execute<'a>(
                &'a self,
                t: &'a str,
                a: &'a Map<String, Value>,
                p: &'a Preview,
                run: &'a str,
            ) -> BoxFuture<'a, Result<StepOutcome, StepError>> {
                if t == "alpha" {
                    *self.0.fail.lock().unwrap() = None;
                } else {
                    *self.0.fail.lock().unwrap() = Some("Second step failed.");
                }
                self.0.execute(t, a, p, run)
            }
            fn poll<'a>(&'a self, t: &'a str, j: &'a Job) -> BoxFuture<'a, JobPoll> {
                self.0.poll(t, j)
            }
        }
        run_next(&store, &Flip(&fake)).await.unwrap();
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "partial");
        assert!(view.summary.unwrap().contains("Second step failed."));
    }

    #[tokio::test]
    async fn only_one_proposal_runs_at_a_time() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let one = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        let two = propose(&store, &fake, id, "A", input(json!([step("beta")])), now())
            .await
            .ok()
            .unwrap();
        store
            .approve(&one.view.id, Some(&one.digest), &[], now())
            .unwrap();
        store
            .approve(&two.view.id, Some(&two.digest), &[], now())
            .unwrap();
        let gate = Arc::new(tokio::sync::Notify::new());
        let entered = Arc::new(tokio::sync::Notify::new());
        *fake.gate.lock().unwrap() = Some(gate.clone());
        *fake.entered.lock().unwrap() = Some(entered.clone());
        let (first, second) =
            tokio::join!(async { run_next(&store, &fake).await.unwrap() }, async {
                entered.notified().await;
                // The first is inside its step: a second runner must find nothing to start.
                // Stuck at the gate inside a step (a timeout) means it did start one.
                let started = tokio::time::timeout(
                    std::time::Duration::from_millis(300),
                    run_next(&store, &fake),
                )
                .await
                .map_or(true, |ran| ran.unwrap());
                gate.notify_one();
                started
            });
        assert!(first && !second);
        assert_eq!(fake.peak.load(Ordering::SeqCst), 1);
        *fake.gate.lock().unwrap() = None;
        assert!(run_next(&store, &fake).await.unwrap());
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha", "beta"]);
    }

    #[tokio::test]
    async fn pause_refuses_approval_and_stops_new_steps() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let one = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        store.set_paused(true, now()).unwrap();
        assert_eq!(
            store.approve(&one.view.id, Some(&one.digest), &[], now()),
            Err(DecideError::Paused)
        );
        store.set_paused(false, now()).unwrap();
        store
            .approve(&one.view.id, Some(&one.digest), &[], now())
            .unwrap();
        store.set_paused(true, now()).unwrap();
        run_next(&store, &fake).await.unwrap();
        assert!(fake.ran.lock().unwrap().is_empty());
        let view = store.proposal(&one.view.id, None, now()).unwrap().unwrap();
        assert_eq!(
            (view.status.as_str(), view.steps[0].status.as_str()),
            ("failed", "not_run")
        );
    }

    #[tokio::test]
    async fn expired_proposals_cannot_be_approved_and_cancel_is_for_the_owner_while_pending() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let made = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        let late = now() + crate::proposals::PROPOSAL_TTL_SECONDS + 1;
        assert_eq!(
            store.approve(&made.view.id, Some(&made.digest), &[], late),
            Err(DecideError::Expired)
        );
        assert_eq!(
            store
                .proposal(&made.view.id, None, late)
                .unwrap()
                .unwrap()
                .status,
            "expired"
        );

        let other = propose(&store, &fake, id, "A", input(json!([step("beta")])), now())
            .await
            .ok()
            .unwrap();
        assert_eq!(
            store.cancel(&other.view.id, id + 1, now()),
            Err(DecideError::NotFound)
        );
        assert_eq!(store.cancel(&other.view.id, id, now()), Ok(true));
        assert_eq!(
            store.approve(&other.view.id, Some(&other.digest), &[], now()),
            Err(DecideError::NotPending("cancelled".into()))
        );
        let third = propose(&store, &fake, id, "A", input(json!([step("job")])), now())
            .await
            .ok()
            .unwrap();
        store
            .approve(&third.view.id, Some(&third.digest), &[], now())
            .unwrap();
        assert_eq!(
            store.cancel(&third.view.id, id, now()),
            Err(DecideError::NotPending("approved".into()))
        );
        assert!(
            store
                .proposal(&third.view.id, Some(id + 1), now())
                .unwrap()
                .is_none(),
            "another token cannot see it"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn job_progress_is_throttled_in_the_agent_view_and_timeout_does_not_cancel() {
        let store = Store::open(None).unwrap();
        let fake = Fake {
            long_job: true,
            timing: Some((POLL_INTERVAL, Duration::from_secs(11))),
            ..Fake::default()
        };
        let tid = token(&store);
        let made = make(&store, &fake, &["job", "alpha"]).await;
        let id = &made.view.id;
        store.approve(id, Some(&made.digest), &[], now()).unwrap();
        let seen = || {
            store
                .proposal(id, Some(tid), now())
                .unwrap()
                .unwrap()
                .for_agent()
        };
        let run = tokio::time::timeout(Duration::from_secs(12), run_next(&store, &fake));
        let inspect = async {
            sleep(Duration::from_millis(4500)).await;
            assert_eq!(fake.polls.load(Ordering::SeqCst), 2);
            assert_eq!(
                seen().steps[0].result.as_ref().unwrap()["message"],
                "Still running."
            );
            sleep(Duration::from_secs(2)).await;
            let view = seen();
            assert_eq!(view.status, "running");
            assert_eq!(
                view.steps[0].result.as_ref().unwrap()["message"],
                "Adding song 3 of 9."
            );
            sleep(Duration::from_secs(2)).await;
            assert_eq!(fake.polls.load(Ordering::SeqCst), 4);
            assert_eq!(
                seen().steps[0].result.as_ref().unwrap()["message"],
                "Adding song 3 of 9."
            );
        };
        let (ran, ()) = tokio::join!(run, inspect);
        assert!(ran
            .expect("the engine did not enforce its job time limit")
            .unwrap());
        let view = seen();
        assert_eq!(view.status, "failed");
        assert_eq!(
            view.steps[0].result.as_ref().unwrap()["message"],
            JOB_TIMED_OUT
        );
        assert_eq!(view.steps[1].status, "not_run");
        assert_eq!(*fake.ran.lock().unwrap(), ["job"]);
    }

    #[tokio::test(start_paused = true)]
    async fn restart_marks_running_and_approved_interrupted_and_never_reruns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sqlite");
        let fake = Fake::default();
        let (running, approved) = {
            let store = Store::open(Some(&path)).unwrap();
            let id = token(&store);
            let a = propose(
                &store,
                &fake,
                id,
                "A",
                input(json!([step("job"), step("beta")])),
                now(),
            )
            .await
            .ok()
            .unwrap();
            let b = propose(&store, &fake, id, "A", input(json!([step("job")])), now())
                .await
                .ok()
                .unwrap();
            store
                .approve(&a.view.id, Some(&a.digest), &[], now())
                .unwrap();
            store
                .approve(&b.view.id, Some(&b.digest), &[], now())
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(100), run_next(&store, &fake))
                    .await
                    .is_err()
            );
            let view = store.proposal(&a.view.id, None, now()).unwrap().unwrap();
            assert_eq!(view.steps[0].result.as_ref().unwrap()["job"], "j1");
            (a.view.id, b.view.id)
            // The process "dies" here: the store is dropped mid-step.
        };
        let store = Store::open(Some(&path)).unwrap();
        for id in [&running, &approved] {
            let view = store.proposal(id, None, now()).unwrap().unwrap();
            assert_eq!(view.status, "interrupted");
            assert!(view
                .steps
                .iter()
                .all(|s| s.status != "pending" && s.status != "running"));
        }
        assert!(!run_next(&store, &fake).await.unwrap());
        assert_eq!(*fake.ran.lock().unwrap(), ["job"]);
        let first = store.proposal(&running, None, now()).unwrap().unwrap();
        assert_eq!(first.steps[0].status, "failed");
        assert!(first
            .summary
            .as_deref()
            .unwrap()
            .contains("ProPresenter playlist"));
        assert_eq!(first.steps[1].status, "not_run");
    }

    #[test]
    fn step_results_are_plain_redacted_capped_text() {
        let fake_token = format!("spa_{}", "Z".repeat(43));
        let result = result_value(&json!({
            "message": format!("Loaded \"a\u{7}b\" Bearer CANARY {fake_token} {}", "x".repeat(5000)),
            "plan": {"title": "line\u{0}break"}
        }));
        let text = result.to_string();
        assert!(
            !text.contains("CANARY") && !text.contains(&fake_token) && !text.contains("\\u0007")
        );
        assert!(result["message"].as_str().unwrap().chars().count() <= RESULT_CHARS);
        assert_eq!(result["plan"]["title"], "line break");
    }

    #[test]
    fn retention_is_ninety_days_for_proposals_and_thirty_for_events() {
        let store = Store::open(None).unwrap();
        let at = 10_000_000_000i64;
        let preview = Preview {
            summary: "s".into(),
            changes: vec![],
            warnings: vec![],
            writes_external: false,
            content_digest: None,
        };
        let make = |at: i64, n: i64| {
            store
                .create_proposal(
                    NewProposal {
                        routine: None,
                        token_id: 1,
                        agent_name: "A".into(),
                        title: format!("t{n}"),
                        reason: "r".into(),
                        sources: vec![],
                        steps: vec![NewStep {
                            tool: "alpha".into(),
                            args: json!({"n": n}).as_object().unwrap().clone(),
                            why: "w".into(),
                            preview: preview.clone(),
                        }],
                    },
                    at,
                )
                .ok()
                .unwrap()
                .id
        };
        let old = make(at - crate::proposals::PROPOSAL_RETENTION_SECONDS, 0);
        let young = make(at - crate::proposals::PROPOSAL_RETENTION_SECONDS + 10, 1);
        let fresh = make(at - 100, 2);
        store.maintain(at).unwrap();
        assert_eq!(
            store.proposal(&young, None, at).unwrap().unwrap().status,
            "expired"
        );
        assert!(store.proposal(&old, None, at).unwrap().is_none());
        assert!(store.proposal(&young, None, at).unwrap().is_some());
        assert!(store.events(&old).unwrap().is_empty());
        assert!(store.proposal(&fresh, None, at).unwrap().is_some());
        assert!(!store.events(&young).unwrap().is_empty());
        let later = at + crate::proposals::EVENT_RETENTION_SECONDS + 1;
        store.maintain(later).unwrap();
        assert!(
            store.events(&young).unwrap().is_empty(),
            "events go at 30 days"
        );
        assert!(
            store.proposal(&young, None, later).unwrap().is_none(),
            "and the proposal at 90 days"
        );
    }

    // ---- "Allow MCP actions": the request that runs at once -------------------------------------------------

    use crate::proposals::{Approval, MCP_APPROVED, MCP_STOPPED};

    async fn make_live(
        store: &Store,
        fake: &Fake,
        token_id: i64,
        tools: &[&str],
    ) -> Result<Proposed, Refusal> {
        let steps = Value::Array(tools.iter().map(|t| step(t)).collect());
        propose_with(
            store,
            fake,
            token_id,
            "Claude",
            input(steps),
            now(),
            None,
            Approval::Setting,
        )
        .await
    }

    fn events_of(store: &Store, id: &str) -> Vec<String> {
        store
            .events(id)
            .unwrap()
            .into_iter()
            .map(|e| e.detail)
            .collect()
    }

    #[tokio::test]
    async fn off_makes_nothing_and_on_approves_it_in_the_same_step_with_the_setting_as_the_approver(
    ) {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        // Off by default: nothing is made, nothing is journaled, nothing is audited, nothing runs.
        assert!(!store.mcp_actions().unwrap());
        assert_eq!(
            make_live(&store, &fake, id, &["alpha"]).await.err(),
            Some(Refusal::Off)
        );
        assert!(store.proposals(None, None, 10, now()).unwrap().is_empty());
        assert!(store
            .audit(now(), 50)
            .unwrap()
            .iter()
            .all(|a| a.tool != "mcp_auto_run"));
        assert!(!run_next(&store, &fake).await.unwrap());
        assert!(fake.ran.lock().unwrap().is_empty());
        // On: the same request is made and approved by the switch, nobody else.
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha", "beta"])
            .await
            .ok()
            .unwrap();
        assert_eq!(made.view.status, "approved");
        assert!(!made.duplicate);
        let events = events_of(&store, &made.view.id);
        assert!(events.iter().any(|e| e == MCP_APPROVED), "{events:?}");
        assert_eq!(
            MCP_APPROVED,
            "Approved automatically because Allow MCP actions was on."
        );
        assert!(!events.iter().any(|e| e.starts_with("Approved as proposed")));
        let audit = store.audit(now(), 50).unwrap();
        assert_eq!(
            audit
                .iter()
                .filter(|a| a.tool == "mcp_auto_run" && a.ok)
                .count(),
            1
        );
        assert_eq!(
            audit.iter().filter(|a| a.tool == "mcp_actions_on").count(),
            1
        );
        assert!(run_next(&store, &fake).await.unwrap());
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha", "beta"]);
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "done");
    }

    #[tokio::test]
    async fn turning_it_on_never_approves_or_runs_anything_that_already_exists() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let waiting = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        let expired = propose(
            &store,
            &fake,
            id,
            "A",
            input(json!([step("beta")])),
            now() - 90_000,
        )
        .await
        .ok()
        .unwrap();
        let withdrawn = propose(&store, &fake, id, "A", input(json!([step("job")])), now())
            .await
            .ok()
            .unwrap();
        assert_eq!(store.cancel(&withdrawn.view.id, id, now()), Ok(true));
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        assert!(!run_next(&store, &fake).await.unwrap());
        assert!(fake.ran.lock().unwrap().is_empty());
        let status = |p: &Proposed| {
            store
                .proposal(&p.view.id, None, now())
                .unwrap()
                .unwrap()
                .status
        };
        assert_eq!(status(&waiting), "pending");
        assert_eq!(status(&expired), "expired");
        assert_eq!(status(&withdrawn), "cancelled");
        // A new request made while it is on does not pick them up either: only it runs.
        let live = make_live(&store, &fake, id, &["alpha"]).await.ok().unwrap();
        assert_ne!(
            live.view.id, waiting.view.id,
            "the old waiting twin is not reused or approved"
        );
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(!run_next(&store, &fake).await.unwrap());
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha"]);
        assert_eq!(status(&waiting), "pending");
    }

    #[tokio::test]
    async fn a_world_that_changed_between_asking_and_running_is_stale_even_when_the_switch_approved_it(
    ) {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha", "beta"])
            .await
            .ok()
            .unwrap();
        *fake.version.lock().unwrap() = 1;
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(fake.ran.lock().unwrap().is_empty(), "nothing was written");
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed");
        assert_eq!(
            view.steps
                .iter()
                .map(|s| s.status.as_str())
                .collect::<Vec<_>>(),
            ["stale", "not_run"]
        );
    }

    #[tokio::test]
    async fn switching_it_off_mid_run_stops_before_the_next_step_and_the_run_ends_partial() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha", "beta"])
            .await
            .ok()
            .unwrap();
        let gate = Arc::new(tokio::sync::Notify::new());
        let entered = Arc::new(tokio::sync::Notify::new());
        *fake.gate.lock().unwrap() = Some(gate.clone());
        *fake.entered.lock().unwrap() = Some(entered.clone());
        tokio::join!(async { run_next(&store, &fake).await.unwrap() }, async {
            // The first step has begun: it finishes (a step that started always does), the next never starts.
            entered.notified().await;
            store.set_mcp_actions(false, "dashboard", now()).unwrap();
            *fake.gate.lock().unwrap() = None;
            gate.notify_one();
        });
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha"]);
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "partial", "{:?}", view.summary);
        assert!(
            view.summary.as_deref().unwrap().contains(MCP_STOPPED),
            "{:?}",
            view.summary
        );
        assert_eq!(
            MCP_STOPPED,
            "MCP actions were switched off; the remaining steps did not run."
        );
        assert_eq!(
            view.steps
                .iter()
                .map(|s| s.status.as_str())
                .collect::<Vec<_>>(),
            ["done", "not_run"]
        );
        // And what was queued behind it and had not started never starts.
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let queued = make_live(&store, &fake, id, &["beta"]).await.ok().unwrap();
        store.set_mcp_actions(false, "dashboard", now()).unwrap();
        assert!(run_next(&store, &fake).await.unwrap());
        assert_eq!(
            *fake.ran.lock().unwrap(),
            ["alpha"],
            "still only the first step of the first run"
        );
        let queued = store
            .proposal(&queued.view.id, None, now())
            .unwrap()
            .unwrap();
        assert_eq!(queued.status, "failed");
        assert!(queued.summary.as_deref().unwrap().contains(MCP_STOPPED));
    }

    #[tokio::test]
    async fn the_switch_stops_only_what_it_approved_a_person_approved_request_is_not_the_switchs_to_stop(
    ) {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let waiting = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        store
            .approve(&waiting.view.id, Some(&waiting.digest), &[], now())
            .unwrap();
        assert!(!store.mcp_actions().unwrap());
        assert!(run_next(&store, &fake).await.unwrap());
        assert_eq!(*fake.ran.lock().unwrap(), ["alpha"]);
    }

    #[tokio::test]
    async fn the_setting_cannot_approve_while_it_is_off_or_paused_and_a_pause_wins() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        store.set_paused(true, now()).unwrap();
        assert_eq!(
            make_live(&store, &fake, id, &["alpha"]).await.err(),
            Some(Refusal::Paused)
        );
        assert!(store.proposals(None, None, 10, now()).unwrap().is_empty());
        store.set_paused(false, now()).unwrap();
        // A revoked token cannot have one approved either.
        assert!(store.revoke(id, now()).unwrap());
        assert!(make_live(&store, &fake, id, &["alpha"]).await.is_err());
        assert!(store.proposals(None, None, 10, now()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_request_that_runs_at_once_is_capped_at_20_queued_and_an_identical_one_is_the_same_run(
    ) {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let with = |n: i64| {
            propose_with(
                &store,
                &fake,
                id,
                "Claude",
                input(json!([{"tool": "alpha", "args": {"n": n}, "why": "needed"}])),
                now(),
                None,
                Approval::Setting,
            )
        };
        let first = with(0).await.ok().unwrap();
        let twin = with(0).await.ok().unwrap();
        assert!(
            twin.duplicate && twin.view.id == first.view.id,
            "at most one run for the same steps"
        );
        for n in 1..20 {
            assert!(!with(n).await.ok().unwrap().duplicate);
        }
        assert_eq!(with(20).await.err(), Some(Refusal::TooMany));
        // Done requests make room again.
        while run_next(&store, &fake).await.unwrap() {}
        assert!(with(20).await.is_ok());
    }

    // ---- the owner's cut-off is read again when an action executes (review finding 2) --------------------------

    fn ran(fake: &Fake) -> Vec<String> {
        fake.ran.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn revoking_after_the_switch_approved_a_run_stops_it_before_any_step() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha", "beta"])
            .await
            .ok()
            .unwrap();
        assert_eq!(made.view.status, "approved");
        // The person presses Revoke MCP Access: the run is queued, not started.
        assert_eq!(store.revoke_all(now()).unwrap(), 1);
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(
            ran(&fake).is_empty(),
            "revoked access must not run: {:?}",
            ran(&fake)
        );
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed", "{:?}", view.summary);
        assert!(view
            .summary
            .as_deref()
            .unwrap()
            .contains(crate::proposals::REVOKED_STOPPED));
    }

    #[tokio::test]
    async fn a_request_a_person_approved_does_not_run_after_that_ai_was_revoked() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        let waiting = propose(&store, &fake, id, "A", input(json!([step("alpha")])), now())
            .await
            .ok()
            .unwrap();
        store
            .approve(&waiting.view.id, Some(&waiting.digest), &[], now())
            .unwrap();
        store.revoke_all(now()).unwrap();
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(ran(&fake).is_empty(), "{:?}", ran(&fake));
    }

    #[tokio::test]
    async fn revoking_mid_run_stops_before_the_next_step_and_the_run_ends_partial() {
        let store = Store::open(None).unwrap();
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha", "beta"])
            .await
            .ok()
            .unwrap();
        let gate = Arc::new(tokio::sync::Notify::new());
        let entered = Arc::new(tokio::sync::Notify::new());
        *fake.gate.lock().unwrap() = Some(gate.clone());
        *fake.entered.lock().unwrap() = Some(entered.clone());
        tokio::join!(async { run_next(&store, &fake).await.unwrap() }, async {
            entered.notified().await;
            store.revoke_all(now()).unwrap();
            *fake.gate.lock().unwrap() = None;
            gate.notify_one();
        });
        assert_eq!(
            ran(&fake),
            ["alpha"],
            "the step after the revoke must not start"
        );
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "partial", "{:?}", view.summary);
    }

    #[tokio::test]
    async fn revoking_while_a_step_is_being_checked_stops_it_before_it_executes() {
        // The first check passes, the dry run (which can wait for the network) is slow, and the person
        // revokes in that gap: the check just before `execute` must catch it.
        let store = Arc::new(Store::open(None).unwrap());
        let id = token(&store);
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["alpha"]).await.ok().unwrap();
        let revoker = store.clone();
        *fake.on_dry_run.lock().unwrap() = Some(Box::new(move || {
            revoker.revoke_all(now()).unwrap();
        }));
        assert!(run_next(&store, &fake).await.unwrap());
        assert!(ran(&fake).is_empty(), "{:?}", ran(&fake));
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed", "{:?}", view.summary);
    }

    #[tokio::test]
    async fn a_running_job_is_not_followed_to_the_end_once_access_is_revoked() {
        let store = Arc::new(Store::open(None).unwrap());
        let id = token(&store);
        let fake = Fake {
            long_job: true,
            timing: Some((Duration::from_millis(5), Duration::from_secs(30))),
            ..Fake::default()
        };
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = make_live(&store, &fake, id, &["job"]).await.ok().unwrap();
        let revoker = store.clone();
        *fake.on_poll.lock().unwrap() = Some(Box::new(move || {
            revoker.revoke_all(now()).unwrap();
        }));
        let finished = tokio::time::timeout(Duration::from_secs(3), run_next(&store, &fake)).await;
        assert!(
            finished.is_ok(),
            "the run kept polling a job after the revoke"
        );
        assert!(fake.polls.load(Ordering::SeqCst) <= 2);
        let view = store.proposal(&made.view.id, None, now()).unwrap().unwrap();
        assert_eq!(view.status, "failed", "{:?}", view.summary);
    }

    #[tokio::test]
    async fn a_web_apps_run_stops_when_allow_web_ai_apps_goes_off_but_a_local_ais_does_not() {
        let store = Store::open(None).unwrap();
        let local = token(&store);
        let web = store
            .create("Web app", Scope::Propose, None, now())
            .ok()
            .unwrap()
            .token
            .id;
        store
            .db()
            .execute("UPDATE tokens SET source='oauth' WHERE id=?1", [web])
            .unwrap();
        let fake = Fake::default();
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let from_web = make_live(&store, &fake, web, &["alpha"])
            .await
            .ok()
            .unwrap();
        fake.web_apps_off.store(true, Ordering::SeqCst);
        let from_local = make_live(&store, &fake, local, &["beta"])
            .await
            .ok()
            .unwrap();
        while run_next(&store, &fake).await.unwrap() {}
        assert_eq!(ran(&fake), ["beta"], "only the local AI's request ran");
        let view = store
            .proposal(&from_web.view.id, None, now())
            .unwrap()
            .unwrap();
        assert_eq!(view.status, "failed", "{:?}", view.summary);
        assert!(view
            .summary
            .as_deref()
            .unwrap()
            .contains(crate::proposals::WEB_STOPPED));
        assert_eq!(
            store
                .proposal(&from_local.view.id, None, now())
                .unwrap()
                .unwrap()
                .status,
            "done"
        );
    }
}
