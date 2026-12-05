//! The StagePilot Companion's server: `127.0.0.1:<port>`, signed requests, five operations and nothing else.
//!
//! * **Who may ask.** Only a request that carries the pairing key's signature ([`stagepilot_propresenter::link::companion`]):
//!   `X-SPC-Time` within a minute of this computer's clock, a nonce that was not used before, and the HMAC over method, path,
//!   time, nonce and the body's hash. The `Host` header must name this computer's loopback address (a web page cannot reach the
//!   Companion through a name that points at 127.0.0.1). A wrong key, an old or future time and a repeated request are answered
//!   `401` and nothing is done.
//! * **What it may do.** `check_access`, `screen_is_free`, `select_library`, `search_import`, `playlist_add`, `playlist_move`, `select_item` ([`OPERATIONS`]);
//!   any other path, signed or not, is refused. It never runs a script or a command it was sent: the scripts are the ones bundled
//!   in `stagepilot-propresenter`, started by its `MacScreen`, and every value passes the checks of `validate_*` first.
//! * **One screen job at a time**, like the Presenter Link on the ProPresenter computer.
//! * `GET /health` is the one unsigned route: the app's name, version and whether a key exists. It holds nothing secret.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Value};
use stagepilot_core::settings::CredentialStore;
use stagepilot_propresenter::link::companion::{
    signature_matches, usable_nonce, validate_add, validate_import, validate_library,
    validate_select, AccessAnswer, ErrorAnswer, FreeAnswer, LibraryBody, CLOCK_WINDOW,
    COMPANION_API, COMPANION_NAME, COMPANION_NO_ACCESS, HEADER_NONCE, HEADER_SIG, HEADER_TIME,
    MAX_BODY, OPERATIONS,
};
use stagepilot_propresenter::link::helper::usable_key;
use stagepilot_propresenter::link::screen::{Screen, NO_ACCESS};
use stagepilot_propresenter::link::{ImportRequest, LinkError, ScreenAdd, ScreenSelect};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

/// The Companion's version, which it announces; StagePilot says "Update the Companion" when it is older than it needs.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How many nonces are remembered at most (a client that sends more in one window is slowed down with `429`).
const MAX_NONCES: usize = 4096;

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

fn system_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A new pairing key: 64 lower-case hex characters from the system's random source.
pub fn new_key() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| "The system could not make a random key.".to_string())?;
    Ok(hex::encode(bytes))
}

/// The Companion's state: the screen it drives, the pairing key, the nonces it has seen.
pub struct Companion {
    screen: Arc<dyn Screen>,
    keys: Arc<dyn CredentialStore>,
    wall: Clock,
    seen: Mutex<HashMap<String, u64>>,
    job: tokio::sync::Mutex<()>,
    port: AtomicU16,
    /// A signed request was accepted since the key was made: StagePilot has paired.
    used: AtomicBool,
}

impl Companion {
    pub fn new(screen: Arc<dyn Screen>, keys: Arc<dyn CredentialStore>) -> Self {
        Self {
            screen,
            keys,
            wall: Box::new(system_seconds),
            seen: Mutex::new(HashMap::new()),
            job: tokio::sync::Mutex::new(()),
            port: AtomicU16::new(0),
            used: AtomicBool::new(false),
        }
    }

