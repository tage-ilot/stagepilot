//! The doors web AI apps (claude.ai, ChatGPT) use through Remote Access: protected-resource and
//! authorization-server metadata, dynamic client registration, `/oauth/authorize` and `/oauth/token`,
//! and the people's side (switch, extra redirect addresses, the consent request and its decision).
//!
//! SECURITY: the doors are reachable without a login, from the internet, only while a person switched them
//! on (default off). The ingress admits exactly the (method, path) pairs in [`door`] and marks the request
//! [`RemoteOpen`]; a request without that mark is never answered here, so on the LAN listener and with the
//! switch off these paths behave exactly as they did before this module existed (they are not routes at all).
//! Nothing here reads a cookie. The issuer and the resource address come only from the configured public
//! origin, never from a request header.

// The helpers return `Result<_, Response>` and the early-return `Response` is the answer (as in `remote_routes`).
#![allow(clippy::result_large_err)]

use crate::{
    agent_routes::{on_store, payload, Failure, INVALID, NOT_FOUND, UNAVAILABLE},
    app::peer_of,
    remote_types::{RemoteContext, RemoteOpen},
    validation::http_error,
    Runtime,
};
use axum::{
    body::to_bytes,
    extract::{rejection::PathRejection, Path, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, Value};
use stagepilot_agent::{
    oauth::{
        self, challenge_ok, clean_name, CodeGrant, DecisionError, RegisterError, StartError,
        TokenError, MAX_CLIENT_REDIRECTS, MAX_STATE,
    },
    store::now,
    throttle::{Limit, Source},
    tokens::Scope,
};
use std::{borrow::Cow, collections::HashMap, sync::Arc, time::Duration};
use tokio::time::timeout;

type Rt = Arc<Runtime>;

/// One request line's query, and every open request's total time, are bounded here.
pub(crate) const QUERY_CAP: usize = 4096;
pub(crate) const REGISTER_CAP: usize = 4 * 1024;
pub(crate) const TOKEN_CAP: usize = 8 * 1024;
pub(crate) const MCP_CAP: usize = 64 * 1024;
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_TIMEOUT: Duration = Duration::from_secs(5);
const MCP_PATH: &str = "/mcp";
const RESOURCE_PATH: &str = "/.well-known/oauth-protected-resource";
const RESOURCE_PATH_MCP: &str = "/.well-known/oauth-protected-resource/mcp";
const SERVER_PATH: &str = "/.well-known/oauth-authorization-server";
const REGISTER_PATH: &str = "/oauth/register";
const TOKEN_PATH: &str = "/oauth/token";
const AUTHORIZE_PATH: &str = "/oauth/authorize";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    ProtectedResource,
    AuthorizationServer,
    Register,
    Token,
    Authorize,
    Mcp,
}

