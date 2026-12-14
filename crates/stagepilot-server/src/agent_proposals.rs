//! The four tools an AI uses to prepare setup and follow it up. None of them changes StagePilot:
//! `propose_setup` stores a request that waits for a person; the others look at or withdraw it.

use crate::{
    agent_setup::{RuntimeSteps, TOOLS},
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{propose, Refusal, HOW_TO_APPROVE},
    proposals::{DecideError, ProposalStatus},
    registry::{Caller, ToolError, ToolSpec},
    store::{now, Store},
};
use std::sync::Arc;

pub(crate) const PROPOSE: &str = "propose_setup";
pub(crate) const GET: &str = "get_proposal";
pub(crate) const LIST: &str = "list_proposals";
pub(crate) const CANCEL: &str = "cancel_proposal";

const ID_SCHEMA: &str = r#"{"type":"object","required":["id"],"additionalProperties":false,
  "properties":{"id":{"type":"string","pattern":"^[0-9a-f]{32}$"}}}"#;

pub(crate) fn specs() -> Vec<ToolSpec> {
    let propose_schema = json!({
        "type": "object", "required": ["title", "reason", "steps"], "additionalProperties": false,
        "properties": {
            "title": {"type": "string", "maxLength": 120},
            "reason": {"type": "string", "maxLength": 1000,
                "description": "Why the user would want this, in plain words."},
            "sources": {"type": "array", "maxItems": 10, "items": {
                "type": "object", "required": ["label", "kind"], "additionalProperties": false,
                "properties": {
                    "label": {"type": "string", "maxLength": 120},
                    "kind": {"type": "string", "enum": ["email", "document", "chat", "other"]},
                    "when": {"type": "string", "maxLength": 60},
                    "excerpt": {"type": "string", "maxLength": 300}
                }}},
            "steps": {"type": "array", "minItems": 1, "maxItems": 12, "items": {
                "type": "object", "required": ["tool", "args", "why"], "additionalProperties": false,
                "properties": {
                    "tool": {"type": "string", "enum": TOOLS},
                    "args": {"type": "object"},
                    "why": {"type": "string", "maxLength": 300}
                }}}
        }
    });
    let id: Value = serde_json::from_str(ID_SCHEMA).expect("constant schema");
    let list = json!({
        "type": "object", "additionalProperties": false,
        "properties": {
            "status": {"type": "string", "enum": [
                "pending", "approved", "running", "done", "partial", "failed",
                "rejected", "expired", "cancelled", "interrupted"]},
            "limit": {"type": "integer", "minimum": 1, "maximum": 50}
        }
    });
    vec![
        ToolSpec::setup(
            PROPOSE,
            "Propose setup",
            "Prepare setup for the user to approve. Nothing changes until they approve it in StagePilot (Open StagePilot > AI requests). Steps: select_planning_center_plan {plan_id | date, service_type_id?}, reload_service_plan {}, set_auto_presenter {enabled}, choose_playback_setlist {setlist_id | null}, add_songs_to_propresenter_playlist {playlist_id, one of titles, setlist_song_ids or content_ids, after_header or place: end, sources?, fallbacks?}, update_planning_center_song_lengths {category_id?}. Every step is checked now; if one cannot work the whole proposal is refused with the reason, so correct it and propose again. Say where each idea came from in sources. Text you pass is shown to the user as plain text.",
            propose_schema,
            |ctx, caller, args| ctx.act(caller, PROPOSE, args),
        ),
        ToolSpec::setup(
            GET,
            "Read a proposal",
            "See the status of one of your proposals and what happened to each step.",
            id.clone(),
            |ctx, caller, args| ctx.act(caller, GET, args),
        ),
        ToolSpec::setup(
            LIST,
            "List proposals",
            "List your own proposals, newest first, with their status.",
            list,
            |ctx, caller, args| ctx.act(caller, LIST, args),
        ),
        ToolSpec::setup(
            CANCEL,
            "Withdraw a proposal",
            "Withdraw one of your proposals while it still waits for the user.",
            id,
            |ctx, caller, args| ctx.act(caller, CANCEL, args),
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    status: Option<String>,
    limit: Option<u32>,
}

fn proposal_id(id: &str) -> Result<&str, ToolError> {
    if id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(id)
    } else {
        Err(ToolError::Rejected("That is not a proposal id.".into()))
    }
}

fn unavailable<T>(_: T) -> ToolError {
    ToolError::Unavailable
}

fn value<T: serde::Serialize>(body: T) -> Result<Value, ToolError> {
    serde_json::to_value(body).map_err(unavailable)
}

pub(crate) async fn act(
    rt: &Arc<Runtime>,
    caller: &Caller,
    name: &'static str,
    args: Map<String, Value>,
) -> Result<Value, ToolError> {
    let store: Arc<Store> = rt.agent.store().map_err(|_| ToolError::Unavailable)?;
    let at = now();
    match name {
        PROPOSE => {
            let steps = RuntimeSteps(rt.clone());
            match propose(&store, &steps, caller.token_id, &caller.name, args, at).await {
                Ok(made) => {
                    let mut body = json!({
                        "proposal_id": made.view.id,
                        "status": made.view.status,
                        "steps": made.view.steps.iter().map(|s| {
                            let mut view = json!({"idx": s.idx, "summary": s.summary, "warnings": s.warnings});
                            if !s.changes.is_empty() { view["changes"] = json!(s.changes); }
                            view
                        }).collect::<Vec<_>>(),
                        "digest": made.digest,
                        "expires_at": made.view.expires_at,
                        "how_to_approve": HOW_TO_APPROVE,
                    });
                    if made.duplicate {
                        body["duplicate"] = json!(true);
                    }
                    Ok(body)
                }
                Err(Refusal::Invalid(reason)) => Err(ToolError::Rejected(reason)),
                Err(Refusal::TooMany) => Err(ToolError::Rejected(
                    "You already have 20 requests waiting. Wait for the user to decide, or withdraw some.".into(),
                )),
                Err(Refusal::Unavailable) => Err(ToolError::Unavailable),
            }
        }
        GET => {
            let args: IdArgs = serde_json::from_value(Value::Object(args))
                .map_err(|_| ToolError::InvalidArguments)?;
            let found = store
                .proposal(proposal_id(&args.id)?, Some(caller.token_id), at)
                .map_err(unavailable)?
                .ok_or_else(|| ToolError::Rejected("You have no proposal with that id.".into()))?;
            value(found.for_agent())
        }
        LIST => {
            let args: ListArgs = serde_json::from_value(Value::Object(args))
                .map_err(|_| ToolError::InvalidArguments)?;
            let status = match args.status.as_deref() {
                None => None,
                Some(text) => Some(ProposalStatus::parse(text).ok_or(ToolError::InvalidArguments)?),
            };
            let rows = store
                .proposals(
                    Some(caller.token_id),
                    status,
                    args.limit.unwrap_or(20).clamp(1, 50) as usize,
                    at,
                )
                .map_err(unavailable)?;
            Ok(json!({"proposals": rows.into_iter().map(|r| json!({
                "id": r.id, "title": r.title, "status": r.status, "created_at": r.created_at,
                "expires_at": r.expires_at, "decided_at": r.decided_at,
                "finished_at": r.finished_at, "summary": r.summary, "step_count": r.steps,
            })).collect::<Vec<_>>()}))
        }
        CANCEL => {
            let args: IdArgs = serde_json::from_value(Value::Object(args))
                .map_err(|_| ToolError::InvalidArguments)?;
            match store.cancel(proposal_id(&args.id)?, caller.token_id, at) {
                Ok(_) => Ok(json!({"id": args.id, "status": "cancelled"})),
                Err(DecideError::NotFound) => Err(ToolError::Rejected(
                    "You have no proposal with that id.".into(),
                )),
                Err(DecideError::NotPending(status)) => Err(ToolError::Rejected(format!(
                    "It can no longer be withdrawn: it is {status}."
                ))),
                Err(_) => Err(ToolError::Unavailable),
            }
        }
        _ => Err(ToolError::NotFound),
    }
}
