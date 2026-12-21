//! AG-23: the two checked steps an AI has for a helper link, `restart_link {link}` and `update_link {link}`, and nothing else.
//!
//! `link` is one of `library_link`, `propresenter_link`, `lightkey_helper`. The step has no other argument: **the AI never supplies a file, a
//! version, an address, a key or a URL** (an extra argument is refused, not ignored). What is sent is the signed `POST /restart` of the
//! helper (AG-22), and for an update the signed bundle StagePilot carries, under every rule `helper_update` has. Both go through
//! `helper_links`, the code the dashboard buttons use, so a person and an AI get the same answer.
//!
//! Like every setup step: `prepare` (the arguments), `dry_run` (the preview and a digest of what it was checked against), `execute` (the guards
//! again, the digest again, then the one action). Nothing is created while "Allow MCP actions" is off, and the access can be revoked while
//! it waits (`AgentGate`). There is no restore for either step, and the preview says so: a restart only starts the helper fresh, and the
//! helper puts the old version back by itself when a new one would not start.

use crate::{
    helper_links::{self, fresh_facts, not_quiet, why_restart},
    helper_update::HelperKind,
    propresenter_add_songs::AgentGate,
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{Planned, StepError, StepOutcome},
    proposals::{canonical, sha, Preview},
};
use std::sync::Arc;

pub(crate) const RESTART: &str = "restart_link";
pub(crate) const UPDATE: &str = "update_link";
pub(crate) const STEPS: [&str; 2] = [RESTART, UPDATE];

pub(crate) const CHANGED: &str = "The helper link changed since this was checked (its version, whether it answers, or what is going on). Read diagnose_connections again and ask the AI to propose again.";
const NAMES: &str = "library_link, propresenter_link or lightkey_helper";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkArgs {
    link: String,
}

fn err<T>(text: impl Into<String>) -> Result<T, StepError> {
    Err(StepError(text.into()))
}

fn kind_of(args: &Map<String, Value>) -> Result<HelperKind, StepError> {
    let parsed: LinkArgs = serde_json::from_value(Value::Object(args.clone())).map_err(|_| {
        StepError(format!(
            "This step takes only link: {NAMES}. It takes no file, version, address, key or URL: StagePilot sends the signed copy it carries."
        ))
    })?;
    HelperKind::parse(&parsed.link).ok_or_else(|| StepError(format!("link is one of {NAMES}.")))
}

pub(crate) fn prepare(
    _tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    let kind = kind_of(&args)?;
    Ok(Map::from_iter([("link".into(), json!(kind.link_name()))]))
}

/// The same stuff checked twice (when the step is checked and again right before it runs) must give the same preview: nothing in it
/// changes from one look to the next unless the world changed.
struct Plan {
    preview: Preview,
}

fn preview(
    summary: String,
    changes: Vec<String>,
    warnings: Vec<String>,
    digest: &Value,
) -> Preview {
    Preview {
        summary,
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(sha(&canonical(digest))),
    }
}