pub(crate) enum Door {
    /// Not one of ours: the ingress treats the request exactly as it always did.
    Closed,
    Open(Kind),
    /// One of ours, but not with this method: refused before anything runs. The text is the `Allow` header.
    WrongMethod(&'static str),
}

/// THE allow-list. Exact, case-sensitive paths; no prefixes, no trailing slashes, no decoding.
pub(crate) fn door(method: &Method, path: &str) -> Door {
    let (kind, allow): (Kind, &'static [Method]) = match path {
        RESOURCE_PATH | RESOURCE_PATH_MCP => (Kind::ProtectedResource, &[Method::GET]),
        SERVER_PATH => (Kind::AuthorizationServer, &[Method::GET]),
        REGISTER_PATH => (Kind::Register, &[Method::POST]),
        TOKEN_PATH => (Kind::Token, &[Method::POST]),
        AUTHORIZE_PATH => (Kind::Authorize, &[Method::GET]),
        // GET is let through to the bearer check, then answers 405 as it does on the LAN.
        MCP_PATH => (Kind::Mcp, &[Method::POST, Method::GET]),
        _ => return Door::Closed,
    };
    if allow.contains(method) {
        Door::Open(kind)
    } else if allow[0] == Method::GET && kind != Kind::Mcp {
        Door::WrongMethod("GET")
    } else {
        Door::WrongMethod("POST")
    }
}

pub(crate) fn body_cap(kind: Kind) -> usize {
    match kind {
        Kind::Register => REGISTER_CAP,
        Kind::Token => TOKEN_CAP,
        Kind::Mcp => MCP_CAP,
        _ => 0,
    }
}

// ---- answers ---------------------------------------------------------------------------------------------

fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

fn json_answer(status: u16, body: Value) -> Response {
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response();
    response = no_store(response);
    response
}

/// RFC 6749 section 5.2 / RFC 7591 section 3.2.2 error body. The description is a fixed sentence, never an echo.
fn oauth_error(status: u16, error: &str, description: &str) -> Response {
    json_answer(
        status,
        json!({"error": error, "error_description": description}),
    )
}

/// What an app hears when none of its return addresses is allowed. Many apps show this to the person, so it says where
/// one is added (`ReturnAddresses` in the dashboard: keep the names in step). The address itself is never repeated.
const REDIRECT_REFUSED: &str = "This app's return address is not allowed. A person can add it in the StagePilot \
    dashboard on the computer or local network: StagePilot configuration > Model context protocol access > \
    Webpage AI Plugin > Other app addresses.";

fn too_many() -> Response {
    let mut response = oauth_error(
        429,
        "temporarily_unavailable",
        "Too many requests. Try again in a minute.",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

fn busy() -> Response {
    let mut response = oauth_error(
        503,
        "temporarily_unavailable",
        "StagePilot cannot take this right now. Try again later.",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

fn page(status: u16, text: &str) -> Response {
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!("<!doctype html><meta charset=\"utf-8\"><title>StagePilot</title><p>{text}</p>"),
    )
        .into_response();
    response = no_store(response);
    response
}

/// The app's registration is gone (StagePilot forgets one that was never approved after a day, or the person revoked it).
fn unknown_app_page() -> Response {
    page(
        400,
        "StagePilot does not know this connection any more. In the app, remove the StagePilot connection and add it again.",
    )
}

fn invalid_request_page() -> Response {
    page(
        400,
        "This connection request is not valid. Go back to the app and try again.",
    )
}

async fn store<T: Send + 'static>(
    rt: &Rt,
    work: impl FnOnce(&stagepilot_agent::store::Store) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Response> {
    on_store(rt, work).await.map_err(|_| busy())
}

async fn audit(rt: &Rt, label: &'static str, status: u16) {
    let _ = crate::agent_routes::record_calls(rt, None, vec![(label, status, 0)]).await;
}

async fn read_body(request: Request, cap: usize) -> Result<Vec<u8>, Response> {
    match timeout(BODY_TIMEOUT, to_bytes(request.into_body(), cap)).await {
        Ok(Ok(bytes)) => Ok(bytes.to_vec()),
        Ok(Err(_)) => Err(oauth_error(
            413,
            "invalid_request",
            "The request body is too large.",
        )),
        Err(_) => Err(oauth_error(
            408,
            "invalid_request",
            "The request timed out.",
        )),
    }
}

fn content_type_is(request: &Request, wanted: &str) -> bool {
    request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(wanted))
}

// ---- the open doors ---------------------------------------------------------------------------------------

/// Runs inside the agent guard's outside: answers the doors of web AI apps, only for a request the ingress marked.
pub(crate) async fn open_doors(State(rt): State<Rt>, request: Request, next: Next) -> Response {
    let Some(open) = request.extensions().get::<RemoteOpen>().cloned() else {
        return next.run(request).await;
    };
    let kind = match door(request.method(), request.uri().path()) {
        Door::Open(kind) => kind,
        _ => return NOT_FOUND.into_response(),
    };
    let origin = open.public_origin;
    match kind {
        Kind::Mcp => next.run(request).await,
        Kind::ProtectedResource => metadata(&rt, resource_document(&origin)),
        Kind::AuthorizationServer => metadata(&rt, server_document(&origin)),
        Kind::Register => register(&rt, request).await,
        Kind::Token => token(&rt, &origin, request).await,
        Kind::Authorize => authorize(&rt, &origin, request).await,
    }
}

fn metadata(rt: &Rt, document: Value) -> Response {
    if !rt.agent.oauth.allow(Limit::Metadata) {
        return too_many();
    }
    json_answer(200, document)
}

/// RFC 9728. `resource` must equal the address of the MCP door exactly.
fn resource_document(origin: &str) -> Value {
    json!({
        "resource": format!("{origin}{MCP_PATH}"),
        "authorization_servers": [origin],
        "scopes_supported": ["read", "propose"],
        "bearer_methods_supported": ["header"],
    })
}

/// RFC 8414 with RFC 9207 issuer identification. Built from the configured origin and constants only.
fn server_document(origin: &str) -> Value {
    json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}{AUTHORIZE_PATH}"),
        "token_endpoint": format!("{origin}{TOKEN_PATH}"),
        "registration_endpoint": format!("{origin}{REGISTER_PATH}"),
        "scopes_supported": ["read", "propose"],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    })
}