    /// Replaces the clock (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.wall = clock;
        self
    }

    /// The port the server listens on; the `Host` header is checked against it.
    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::Relaxed);
    }

    fn key(&self) -> Option<String> {
        self.keys
            .get_secret()
            .ok()
            .flatten()
            .filter(|k| usable_key(k))
    }

    /// A key exists.
    pub fn has_key(&self) -> bool {
        self.key().is_some()
    }

    /// Makes a new key (the old one stops working at once) and returns it. It is returned here and nowhere else.
    pub fn make_key(&self) -> Result<String, String> {
        let key = new_key()?;
        self.keys
            .set_secret(&key)
            .map_err(|_| "The key could not be saved in the keychain.".to_string())?;
        self.used.store(false, Ordering::Relaxed);
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).clear();
        Ok(key)
    }

    /// Forgets the key: nothing is accepted until a new one is made.
    pub fn remove_key(&self) -> Result<(), String> {
        self.keys
            .remove_secret()
            .map_err(|_| "The key could not be removed from the keychain.".to_string())?;
        self.used.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// StagePilot has used the key since it was made.
    pub fn paired_seen(&self) -> bool {
        self.used.load(Ordering::Relaxed)
    }

    /// What `check_access` says, also for the Companion's own window.
    pub async fn access(&self) -> AccessAnswer {
        let (ok, why) = self.screen.access().await;
        AccessAnswer {
            ok,
            why: why.map(|w| plain_words(&w)),
            version: VERSION.to_string(),
            api: COMPANION_API,
        }
    }

    /// Checks one request's signature, time and nonce. `Err((status, code, words))` when it is not to be served.
    fn authenticate(
        &self,
        headers: &HeaderMap,
        method: &Method,
        path: &str,
        body: &[u8],
    ) -> Result<(), (StatusCode, &'static str, &'static str)> {
        let refuse = |code, words| Err((StatusCode::UNAUTHORIZED, code, words));
        let Some(key) = self.key() else {
            return refuse(
                "not_paired",
                "No key is set. Pair this StagePilot with the Companion first.",
            );
        };
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let (Some(time), Some(nonce), Some(signature)) = (
            header(HEADER_TIME),
            header(HEADER_NONCE),
            header(HEADER_SIG),
        ) else {
            return refuse("bad_signature", "The request is not signed.");
        };
        let Ok(time) = time.parse::<u64>() else {
            return refuse("bad_signature", "The request is not signed.");
        };
        if !usable_nonce(nonce) {
            return refuse("bad_signature", "The request is not signed.");
        }
        if !signature_matches(&key, method.as_str(), path, time, nonce, body, signature) {
            return refuse("bad_signature", "The signature is wrong.");
        }
        let now = (self.wall)();
        if time.abs_diff(now) > CLOCK_WINDOW {
            return refuse(
                "clock",
                "The clocks of StagePilot and the Companion differ by more than a minute.",
            );
        }
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        seen.retain(|_, at| at.abs_diff(now) <= CLOCK_WINDOW);
        if seen.contains_key(nonce) {
            return refuse("replay", "That request was already used.");
        }
        if seen.len() >= MAX_NONCES {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "busy",
                "Too many requests; try again in a minute.",
            ));
        }
        seen.insert(nonce.to_string(), time);
        self.used.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Whether the request names this computer's loopback address and the port that is listened on.
    fn host_ok(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some((name, port)) = host.rsplit_once(':') else {
            return false;
        };
        let wanted = self.port.load(Ordering::Relaxed);
        (name == "127.0.0.1" || name == "localhost") && (wanted == 0 || port == wanted.to_string())
    }
}

/// The Companion says "StagePilot Companion" where the screen code says "StagePilot": it is the Companion that needs the permission.
fn plain_words(words: &str) -> String {
    if words == NO_ACCESS {
        COMPANION_NO_ACCESS.to_string()
    } else {
        words.to_string()
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    let mut response = (status, value.to_string()).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/json"
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/json")),
    );
    response
}

fn refusal(status: StatusCode, code: &str, words: &str) -> Response {
    json_response(status, &json!({ "error": words, "code": code }))
}

