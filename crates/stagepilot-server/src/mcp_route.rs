//! Local, stateless Streamable HTTP in JSON response mode (no SSE or session IDs).

use crate::{
    agent_routes,
    agent_tools::{self, Ctx},
    Runtime,
};
use axum::{
    extract::{Request, State},
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    mcp::{self, Request as RpcRequest, RpcError, INVALID_PARAMS, INVALID_REQUEST, UNKNOWN_METHOD},
    registry::{Caller, Registry, ToolContext, ToolError},
    tokens::Token,
};
use std::sync::Arc;
use tokio::time::{timeout_at, Instant};

pub(crate) const PATH: &str = "/mcp";
const MAX_BODY: usize = 64 * 1024;
/// One piece of an uploaded file is bigger than any other call: only a lone `upload_media_chunk` may be.
const MAX_CHUNK_BODY: usize = crate::agent_uploads::CHUNK_BODY_BYTES;
const MAX_BATCH: usize = 16;
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
/// A newer Streamable HTTP revision that works unchanged for what StagePilot serves. `initialize` still answers with `mcp::CURRENT`,
/// but some apps (Gemini) keep sending their own.
const NEWER: &str = "2025-11-25";
const ENDED: RpcError = RpcError(
    -32001,
    "This StagePilot access was revoked or switched off.",
);
const RESOURCE_MISSING: RpcError = RpcError(-32002, "StagePilot resource not found.");
const RESOURCE_FAILED: RpcError = RpcError(-32000, "StagePilot resource is unavailable.");