fn scopes_ok(text: &str) -> bool {
    let mut any = false;
    for word in text.split_ascii_whitespace() {
        if !matches!(word, "read" | "propose") {
            return false;
        }
        any = true;
    }
    any
}

fn strings(value: &Value) -> Option<Vec<&str>> {
    value
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
}

async fn register(rt: &Rt, request: Request) -> Response {
    if !rt.agent.oauth.allow(Limit::Register) {
        return too_many();
    }
    if !content_type_is(&request, "application/json") {
        return oauth_error(
            400,
            "invalid_client_metadata",
            "Send the registration as application/json.",
        );
    }
    let raw = match read_body(request, REGISTER_CAP).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&raw) else {
        return oauth_error(
            400,
            "invalid_client_metadata",
            "The registration is not a JSON object.",
        );
    };
    let bad = |text: &str| oauth_error(400, "invalid_client_metadata", text);
    if body
        .get("token_endpoint_auth_method")
        .is_some_and(|v| v.as_str() != Some("none"))
    {
        return bad("Only public clients are supported (token_endpoint_auth_method none).");
    }
    if let Some(types) = body.get("grant_types") {
        let ok = strings(types).is_some_and(|list| {
            list.contains(&"authorization_code")
                && list
                    .iter()
                    .all(|g| matches!(*g, "authorization_code" | "refresh_token"))
        });
        if !ok {
            return bad("Supported grant types are authorization_code and refresh_token.");
        }
    }
    if let Some(types) = body.get("response_types") {
        if !strings(types).is_some_and(|list| list.iter().all(|t| *t == "code")) {
            return bad("The only response type is code.");
        }
    }
    if body
        .get("scope")
        .is_some_and(|v| !v.as_str().is_some_and(|s| s.is_empty() || scopes_ok(s)))
    {
        return bad("Supported scopes are read and propose.");
    }
    let name = match body.get("client_name") {
        None => String::new(),
        Some(Value::String(name)) => name.clone(),
        Some(_) => return bad("client_name must be text."),
    };
    let mut uris: Vec<String> = match body.get("redirect_uris").and_then(strings) {
        Some(list) if (1..=MAX_CLIENT_REDIRECTS).contains(&list.len()) => {
            list.into_iter().map(str::to_string).collect()
        }
        _ => {
            return oauth_error(
                400,
                "invalid_redirect_uri",
                "Send one to three redirect addresses.",
            )
        }
    };
    let extras = match store(rt, |db| db.redirect_allow().map_err(|_| UNAVAILABLE)).await {
        Ok(extras) => extras,
        Err(response) => return response,
    };
    // An app may name several addresses (Cursor and VS Code add a web one next to the local one). Keep the allowed
    // ones and tell the app which they are (RFC 7591 lets a server replace values); refuse only when none is left.
    uris.retain(|uri| oauth::allowed_redirect(uri, &extras));
    if uris.is_empty() {
        return oauth_error(400, "invalid_redirect_uri", REDIRECT_REFUSED);
    }
    let saved = {
        let uris = uris.clone();
        store(rt, move |db| Ok(db.oauth_register(&name, &uris, now()))).await
    };
    match saved {
        Err(response) => response,
        Ok(Err(RegisterError::Full)) => busy(),
        Ok(Err(RegisterError::Store)) => busy(),
        Ok(Ok(made)) => {
            audit(rt, "oauth_register", 201).await;
            json_answer(
                201,
                json!({
                    "client_id": made.client_id,
                    "client_id_issued_at": made.issued_at,
                    "client_name": made.name,
                    "redirect_uris": uris,
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                }),
            )
        }
    }
}

