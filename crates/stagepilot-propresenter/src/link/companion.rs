//! The StagePilot Companion: the small separate app (bundle id `org.stagepilot.companion`, Developer ID signed, not in the App
//! Store) that drives ProPresenter's screen for a StagePilot that cannot hold the Accessibility permission itself (the sandboxed
//! Mac App Store edition).
//!
//! This module is the part both sides share:
//!
//! * the wire: signed requests to `127.0.0.1:<port>` (the same HMAC-SHA256 as the Presenter Link helper, plus a one-use nonce so
//!   a captured request cannot be played again), the five operations and their JSON, the pairing code the person types;
//! * the checks on what a request may carry ([`validate_import`], [`validate_add`], [`validate_library`]): the Companion never
//!   runs anything it was not built with, and only ever passes values that passed these checks to its bundled scripts;
//! * [`CompanionScreen`], the second implementation of [`Screen`] next to [`super::screen::MacScreen`]: it sends each job over
//!   HTTP to the Companion. The Companion's server (crate `stagepilot-companion`) answers with a `MacScreen`.
//!
//! Nothing here could be proven without a Mac: see the pull request for what only a real Mac shows.

use super::helper::{hmac_sha256_hex, usable_key};
use super::paths::{
    import_name, library_name, lines_per_slide, playlist_name, screen_name, song_number, song_title,
};
use super::screen::Screen;
use super::{ImportRequest, LinkError, ScreenAdd, ScreenSelect, SelectOutcome};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stagepilot_core::settings::CredentialStore;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ts_rs::TS;

pub const COMPANION_NAME: &str = "StagePilot Companion";
pub const COMPANION_BUNDLE_ID: &str = "org.stagepilot.companion";
/// The wire version. Bumped only when a request or an answer changes shape.
pub const COMPANION_API: u32 = 1;
/// The oldest Companion this StagePilot works with. An older one is asked to be updated and is not used.
pub const MIN_COMPANION_VERSION: &str = "0.1.0";
/// Where the person gets the Companion: the DMG on the latest GitHub release.
pub const COMPANION_INSTALL_URL: &str = "https://github.com/tage-ilot/stagepilot/releases/latest";

/// The only things the Companion does. Everything else is refused, signed or not.
pub const OPERATIONS: [&str; 7] = [
    "check_access",
    "screen_is_free",
    "select_library",
    "search_import",
    "playlist_add",
    "playlist_move",
    "select_item",
];

pub const HEADER_TIME: &str = "X-SPC-Time";
pub const HEADER_NONCE: &str = "X-SPC-Nonce";
pub const HEADER_SIG: &str = "X-SPC-Sig";
/// How far a request's time may be from the Companion's clock, in seconds.
pub const CLOCK_WINDOW: u64 = 60;
/// The largest request body the Companion reads.
pub const MAX_BODY: usize = 16 * 1024;

/// What the Companion's window says when macOS has not allowed it to control other programs.
pub const COMPANION_NO_ACCESS: &str = "Allow StagePilot Companion in System Settings > Privacy & Security > Accessibility, then try again.";
/// The plain state when no Companion is paired.
pub const NOT_INSTALLED: &str = "The Companion is not installed.";
const NOT_INSTALLED_FIX: &str = "The Companion is not installed. Install StagePilot Companion once, open it and pair it here; until then add songs by hand in ProPresenter.";
const NOT_RUNNING: &str =
    "The Companion is not running. Open StagePilot Companion from Applications.";
const NEEDS_PAIRING: &str =
    "The Companion does not know this StagePilot. Pair it again with the key in its window.";
const TOO_OLD: &str = "Update the Companion: this StagePilot needs a newer one.";

/// Whether this StagePilot reaches the screen through the Companion: the Mac App Store edition (the `mas` feature, or
/// `STAGEPILOT_EDITION=mas`). The direct-download edition drives the screen itself with `osascript`, as it always did.
pub fn uses_companion() -> bool {
    cfg!(feature = "mas")
        || std::env::var("STAGEPILOT_EDITION").is_ok_and(|v| v.eq_ignore_ascii_case("mas"))
}