async fn plan(rt: &Arc<Runtime>, tool: &str, kind: HelperKind) -> Result<Plan, StepError> {
    let (facts, _) = fresh_facts(rt, kind).await;
    let (gave_up, updating) = rt.helper_updater.update_notes(kind);
    let quiet = if facts.answers {
        not_quiet(rt, &facts).await
    } else {
        None
    };
    let title = kind.title();
    let computer = kind.computer();
    let running = facts
        .running
        .clone()
        .unwrap_or_else(|| "an unknown version".into());
    if tool == RESTART {
        helper_links::can_restart(&facts, quiet.as_deref(), updating).map_err(StepError)?;
        let problem = helper_links::diagnose_helper(rt, kind).await.problem;
        let why = why_restart(&facts, problem.as_deref());
        let summary = format!(
            "Restart the {title} on the {computer} (it runs version {running}; StagePilot carries {}) because {why}.",
            facts.bundled
        );
        return Ok(Plan {
            preview: preview(
                summary,
                vec![
                    format!("The {title} stops and the service manager on the {computer} starts it again. This takes a few seconds."),
                    "StagePilot waits up to a minute for it to answer again and then says whether it did.".to_string(),
                ],
                vec![
                    "There is no restore: a restart only starts the helper fresh. Nothing is installed or changed on that computer.".into(),
                    "Whatever the helper was serving at that moment is cut off; StagePilot only does this while nothing is playing or being recorded.".into(),
                ],
                &json!({"tool": RESTART, "link": kind.link_name(), "running": facts.running,
                        "bundled": facts.bundled, "why": why}),
            ),
        });
    }
    // The update: a helper that is current is not an error, it is an answer.
    if facts.set_up && facts.answers && facts.key_ok && !facts.older() {
        let summary = format!(
            "The {title} already runs version {running}, the one StagePilot carries. Nothing will be sent."
        );
        return Ok(Plan {
            preview: preview(
                summary,
                vec![],
                vec![],
                &json!({"tool": UPDATE, "link": kind.link_name(), "running": facts.running,
                        "bundled": facts.bundled, "current": true}),
            ),
        });
    }
    helper_links::can_update(
        &facts,
        quiet.as_deref(),
        updating,
        rt.helper_updater.bundle_signed(kind),
    )
    .map_err(StepError)?;
    let mut warnings = vec![
        "There is no restore: the helper installs the copy only if the StagePilot project signed it, restarts itself, and puts the old version back by itself if the new one would not start.".into(),
        "StagePilot sends only the signed copy it carries. Nothing you or the AI types decides what is sent.".into(),
    ];
    if !rt.helper_updater.auto_update_on() {
        warnings.push(
            "Automatic updates of helpers are switched off in StagePilot. This request is allowed anyway: it is the one update you asked for, and it does not switch automatic updates on."
                .into(),
        );
    }
    if gave_up {
        warnings.push(format!(
            "StagePilot had given up updating the {title} by itself after three failed attempts. This clears that and tries once, under every rule the automatic update has."
        ));
    }
    let summary = format!(
        "Update the {title} on the {computer} from version {running} to {} with the signed copy StagePilot carries.",
        facts.bundled
    );
    Ok(Plan {
        preview: preview(
            summary,
            vec![
                format!("The {title} installs the new version and restarts itself. This takes up to a minute and a half."),
                "StagePilot waits for it to report the new version and then says whether it did.".into(),
            ],
            warnings,
            &json!({"tool": UPDATE, "link": kind.link_name(), "running": facts.running,
                    "bundled": facts.bundled, "gave_up": gave_up, "auto": rt.helper_updater.auto_update_on()}),
        ),
    })
}

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    earlier: &[Planned],
) -> Result<Preview, StepError> {
    let kind = kind_of(args)?;
    for before in earlier {
        if STEPS.contains(&before.tool.as_str()) && kind_of(&before.args).is_ok_and(|k| k == kind) {
            return err(format!(
                "One request restarts or updates the {} once. An update restarts the helper by itself, so put the second step in a new request.",
                kind.title()
            ));
        }
    }
    Ok(plan(rt, tool, kind).await?.preview)
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    preview: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let kind = kind_of(args)?;
    // The owner's cut-off, read right before anything is sent: Allow MCP actions, a revoked access.
    AgentGate::new(rt, run).check().map_err(StepError)?;
    let now = plan(rt, tool, kind).await?;
    if now.preview.content_digest != preview.content_digest {
        return err(CHANGED);
    }
    AgentGate::new(rt, run).check().map_err(StepError)?;
    if tool == RESTART {
        // `restart_now` asks the helper once more and checks every guard again before it sends.
        let done = helper_links::restart_now(rt, kind)
            .await
            .map_err(StepError)?;
        return Ok(StepOutcome::Done(done.json));
    }
    Ok(StepOutcome::Done(
        helper_links::update_now(rt, kind).await.json,
    ))
}