/// Query or form parameters; `None` when a name we care about is repeated.
fn parameters(text: &str) -> Option<HashMap<String, String>> {
    let mut seen: HashMap<String, String> = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(text.as_bytes()) {
        let key: Cow<'_, str> = key;
        if seen.insert(key.to_string(), value.to_string()).is_some() {
            return None;
        }
    }
    Some(seen)
}

fn redirect_with(uri: &str, origin: &str, pairs: &[(&str, &str)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        query.append_pair(key, value);
    }
    query.append_pair("iss", origin);
    // A registered address never has a query part (the grammar forbids it).
    format!("{uri}?{}", query.finish())
}

fn redirect_response(location: &str) -> Response {
    let Ok(value) = HeaderValue::from_str(location) else {
        return invalid_request_page();
    };
    let mut response = no_store(StatusCode::FOUND.into_response());
    response.headers_mut().insert(header::LOCATION, value);
    response
}

async fn authorize(rt: &Rt, origin: &str, request: Request) -> Response {
    if !rt.agent.oauth.allow(Limit::Authorize) {
        return page(
            429,
            "Too many connection attempts. Wait a minute and try again.",
        );
    }
    let Some(query) = parameters(request.uri().query().unwrap_or("")) else {
        return invalid_request_page();
    };
    // 1. Who is asking, and where would we send the browser? Nothing is redirected until both are proven.
    let Some(client_id) = query.get("client_id").cloned() else {
        return invalid_request_page();
    };
    let Some(requested) = query.get("redirect_uri").cloned() else {
        return invalid_request_page();
    };
    let found = store(rt, move |db| {
        let client = db.oauth_client(&client_id).map_err(|_| UNAVAILABLE)?;
        let extras = db.redirect_allow().map_err(|_| UNAVAILABLE)?;
        Ok((client, extras))
    })
    .await;
    let (client, extras) = match found {
        Ok((Some(client), extras)) => (client, extras),
        Ok((None, _)) => return unknown_app_page(),
        Err(response) => return response,
    };
    if !client
        .redirect_uris
        .iter()
        .any(|registered| oauth::redirect_matches(registered, &requested))
        || !oauth::allowed_redirect(&requested, &extras)
    {
        return invalid_request_page();
    }
    // 2. From here a problem is reported to that address, with `state` and `iss`.
    let state = query.get("state");
    let fail = |error: &str| {
        let mut pairs = vec![("error", error)];
        if let Some(state) = state.filter(|s| s.len() <= MAX_STATE) {
            pairs.push(("state", state.as_str()));
        }
        redirect_response(&redirect_with(&requested, origin, &pairs))
    };
    if state.is_some_and(|s| s.len() > MAX_STATE || s.chars().any(char::is_control)) {
        return fail("invalid_request");
    }
    if query.get("response_type").map(String::as_str) != Some("code") {
        return fail("unsupported_response_type");
    }
    let challenge = query.get("code_challenge").map_or("", String::as_str);
    if !challenge_ok(challenge)
        || query.get("code_challenge_method").map(String::as_str) != Some("S256")
    {
        return fail("invalid_request");
    }
    let resource_address = format!("{origin}{MCP_PATH}");
    if query
        .get("resource")
        .is_some_and(|sent| *sent != resource_address)
    {
        return fail("invalid_target");
    }
    let scope = match query.get("scope").map(String::as_str) {
        None => Scope::Propose,
        Some(text) if scopes_ok(text) => {
            if text.split_ascii_whitespace().any(|w| w == "propose") {
                Scope::Propose
            } else {
                Scope::Read
            }
        }
        Some(_) => return fail("invalid_scope"),
    };
    let resource = query.get("resource").cloned();
    let (client_id, challenge, state_text, uri, issuer) = (
        client.client_id,
        challenge.to_string(),
        state.cloned(),
        requested.clone(),
        origin.to_string(),
    );
    let started = store(rt, move |db| {
        Ok(db.oauth_start(
            &client_id,
            &uri,
            &challenge,
            resource.as_deref(),
            scope,
            state_text.as_deref(),
            &issuer,
            now(),
        ))
    })
    .await;
    match started {
        Ok(Ok(id)) => {
            audit(rt, "oauth_authorize", 302).await;
            redirect_response(&format!("/?connect={id}"))
        }
        Ok(Err(StartError::Busy)) => fail("temporarily_unavailable"),
        Ok(Err(StartError::UnknownClient)) => unknown_app_page(),
        Ok(Err(StartError::Store)) | Err(_) => fail("server_error"),
    }
}

