//! Local Agent Access REST transport. Agent auth and human admin auth are disjoint.

use crate::{
    agent_tools,
    app::{cookie_value, loopback, peer_of, COOKIE_NAME},
    mcp_route,
    validation::http_error,
    Runtime,
};
use axum::{
    body::{to_bytes, Bytes, HttpBody},
    extract::{rejection::PathRejection, Path, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{any, delete, get, post},
    Extension, Json, Router,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use stagepilot_agent::{
    registry::ToolError,
    store::{now, Store, MAX_AUDIT_ROWS},
    throttle::Throttle,
    tokens::{CreateError, LaunchSecret, Scope, Token},
};
use stagepilot_core::settings::SettingsService;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Semaphore, task::spawn_blocking, time::timeout};

type Rt = Arc<Runtime>;
const PREFIX: &str = "/api/v1/agent";
const ADMIN: &str = "/api/v1/agent-admin/";
const TOOLS: &str = "/api/v1/agent/tools";
const CALL: &str = "/api/v1/agent/tools/";
const WHOAMI: &str = "/api/v1/agent/whoami";
const MAX_BODY: usize = 8 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
const DESKTOP_HEADER: &str = "x-stagepilot-agent-admin";

pub(crate) struct AgentAccess {
    path: Option<PathBuf>,
    store: Mutex<Option<Arc<Store>>>,
    desktop: Option<LaunchSecret>,
    throttle: Throttle,
    in_flight: Semaphore,
    db_tasks: Arc<Semaphore>,
}

impl AgentAccess {
    pub(crate) fn new(settings: &SettingsService) -> Self {
        Self {
            path: settings
                .settings_path()
                .map(|p| p.with_file_name("agent.sqlite")),
            store: Mutex::new(None),
            desktop: settings
                .environ()
                .get("STAGEPILOT_AGENT_ADMIN_SECRET")
                .and_then(|s| LaunchSecret::parse(s)),
            throttle: Throttle::default(),
            in_flight: Semaphore::new(16),
            db_tasks: Arc::new(Semaphore::new(16)),
        }
    }

    fn store(&self) -> Result<Arc<Store>, Failure> {
        let mut slot = self.store.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(db) = &*slot {
            return Ok(db.clone());
        }
        let db = Arc::new(Store::open(self.path.as_deref()).map_err(|_| UNAVAILABLE)?);
        *slot = Some(db.clone());
        Ok(db)
    }
}

pub(crate) fn routes() -> Router<Rt> {
    Router::new()
        .route(mcp_route::PATH, any(mcp_route::handle))
        .route(TOOLS, get(list_tools))
        .route("/api/v1/agent/tools/{name}", post(call_tool))
        .route(WHOAMI, get(whoami))
        .route(
            "/api/v1/agent-admin/tokens",
            get(list_tokens).post(create_token),
        )
        .route("/api/v1/agent-admin/tokens/{id}", delete(revoke_token))
        .route("/api/v1/agent-admin/audit", get(audit))
        .route("/api/v1/agent-admin/bridge.mjs", get(bridge))
}

pub(crate) fn is_agent_namespace(path: &str) -> bool {
    path == mcp_route::PATH || path.starts_with(PREFIX)
}

fn segment(path: &str) -> bool {
    !path.is_empty() && !path.contains('/')
}

fn agent_path(path: &str) -> bool {
    matches!(path, TOOLS | WHOAMI | mcp_route::PATH) || path.strip_prefix(CALL).is_some_and(segment)
}

fn bearer(headers: &HeaderMap) -> Option<Option<&str>> {
    let all = headers.get_all(header::AUTHORIZATION);
    // Recognize malformed or proxy-coalesced Bearer values on forbidden routes too.
    let entry = all.iter().find(|value| {
        value.as_bytes().split(|b| *b == b',').any(|part| {
            part.split(|b| b.is_ascii_whitespace())
                .find(|word| !word.is_empty())
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"Bearer"))
        })
    })?;
    Some(
        if all.iter().count() == 1 && !entry.as_bytes().contains(&b',') {
            entry.to_str().ok().and_then(|value| {
                let mut parts = value.split_ascii_whitespace();
                if !parts.next()?.eq_ignore_ascii_case("Bearer") {
                    return None;
                }
                let secret = parts.next()?;
                parts.next().is_none().then_some(secret)
            })
        } else {
            None
        },
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Failure(u16, &'static str);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        http_error(self.0, self.1).into_response()
    }
}