type Audit = (&'static str, u16, u32);

pub(crate) async fn handle(
    State(rt): State<Arc<Runtime>>,
    Extension(token): Extension<Arc<Token>>,
    request: Request,
) -> Response {
    let (response, rows) = handle_authenticated(&rt, &token, request).await;
    match agent_routes::record_calls(&rt, Some(token.id), rows).await {
        Ok(()) => response,
        Err(failure) => failure.into_response(),
    }
}

/// `YYYY-MM-DD` and nothing else: safe to write to the log.
fn revision_date(value: &[u8]) -> Option<String> {
    let dated = value.len() == 10
        && value.iter().enumerate().all(|(at, byte)| match at {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    dated.then(|| String::from_utf8_lossy(value).into_owned())
}

fn transport_reply(status: StatusCode, error: RpcError) -> (Response, Vec<Audit>) {
    let (response, mut rows) =
        one_reply((status, Json(error.response(Value::Null))).into_response());
    rows[0].1 = 400; // JSON-RPC failures can have transport status 200.
    (response, rows)
}

fn one_reply(response: Response) -> (Response, Vec<Audit>) {
    use axum::body::HttpBody;
    let audit = (
        "mcp",
        response.status().as_u16(),
        response.body().size_hint().exact().unwrap_or(0) as u32,
    );
    (response, vec![audit])
}

async fn handle_authenticated(
    rt: &Arc<Runtime>,
    token: &Token,
    request: Request,
) -> (Response, Vec<Audit>) {
    if request.method() != Method::POST {
        return one_reply(
            (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response(),
        );
    }
    let versions = request.headers().get_all(PROTOCOL_HEADER);
    // `Some(legacy)` for a header StagePilot speaks; otherwise the header's text, when it at least reads as a revision date.
    let header = match versions.iter().collect::<Vec<_>>().as_slice() {
        // The March revision does not send this header.
        [] => Ok(true),
        [version] if *version == mcp::LEGACY => Ok(true),
        [version] if *version == mcp::CURRENT || *version == NEWER => Ok(false),
        [version] => Err(revision_date(version.as_bytes())),
        _ => Err(None),
    };
    let raw = match agent_routes::read_json_body(request, MAX_CHUNK_BODY).await {
        Ok(raw) => raw,
        Err(error) => return one_reply(error.into_response()),
    };
    let body: Value = match serde_json::from_slice(&raw) {
        Ok(body) => body,
        Err(_) => return transport_reply(StatusCode::OK, mcp::PARSE_ERROR),
    };
    if raw.len() > MAX_BODY && !is_one_chunk_call(&body) {
        return one_reply(
            agent_routes::Failure(413, "Agent Access request body is too large or unreadable.")
                .into_response(),
        );
    }
    // `initialize` agrees the revision in its body, so a date this server does not know in the header must not stop it.
    let legacy = match header {
        Ok(legacy) => legacy,
        Err(Some(_)) if body["method"] == "initialize" => false,
        Err(date) => {
            tracing::warn!(
                version = date.as_deref().unwrap_or("not a date"),
                "refused MCP protocol header"
            );
            return transport_reply(
                StatusCode::BAD_REQUEST,
                RpcError(-32600, "Unsupported MCP protocol header."),
            );
        }
    };
    let (batch, items) = match body {
        Value::Array(items) if legacy && (1..=MAX_BATCH).contains(&items.len()) => (true, items),
        Value::Array(_) => return transport_reply(StatusCode::OK, INVALID_REQUEST),
        item => (false, vec![item]),
    };
    // The guard already charged for one item. Reserve the rest atomically before dispatch.
    if items.len() > 1 && !agent_routes::allow_calls(rt, token.id, (items.len() - 1) as u32) {
        return (agent_routes::limited(), vec![]);
    }
    let deadline = Instant::now() + agent_routes::TOOL_TIMEOUT;
    let registry = agent_tools::registry();
    let caller = Caller {
        token_id: token.id,
        name: token.name.clone(),
        scope: token.scope,
    };
    let ctx = Ctx(rt.clone());
    let mut replies = Vec::new();
    let mut audit = Vec::new();
    for (position, item) in items.into_iter().enumerate() {
        // The guard checked the token once, for the whole request. A batch runs its items one after the other,
        // so the token is read again before each later item: Revoke MCP Access ends the rest of the batch.
        if position > 0 && !agent_routes::still_allowed(rt, token).await {
            let id = item.get("id").cloned().filter(|id| !id.is_null());
            let reply = id.map(|id| ENDED.response(id));
            audit.push(("mcp", 401, 0));
            replies.extend(reply);
            continue;
        }
        let (reply, label, status) = match RpcRequest::parse(item) {
            Ok(rpc) => {
                let label = rpc.audit_label(registry);
                match rpc.id {
                    None => (None, label, 202), // Includes initialized and any other notification.
                    Some(id) => {
                        let (result, status) =
                            dispatch(&rpc.method, rpc.params, registry, &caller, &ctx, deadline)
                                .await;
                        let reply = match result {
                            Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
                            Err(error) => error.response(id),
                        };
                        (Some(reply), label, status)
                    }
                }
            }
            Err(error) => (Some(error.response(Value::Null)), "mcp", 400),
        };
        let size = reply
            .as_ref()
            .map_or(0, |value| value.to_string().len() as u32);
        audit.push((label, status, size));
        replies.extend(reply);
    }
    let response = match replies.len() {
        0 => StatusCode::ACCEPTED.into_response(),
        _ if batch => Json(Value::Array(replies)).into_response(),
        _ => Json(replies.pop().expect("one response")).into_response(),
    };
    (response, audit)
}

async fn dispatch(
    method: &str,
    params: Option<Value>,
    registry: &Registry,
    caller: &Caller,
    ctx: &dyn ToolContext,
    deadline: Instant,
) -> (Result<Value, RpcError>, u16) {
    if !matches!(
        method,
        "initialize"
            | "ping"
            | "tools/list"
            | "tools/call"
            | "resources/list"
            | "resources/read"
            | "prompts/list"
            | "prompts/get"
    ) {
        return (Err(UNKNOWN_METHOD), 404);
    }
    let params = match params {
        None => Map::new(),
        Some(Value::Object(fields)) => fields,
        _ => return (Err(INVALID_PARAMS), 400),
    };
    let result = match method {
        "initialize" => mcp::initialize(&params, stagepilot_core::settings::APP_VERSION),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(mcp::tools(registry, caller.scope)),
        "resources/list" => Ok(mcp::resources()),
        "prompts/list" => Ok(mcp::prompts()),
        "prompts/get" => mcp::prompt(&params),
        "tools/call" => {
            return match tool_params(params) {
                Ok((name, args)) => call(registry, caller, ctx, &name, args, deadline).await,
                Err(error) => (Err(error), 400),
            }
        }
        "resources/read" => return read_resource(&params, registry, caller, ctx, deadline).await,
        _ => unreachable!("validated method"),
    };
    let status = if result.is_ok() { 200 } else { 400 };
    (result, status)
}

fn tool_params(mut params: Map<String, Value>) -> Result<(String, Map<String, Value>), RpcError> {
    let Some(Value::String(name)) = params.remove("name") else {
        return Err(INVALID_PARAMS);
    };
    let args = match params.remove("arguments") {
        Some(Value::Object(args)) => args,
        None => Map::new(),
        _ => return Err(INVALID_PARAMS),
    };
    Ok((name, args))
}

async fn call(
    registry: &Registry,
    caller: &Caller,
    ctx: &dyn ToolContext,
    name: &str,
    args: Map<String, Value>,
    deadline: Instant,
) -> (Result<Value, RpcError>, u16) {
    let (data, status) = match timeout_at(deadline, registry.call(name, caller, ctx, args)).await {
        Ok(Ok(bytes)) => {
            let data: Value = serde_json::from_slice(&bytes).expect("registry returns valid JSON");
            // "Not set up" is information for the AI to pass on, not a failure of the call.
            (data, 200)
        }
        Ok(Err(error)) => {
            let (status, message) = match error {
                ToolError::NotFound => (404, "StagePilot tool not found.".to_string()),
                ToolError::Forbidden => (
                    403,
                    "This StagePilot token cannot call that tool.".to_string(),
                ),
                ToolError::InvalidArguments => (
                    400,
                    "That StagePilot tool does not accept those arguments.".to_string(),
                ),
                ToolError::Unavailable => (
                    503,
                    "StagePilot tool data is unavailable. Check the connection in the app."
                        .to_string(),
                ),
                // Already plain words and cleaned: it says what the AI should correct.
                ToolError::Rejected(reason) => (422, reason),
            };
            (json!({"message":message}), status)
        }
        Err(_) => (
            json!({"message":"The StagePilot tool timed out. Try again in the app."}),
            504,
        ),
    };
    (
        Ok(
            json!({"content":[{"type":"text", "text":data.to_string()}], "structuredContent": data, "isError": status != 200}),
        ),
        status,
    )
}

async fn read_resource(
    params: &Map<String, Value>,
    registry: &Registry,
    caller: &Caller,
    ctx: &dyn ToolContext,
    deadline: Instant,
) -> (Result<Value, RpcError>, u16) {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return (Err(INVALID_PARAMS), 400);
    };
    let Some(resource) = mcp::RESOURCES.iter().find(|r| r.uri == uri) else {
        return (Err(RESOURCE_MISSING), 404);
    };
    let text = match resource.tool {
        None => mcp::guide(),
        Some(tool) => {
            match timeout_at(deadline, registry.call(tool, caller, ctx, Map::new())).await {
                Ok(Ok(bytes)) => String::from_utf8(bytes).expect("registry returns valid JSON"),
                Ok(Err(_)) => return (Err(RESOURCE_FAILED), 503),
                Err(_) => return (Err(RESOURCE_FAILED), 504),
            }
        }
    };
    (
        Ok(json!({"contents":[{"uri":resource.uri, "mimeType":resource.mime_type, "text":text}]})),
        200,
    )
}

/// Is this one `tools/call` of `upload_media_chunk` (and nothing else)? Only that may be bigger than 64 KiB.
fn is_one_chunk_call(body: &Value) -> bool {
    body.is_object()
        && body["method"] == "tools/call"
        && body["params"]["name"] == crate::agent_uploads::UPLOAD_CHUNK
}

#[cfg(test)]
mod tests {
    use super::*;
    use stagepilot_agent::{
        registry::{Risk, ToolFuture, ToolSpec},
        tokens::Scope,
    };

    #[tokio::test]
    async fn a_batch_stops_at_the_next_item_once_the_access_is_revoked() {
        use axum::body::Body;
        use http_body_util::BodyExt;
        let rt = Runtime::new(
            Arc::new(stagepilot_core::settings::SettingsService::ephemeral(
                stagepilot_core::settings::RuntimeSettings::demo(),
            )),
            true,
        );
        let store = rt.agent.store().ok().unwrap();
        let made = store
            .create("Batch", Scope::Read, None, stagepilot_agent::store::now())
            .ok()
            .unwrap();
        // Revoked after the guard let the request in (the guard is what a real request passed first).
        store
            .revoke(made.token.id, stagepilot_agent::store::now())
            .unwrap();
        let ping = |id: i64| json!({"jsonrpc":"2.0","id":id,"method":"ping"});
        let note = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        let request = Request::builder()
            .method(Method::POST)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!([ping(1), ping(2), note, ping(3)]).to_string(),
            ))
            .unwrap();
        let (response, rows) = handle_authenticated(&rt, &made.token, request).await;
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let replies: Vec<Value> = serde_json::from_slice(&body).unwrap();
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert_eq!(
            replies[0]["result"],
            json!({}),
            "the first item was already let in"
        );
        for later in &replies[1..] {
            assert_eq!(later["error"]["code"], -32001, "{later}");
        }
        assert_eq!(rows.len(), 4);
    }

    struct NoContext;
    impl ToolContext for NoContext {
        fn read(&self, _: &Caller, _: &'static str) -> ToolFuture<'_> {
            panic!("unexpected handler dispatch")
        }
    }
    fn caller(scope: Scope) -> Caller {
        Caller {
            token_id: 1,
            name: "Test".into(),
            scope,
        }
    }

    #[tokio::test]
    async fn mcp_setup_is_hidden_and_forbidden_with_read_scope() {
        let mut setup = ToolSpec::read("setup", "Setup", "Test only", |_, _, _| {
            panic!("read token reached setup handler")
        });
        setup.risk = Risk::Setup;
        let registry = Registry::new(vec![setup]);
        assert_eq!(
            mcp::tools(&registry, Scope::Propose)["tools"][0]["name"],
            "setup"
        );
        let deadline = Instant::now() + agent_routes::TOOL_TIMEOUT;
        let (list, _) = dispatch(
            "tools/list",
            None,
            &registry,
            &caller(Scope::Read),
            &NoContext,
            deadline,
        )
        .await;
        assert_eq!(list.ok().unwrap()["tools"], json!([]));
        let (reply, status) = dispatch(
            "tools/call",
            Some(json!({"name":"setup"})),
            &registry,
            &caller(Scope::Read),
            &NoContext,
            deadline,
        )
        .await;
        assert_eq!(status, 403);
        assert_eq!(reply.ok().unwrap()["isError"], true);
    }

    #[tokio::test]
    async fn mcp_tool_deadline_returns_an_error_result() {
        let pending = ToolSpec::read("pending", "Pending", "Test only", |_, _, _| {
            Box::pin(std::future::pending())
        });
        let (reply, status) = dispatch(
            "tools/call",
            Some(json!({"name":"pending"})),
            &Registry::new(vec![pending]),
            &caller(Scope::Read),
            &NoContext,
            Instant::now(),
        )
        .await;
        assert_eq!(status, 504);
        assert_eq!(reply.ok().unwrap()["isError"], true);
    }
}