// ---- the signature ---------------------------------------------------------------------------------------------------------

/// The signature of one request: the hex HMAC-SHA256, keyed with the pairing key, of
/// `METHOD\n<path>\n<time>\n<nonce>\n<hex SHA-256 of the body>`. The nonce is what makes a request usable once.
pub fn sign_request(
    key: &str,
    method: &str,
    path: &str,
    time: u64,
    nonce: &str,
    body: &[u8],
) -> String {
    let message = format!(
        "{method}\n{path}\n{time}\n{nonce}\n{}",
        hex::encode(Sha256::digest(body))
    );
    hmac_sha256_hex(key.as_bytes(), message.as_bytes())
}

/// A nonce is 8 to 64 characters of letters, digits and dashes.
pub fn usable_nonce(nonce: &str) -> bool {
    (8..=64).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `signature` is the right one for this request, compared in constant time.
pub fn signature_matches(
    key: &str,
    method: &str,
    path: &str,
    time: u64,
    nonce: &str,
    body: &[u8],
    signature: &str,
) -> bool {
    use hmac::{Hmac, Mac};
    let message = format!(
        "{method}\n{path}\n{time}\n{nonce}\n{}",
        hex::encode(Sha256::digest(body))
    );
    let Ok(given) = hex::decode(signature) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key.as_bytes()) else {
        return false;
    };
    mac.update(message.as_bytes());
    mac.verify_slice(&given).is_ok()
}

// ---- the pairing code ------------------------------------------------------------------------------------------------------

/// What the Companion's window shows once and the person types into StagePilot: `<port>-<key>`.
pub fn pairing_code(port: u16, key: &str) -> String {
    format!("{port}-{key}")
}

/// The port and key a pairing code holds, or `None` when it is not one (spaces around it are ignored).
pub fn parse_pairing_code(code: &str) -> Option<(u16, String)> {
    let (port, key) = code.trim().split_once('-')?;
    let port: u16 = port.parse().ok().filter(|p| *p >= 1024)?;
    usable_key(key).then(|| (port, key.to_string()))
}

// ---- what a request may carry ----------------------------------------------------------------------------------------------

/// A Search import with every value checked the way the Presenter Link checks it before it starts a job.
pub fn validate_import(request: &ImportRequest) -> Result<ImportRequest, LinkError> {
    let playlist = request.playlist.clone().unwrap_or_default();
    playlist_name(&playlist)?;
    Ok(ImportRequest {
        multitracks_id: song_number(&request.multitracks_id)?.to_string(),
        name: import_name(&request.name)?,
        playlist: Some(playlist),
        title: request
            .title
            .as_deref()
            .map(|t| song_title(t).map(str::to_string))
            .transpose()?,
        lines_per_slide: request.lines_per_slide.map(lines_per_slide).transpose()?,
    })
}

/// Why the Companion could not move the song it added (`not_moved` of its answer; an older Companion sends none).
pub fn not_moved(answer: &serde_json::Value) -> Option<String> {
    answer
        .get("not_moved")
        .and_then(serde_json::Value::as_str)
        .map(|why| why.chars().take(300).collect::<String>())
        .filter(|why| !why.trim().is_empty())
}

/// A playlist add with its names checked.
pub fn validate_add(request: &ScreenAdd) -> Result<ScreenAdd, LinkError> {
    library_name(&request.library)?;
    screen_name(&request.item)?;
    screen_name(&request.playlist)?;
    if let Some(after) = &request.after {
        screen_name(after)?;
    }
    if request.libraries == 0 || request.libraries > 30 {
        return Err(LinkError::BadPath(
            "The number of libraries is not valid.".into(),
        ));
    }
    if request.playlists > 10_000 || request.playlist_index > 10_000 {
        return Err(LinkError::BadPath(
            "The playlist place is not valid.".into(),
        ));
    }
    Ok(request.clone())
}