const AUTH: Failure = Failure(401, "Agent bearer required or invalid.");
const ADMIN_AUTH: Failure = Failure(
    401,
    "Dashboard PIN session or local desktop credential required.",
);
const UNAVAILABLE: Failure = Failure(503, "Agent Access is unavailable.");
const INVALID: Failure = Failure(400, "Invalid Agent Access input.");
const NOT_FOUND: Failure = Failure(404, "Not Found");

pub(crate) fn limited() -> Response {
    let mut response = Failure(429, "Too many Agent Access requests.").into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

/// Runs before CORS, Origin and the dashboard PIN; a bearer may never authenticate another path.
pub(crate) async fn reject_misplaced_bearer(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let agent = is_agent_namespace(path);
    let mut response = if !agent_path(path) && bearer(request.headers()).is_some() {
        AUTH.into_response()
    } else {
        next.run(request).await
    };
    if agent {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

fn human(rt: &Runtime, request: &Request) -> bool {
    if bearer(request.headers()).is_some() {
        return false;
    }
    if rt
        .settings_service
        .with_persistent(|p| p.web_dashboard_pin_enabled)
    {
        return rt
            .sessions
            .valid(cookie_value(request.headers(), COOKIE_NAME).as_deref());
    }
    loopback(peer_of(request)) && rt.agent.desktop.as_ref().is_some_and(|expected| {
        let values = request.headers().get_all(DESKTOP_HEADER);
        let mut values = values.iter();
        matches!((values.next(), values.next()), (Some(value), None) if expected.matches(value.as_bytes()))
    })
}

async fn on_store<T: Send + 'static>(
    rt: &Rt,
    work: impl FnOnce(&Store) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    // A disconnected caller can cancel the HTTP future, but not its blocking task. Keep
    // the DB budget with the worker until it actually exits, including lock waits.
    let permit = rt
        .agent
        .db_tasks
        .clone()
        .try_acquire_owned()
        .map_err(|_| UNAVAILABLE)?;
    let rt = rt.clone();
    spawn_blocking(move || {
        let _permit = permit;
        let db = rt.agent.store()?;
        work(&db)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

fn label(path: &str) -> &'static str {
    match path {
        TOOLS => "list_tools",
        WHOAMI => "whoami",
        mcp_route::PATH => "mcp",
        _ => path
            .strip_prefix(CALL)
            .and_then(|name| {
                percent_encoding::percent_decode_str(name)
                    .decode_utf8()
                    .ok()
            })
            .and_then(|name| agent_tools::registry().lookup(&name))
            .map_or("unknown_tool", |spec| spec.name),
    }
}

async fn record(rt: &Rt, id: Option<i64>, label: &'static str, response: Response) -> Response {
    let status = response.status().as_u16();
    let size = response.body().size_hint().exact().unwrap_or_default() as u32;
    match record_calls(rt, id, vec![(label, status, size)]).await {
        Ok(()) => response,
        Err(error) => error.into_response(),
    }
}

pub(crate) async fn record_calls(
    rt: &Rt,
    id: Option<i64>,
    rows: Vec<(&'static str, u16, u32)>,
) -> Result<(), Failure> {
    if rows.is_empty() {
        return Ok(());
    }
    on_store(rt, move |db| {
        for (label, status, size) in rows {
            db.record(now(), id, label, status, size)
                .map_err(|_| UNAVAILABLE)?;
        }
        Ok(())
    })
    .await
}

pub(crate) fn allow_calls(rt: &Runtime, id: i64, count: u32) -> bool {
    rt.agent.throttle.allow_calls(id, count)
}

pub(crate) async fn guard(State(rt): State<Rt>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if !is_agent_namespace(path) {
        return next.run(request).await;
    }
    if request
        .extensions()
        .get::<crate::remote_types::RemoteContext>()
        .is_some()
    {
        return NOT_FOUND.into_response();
    }
    if path.starts_with(ADMIN) {
        if !human(&rt, &request) {
            return ADMIN_AUTH.into_response();
        }
        let Ok(_permit) = rt.agent.in_flight.try_acquire() else {
            return UNAVAILABLE.into_response();
        };
        return next.run(request).await;
    }
    if !agent_path(path) {
        return NOT_FOUND.into_response();
    }

    let mcp = path == mcp_route::PATH;
    let tag = label(path);
    let Some(credential) = bearer(request.headers()) else {
        return AUTH.into_response();
    };
    let address = peer_of(&request).map(|peer| peer.ip());
    if !rt.agent.throttle.check_bearer(address) {
        return limited();
    }
    let Ok(_permit) = rt.agent.in_flight.try_acquire() else {
        return UNAVAILABLE.into_response();
    };
    let token = match credential {
        Some(secret) if secret.len() == 47 => {
            let secret = secret.to_owned();
            match on_store(&rt, move |db| {
                db.verify(&secret, now()).map_err(|_| UNAVAILABLE)
            })
            .await
            {
                Ok(token) => token,
                Err(error) => return error.into_response(),
            }
        }
        _ => None,
    };
    let Some(token) = token else {
        return if rt.agent.throttle.failure(address) {
            record(&rt, None, tag, AUTH.into_response()).await
        } else {
            limited()
        };
    };
    // Refusals outside the budgets do not write to SQLite: flooding must not grow the audit file.
    if !rt.agent.throttle.allow_call(token.id) {
        return limited();
    }
    let id = token.id;
    request.extensions_mut().insert(Arc::new(token));
    let response = next.run(request).await;
    if mcp {
        // MCP audits the decoded methods within the same authenticated guard and budget.
        response
    } else {
        record(&rt, Some(id), tag, response).await
    }
}

pub(crate) async fn read_json_body(request: Request, cap: usize) -> Result<Bytes, Failure> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    if !content_type
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(Failure(415, "Expected application/json."));
    }
    timeout(BODY_TIMEOUT, to_bytes(request.into_body(), cap))
        .await
        .map_err(|_| Failure(408, "Agent Access request timed out."))?
        .map_err(|_| Failure(413, "Agent Access request body is too large or unreadable."))
}

async fn payload<T: DeserializeOwned>(request: Request) -> Result<T, Failure> {
    serde_json::from_slice(&read_json_body(request, MAX_BODY).await?).map_err(|_| INVALID)
}

async fn bridge() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"stagepilot-mcp.mjs\"",
            ),
        ],
        include_str!("../../../bin/stagepilot-mcp.mjs"),
    )
        .into_response()
}