async fn token(rt: &Rt, origin: &str, request: Request) -> Response {
    // Two ceilings, nothing about failures: one source cannot spend more than its share of the minute, and the
    // door as a whole has a ceiling. A caller with a valid code or refresh token is always answered inside
    // them; the failure budget below only limits what failures WRITE (see `Limit::TokenFailure`).
    let source = Source::from_request(
        peer_of(&request).map(|peer| peer.ip()),
        request
            .headers()
            .get("cf-connecting-ip")
            .and_then(|value| value.to_str().ok()),
    );
    if !rt.agent.oauth.allow_source(source) || !rt.agent.oauth.allow(Limit::Token) {
        return too_many();
    }
    if !content_type_is(&request, "application/x-www-form-urlencoded") {
        return oauth_error(
            400,
            "invalid_request",
            "Send the request as application/x-www-form-urlencoded.",
        );
    }
    let raw = match read_body(request, TOKEN_CAP).await {
        Ok(raw) => raw,
        Err(response) => return response,
    };
    let Some(form) = std::str::from_utf8(&raw).ok().and_then(parameters) else {
        return oauth_error(400, "invalid_request", "The request is not valid.");
    };
    let resource_address = format!("{origin}{MCP_PATH}");
    let missing = || oauth_error(400, "invalid_request", "A required parameter is missing.");
    let get = |name: &str| form.get(name).map(String::as_str);
    if get("resource").is_some_and(|sent| sent != resource_address) {
        return oauth_error(400, "invalid_target", "That resource is not served here.");
    }
    let result = match get("grant_type") {
        Some("authorization_code") => {
            let (Some(client_id), Some(code), Some(redirect_uri), Some(verifier)) = (
                get("client_id"),
                get("code"),
                get("redirect_uri"),
                get("code_verifier"),
            ) else {
                return missing();
            };
            let owned = (
                client_id.to_string(),
                code.to_string(),
                redirect_uri.to_string(),
                verifier.to_string(),
                get("resource").map(str::to_string),
            );
            store(rt, move |db| {
                Ok(db.oauth_exchange(
                    &CodeGrant {
                        code: &owned.1,
                        client_id: &owned.0,
                        redirect_uri: &owned.2,
                        verifier: &owned.3,
                        resource: owned.4.as_deref(),
                    },
                    now(),
                ))
            })
            .await
        }
        Some("refresh_token") => {
            let (Some(client_id), Some(refresh)) = (get("client_id"), get("refresh_token")) else {
                return missing();
            };
            let (client_id, refresh) = (client_id.to_string(), refresh.to_string());
            store(rt, move |db| {
                Ok(db.oauth_refresh(&refresh, &client_id, now()))
            })
            .await
        }
        Some(_) | None => {
            return oauth_error(
                400,
                "unsupported_grant_type",
                "Supported grant types are authorization_code and refresh_token.",
            )
        }
    };
    match result {
        Err(response) => response,
        Ok(Ok(issued)) => {
            audit(rt, "oauth_token", 200).await;
            json_answer(
                200,
                json!({
                    "access_token": issued.access_token,
                    "token_type": "Bearer",
                    "expires_in": issued.expires_in,
                    "refresh_token": issued.refresh_token,
                    "scope": issued.scope.names().iter().map(|s| match s {
                        Scope::Read => "read",
                        Scope::Propose => "propose",
                    }).collect::<Vec<_>>().join(" "),
                }),
            )
        }
        Ok(Err(error)) => {
            // Only failures inside the failure budget are written down: flooding must not grow the file.
            // The answer is the same either way: a failure never costs a valid caller anything.
            if rt.agent.oauth.allow(Limit::TokenFailure) {
                audit(rt, "oauth_token", 400).await;
            }
            match error {
                TokenError::InvalidGrant => oauth_error(
                    400,
                    "invalid_grant",
                    "The code or refresh token is not valid.",
                ),
                TokenError::InvalidClient => {
                    oauth_error(401, "invalid_client", "That client is not registered.")
                }
                TokenError::Store => busy(),
            }
        }
    }
}