/// A playlist row to select, with its names checked.
pub fn validate_select(request: &ScreenSelect) -> Result<ScreenSelect, LinkError> {
    screen_name(&request.item)?;
    screen_name(&request.playlist)?;
    Ok(request.clone())
}

/// A library row's name.
pub fn validate_library(name: &str) -> Result<String, LinkError> {
    library_name(name)?;
    screen_name(name)?;
    Ok(name.to_string())
}

// ---- the answers -----------------------------------------------------------------------------------------------------------

/// `{ok, why, version, api}`: the answer to `check_access` and what StagePilot learns about the Companion from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessAnswer {
    pub ok: bool,
    #[serde(default)]
    pub why: Option<String>,
    pub version: String,
    pub api: u32,
}

/// `{free}`: the answer to `screen_is_free`. `None`: it cannot be told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeAnswer {
    pub free: Option<bool>,
}

/// `{name}`: the body of `select_library`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryBody {
    pub name: String,
}

/// An error answer: `{error, code, step?}`. It never holds a key or a signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorAnswer {
    pub error: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

impl ErrorAnswer {
    pub fn of(error: &LinkError) -> Self {
        match error {
            LinkError::Screen { step, message } => Self {
                error: message.clone(),
                code: "screen".into(),
                step: Some(step.clone()),
            },
            other => Self {
                error: other.words(),
                code: other.code().into(),
                step: None,
            },
        }
    }

    /// The error this answer stands for, as StagePilot raises it.
    pub fn into_error(self, status: u16) -> LinkError {
        let message: String = self.error.chars().take(300).collect();
        match self.code.as_str() {
            "screen" => LinkError::Screen {
                step: self
                    .step
                    .unwrap_or_else(|| "on screen".into())
                    .chars()
                    .take(80)
                    .collect(),
                message,
            },
            "bad_signature" | "clock" | "replay" | "not_paired" | "wrong_host" => {
                LinkError::Refused(if status == 0 { 401 } else { status })
            }
            "busy" => LinkError::Busy(message),
            "timeout" => LinkError::Timeout(message),
            "io" => LinkError::Io(message),
            "cannot_import" => LinkError::CannotImport(message),
            code => LinkError::from_wire(status, code, &message),
        }
    }
}

// ---- how the Companion is doing, for the window ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CompanionState {
    /// No Companion is paired (nothing was ever installed and paired from this StagePilot).
    NotInstalled,
    /// Paired, but nothing answers: the Companion is not open.
    NotAnswering,
    /// It answers and refuses this StagePilot's key.
    NeedsPairing,
    /// It answers and is older than this StagePilot needs.
    Outdated,
    /// It answers, and macOS has not allowed it to control other programs yet.
    NeedsAccess,
    Ready,
}

/// What the Presenter Link block shows about the Companion. It never holds the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct CompanionStatus {
    pub state: CompanionState,
    /// One plain sentence.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<String>")]
    pub version: Option<String>,
    pub minimum_version: String,
    /// Where to get the Companion.
    pub install_url: String,
}

impl CompanionStatus {
    fn new(state: CompanionState, message: &str, version: Option<String>) -> Self {
        Self {
            state,
            message: message.to_string(),
            version,
            minimum_version: MIN_COMPANION_VERSION.to_string(),
            install_url: COMPANION_INSTALL_URL.to_string(),
        }
    }
}

/// `have` is at least `need`, both dotted numbers (`0.1.0`); anything that is not one counts as too old.
pub fn version_at_least(have: &str, need: &str) -> bool {
    fn parts(v: &str) -> Option<Vec<u64>> {
        v.trim().split('.').map(|p| p.parse().ok()).collect()
    }
    let (Some(have), Some(need)) = (parts(have), parts(need)) else {
        return false;
    };
    for i in 0..have.len().max(need.len()) {
        let (h, n) = (
            have.get(i).copied().unwrap_or(0),
            need.get(i).copied().unwrap_or(0),
        );
        if h != n {
            return h > n;
        }
    }
    true
}