fn failure(error: &LinkError) -> Response {
    let status = match error {
        LinkError::BadPath(_) | LinkError::NotAllowed(_) => StatusCode::BAD_REQUEST,
        LinkError::Busy(_) => StatusCode::CONFLICT,
        LinkError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        LinkError::Screen { .. } | LinkError::CannotImport(_) => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let mut answer = ErrorAnswer::of(error);
    answer.error = plain_words(&answer.error);
    json_response(status, &serde_json::to_value(answer).unwrap_or(Value::Null))
}

/// The router: one handler for everything, so that nothing but [`OPERATIONS`] and `/health` is ever answered.
pub fn router(companion: Arc<Companion>) -> Router {
    Router::new().fallback(dispatch).with_state(companion)
}

async fn dispatch(State(companion): State<Arc<Companion>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if !companion.host_ok(&parts.headers) {
        return refusal(
            StatusCode::FORBIDDEN,
            "wrong_host",
            "This is not how the Companion is reached.",
        );
    }
    let path = parts.uri.path().to_string();
    if parts.method == Method::GET && path == "/health" && parts.uri.query().is_none() {
        return json_response(
            StatusCode::OK,
            &json!({ "app": COMPANION_NAME, "version": VERSION, "api": COMPANION_API, "paired": companion.has_key() }),
        );
    }
    let Some(operation) = path.strip_prefix("/v1/") else {
        return refusal(
            StatusCode::NOT_FOUND,
            "unknown_operation",
            "The Companion does not do that.",
        );
    };
    let Ok(bytes) = axum::body::to_bytes(Body::new(body), MAX_BODY).await else {
        return refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "The request is too large.",
        );
    };
    // Signed first, so that nobody who has no key learns which operations exist.
    if let Err((status, code, words)) =
        companion.authenticate(&parts.headers, &parts.method, &path, &bytes)
    {
        return refusal(status, code, words);
    }
    if !OPERATIONS.contains(&operation) || parts.uri.query().is_some() {
        return refusal(
            StatusCode::NOT_FOUND,
            "unknown_operation",
            "The Companion does not do that.",
        );
    }
    if parts.method != Method::POST {
        return refusal(StatusCode::METHOD_NOT_ALLOWED, "bad_method", "Use POST.");
    }
    run(&companion, operation, &bytes).await
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, LinkError> {
    serde_json::from_slice(bytes)
        .map_err(|_| LinkError::BadPath("The request is not in the expected shape.".into()))
}

/// What one of the three jobs that click asks for, read and checked: nothing else ever reaches a script.
fn read_job(operation: &str, bytes: &[u8]) -> Result<Job, LinkError> {
    match operation {
        "select_library" => validate_library(&parse::<LibraryBody>(bytes)?.name).map(Job::Select),
        "search_import" => validate_import(&parse::<ImportRequest>(bytes)?).map(Job::Import),
        "playlist_move" => validate_add(&parse::<ScreenAdd>(bytes)?).map(Job::Move),
        "select_item" => validate_select(&parse::<ScreenSelect>(bytes)?).map(Job::SelectItem),
        _ => validate_add(&parse::<ScreenAdd>(bytes)?).map(Job::Add),
    }
}

async fn run(companion: &Companion, operation: &str, bytes: &[u8]) -> Response {
    let screen = &companion.screen;
    match operation {
        "check_access" => {
            let answer = companion.access().await;
            json_response(
                StatusCode::OK,
                &serde_json::to_value(answer).unwrap_or(Value::Null),
            )
        }
        "screen_is_free" => {
            let free = screen.locked().await.map(|locked| !locked);
            json_response(
                StatusCode::OK,
                &serde_json::to_value(FreeAnswer { free }).unwrap_or(Value::Null),
            )
        }
        _ => {
            // The three jobs that click: validated first, then one at a time.
            let job = match read_job(operation, bytes) {
                Ok(job) => job,
                Err(error) => return failure(&error),
            };
            let Ok(_one_at_a_time) = companion.job.try_lock() else {
                return failure(&LinkError::Busy(
                    "Another job is using ProPresenter's screen right now.".into(),
                ));
            };
            match job {
                Job::Select(name) => {
                    let outcome = screen.select_library(&name).await;
                    json_response(
                        StatusCode::OK,
                        &serde_json::to_value(outcome).unwrap_or(Value::Null),
                    )
                }
                Job::Import(request) => match screen.import_request(&request).await {
                    Ok(()) => json_response(StatusCode::OK, &json!({ "ok": true })),
                    Err(error) => failure(&error),
                },
                Job::Add(request) => match screen.playlist_add(&request).await {
                    Ok(why) => {
                        json_response(StatusCode::OK, &json!({ "ok": true, "not_moved": why }))
                    }
                    Err(error) => failure(&error),
                },
                Job::SelectItem(request) => match screen.select_item(&request).await {
                    Ok(()) => json_response(StatusCode::OK, &json!({ "ok": true })),
                    Err(error) => failure(&error),
                },
                Job::Move(request) => match screen.playlist_move(&request).await {
                    Ok(why) => {
                        json_response(StatusCode::OK, &json!({ "ok": true, "not_moved": why }))
                    }
                    Err(error) => failure(&error),
                },
            }
        }
    }
}

enum Job {
    Select(String),
    Import(ImportRequest),
    Add(ScreenAdd),
    Move(ScreenAdd),
    SelectItem(ScreenSelect),
}

/// Listens on `127.0.0.1`, on `preferred` when it is free and on a random port otherwise. Returns the listener and its port.
pub async fn bind(preferred: Option<u16>) -> std::io::Result<(tokio::net::TcpListener, u16)> {
    let listener = match preferred {
        Some(port) if port >= 1024 => {
            match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                Ok(listener) => listener,
                Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
            }
        }
        _ => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

/// Serves until the task is dropped. Tells the Companion its port first.
pub async fn serve(
    listener: tokio::net::TcpListener,
    companion: Arc<Companion>,
) -> std::io::Result<()> {
    if let Ok(addr) = listener.local_addr() {
        companion.set_port(addr.port());
    }
    axum::serve(listener, router(companion)).await
}
