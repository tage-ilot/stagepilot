//! Trusted remote ingress: the Rust counterpart of `api/remote_ingress.py::RemoteIngress`.
//!
//! Never select this boundary (or bypass it) using Host, Origin, IP or proxy headers. Only the
//! launcher wraps the router with [`RemoteIngress::wrap`] and exposes the result on the dedicated
//! remote listener. Origin is an additional browser CSRF check, never authentication. Wrapping
//! does not start a second runtime: the owning LAN app alone starts and stops the plugins.

use crate::oauth_routes::{self, Door, Kind};
use crate::remote_types::{
    RemoteAccess, RemoteContext, RemoteOpen, ACCESS_PATH, AUTH_PREFIX, COOKIE_NAME,
};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::json;
use stagepilot_core::auth::{csrf_token, RemoteAuthError, RemoteRole};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use url::Url;

const VIEWER_READ_PATHS: [&str; 6] = [
    "/api/v1/state",
    "/api/v1/song-timeline",
    "/api/v1/health",
    "/api/v1/health/live",
    "/api/v1/health/ready",
    "/api/v1/remote-auth/session",
];
const OWN_MUTATIONS: [&str; 2] = [
    "/api/v1/remote-auth/logout",
    "/api/v1/remote-auth/revoke-sessions",
];
/// Bound auth payloads before JSON parsing / Argon2 allocation.
const MAX_AUTH_BODY: usize = 16_384;
/// A login needs no session, so a body that trickles in must not keep its connection slot for long.
const AUTH_BODY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 32;

pub struct RemoteIngress {
    access: Arc<RemoteAccess>,
    public_origin: String,
    connections: Arc<Semaphore>,
}

impl RemoteIngress {
    /// `public_origin` must be an exact HTTPS origin without a path, query, fragment or
    /// credentials (the Python constructor raises `ValueError`).
    pub fn new(access: Arc<RemoteAccess>, public_origin: &str) -> Result<Arc<Self>, String> {
        let invalid = || "Remote public_origin must be an exact HTTPS origin without a path.";
        let parsed = Url::parse(public_origin).map_err(|_| invalid())?;
        let after_scheme = public_origin.strip_prefix("https://").unwrap_or("");
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || after_scheme.contains(['/', '?', '#', '@'])
        {
            return Err(invalid().into());
        }
        Ok(Arc::new(Self {
            access,
            public_origin: public_origin.to_string(),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        }))
    }

    /// Put the ingress in front of an already built application router.
    pub fn wrap(self: &Arc<Self>, app: Router) -> Router {
        app.layer(middleware::from_fn_with_state(self.clone(), ingress))
    }
}

fn deny(status: u16, detail: &str, websocket: bool) -> Response {
    if websocket {
        // Starlette refuses a handshake that is closed before accept with a 403.
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        json!({ "detail": detail }).to_string(),
    )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if status == 429 {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("300"));
    }
    response
}