// ---- the people's side ------------------------------------------------------------------------------------

/// Who decides: a remote Operator's user id, or "local" for the dashboard PIN or the desktop app.
fn decider(request: &Request) -> String {
    request
        .extensions()
        .get::<RemoteContext>()
        .and_then(|ctx| ctx.session.as_ref())
        .map_or_else(|| "local".to_string(), |session| session.user_id.clone())
}

fn word(scope: Scope) -> &'static str {
    match scope {
        Scope::Read => "read",
        Scope::Propose => "propose",
    }
}

pub(crate) async fn summary(State(rt): State<Rt>) -> Result<Response, Failure> {
    let wiring = rt.remote_wiring();
    let remote_enabled = match &wiring.access {
        Some(access) => crate::remote_routes::remote_enabled(access, &wiring).await,
        None => false,
    };
    let (allow, counts) = on_store(&rt, |db| {
        Ok((
            db.redirect_allow().map_err(|_| UNAVAILABLE)?,
            db.oauth_summary(now()).map_err(|_| UNAVAILABLE)?,
        ))
    })
    .await?;
    Ok(axum::Json(json!({
        "enabled": wiring.access.as_ref().is_some_and(|a| a.web_ai_on()),
        "remote_enabled": remote_enabled,
        "redirect_allow": allow,
        "clients": counts.clients,
        "pending_requests": counts.pending,
        "connections": counts.grants,
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    enabled: bool,
}

/// Turn web AI apps on or off. On only while Remote Access is set up and on; off any time, at once.
pub(crate) async fn set_switch(
    State(rt): State<Rt>,
    request: Request,
) -> Result<Response, Failure> {
    let body: Switch = payload(request).await?;
    let wiring = rt.remote_wiring();
    if body.enabled {
        let Some(access) = wiring.access.clone() else {
            return Ok(http_error(409, "Remote Access is not set up.").into_response());
        };
        if !crate::remote_routes::remote_enabled(&access, &wiring).await {
            return Ok(http_error(409, "Turn Remote Access on first.").into_response());
        }
        on_store(&rt, |db| db.set_web_ai(true).map_err(|_| UNAVAILABLE)).await?;
        access.set_web_ai(true);
    } else {
        // Stop first, write down second: a slow disk never keeps the doors open.
        if let Some(access) = &wiring.access {
            access.set_web_ai(false);
        }
        on_store(&rt, |db| db.set_web_ai(false).map_err(|_| UNAVAILABLE)).await?;
    }
    audit(
        &rt,
        if body.enabled {
            "oauth_switch_on"
        } else {
            "oauth_switch_off"
        },
        200,
    )
    .await;
    Ok(axum::Json(json!({"enabled": body.enabled})).into_response())
}

/// Called when Remote Access is turned off or reset: the doors close and stay closed until a person opens them
/// again. Connections are not touched (they stay listed, unusable until the switch is back on).
pub(crate) async fn switch_off(rt: &Rt) {
    if let Some(access) = rt.remote_wiring().access {
        access.set_web_ai(false);
    }
    if let Some(db) = rt.agent.store_if_present() {
        let _ = tokio::task::spawn_blocking(move || db.set_web_ai(false)).await;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allow {
    uris: Vec<String>,
}

pub(crate) async fn set_redirect_allow(
    State(rt): State<Rt>,
    request: Request,
) -> Result<Response, Failure> {
    let body: Allow = payload(request).await?;
    let saved = on_store(&rt, move |db| {
        db.set_redirect_allow(&body.uris).map_err(|_| UNAVAILABLE)
    })
    .await?;
    match saved {
        Some(list) => Ok(axum::Json(json!({"redirect_allow": list})).into_response()),
        None => Ok(http_error(
            422,
            "Add up to five exact https:// addresses, each different, with no query, fragment, user name or wildcard.",
        )
        .into_response()),
    }
}

pub(crate) async fn read_request(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let view = on_store(&rt, move |db| {
        db.oauth_request(&id, now()).map_err(|_| UNAVAILABLE)
    })
    .await?
    .ok_or(NOT_FOUND)?;
    let parsed = oauth::parse_redirect(&view.redirect_uri);
    let known = oauth::known_app(&view.redirect_uri);
    Ok(axum::Json(json!({
        "id": view.id,
        // Untrusted text chosen by whoever registered the app: show it as text only.
        "client_name": clean_name(&view.client_name),
        "redirect_host": parsed.as_ref().map(|r| r.host.clone()),
        "known_app": known,
        "unfamiliar": known.is_none(),
        "loopback": parsed.as_ref().is_some_and(|r| !r.https),
        "scope_requested": word(view.scope),
        "expires_at": view.expires_at,
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionBody {
    allow: bool,
    scope: Option<Scope>,
}

pub(crate) async fn decide(
    State(rt): State<Rt>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Result<Response, Failure> {
    let Path(id) = path.map_err(|_| INVALID)?;
    let user = decider(&request);
    let body: DecisionBody = payload(request).await?;
    let allow = body.allow;
    let decided = on_store(&rt, move |db| {
        Ok(db.oauth_decide(&id, allow, body.scope, &user, now()))
    })
    .await?;
    match decided {
        Ok(decision) => {
            let mut pairs: Vec<(&str, &str)> = match &decision.code {
                Some(code) => vec![("code", code.as_str())],
                None => vec![("error", "access_denied")],
            };
            if let Some(state) = decision.state.as_deref() {
                pairs.push(("state", state));
            }
            audit(
                &rt,
                if allow {
                    "oauth_decision_allow"
                } else {
                    "oauth_decision_deny"
                },
                200,
            )
            .await;
            Ok(axum::Json(json!({
                "redirect": redirect_with(&decision.redirect_uri, &decision.issuer, &pairs)
            }))
            .into_response())
        }
        Err(error) => Ok(match error {
            DecisionError::NotFound => http_error(404, "Not Found"),
            DecisionError::Decided => {
                http_error(409, "This connection request was already answered.")
            }
            DecisionError::Expired => http_error(
                410,
                "This connection request has expired. Start again from the app.",
            ),
            DecisionError::Escalation => http_error(
                400,
                "A connection can have less access than the app asked for, never more.",
            ),
            DecisionError::Full => http_error(
                409,
                "Too many apps are connected. Remove one before adding another.",
            ),
            DecisionError::Store => return Err(UNAVAILABLE),
        }
        .into_response()),
    }
}

pub(crate) fn admin_routes() -> axum::Router<Rt> {
    use axum::routing::{get, post, put};
    axum::Router::new()
        .route("/api/v1/agent-admin/oauth", get(summary))
        .route("/api/v1/agent-admin/oauth/switch", put(set_switch))
        .route(
            "/api/v1/agent-admin/oauth/redirect-allow",
            put(set_redirect_allow),
        )
        .route("/api/v1/agent-admin/oauth/requests/{id}", get(read_request))
        .route(
            "/api/v1/agent-admin/oauth/requests/{id}/decision",
            post(decide),
        )
}
