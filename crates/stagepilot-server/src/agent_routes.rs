//! Local Agent Access REST transport. Agent auth and human admin auth are disjoint.

use crate::remote_types::{RemoteContext, RemoteOpen};
use crate::{
    agent_habits, agent_lengths, agent_routines,
    agent_setup::{RuntimeSteps, UPDATE_LENGTHS},
    agent_tools::{self, Ctx},
    agent_uploads,
    app::{cookie_value, loopback, peer_of, COOKIE_NAME},
    mcp_route,
    playback_routes::restore_allowed,
    validation::http_error,
    Runtime,
};
use axum::http::Method;
use axum::{
    body::{to_bytes, Bytes, HttpBody},
    extract::{rejection::PathRejection, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{any, delete, get, patch, post, put},
    Extension, Json, Router,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use stagepilot_agent::{
    engine::run_next,
    proposals::{DecideError, ProposalStatus},
    registry::{Caller, ToolError},
    store::{now, Store, MAX_AUDIT_ROWS},
    throttle::{Address, OauthLimits, Refusal, Route, Throttle},
    tokens::{CreateError, LaunchSecret, Scope, Token},
};
use stagepilot_core::auth::RemoteRole;
use stagepilot_core::settings::SettingsService;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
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
pub(crate) const DESKTOP_HEADER: &str = "x-stagepilot-agent-admin";

pub(crate) struct AgentAccess {
    path: Option<PathBuf>,
    store: Mutex<Option<Arc<Store>>>,
    desktop: Option<LaunchSecret>,
    throttle: Throttle,
    /// The unauthenticated doors of web AI apps (global budgets).
    pub(crate) oauth: OauthLimits,
    in_flight: Semaphore,
    db_tasks: Arc<Semaphore>,
    /// How many tokens from LOCKED senders may be checked at the same moment: a flood of wrong tokens can only
    /// ever occupy these, never the database budget the rest of Agent Access shares.
    locked_checks: Semaphore,
    /// The bounded queue of habit-journal writes: when it is full, a new write is dropped.
    pub(crate) journal_slots: Arc<Semaphore>,
    /// True while the one executor task is alive: approved proposals run one at a time.
    executing: AtomicBool,
    /// Short-lived copies of what the read tools asked Planning Center and the Library Link, so an AI
    /// that asks twice does not ask the service twice.
    pub(crate) reads: crate::agent_reads::ReadCache,
}

impl AgentAccess {
    pub(crate) fn new(settings: &SettingsService, launch_secret: Option<LaunchSecret>) -> Self {
        Self {
            path: settings
                .settings_path()
                .map(|p| p.with_file_name("agent.sqlite")),
            store: Mutex::new(None),
            desktop: launch_secret.or_else(|| {
                settings
                    .environ()
                    .get("STAGEPILOT_AGENT_ADMIN_SECRET")
                    .and_then(|s| LaunchSecret::parse(s))
            }),
            throttle: Throttle::default(),
            oauth: OauthLimits::default(),
            in_flight: Semaphore::new(16),
            db_tasks: Arc::new(Semaphore::new(16)),
            locked_checks: Semaphore::new(2),
            journal_slots: Arc::new(Semaphore::new(16)),
            executing: AtomicBool::new(false),
            reads: crate::agent_reads::ReadCache::default(),
        }
    }

    /// The store, only when the database already exists or was opened: a timer must not create it.
    pub(crate) fn store_if_present(&self) -> Option<Arc<Store>> {
        let present = self
            .store
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
            || self.path.as_deref().is_some_and(|p| p.exists());
        present.then(|| self.store().ok()).flatten()
    }

    pub(crate) fn store(&self) -> Result<Arc<Store>, Failure> {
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
        .route(agent_uploads::PATH, any(agent_uploads::put_upload))
        .route("/api/v1/agent/tools/{name}", post(call_tool))
        .route(WHOAMI, get(whoami))
        .route(
            "/api/v1/agent-admin/tokens",
            get(list_tokens).post(create_token),
        )
        .route("/api/v1/agent-admin/tokens/{id}", delete(revoke_token))
        .route("/api/v1/agent-admin/audit", get(audit))
        .route("/api/v1/agent-admin/proposals", get(list_proposals))
        .route(
            "/api/v1/agent-admin/proposals/summary",
            get(proposal_summary),
        )
        .route("/api/v1/agent-admin/proposals/{id}", get(read_proposal))
        .route("/api/v1/agent-admin/proposals/{id}/approve", post(approve))
        .route("/api/v1/agent-admin/proposals/{id}/reject", post(reject))
        .route("/api/v1/agent-admin/proposals/{id}/undo", post(undo))
        .route("/api/v1/agent-admin/pause", post(pause))
        .route("/api/v1/agent-admin/revoke-all", post(revoke_all))
        .route(
            "/api/v1/agent-admin/mcp-actions",
            get(get_mcp_actions).put(put_mcp_actions),
        )
        .route(
            "/api/v1/agent-admin/habits",
            get(list_habits).delete(forget_all_habits),
        )
        .route("/api/v1/agent-admin/habits/learning", put(set_learning))
        .route("/api/v1/agent-admin/habits/{id}", delete(forget_habit))
        .route("/api/v1/agent-admin/preferences", get(list_preferences))
        .route(
            "/api/v1/agent-admin/preferences/{key}",
            put(put_preference).delete(delete_preference),
        )
        .route(
            "/api/v1/agent-admin/routines",
            get(agent_routines::list).post(agent_routines::create),
        )
        .route(
            "/api/v1/agent-admin/routines/global",
            put(agent_routines::set_global),
        )
        .route(
            "/api/v1/agent-admin/routines/seen",
            post(agent_routines::seen),
        )
        .route(
            "/api/v1/agent-admin/routines/{id}",
            patch(agent_routines::update).delete(agent_routines::remove),
        )
        .route(
            "/api/v1/agent-admin/routines/{id}/variable",
            put(agent_routines::set_variable),
        )
        .route(
            "/api/v1/agent-admin/routines/{id}/auto-run",
            put(agent_routines::set_auto_run),
        )
        .route("/api/v1/agent-admin/bridge.mjs", get(bridge))
        .merge(crate::oauth_routes::admin_routes())
}

pub(crate) fn is_agent_namespace(path: &str) -> bool {
    path == mcp_route::PATH || path.starts_with(PREFIX)
}

fn segment(path: &str) -> bool {
    !path.is_empty() && !path.contains('/')
}

fn agent_path(path: &str) -> bool {
    matches!(path, TOOLS | WHOAMI | mcp_route::PATH | agent_uploads::PATH)
        || path.strip_prefix(CALL).is_some_and(segment)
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
pub(crate) struct Failure(pub(crate) u16, pub(crate) &'static str);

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
pub(crate) const UNAVAILABLE: Failure = Failure(503, "Agent Access is unavailable.");
pub(crate) const INVALID: Failure = Failure(400, "Invalid Agent Access input.");
pub(crate) const NOT_FOUND: Failure = Failure(404, "Not Found");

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
    human_via(rt, request).is_some()
}

/// How a person proved who they are: a dashboard sign-in, or the desktop app. `None` for anyone
/// else, and always `None` when the request carries an agent bearer.
pub(crate) fn human_via(rt: &Runtime, request: &Request) -> Option<&'static str> {
    if bearer(request.headers()).is_some() {
        return None;
    }
    if let Some(remote) = request.extensions().get::<RemoteContext>() {
        // Through Remote Access only a signed-in Operator, only on the fixed phone-approval paths, only
        // while web AI apps are switched on. Never the PIN cookie or the desktop credential from here.
        return remote_operator(remote, request.method(), request.uri().path())
            .then_some("remote Operator");
    }
    if rt
        .settings_service
        .with_persistent(|p| p.web_dashboard_pin_enabled)
        && rt
            .sessions
            .valid(cookie_value(request.headers(), COOKIE_NAME).as_deref())
    {
        return Some("dashboard");
    }
    (loopback(peer_of(request)) && rt.agent.desktop.as_ref().is_some_and(|expected| {
        let values = request.headers().get_all(DESKTOP_HEADER);
        let mut values = values.iter();
        matches!((values.next(), values.next()), (Some(value), None) if expected.matches(value.as_bytes()))
    }))
    .then_some("desktop app")
}

/// A signed-in Operator (never a Viewer) on the phone-approval allow-list, with the switch on.
fn remote_operator(remote: &RemoteContext, method: &Method, path: &str) -> bool {
    remote.access.web_ai_on()
        && remote
            .session
            .as_ref()
            .is_some_and(|session| session.role == RemoteRole::Operator)
        && remote_admin_allowed(method, path)
}

/// The FIXED list of agent-admin requests a remote Operator may make from the phone: look at and decide
/// requests, pause, see the connections and cut one off. Not token creation, routines, habits, preferences,
/// the audit, the bridge file, the switch or the redirect allow-list: those stay on the LAN or the desktop.
///
/// The web screens call ONLY these paths from a remote session: the same list lives in
/// `frontend/src/access/remoteAdmin.ts` (checked at the browser's door and by a test that reads this function).
/// Change one, change the other.
pub(crate) fn remote_admin_allowed(method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(ADMIN) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let hex_id = |id: &&str| proposal_id(id).is_some();
    match (method, parts.as_slice()) {
        (&Method::GET, ["proposals"] | ["proposals", "summary"] | ["tokens"]) => true,
        (&Method::GET, ["proposals", id]) => hex_id(id),
        (&Method::POST, ["proposals", id, "approve" | "reject" | "undo"]) => hex_id(id),
        (&Method::POST, ["pause"]) => true,
        (&Method::DELETE, ["tokens", id]) => {
            !id.is_empty() && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit())
        }
        (&Method::GET, ["oauth", "requests", id]) => stagepilot_agent::oauth::request_id_ok(id),
        (&Method::POST, ["oauth", "requests", id, "decision"]) => {
            stagepilot_agent::oauth::request_id_ok(id)
        }
        _ => false,
    }
}

pub(crate) async fn on_store<T: Send + 'static>(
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
        agent_uploads::PATH => "upload_media",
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

/// Is this connection still allowed to act, now? Read again by a long request between its parts: Revoke MCP
/// Access (or the connection's own end) and "Allow web AI apps" going off end it at once. Fails closed.
pub(crate) async fn still_allowed(rt: &Rt, token: &Token) -> bool {
    let id = token.id;
    let live = on_store(rt, move |db| {
        db.token_active(id, now()).map_err(|_| UNAVAILABLE)
    })
    .await
    .unwrap_or(false);
    live && (token.source != "oauth"
        || rt
            .remote_wiring()
            .access
            .is_some_and(|access| access.web_ai_on()))
}

pub(crate) fn allow_calls(rt: &Runtime, id: i64, count: u32) -> bool {
    rt.agent.throttle.allow_calls(id, count)
}

/// 401 for `/mcp` through Remote Access: the same body whatever was wrong with the token (no oracle),
/// plus the pointer a web AI app needs to find the authorization server (RFC 9728 / MCP authorization).
fn challenged(origin: &str, sent_a_token: bool) -> Response {
    let mut response = AUTH.into_response();
    let value = if sent_a_token {
        format!("Bearer error=\"invalid_token\", resource_metadata=\"{origin}/.well-known/oauth-protected-resource\"")
    } else {
        format!("Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource\"")
    };
    if let Ok(value) = HeaderValue::from_str(&value) {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

pub(crate) async fn guard(State(rt): State<Rt>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let path = path.as_str();
    if !is_agent_namespace(path) {
        return next.run(request).await;
    }
    // Through Remote Access the agent namespace is closed (404), except `/mcp` for a request the ingress
    // admitted as an open door (switch on), and the phone-approval paths for a signed-in Operator.
    let mut challenge: Option<Arc<str>> = None;
    if let Some(remote) = request.extensions().get::<RemoteContext>() {
        if path == mcp_route::PATH {
            match request.extensions().get::<RemoteOpen>() {
                Some(open) => challenge = Some(open.public_origin.clone()),
                None => return NOT_FOUND.into_response(),
            }
        } else if !(path.starts_with(ADMIN) && remote_operator(remote, request.method(), path)) {
            return NOT_FOUND.into_response();
        }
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
    let unauthorized = |sent_a_token: bool| match &challenge {
        Some(origin) => challenged(origin, sent_a_token),
        None => AUTH.into_response(),
    };
    let Some(credential) = bearer(request.headers()) else {
        return unauthorized(false);
    };
    // A wrong token is counted against its own sender only (the real caller's address and the route family),
    // and ONLY after it failed to verify: a correct token is never asked about the failure budget, so nothing a
    // stranger sends can refuse a valid client. Who counts as the sender: see `throttle::Address`.
    let sender = (
        Address::from_request(
            peer_of(&request).map(|peer| peer.ip()),
            request
                .headers()
                .get("cf-connecting-ip")
                .and_then(|value| value.to_str().ok()),
        ),
        if mcp { Route::Mcp } else { Route::Rest },
    );
    // A sender that already used its wrong-token budget is still checked (a correct token must pass), but only
    // two such checks run at once, so it cannot crowd out anybody else.
    let _locked_check = if rt.agent.throttle.is_locked(sender) {
        match rt.agent.locked_checks.try_acquire() {
            Ok(permit) => Some(permit),
            Err(_) => return limited(),
        }
    } else {
        None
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
    // A web AI app's connection stops working when the switch is off (it stays listed). A token made by a
    // person works through Remote Access only when they allowed that. Both look like any other bad token.
    let token = token.filter(|token| {
        let switched_on = rt
            .remote_wiring()
            .access
            .is_some_and(|access| access.web_ai_on());
        (token.source != "oauth" || switched_on) && (challenge.is_none() || token.remote_ok)
    });
    let Some(token) = token else {
        return match rt.agent.throttle.failure(sender) {
            Refusal::Plain { audit: true } => record(&rt, None, tag, unauthorized(true)).await,
            Refusal::Plain { audit: false } => unauthorized(true),
            Refusal::Locked => limited(),
        };
    };
    // The concurrency permit is for authenticated work: anonymous traffic must not be able to hold it.
    let Ok(_permit) = rt.agent.in_flight.try_acquire() else {
        return UNAVAILABLE.into_response();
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

pub(crate) async fn payload<T: DeserializeOwned>(request: Request) -> Result<T, Failure> {
    payload_capped(request, MAX_BODY).await
}

pub(crate) async fn payload_capped<T: DeserializeOwned>(
    request: Request,
    cap: usize,
) -> Result<T, Failure> {
    let value: Value =
        serde_json::from_slice(&read_json_body(request, cap).await?).map_err(|_| INVALID)?;
    // Only a JSON object: serde would also build a struct from a bare list (`[true]`), which no caller means.
    if !value.is_object() {
        return Err(INVALID);
    }
    serde_json::from_value(value).map_err(|_| INVALID)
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
    // Only the upload tool takes a body this big (one piece of a file, in base64).
    let cap = if name == agent_uploads::UPLOAD_CHUNK {
        agent_uploads::CHUNK_BODY_BYTES
    } else {
        MAX_BODY
    };
    let call: Call = payload_capped(request, cap).await?;
    let caller = Caller {
        token_id: token.id,
        name: token.name.clone(),
        scope: token.scope,
    };
    let result = timeout(
        TOOL_TIMEOUT,
        agent_tools::registry().call(&name, &caller, &Ctx(rt.clone()), call.arguments),
    )
    .await
    .map_err(|_| Failure(504, "Agent tool timed out."))?;
    match result {
        Ok(bytes) => Ok(([(header::CONTENT_TYPE, "application/json")], bytes).into_response()),
        Err(ToolError::NotFound) => Err(NOT_FOUND),
        Err(ToolError::Forbidden) => Err(Failure(403, "Agent tool is not permitted.")),
        Err(ToolError::InvalidArguments) => Err(INVALID),
        Err(ToolError::Unavailable) => Err(Failure(503, "Agent tool data is unavailable.")),
        // A refusal that says in plain words what to correct; the text is already cleaned.
        Err(ToolError::Rejected(reason)) => Ok(http_error(422, &reason).into_response()),
    }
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
    /// "Also allow from the internet": only matters while web AI apps are switched on. Off unless ticked.
    #[serde(default)]
    remote_ok: bool,
}

async fn create_token(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let fields: Create = payload(request).await?;
    let created = on_store(&rt, move |db| {
        db.create_with(
            &fields.name,
            fields.scope,
            fields.expires_at,
            fields.remote_ok,
            now(),
        )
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
    // What that access had uploaded for VerseVision goes with it.
    agent_uploads::AgentUploads::purge_token_async(&rt, id).await;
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

// ---- proposals: what the person sees and decides (human credential only) -------------------------------------

/// Start the one executor if it is not already running. It runs approved proposals oldest first,
/// one at a time, and stops when none is waiting (or AI actions are paused).
pub(crate) fn kick(rt: &Rt) {
    if rt.agent.executing.swap(true, Ordering::SeqCst) {
        return;
    }
    let rt = rt.clone();
    tokio::spawn(async move {
        use futures_util::FutureExt;
        let finished = std::panic::AssertUnwindSafe(execute_waiting(rt.clone()))
            .catch_unwind()
            .await;
        if finished.is_err() {
            // A step panicked: never leave the queue blocked by a proposal nobody is running.
            if let Ok(store) = rt.agent.store() {
                let _ = store.interrupt_running(now());
            }
        }
        rt.agent.executing.store(false, Ordering::SeqCst);
        // An approval may have landed between the last look and clearing the flag.
        if finished.is_ok() && waiting(&rt) {
            kick(&rt);
        }
    });
}

fn waiting(rt: &Rt) -> bool {
    rt.agent.store().is_ok_and(|store| {
        store.paused().is_ok_and(|paused| !paused) && store.approved_waiting().unwrap_or(false)
    })
}

async fn execute_waiting(rt: Rt) {
    let steps = RuntimeSteps(rt.clone());
    while let Ok(store) = rt.agent.store() {
        if store.paused().unwrap_or(true) {
            break;
        }
        match run_next(&store, &steps).await {
            Ok(true) => {}
            _ => break,
        }
    }
}

/// Runs lazily-expiring maintenance on a timer, only for a database that exists.
pub(crate) fn spawn_maintenance(rt: &Rt) {
    let weak = Arc::downgrade(rt);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let Some(rt) = weak.upgrade() else {
                return;
            };
            // Staged uploads expire after 24 hours whether or not anyone asks about them.
            agent_uploads::AgentUploads::sweep_async(&rt).await;
            let Some(store) = rt.agent.store_if_present() else {
                continue;
            };
            let _ = spawn_blocking(move || store.maintain(now())).await;
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposalQuery {
    status: Option<String>,
    limit: Option<usize>,
}

fn proposal_id(id: &str) -> Option<&str> {
    (id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(id)
}

async fn list_proposals(
    State(rt): State<Rt>,
    query: Result<Query<ProposalQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Failure> {
    let Query(query) = query.map_err(|_| INVALID)?;
    let status = match query.status.as_deref() {
        None | Some("") => None,
        Some(text) => Some(ProposalStatus::parse(text).ok_or(INVALID)?),
    };
    let limit = query.limit.unwrap_or(50);
    Ok(Json(
        on_store(&rt, move |db| {
            db.proposals(None, status, limit, now())
                .map_err(|_| UNAVAILABLE)
        })
        .await?,
    )
    .into_response())
}

async fn proposal_summary(State(rt): State<Rt>) -> Result<Response, Failure> {
    Ok(
        Json(on_store(&rt, |db| db.queue_summary(now()).map_err(|_| UNAVAILABLE)).await?)
            .into_response(),
    )
}

async fn read_proposal(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let id = proposal_id(&id).ok_or(NOT_FOUND)?.to_string();
    let view = on_store(&rt, move |db| {
        db.proposal(&id, None, now()).map_err(|_| UNAVAILABLE)
    })
    .await?
    .ok_or(NOT_FOUND)?;
    Ok(Json(view).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approve {
    digest: Option<String>,
    #[serde(default)]
    remove_steps: Vec<i64>,
}

fn decide_failure(error: DecideError) -> Response {
    let (status, text) = match error {
        DecideError::NotFound => (404, "Not Found".to_string()),
        DecideError::Digest => (
            409,
            "This request changed, or the digest is missing. Open it again and review it.".into(),
        ),
        DecideError::Expired => (409, "This request has expired. Ask your AI again.".into()),
        DecideError::NotPending(status) => (
            409,
            format!("This request is no longer waiting: it is {status}."),
        ),
        DecideError::Steps => (
            400,
            "Remove steps by their numbers, each once, and leave at least one.".into(),
        ),
        DecideError::Paused => (409, "AI actions are paused. Resume them first.".into()),
        DecideError::TokenRevoked => (409, "That AI's access was removed.".into()),
        DecideError::McpOff => (409, "Allow MCP actions is off.".into()),
        DecideError::Store => (503, "Agent Access is unavailable.".into()),
    };
    http_error(status, &text).into_response()
}

async fn approve(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let body: Approve = payload(request).await?;
    let Some(id) = proposal_id(&id).map(str::to_string) else {
        return Err(NOT_FOUND);
    };
    let answer = {
        let id = id.clone();
        on_store(&rt, move |db| {
            Ok(db.approve(&id, body.digest.as_deref(), &body.remove_steps, now()))
        })
        .await?
    };
    match answer {
        Ok(decided) => {
            kick(&rt);
            Ok(Json(serde_json::json!({
                "id": id, "status": decided.status, "repeated": decided.repeated
            }))
            .into_response())
        }
        Err(error) => Ok(decide_failure(error)),
    }
}

async fn undo(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let id = proposal_id(&id).ok_or(NOT_FOUND)?.to_string();
    if let Err(reason) = restore_allowed(&rt) {
        return Ok(http_error(409, reason).into_response());
    }
    // Keep running if the dashboard disconnects after the one-use receipt is claimed.
    tokio::spawn(async move {
        if let Err(reason) = restore_allowed(&rt) {
            return Ok(http_error(409, reason).into_response());
        }
        let receipt = on_store(&rt, move |db| db.claim_undo(&id, UPDATE_LENGTHS, now()).map_err(|_| UNAVAILABLE)).await?;
        let Some(receipt) = receipt else {
            return Ok(http_error(409, "This finished proposal has no Planning Center lengths to undo, or undo was already used.").into_response());
        };
        match agent_lengths::restore(&rt, receipt).await {
            Ok(report) => Ok(Json(report).into_response()),
            Err(error) => Ok(http_error(409, &stagepilot_agent::proposals::clean_text(&error.0, 300, false)).into_response()),
        }
    }).await.map_err(|_| UNAVAILABLE)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reject {
    note: Option<String>,
}

async fn reject(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let body: Reject = payload(request).await?;
    let Some(id) = proposal_id(&id).map(str::to_string) else {
        return Err(NOT_FOUND);
    };
    let answer = {
        let id = id.clone();
        on_store(&rt, move |db| {
            Ok(db.reject(&id, body.note.as_deref(), now()))
        })
        .await?
    };
    match answer {
        Ok(decided) => Ok(Json(serde_json::json!({
            "id": id, "status": decided.status, "repeated": decided.repeated
        }))
        .into_response()),
        Err(error) => Ok(decide_failure(error)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pause {
    paused: bool,
}

async fn pause(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let body: Pause = payload(request).await?;
    on_store(&rt, move |db| {
        db.set_paused(body.paused, now()).map_err(|_| UNAVAILABLE)
    })
    .await?;
    if !body.paused {
        kick(&rt);
    }
    Ok(Json(serde_json::json!({"paused": body.paused})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeAll {
    /// May the new access also be used through Remote Access? The page sends true only when Remote Access is
    /// on and the web switch is on, exactly as Copy prompt decides.
    #[serde(default)]
    remote_ok: bool,
}

/// "Revoke MCP Access": every access code and every web connection ends at once and, in the same step, ONE
/// new access is made and returned once (`Cache-Control: no-store`). Human credential only (the guard refuses
/// an agent Bearer) and never on the phone's allow-list, so Remote Access answers 404. If anything fails
/// nothing changes: the old accesses stay valid. "Allow MCP actions", routines, learning and pause are not
/// touched.
async fn revoke_all(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let body: RevokeAll = payload(request).await?;
    let at = now();
    let name = format!(
        "MCP access {}",
        chrono::DateTime::from_timestamp(at, 0)
            .map(|t| t
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string())
            .unwrap_or_default()
    );
    let (revoked, created) = on_store(&rt, move |db| {
        db.revoke_all_and_rotate(&name, body.remote_ok, at)
            .map_err(|_| UNAVAILABLE)
    })
    .await?;
    // Every access was revoked: so is every file they uploaded.
    agent_uploads::AgentUploads::purge_all_async(&rt).await;
    let mut response = Json(serde_json::json!({
        "revoked": revoked,
        "id": created.token.id,
        "secret": created.secret,
    }))
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct McpActions {
    enabled: bool,
}

/// "Allow MCP actions": a person's switch (default off). Human credential only, like every route in this
/// namespace, and not on the phone's allow-list. No tool can read it as a setting or change it.
async fn get_mcp_actions(State(rt): State<Rt>) -> Result<Response, Failure> {
    let enabled = on_store(&rt, |db| db.mcp_actions().map_err(|_| UNAVAILABLE)).await?;
    Ok(Json(serde_json::json!({ "enabled": enabled })).into_response())
}

async fn put_mcp_actions(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let by = human_via(&rt, &request).unwrap_or("person");
    let body: McpActions = payload(request).await?;
    on_store(&rt, move |db| {
        db.set_mcp_actions(body.enabled, by, now())
            .map_err(|_| UNAVAILABLE)
    })
    .await?;
    // Turning it on never runs anything that already exists: only a request made while it is on is approved.
    // Turning it off: anything the switch approved and not yet finished is ended by the executor, which reads
    // the switch before every step; make sure it looks now.
    if !body.enabled {
        kick(&rt);
        // Nothing an AI uploaded stays once the switch is off.
        agent_uploads::AgentUploads::purge_all_async(&rt).await;
    }
    Ok(Json(serde_json::json!({ "enabled": body.enabled })).into_response())
}

// ---- habits and preferences: what StagePilot has learned, and the person's control over it --------------

async fn list_habits(State(rt): State<Rt>) -> Result<Response, Failure> {
    Ok(Json(
        on_store(&rt, |db| {
            agent_habits::habits_view(db, now()).map_err(|_| UNAVAILABLE)
        })
        .await?,
    )
    .into_response())
}

fn habit_id(id: &str) -> Option<&str> {
    (id.len() == 24 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(id)
}

async fn forget_habit(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let id = habit_id(&id).ok_or(NOT_FOUND)?.to_string();
    let found = on_store(&rt, move |db| {
        agent_habits::forget(db, &id, now()).map_err(|_| UNAVAILABLE)
    })
    .await?;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(NOT_FOUND)
    }
}

async fn forget_all_habits(State(rt): State<Rt>) -> Result<StatusCode, Failure> {
    on_store(&rt, |db| db.forget_all().map_err(|_| UNAVAILABLE)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_learning(State(rt): State<Rt>, request: Request) -> Result<Response, Failure> {
    let body: agent_habits::LearningBody = payload(request).await?;
    on_store(&rt, move |db| {
        db.set_learning(body.enabled).map_err(|_| UNAVAILABLE)
    })
    .await?;
    Ok(Json(serde_json::json!({"learning": body.enabled})).into_response())
}

async fn list_preferences(State(rt): State<Rt>) -> Result<Response, Failure> {
    let list = on_store(&rt, |db| db.preferences().map_err(|_| UNAVAILABLE)).await?;
    Ok(Json(serde_json::json!({
        "preferences": list.iter().map(agent_habits::preference_json).collect::<Vec<_>>(),
        "allowed_keys": stagepilot_agent::journal::PREFERENCE_KEYS,
    }))
    .into_response())
}

fn preference_key(key: &str) -> Option<&str> {
    stagepilot_agent::journal::PREFERENCE_KEYS
        .contains(&key)
        .then_some(key)
}

async fn put_preference(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Result<Response, Failure> {
    let Path(key) = path.map_err(|_| INVALID)?;
    let key = preference_key(&key).ok_or(NOT_FOUND)?.to_string();
    let body: agent_habits::PreferenceBody = payload(request).await?;
    let value = match agent_habits::check_value(&rt, &key, &body.value).await {
        Ok(value) => value,
        Err(reason) => return Ok(http_error(422, &reason).into_response()),
    };
    let saved = {
        let (key, value) = (key.clone(), value.clone());
        on_store(&rt, move |db| {
            Ok(db.put_preference(&key, &value, stagepilot_agent::journal::HUMAN, now()))
        })
        .await?
    };
    match saved {
        Ok(()) => Ok(Json(serde_json::json!({
            "key": key, "value": value, "source": stagepilot_agent::journal::HUMAN
        }))
        .into_response()),
        Err(stagepilot_agent::journal::PrefError::Full) => Ok(http_error(
            409,
            "StagePilot already holds 40 preferences; delete one first.",
        )
        .into_response()),
        Err(stagepilot_agent::journal::PrefError::Invalid(reason)) => {
            Ok(http_error(422, &reason).into_response())
        }
        Err(_) => Err(UNAVAILABLE),
    }
}

async fn delete_preference(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, Failure> {
    let Path(key) = path.map_err(|_| INVALID)?;
    let key = preference_key(&key).ok_or(NOT_FOUND)?.to_string();
    if on_store(&rt, move |db| {
        db.delete_preference(&key).map_err(|_| UNAVAILABLE)
    })
    .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(NOT_FOUND)
    }
}