// ---- the client ------------------------------------------------------------------------------------------------------------

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

fn system_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

const SMALL: Duration = Duration::from_secs(12);
const SELECT_TIME: Duration = Duration::from_secs(170);
const IMPORT_TIME: Duration = Duration::from_secs(165);
const ADD_TIME: Duration = Duration::from_secs(330);
const ANSWER_CAP: usize = 64 * 1024;
const ACCESS_RECHECK: Duration = Duration::from_secs(30);

/// The screen of the Mac the Companion runs on, reached over HTTP. The pairing code (`<port>-<key>`) is read from the credential
/// store for every request, so pairing and unpairing take effect at once, and it is never logged or put in an error.
pub struct CompanionScreen {
    codes: Arc<dyn CredentialStore>,
    http: reqwest::Client,
    wall: Clock,
    counter: AtomicU64,
    status: Mutex<Option<(Instant, CompanionStatus)>>,
}

impl CompanionScreen {
    pub fn new(codes: Arc<dyn CredentialStore>) -> Self {
        // Cargo unifies reqwest features across the workspace: a TLS provider must be installed before any Client is built.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap_or_default();
        Self {
            codes,
            http,
            wall: Box::new(system_seconds),
            counter: AtomicU64::new(0),
            status: Mutex::new(None),
        }
    }

