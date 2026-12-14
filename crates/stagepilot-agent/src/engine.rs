//! The proposal engine: build a proposal from an AI's request, and run an approved one.
//!
//! The setup steps themselves (what "choose a plan" means in StagePilot) are behind
//! [`SetupSteps`]; this module knows nothing about them, so the same engine can drive the
//! long-running steps added later (`StepOutcome::Running`, polled until they finish).

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{future::Future, pin::Pin};

use crate::{
    proposals::{
        clean_text, step_digest, AgentProposalView, CreateError, NewProposal, NewStep, Preview,
        ProposalStatus, Source, StepStatus, EXCERPT_CHARS, LABEL_CHARS, REASON_CHARS, RESULT_CHARS,
        STALE_MESSAGE, TITLE_CHARS, WHEN_CHARS, WHY_CHARS,
    },
    registry::sanitize,
    store::{now, Store},
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const MAX_STEPS: usize = 12;
pub const MAX_SOURCES: usize = 10;
pub const HOW_TO_APPROVE: &str = "Open StagePilot > AI requests";
const MAX_LIST_CHARS: usize = 200;
const MAX_LIST_ITEMS: usize = 10;
const MAX_RESULT_BYTES: usize = 4096;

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
    /// The step started something that outlives this call; the engine polls it to the end.
    Running(Job),
}

#[derive(Debug, PartialEq)]
pub enum JobPoll {
    Running,
    Done(Value),
    Failed(String),
}

/// A step that comes before the one being checked (only steps that will run).
pub struct Planned {
    pub tool: String,
    pub args: Map<String, Value>,
}

pub trait SetupSteps: Send + Sync {
    fn tools(&self) -> &'static [&'static str];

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

    fn execute<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Map<String, Value>,
        preview: &'a Preview,
    ) -> BoxFuture<'a, Result<StepOutcome, StepError>>;

    /// Wait a moment (the implementation bounds the wait) and report a running job.
    fn poll<'a>(&'a self, tool: &'a str, job: &'a Job) -> BoxFuture<'a, JobPoll>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The AI can correct this: the reason is plain words.
    Invalid(String),
    TooMany,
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
fn result_value(value: &Value) -> Value {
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
    let created = store
        .create_proposal(
            NewProposal {
                token_id,
                agent_name: clean_text(agent_name, LABEL_CHARS, false),
                title,
                reason: reason_text,
                sources,
                steps: prepared,
            },
            at,
        )
        .map_err(|e| match e {
            CreateError::TooMany => Refusal::TooMany,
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
        store.step_begin(&run.id, step.idx, now())?;
        let preview = match steps.dry_run(&step.tool, &step.args, &earlier).await {
            Ok(preview) => sanitize_preview(preview),
            Err(_) => {
                store.step_end(
                    &run.id,
                    step.idx,
                    StepStatus::Stale,
                    &json!({"message": STALE_MESSAGE}),
                    now(),
                )?;
                problem = Some(STALE_MESSAGE.into());
                break;
            }
        };
        if step_digest(&step.tool, &step.args, &preview) != step.step_digest {
            store.step_end(
                &run.id,
                step.idx,
                StepStatus::Stale,
                &json!({"message": STALE_MESSAGE}),
                now(),
            )?;
            problem = Some(STALE_MESSAGE.into());
            break;
        }
        let outcome = match steps.execute(&step.tool, &step.args, &preview).await {
            Ok(StepOutcome::Running(job)) => {
                store.step_progress(
                    &run.id,
                    step.idx,
                    &json!({"message": "Still running.", "job": clean_text(&job.id, 64, false)}),
                )?;
                loop {
                    match steps.poll(&step.tool, &job).await {
                        JobPoll::Running => {}
                        JobPoll::Done(value) => break Ok(value),
                        JobPoll::Failed(why) => break Err(StepError(why)),
                    }
                }
            }
            Ok(StepOutcome::Done(value)) => Ok(value),
            Err(error) => Err(error),
        };
        match outcome {
            Ok(value) => {
                store.step_end(
                    &run.id,
                    step.idx,
                    StepStatus::Done,
                    &result_value(&value),
                    now(),
                )?;
                done += 1;
                earlier.push(Planned {
                    tool: step.tool.clone(),
                    args: step.args.clone(),
                });
            }
            Err(error) => {
                let message = reason(&error);
                store.step_end(
                    &run.id,
                    step.idx,
                    StepStatus::Failed,
                    &json!({"message": message}),
                    now(),
                )?;
                problem = Some(message);
                break;
            }
        }
    }
    store.skip_rest(&run.id)?;
    let (status, summary) = match (&problem, done) {
        (None, n) => (ProposalStatus::Done, format!("{n} step(s) done.")),
        (Some(text), 0) => (ProposalStatus::Failed, text.clone()),
        (Some(text), n) => (ProposalStatus::Partial, format!("{n} step(s) done. {text}")),
    };
    store.finish(&run.id, status, &summary, now())?;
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
        gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
        entered: Mutex<Option<Arc<tokio::sync::Notify>>>,
    }

    const TOOLS: &[&str] = &["alpha", "beta", "job"];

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
                })
            })
        }
        fn execute<'a>(
            &'a self,
            tool: &'a str,
            _: &'a Map<String, Value>,
            _: &'a Preview,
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
        fn poll<'a>(&'a self, _: &'a str, _: &'a Job) -> BoxFuture<'a, JobPoll> {
            Box::pin(async move {
                if self.polls.fetch_add(1, Ordering::SeqCst) < 2 {
                    JobPoll::Running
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
            ) -> BoxFuture<'a, Result<StepOutcome, StepError>> {
                if t == "alpha" {
                    *self.0.fail.lock().unwrap() = None;
                } else {
                    *self.0.fail.lock().unwrap() = Some("Second step failed.");
                }
                self.0.execute(t, a, p)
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

    #[tokio::test]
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
                input(json!([step("alpha"), step("beta")])),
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
            let run = store.claim_next(now()).unwrap().unwrap();
            store.step_begin(&run.id, 0, now()).unwrap();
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
        assert!(fake.ran.lock().unwrap().is_empty());
        let first = store.proposal(&running, None, now()).unwrap().unwrap();
        assert_eq!(first.steps[0].status, "failed");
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
        };
        let make = |at: i64, n: i64| {
            store
                .create_proposal(
                    NewProposal {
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
}