fn is_websocket(request: &Request) -> bool {
    request.method() == Method::GET
        && request
            .headers()
            .get(header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

async fn ingress(State(ing): State<Arc<RemoteIngress>>, request: Request, next: Next) -> Response {
    let websocket = is_websocket(&request);
    let Ok(_permit) = ing.connections.clone().try_acquire_owned() else {
        return deny(503, "Remote access is busy.", websocket);
    };
    if !websocket && ing.access.web_ai_on() {
        match oauth_routes::door(request.method(), request.uri().path()) {
            Door::Open(kind) => return open_door(&ing, request, next, kind).await,
            Door::WrongMethod(allow) => return wrong_method(allow),
            Door::Closed => {}
        }
    }
    match authorise(&ing, request, websocket).await {
        Ok(request) => next.run(request).await,
        Err(error) => deny(error.status, &error.detail, websocket),
    }
}

fn wrong_method(allow: &'static str) -> Response {
    let mut response = deny(405, "Method Not Allowed", false);
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

/// The doors of web AI apps: exact paths and methods from `oauth_routes::door`, only while the switch is on.
/// No session is looked up and the cookie is removed, so a browser carrying the remote session cookie gains
/// nothing here (no ambient authority). Each door has its own body cap, read here before any handler runs,
/// and a hard time limit. Origin is not required (these callers are not browsers); credentials are checked by
/// the handler (`/oauth/token`: code or refresh token, `/mcp`: bearer) or are not needed (public metadata).
async fn open_door(ing: &RemoteIngress, request: Request, next: Next, kind: Kind) -> Response {
    if request
        .uri()
        .query()
        .is_some_and(|query| query.len() > oauth_routes::QUERY_CAP)
    {
        return deny(414, "Request address is too long.", false);
    }
    let (mut parts, body) = request.into_parts();
    parts.headers.remove(header::COOKIE);
    let cap = oauth_routes::body_cap(kind);
    let body = if cap == 0 {
        parts.headers.remove(header::CONTENT_LENGTH);
        Body::empty()
    } else {
        match timeout(Duration::from_secs(5), axum::body::to_bytes(body, cap)).await {
            Ok(Ok(bytes)) => Body::from(bytes),
            Ok(Err(_)) => return deny(413, "Request body is too large.", false),
            Err(_) => return deny(408, "Request timed out.", false),
        }
    };
    let mut request = Request::from_parts(parts, body);
    request.extensions_mut().insert(RemoteContext {
        access: ing.access.clone(),
        token: None,
        session: None,
    });
    request.extensions_mut().insert(RemoteOpen {
        public_origin: ing.public_origin.as_str().into(),
    });
    match timeout(oauth_routes::OPEN_TIMEOUT, next.run(request)).await {
        Ok(response) => response,
        Err(_) => deny(504, "Request timed out.", false),
    }
}

fn denial(status: u16, detail: &str) -> RemoteAuthError {
    RemoteAuthError {
        status,
        detail: detail.to_string(),
    }
}

/// `RemoteIngress._request`: authorise, attach the [`RemoteContext`], or refuse.
async fn authorise(
    ing: &RemoteIngress,
    mut request: Request,
    websocket: bool,
) -> Result<Request, RemoteAuthError> {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    let mutation = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);
    // Reject duplicate Origin headers as well as absent/mismatched ones.
    let origins: Vec<&[u8]> = request
        .headers()
        .get_all(header::ORIGIN)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    if (mutation || websocket) && origins != [ing.public_origin.as_bytes()] {
        return Err(denial(403, "Remote same-origin request required."));
    }
    // The Lighting and Playback computers' installers are LAN only, whoever is logged in remotely (the
    // Playback and ProPresenter ones carry the helper's key).
    // VerseVision is for this computer and the local network behind the PIN (docs/versevision.md).
    // With the switch on, a few phone approval paths of the agent namespace are reachable for a signed-in
    // Operator (the checks below still apply: session, CSRF, Origin, Viewer refused). Everything else in it,
    // `/mcp` included, is still a 404 here.
    let phone_approval =
        ing.access.web_ai_on() && crate::agent_routes::remote_admin_allowed(&method, &path);
    if crate::versevision_addon::is_versevision_path(&path)
        || (crate::agent_routes::is_agent_namespace(&path) && !phone_approval)
        || path == "/mcp"
        || path.starts_with("/mcp/")
    {
        return Err(denial(404, "Not Found"));
    }
    if [
        crate::helper_install::PREFIX,
        crate::playback_helper_install::PREFIX,
        crate::propresenter_helper_install::PREFIX,
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
    {
        return Err(denial(404, "Not Found"));
    }
    if websocket && path != "/ws" {
        return Err(denial(403, "Remote WebSocket path is not permitted."));
    }
    if path.starts_with("/api/v1/dashboard-auth") && path != "/api/v1/dashboard-auth/settings" {
        return Err(denial(
            403,
            "LAN PIN authentication is not available remotely.",
        ));
    }
    let read = matches!(method, Method::GET | Method::HEAD);
    let context = |token: Option<String>, session| RemoteContext {
        access: ing.access.clone(),
        token,
        session,
    };
    let public_asset = !websocket
        && read
        && (matches!(path.as_str(), "/" | "/index.html" | "/stagepilot-icon.png")
            || path.starts_with("/assets/"));
    if public_asset {
        // Only the compiled login shell and assets, never API state or configuration.
        request.extensions_mut().insert(context(None, None));
        return Ok(request);
    }
    let token = cookie(request.headers(), COOKIE_NAME);
    if !websocket && method == Method::GET && path == ACCESS_PATH {
        let session = lookup(&ing.access, token.clone()).await?;
        request.extensions_mut().insert(context(token, session));
        return Ok(request);
    }
    let login = !websocket && method == Method::POST && path == format!("{AUTH_PREFIX}/login");
    let session = if login {
        if request
            .headers()
            .get("x-stagepilot-remote")
            .is_none_or(|v| v.as_bytes() != b"1")
        {
            return Err(denial(403, "Remote login header required."));
        }
        None
    } else {
        let Some(session) = lookup(&ing.access, token.clone()).await? else {
            return Err(denial(401, "Remote email/password session required."));
        };
        if mutation {
            let sent = request
                .headers()
                .get("x-csrf-token")
                .map(HeaderValue::as_bytes)
                .unwrap_or_default();
            let valid = token
                .as_deref()
                .is_some_and(|t| !t.is_empty() && bool::from(sent.ct_eq(csrf_token(t).as_bytes())));
            if !valid {
                return Err(denial(403, "Remote CSRF token required."));
            }
        }
        let allowed = (websocket && path == "/ws")
            || (read && (VIEWER_READ_PATHS.contains(&path.as_str()) || waveform_read(&path)))
            || (method == Method::POST && OWN_MUTATIONS.contains(&path.as_str()));
        if session.role == RemoteRole::Viewer && !allowed {
            return Err(denial(403, "Viewer access is read-only."));
        }
        Some(session)
    };
    request.extensions_mut().insert(context(token, session));
    if path.starts_with(AUTH_PREFIX) && mutation {
        let (parts, body) = request.into_parts();
        let bytes = timeout(AUTH_BODY_TIMEOUT, axum::body::to_bytes(body, MAX_AUTH_BODY))
            .await
            .map_err(|_| denial(408, "Request timed out."))?
            .map_err(|_| denial(413, "Remote authentication payload is too large."))?;
        return Ok(Request::from_parts(parts, Body::from(bytes)));
    }
    Ok(request)
}

// The waveform handler still checks that the number is a paired song of the current plan. No other Library Link
// path is exposed to viewers (in particular not the plan, health or helper actions).
fn waveform_read(path: &str) -> bool {
    path.strip_prefix("/api/v1/playback-library/songs/")
        .and_then(|path| path.strip_suffix("/waveform"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|ch| ch.is_ascii_digit()))
}

async fn lookup(
    access: &Arc<RemoteAccess>,
    token: Option<String>,
) -> Result<Option<stagepilot_core::auth::RemoteSession>, RemoteAuthError> {
    access
        .call(move |store| store.session(token.as_deref()))
        .await
}