async fn list_tools(Extension(token): Extension<Arc<Token>>) -> Response {
    Json(
        agent_tools::registry()
            .list_for(token.scope)
            .collect::<Vec<_>>(),
    )
    .into_response()
}

#[derive(Serialize)]
struct Identity<'a> {
    name: &'a str,
    scopes: &'a [Scope],
}

async fn whoami(Extension(token): Extension<Arc<Token>>) -> Response {
    Json(Identity {
        name: &token.name,
        scopes: token.scopes,
    })
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    arguments: Map<String, Value>,
}

async fn call_tool(
    State(rt): State<Rt>,
    Extension(token): Extension<Arc<Token>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Result<Response, Failure> {
    let Path(name) = path.map_err(|_| INVALID)?;
    let call: Call = payload(request).await?;
    let bytes = timeout(
        TOOL_TIMEOUT,
        agent_tools::registry().call(&name, token.scope, rt.as_ref(), call.arguments),
    )
    .await
    .map_err(|_| Failure(504, "Agent tool timed out."))?
    .map_err(|error| match error {
        ToolError::NotFound => NOT_FOUND,
        ToolError::Forbidden => Failure(403, "Agent tool is not permitted."),
        ToolError::InvalidArguments => INVALID,
        ToolError::Unavailable => Failure(503, "Agent tool data is unavailable."),
    })?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes).into_response())
}

async fn list_tokens(State(rt): State<Rt>) -> Result<Response, Failure> {
    Ok(Json(on_store(&rt, |db| db.list(now()).map_err(|_| UNAVAILABLE)).await?).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    name: String,
    scope: Scope,
    expires_at: Option<i64>,
}

async fn create_token(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let fields: Create = payload(request).await?;
    let created = on_store(&rt, move |db| {
        db.create(&fields.name, fields.scope, fields.expires_at, now())
            .map_err(|err| match err {
                CreateError::Invalid => INVALID,
                CreateError::Full => Failure(409, "Too many active agent tokens."),
                CreateError::Store => UNAVAILABLE,
            })
    })
    .await?;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn revoke_token(
    State(rt): State<Rt>,
    path: Result<Path<i64>, PathRejection>,
) -> Result<StatusCode, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    if !on_store(&rt, move |db| db.revoke(id, now()).map_err(|_| UNAVAILABLE)).await? {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn audit(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let limit = match request.uri().query() {
        None => 50,
        Some(query) => query
            .strip_prefix("limit=")
            .and_then(|raw| raw.parse::<usize>().ok())
            .ok_or(INVALID)?
            .clamp(1, MAX_AUDIT_ROWS),
    };
    Ok(Json(
        on_store(&rt, move |db| {
            db.audit(now(), limit).map_err(|_| UNAVAILABLE)
        })
        .await?,
    )
    .into_response())
}