    /// Replaces the clock that stamps requests (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.wall = clock;
        self
    }

    fn target(&self) -> Option<(u16, String)> {
        let code = self.codes.get_secret().ok().flatten()?;
        parse_pairing_code(&code)
    }

    /// Calls one operation. Every error is a [`LinkError`] in plain words; `NoAnswer` when nothing answers on the paired port.
    async fn call(
        &self,
        operation: &str,
        body: &serde_json::Value,
        limit: Duration,
    ) -> Result<serde_json::Value, LinkError> {
        debug_assert!(OPERATIONS.contains(&operation));
        let (port, key) = self
            .target()
            .ok_or_else(|| LinkError::CannotImport(NOT_INSTALLED_FIX.to_string()))?;
        let path = format!("/v1/{operation}");
        let body = serde_json::to_vec(body).map_err(|_| LinkError::Unreadable)?;
        let time = (self.wall)();
        let nonce = format!(
            "{:x}-{:x}-{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
            std::process::id(),
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let signature = sign_request(&key, "POST", &path, time, &nonce, &body);
        let response = self
            .http
            .post(format!("http://127.0.0.1:{port}{path}"))
            .header(HEADER_TIME, time.to_string())
            .header(HEADER_NONCE, nonce)
            .header(HEADER_SIG, signature)
            .header("content-type", "application/json")
            .timeout(limit)
            .body(body)
            .send()
            .await;
        let mut response = match response {
            Ok(response) => response,
            Err(error) if error.is_timeout() && !error.is_connect() => {
                return Err(LinkError::Timeout(
                    "The Companion did not answer on screen in time.".into(),
                ))
            }
            Err(_) => return Err(LinkError::NoAnswer),
        };
        let status = response.status().as_u16();
        if status == 404 && operation == "select_item" {
            return Err(LinkError::CannotImport(
                "This StagePilot Companion cannot select a playlist row. Update the Companion."
                    .into(),
            ));
        }
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > ANSWER_CAP {
                return Err(LinkError::Unreadable);
            }
        }
        if (200..300).contains(&status) {
            return serde_json::from_slice(&bytes).map_err(|_| LinkError::Unreadable);
        }
        match serde_json::from_slice::<ErrorAnswer>(&bytes) {
            Ok(answer) => Err(answer.into_error(status)),
            Err(_) => Err(LinkError::from_wire(status, "", "")),
        }
    }

    /// Asks the Companion how it is, and says it in the words the Presenter Link block shows.
    pub async fn status(&self) -> CompanionStatus {
        if self.target().is_none() {
            return CompanionStatus::new(CompanionState::NotInstalled, NOT_INSTALLED, None);
        }
        if let Some((at, status)) = self
            .status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            if at.elapsed() < ACCESS_RECHECK {
                return status;
            }
        }
        let answer = self
            .call("check_access", &serde_json::json!({}), SMALL)
            .await
            .and_then(|v| {
                serde_json::from_value::<AccessAnswer>(v).map_err(|_| LinkError::Unreadable)
            });
        let (status, remember) = match answer {
            Ok(a) if !version_at_least(&a.version, MIN_COMPANION_VERSION) => (
                CompanionStatus::new(CompanionState::Outdated, TOO_OLD, Some(a.version)),
                true,
            ),
            Ok(a) if a.ok => (
                CompanionStatus::new(
                    CompanionState::Ready,
                    "The Companion is ready.",
                    Some(a.version),
                ),
                true,
            ),
            Ok(a) => (
                CompanionStatus::new(
                    CompanionState::NeedsAccess,
                    a.why.as_deref().unwrap_or(COMPANION_NO_ACCESS),
                    Some(a.version),
                ),
                true,
            ),
            Err(LinkError::Refused(_)) => (
                CompanionStatus::new(CompanionState::NeedsPairing, NEEDS_PAIRING, None),
                true,
            ),
            // Not remembered: the Companion may be starting, or macOS may be asking the person for permission.
            Err(_) => (
                CompanionStatus::new(CompanionState::NotAnswering, NOT_RUNNING, None),
                false,
            ),
        };
        if remember {
            *self.status.lock().unwrap_or_else(|p| p.into_inner()) =
                Some((Instant::now(), status.clone()));
        }
        status
    }

    /// Drops the remembered answer: the next question asks the Companion again.
    pub fn forget_status(&self) {
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

#[async_trait]
impl Screen for CompanionScreen {
    async fn access(&self) -> (bool, Option<String>) {
        let status = self.status().await;
        match status.state {
            CompanionState::Ready => (true, None),
            _ => (false, Some(status.message)),
        }
    }

    async fn import(
        &self,
        multitracks_id: &str,
        name: &str,
        playlist: &str,
    ) -> Result<(), LinkError> {
        self.import_request(&ImportRequest {
            multitracks_id: multitracks_id.to_string(),
            name: name.to_string(),
            playlist: Some(playlist.to_string()),
            title: None,
            lines_per_slide: None,
        })
        .await
    }

    async fn import_request(&self, request: &ImportRequest) -> Result<(), LinkError> {
        let body = serde_json::json!({
            "multitracks_id": request.multitracks_id,
            "name": request.name,
            "playlist": request.playlist,
            "title": request.title,
            "lines_per_slide": request.lines_per_slide,
        });
        self.call("search_import", &body, IMPORT_TIME)
            .await
            .map(|_| ())
    }

    async fn playlist_add(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        let body = serde_json::to_value(request).map_err(|_| LinkError::Unreadable)?;
        let answer = self.call("playlist_add", &body, ADD_TIME).await?;
        Ok(not_moved(&answer))
    }

    async fn playlist_move(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        let body = serde_json::to_value(request).map_err(|_| LinkError::Unreadable)?;
        // A Companion that does not know the job answers 404 and nothing happens (it never adds the song again).
        let answer = self.call("playlist_move", &body, ADD_TIME).await?;
        Ok(not_moved(&answer))
    }

    async fn select_item(&self, request: &ScreenSelect) -> Result<(), LinkError> {
        let body = serde_json::to_value(request).map_err(|_| LinkError::Unreadable)?;
        self.call("select_item", &body, ADD_TIME).await.map(|_| ())
    }

    async fn select_library(&self, name: &str) -> SelectOutcome {
        let untried = |detail: &str| SelectOutcome {
            tried: false,
            detail: Some(detail.to_string()),
        };
        let (ok, why) = self.access().await;
        if !ok {
            return untried(&why.unwrap_or_default());
        }
        match self
            .call(
                "select_library",
                &serde_json::json!({ "name": name }),
                SELECT_TIME,
            )
            .await
            .and_then(|v| {
                serde_json::from_value::<SelectOutcome>(v).map_err(|_| LinkError::Unreadable)
            }) {
            Ok(outcome) => outcome,
            Err(error) => {
                self.forget_status();
                untried(&error.words())
            }
        }
    }

    async fn locked(&self) -> Option<bool> {
        let answer = self
            .call("screen_is_free", &serde_json::json!({}), SMALL)
            .await
            .ok()?;
        let free = serde_json::from_value::<FreeAnswer>(answer).ok()?.free?;
        Some(!free)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stagepilot_core::settings::MemoryCredentialStore;

    const KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

    #[test]
    fn the_signature_covers_method_path_time_nonce_and_body() {
        let base = sign_request(KEY, "POST", "/v1/check_access", 1000, "nonce-0001", b"{}");
        assert!(signature_matches(
            KEY,
            "POST",
            "/v1/check_access",
            1000,
            "nonce-0001",
            b"{}",
            &base
        ));
        for (method, path, time, nonce, body) in [
            ("GET", "/v1/check_access", 1000, "nonce-0001", &b"{}"[..]),
            ("POST", "/v1/select_library", 1000, "nonce-0001", b"{}"),
            ("POST", "/v1/check_access", 1001, "nonce-0001", b"{}"),
            ("POST", "/v1/check_access", 1000, "nonce-0002", b"{}"),
            ("POST", "/v1/check_access", 1000, "nonce-0001", b"{ }"),
        ] {
            assert!(!signature_matches(
                KEY, method, path, time, nonce, body, &base
            ));
        }
        assert!(!signature_matches(
            "another-key-another-key-another-key-0",
            "POST",
            "/v1/check_access",
            1000,
            "nonce-0001",
            b"{}",
            &base
        ));
        assert!(!signature_matches(
            KEY,
            "POST",
            "/v1/check_access",
            1000,
            "nonce-0001",
            b"{}",
            "zz"
        ));
        assert!(!signature_matches(
            KEY,
            "POST",
            "/v1/check_access",
            1000,
            "nonce-0001",
            b"{}",
            ""
        ));
    }

    #[test]
    fn a_pairing_code_is_the_port_and_the_key() {
        assert_eq!(pairing_code(49152, KEY), format!("49152-{KEY}"));
        assert_eq!(
            parse_pairing_code(&format!("  49152-{KEY}\n")),
            Some((49152, KEY.to_string()))
        );
        // A key can hold dashes itself.
        let dashed = "abc-defghijklmnopqrstuvwxyz0123456789ABCDEFG";
        assert_eq!(
            parse_pairing_code(&format!("50000-{dashed}")),
            Some((50000, dashed.to_string()))
        );
        for bad in [
            "",
            "49152",
            "49152-short",
            "80-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
            "x-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
            "70000-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
        ] {
            assert_eq!(parse_pairing_code(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn nonces_are_short_plain_words() {
        assert!(usable_nonce("12ab34cd-1"));
        for bad in ["", "short", "has space 123", &"x".repeat(65), "semi;colon1"] {
            assert!(!usable_nonce(bad), "{bad:?}");
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version_at_least("0.1.0", "0.1.0"));
        assert!(version_at_least("0.10.0", "0.9.9"));
        assert!(version_at_least("1.0", "0.1.0"));
        assert!(!version_at_least("0.0.9", "0.1.0"));
        assert!(!version_at_least("beta", "0.1.0"));
        assert!(!version_at_least("", "0.1.0"));
    }

    #[test]
    fn what_a_request_may_carry_is_checked() {
        let good = ImportRequest {
            multitracks_id: "12345".into(),
            name: "Song Name".into(),
            playlist: Some("Sunday".into()),
            title: Some("Song".into()),
            lines_per_slide: Some(2),
        };
        assert_eq!(
            validate_import(&good).unwrap().playlist.as_deref(),
            Some("Sunday")
        );
        for bad in [
            ImportRequest {
                multitracks_id: "12a".into(),
                ..good.clone()
            },
            ImportRequest {
                multitracks_id: String::new(),
                ..good.clone()
            },
            ImportRequest {
                name: "a/b".into(),
                ..good.clone()
            },
            ImportRequest {
                name: "a.b".into(),
                ..good.clone()
            },
            ImportRequest {
                playlist: Some("x\ny".into()),
                ..good.clone()
            },
            ImportRequest {
                title: Some("\u{7}".into()),
                ..good.clone()
            },
            ImportRequest {
                lines_per_slide: Some(3),
                ..good.clone()
            },
        ] {
            assert!(validate_import(&bad).is_err(), "{bad:?}");
        }
        assert!(validate_library("Playback").is_ok());
        assert!(validate_library("../x").is_err());
        assert!(validate_library("").is_err());
        let add = ScreenAdd {
            library: "Playback".into(),
            item: "Song".into(),
            playlist: "Sunday".into(),
            playlist_index: 0,
            playlists: 2,
            libraries: 2,
            after: None,
        };
        assert!(validate_add(&add).is_ok());
        assert!(validate_add(&ScreenAdd {
            libraries: 0,
            ..add.clone()
        })
        .is_err());
        assert!(validate_add(&ScreenAdd {
            item: "a\u{1}".into(),
            ..add.clone()
        })
        .is_err());
        assert!(validate_add(&ScreenAdd {
            library: "a/b".into(),
            ..add.clone()
        })
        .is_err());
        assert!(validate_add(&ScreenAdd {
            playlists: 99_999,
            ..add
        })
        .is_err());
    }

    #[test]
    fn an_error_answer_makes_the_error_it_stands_for_and_never_holds_a_key() {
        let screen = LinkError::Screen {
            step: "type the song number".into(),
            message: "no field".into(),
        };
        let answer = ErrorAnswer::of(&screen);
        assert_eq!(answer.clone().into_error(422), screen);
        assert_eq!(
            ErrorAnswer {
                error: "x".into(),
                code: "clock".into(),
                step: None
            }
            .into_error(401),
            LinkError::Refused(401)
        );
        assert_eq!(
            ErrorAnswer {
                error: "x".into(),
                code: "replay".into(),
                step: None
            }
            .into_error(401),
            LinkError::Refused(401)
        );
        assert_eq!(
            ErrorAnswer {
                error: "y".into(),
                code: "cannot_import".into(),
                step: None
            }
            .into_error(422),
            LinkError::CannotImport("y".into())
        );
        assert_eq!(
            ErrorAnswer {
                error: "z".into(),
                code: "mystery".into(),
                step: None
            }
            .into_error(500),
            LinkError::Unreadable
        );
    }

    #[tokio::test]
    async fn without_a_pairing_the_companion_is_not_installed_and_nothing_is_sent() {
        let screen = CompanionScreen::new(Arc::new(MemoryCredentialStore::default()));
        let status = screen.status().await;
        assert_eq!(status.state, CompanionState::NotInstalled);
        assert_eq!(status.message, "The Companion is not installed.");
        assert_eq!(status.install_url, COMPANION_INSTALL_URL);
        let (ok, why) = screen.access().await;
        assert!(!ok);
        assert_eq!(why.as_deref(), Some("The Companion is not installed."));
        let outcome = screen.select_library("Playback").await;
        assert!(!outcome.tried);
        assert_eq!(screen.locked().await, None);
        let error = screen.import("1", "x", "").await.unwrap_err();
        assert!(matches!(error, LinkError::CannotImport(m) if m.contains("not installed")));
    }
}
