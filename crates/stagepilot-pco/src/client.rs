//! Asynchronous, typed client for the Planning Center Services API: port of
//! `plugins/planning_center/client.py` (httpx -> reqwest).
//!
//! Same endpoints, query parameters, headers, pagination safety rules and error translation as
//! Python. Error text never contains a response body, URL, header or credential, and nothing in
//! this module logs one.
//!
//! Differences from the Python client (listed in `docs/archive/rust-migration/phase5.md`):
//! * the timeout is one total deadline per request (plus the same value as connect timeout);
//!   httpx applies the value to connect, read, write and pool separately;
//! * a pagination link must have the *same origin* (scheme, host, port) as the API base URL;
//!   Python checks scheme and host only;
//! * redirects are never followed (as in httpx's default), so credentials cannot be forwarded.

use crate::errors::PcoError;
use crate::models::*;
use async_trait::async_trait;
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::de::DeserializeOwned;
use stagepilot_core::config::ConnectionMethod;
use stagepilot_core::state::{ServicePlan, Song};
use std::collections::HashSet;
use std::sync::{Arc, Once};
use std::time::Duration as StdDuration;
use url::Url;

pub const API_BASE_URL: &str = "https://api.planningcenteronline.com/";
pub const API_VERSION: &str = "2018-11-01";
pub const SERVICE_TYPES_PATH: &str = "services/v2/service_types";
pub const MAX_PAGE_SIZE: usize = 100;
pub const MAX_PAGES: usize = 100;
/// One detail answer is never larger than this many bytes (the AI tools read, they do not mirror).
const DETAIL_BODY_CAP: usize = 2 * 1024 * 1024;
/// Where and why a 200 collection response was rejected, with no response value in it: the JSON
/// path (for example `data[3].attributes.title`) and a fixed reason word.
pub(crate) fn describe_rejection<T>(bytes: &[u8]) -> (String, &'static str)
where
    T: DeserializeOwned + Resource,
{
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    match serde_path_to_error::deserialize::<_, CollectionDocument<T>>(&mut deserializer) {
        Err(error) => {
            let path = error.path().to_string();
            // serde's messages can quote the offending value, so only classify them.
            let message = error.inner().to_string();
            let reason = if message.starts_with("invalid type: null") {
                "unexpected_null"
            } else if message.starts_with("missing field") {
                "missing_field"
            } else if message.starts_with("invalid type") {
                "wrong_type"
            } else if message.starts_with("invalid value") || message.starts_with("input") {
                "invalid_value"
            } else if error.inner().is_syntax() || error.inner().is_eof() {
                "malformed_json"
            } else {
                "unparseable"
            };
            (path, reason)
        }
        Ok(document) => {
            let index = document.data.iter().position(|r| !r.valid());
            (
                index.map_or_else(|| "data".to_string(), |i| format!("data[{i}]")),
                "constraint_failed",
            )
        }
    }
}

pub const DURATION_SOURCE: &str = "Planning Center scheduled item length";

const PERMISSION_WRITE: &str = "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan.";

/// The operations the plugin, the setup service and the length service need from a client. The
/// real implementation is [`PcoClient`]; tests substitute fakes (Python's
/// `PlanningCenterClientContract`).
#[async_trait]
pub trait PcoApi: Send + Sync {
    async fn list_service_types(&self) -> Result<Vec<ServiceType>, PcoError>;

    async fn load_plan_for_date(
        &self,
        service_type: &ServiceType,
        target_date: NaiveDate,
        timezone_name: &str,
        selected_plan_id: Option<&str>,
        lookahead_days: i64,
    ) -> Result<PlanDiscoveryResult, PcoError>;

    async fn load_plan_for_service_types(
        &self,
        service_types: &[ServiceType],
        target_date: NaiveDate,
        timezone_name: &str,
        selected_plan_id: Option<&str>,
        lookahead_days: i64,
    ) -> Result<PlanDiscoveryResult, PcoError>;

    async fn resolve_selected_plan(
        &self,
        candidates: &[PlanCandidate],
        service_types: &[ServiceType],
        target_date: NaiveDate,
        selected_plan_id: &str,
    ) -> Result<PlanDiscoveryResult, PcoError>;

    /// Every plan dated `from` through `from + days` (their date in `timezone_name`) for these
    /// service types, in no particular order: one plans call per service type, not one per plan
    /// (the date is the plan's `sort_date`). Used by the service date picker only; it loads no
    /// songs. A client that cannot do this says so instead of guessing.
    async fn list_upcoming_plans(
        &self,
        _service_types: &[ServiceType],
        _from: NaiveDate,
        _days: i64,
        _timezone_name: &str,
    ) -> Result<Vec<PlanCandidate>, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot list upcoming plans.".into(),
        ))
    }

    async fn get_plan_item(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
    ) -> Result<ItemResource, PcoError>;

    async fn update_plan_item_length(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
        length: i64,
        expected_length: Option<i64>,
        write_allowed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<ItemResource, PcoError>;

    /// Every item of one plan (headers, plain items and songs), in Planning Center's order. Read-only.
    async fn list_plan_items(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
    ) -> Result<Vec<ItemResource>, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot list a plan's items.".into(),
        ))
    }

    /// Put the plan's items in this order: `POST .../plans/{plan_id}/item_reorder` with the item ids in the wanted
    /// order. Never adds or removes an item. `write_allowed` is asked before every request; an error text from it is
    /// the reason nothing was sent.
    async fn reorder_plan_items(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
        _item_ids: &[String],
        _write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot reorder a plan.".into(),
        ))
    }

    /// Add one item at the end of the plan: `POST .../plans/{plan_id}/items`. Returns the item Planning Center made.
    async fn create_plan_item(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
        _item: &NewPlanItem,
        _write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<ItemResource, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot add an item to a plan.".into(),
        ))
    }

    /// Every item of one plan with the fields the item fill looks at (description, key, arrangement, item notes).
    /// Read-only.
    async fn read_item_fields(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
    ) -> Result<Vec<crate::item_fields::ItemFields>, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read a plan's item fields.".into(),
        ))
    }

    /// The service type's existing item note categories. Read-only; StagePilot never creates one.
    async fn list_item_note_categories(
        &self,
        _service_type_id: &str,
    ) -> Result<Vec<crate::item_fields::NoteCategory>, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read item note categories.".into(),
        ))
    }

    /// `PATCH .../items/{item_id}` with the item's description, key or title. Never a length, song or anything else.
    /// `write_allowed` is asked before every request.
    async fn patch_plan_item(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
        _item_id: &str,
        _patch: &crate::item_fields::ItemPatch,
        _write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot change an item.".into(),
        ))
    }

    /// `POST .../items/{item_id}/item_notes` in an existing category. Returns the new note's id.
    async fn create_item_note(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
        _item_id: &str,
        _category_id: &str,
        _content: &str,
        _write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<String, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot add an item note.".into(),
        ))
    }

    /// `PATCH .../items/{item_id}/item_notes/{note_id}`: the note's text only (a category cannot be changed).
    async fn update_item_note(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
        _item_id: &str,
        _note_id: &str,
        _content: &str,
        _write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot change an item note.".into(),
        ))
    }

    /// The whole plan for an AI to read: times, items with their song, arrangement and notes, and
    /// the plan notes. Read-only; a client that cannot do this says so.
    async fn read_plan_details(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
    ) -> Result<crate::details::PlanDetails, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read plan details.".into(),
        ))
    }

    /// The people scheduled on a plan: names, positions and status only.
    async fn read_plan_team(
        &self,
        _service_type_id: &str,
        _plan_id: &str,
    ) -> Result<crate::details::TeamRead, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read a plan's team.".into(),
        ))
    }

    /// A song with its arrangements and attachment names.
    async fn read_song(&self, _song_id: &str) -> Result<crate::details::SongDetails, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read songs.".into(),
        ))
    }

    /// Read shared arrangements and the keys that belong to each of them. Never writes.
    async fn read_song_arrangements(
        &self,
        _song_id: &str,
    ) -> Result<crate::details::SongArrangements, PcoError> {
        Err(PcoError::Unexpected(
            "This Planning Center client cannot read song arrangements.".into(),
        ))
    }

    async fn close(&self);
}

/// Builds a client from the effective settings (Python's `PlanningCenterClientFactory`).
pub type PcoClientFactory =
    Arc<dyn Fn(&PcoSettings) -> Result<Arc<dyn PcoApi>, PcoError> + Send + Sync>;

/// The factory for the real API, optionally against a different base URL (contract / tests).
pub fn default_factory(base_url: Option<Url>) -> PcoClientFactory {
    factory_with_tokens(base_url, None)
}

/// [`default_factory`] whose OAuth clients read their token from `tokens` on every request.
pub fn factory_with_tokens(
    base_url: Option<Url>,
    tokens: Option<Arc<dyn TokenSource>>,
) -> PcoClientFactory {
    Arc::new(move |settings| {
        let client = PcoClient::with_token_source(settings, base_url.clone(), tokens.clone())?;
        Ok(Arc::new(client) as Arc<dyn PcoApi>)
    })
}

/// Where an OAuth client gets its bearer token. The client asks for the current token on every
/// request, so a refresh by the proactive loop reaches an already-built client (B1: rc.4 copied
/// the token into the HTTP client once and every request after the ~2 h expiry was a 401).
#[async_trait]
pub trait TokenSource: Send + Sync {
    /// The access token to send now (refreshing first when it is due).
    async fn current_token(&self) -> Result<String, PcoError>;
    /// Planning Center answered 401 to `rejected`. Return a different token to retry with once
    /// (already refreshed by someone else, or refreshed now), or `None` when there is none.
    async fn token_after_rejection(&self, rejected: &str) -> Option<String>;
    /// A freshly obtained token was rejected too: the connection needs the user to sign in again.
    async fn mark_needs_reconnect(&self);
}

enum Auth {
    Basic {
        app_id: String,
        secret: String,
    },
    /// A fixed token already in the default headers (no refresh possible).
    Bearer,
    /// A live token read per request, with one refresh-and-retry on 401.
    Refreshing(Arc<dyn TokenSource>),
}

/// A failure of `send_authorized` before any status is known.
enum SendFailure {
    Auth(PcoError),
    Transport(reqwest::Error),
}

impl SendFailure {
    fn into_pco(self, timeout: &str) -> PcoError {
        match self {
            SendFailure::Auth(error) => error,
            SendFailure::Transport(error) if error.is_timeout() => {
                PcoError::Timeout(timeout.into())
            }
            SendFailure::Transport(_) => {
                PcoError::Transport("Could not connect to Planning Center.".into())
            }
        }
    }
}

pub struct PcoClient {
    http: reqwest::Client,
    base: Url,
    auth: Auth,
}

pub(crate) fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // An error means a provider is already installed process-wide, which is fine.
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

impl PcoClient {
    pub fn new(settings: &PcoSettings, base_url: Option<Url>) -> Result<Self, PcoError> {
        Self::with_token_source(settings, base_url, None)
    }

    /// Like [`PcoClient::new`]; with a token source an OAuth client follows token refreshes.
    pub fn with_token_source(
        settings: &PcoSettings,
        base_url: Option<Url>,
        token_source: Option<Arc<dyn TokenSource>>,
    ) -> Result<Self, PcoError> {
        let not_configured =
            || PcoError::configuration("Planning Center credentials are not configured.");
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static("x-pco-api-version"),
            HeaderValue::from_static(API_VERSION),
        );
        let user_agent = HeaderValue::from_str(&settings.user_agent)
            .map_err(|_| PcoError::configuration("The Planning Center user agent is invalid."))?;
        headers.insert(USER_AGENT, user_agent);
        let auth = match settings.connection_method {
            ConnectionMethod::Oauth => {
                let token = match (&settings.access_token, settings.connection_method) {
                    (Some(token), ConnectionMethod::Oauth) => token.expose().to_string(),
                    _ => return Err(not_configured()),
                };
                match token_source {
                    // The token is read per request; this one only proves OAuth is configured.
                    Some(source) => Auth::Refreshing(source),
                    None => {
                        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                            .map_err(|_| not_configured())?;
                        value.set_sensitive(true);
                        headers.insert(AUTHORIZATION, value);
                        Auth::Bearer
                    }
                }
            }
            ConnectionMethod::Manual => match (&settings.app_id, &settings.secret) {
                (Some(app_id), Some(secret)) => Auth::Basic {
                    app_id: app_id.expose().to_string(),
                    secret: secret.expose().to_string(),
                },
                _ => return Err(not_configured()),
            },
        };
        install_crypto_provider();
        let timeout = StdDuration::from_secs_f64(settings.request_timeout_seconds.clamp(1.0, 60.0));
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(timeout)
            .connect_timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| {
                PcoError::configuration("The Planning Center client could not be created.")
            })?;
        let base = base_url.unwrap_or_else(|| {
            Url::parse(API_BASE_URL).expect("API_BASE_URL is a valid constant URL")
        });
        Ok(Self { http, base, auth })
    }

    /// Send one request. With a refreshing OAuth token a 401 triggers one token refresh and one
    /// retry; a second 401 marks the connection as needing a new sign-in and is returned as is.
    async fn send_authorized(
        &self,
        method: reqwest::Method,
        url: Url,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response, SendFailure> {
        for attempt in 0..2 {
            crate::production_guard::refuse_production(&url)
                .map_err(|message| SendFailure::Auth(PcoError::configuration(&message)))?;
            let mut request = self.http.request(method.clone(), url.clone());
            if let Some(body) = body {
                request = request.json(body);
            }
            let mut used_token = None;
            match &self.auth {
                Auth::Basic { app_id, secret } => {
                    request = request.basic_auth(app_id, Some(secret))
                }
                Auth::Bearer => {}
                Auth::Refreshing(source) => {
                    let token = source.current_token().await.map_err(SendFailure::Auth)?;
                    let mut value =
                        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                            SendFailure::Auth(PcoError::configuration(
                                "Planning Center credentials are not configured.",
                            ))
                        })?;
                    value.set_sensitive(true);
                    request = request.header(AUTHORIZATION, value);
                    used_token = Some(token);
                }
            }
            let response = request.send().await.map_err(SendFailure::Transport)?;
            let (Auth::Refreshing(source), Some(token)) = (&self.auth, used_token) else {
                return Ok(response);
            };
            if response.status().as_u16() != 401 {
                return Ok(response);
            }
            if attempt == 1 {
                source.mark_needs_reconnect().await;
                return Ok(response);
            }
            if source.token_after_rejection(&token).await.is_none() {
                return Ok(response);
            }
        }
        Err(SendFailure::Auth(PcoError::Unexpected(
            "unreachable".into(),
        )))
    }

    // ---- identifiers ---------------------------------------------------------------------------

    fn validate_identifier(value: &str, label: &str) -> Result<(), PcoError> {
        if is_safe_identifier(value, 128) {
            Ok(())
        } else {
            Err(PcoError::Configuration(format!(
                "The Planning Center {label} identifier is invalid."
            )))
        }
    }

    fn item_path(service_type_id: &str, plan_id: &str, item_id: &str) -> Result<String, PcoError> {
        for (value, label) in [
            (service_type_id, "service type"),
            (plan_id, "plan"),
            (item_id, "item"),
        ] {
            Self::validate_identifier(value, label)?;
        }
        Ok(format!(
            "services/v2/service_types/{service_type_id}/plans/{plan_id}/items/{item_id}"
        ))
    }

    fn join(&self, path: &str) -> Result<Url, PcoError> {
        self.base
            .join(path)
            .map_err(|_| PcoError::response("Planning Center returned an invalid pagination URL."))
    }

    // ---- single item reads and writes ------------------------------------------------------------

    async fn length_request(
        &self,
        method: reqwest::Method,
        path: &str,
        length: Option<i64>,
        expected_length: Option<i64>,
        write_allowed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<ItemResource, PcoError> {
        let is_patch = method == reqwest::Method::PATCH;
        let body = serde_json::json!({"data": {"type": "Item", "attributes": {"length": length}}});
        for attempt in 0..2 {
            if is_patch && !write_allowed() {
                return Err(PcoError::configuration(
                    "Playback started; stop it before changing plan times.",
                ));
            }
            let url = self.join(path)?;
            let response = self
                .send_authorized(method.clone(), url, is_patch.then_some(&body))
                .await
                .map_err(|failure| {
                    failure.into_pco("Planning Center timed out; the change may not be confirmed.")
                })?;
            let status = response.status().as_u16();
            if status == 401 || status == 403 {
                return Err(PcoError::Permission(PERMISSION_WRITE.into()));
            }
            if status == 429 {
                let delay = parse_retry_after(response.headers().get("retry-after"));
                if let (0, Some(seconds)) = (attempt, delay) {
                    tokio::time::sleep(StdDuration::from_secs(seconds)).await;
                    if is_patch {
                        let current = Box::pin(self.length_request(
                            reqwest::Method::GET,
                            path,
                            None,
                            None,
                            &|| true,
                        ))
                        .await?;
                        let (songs, _) = extract_songs(std::slice::from_ref(&current));
                        if songs.is_empty() || current.attributes.length != expected_length {
                            return Err(PcoError::LengthConflict(
                                "Someone changed this item; their edit was left alone.".into(),
                            ));
                        }
                    }
                    continue;
                }
                return Err(PcoError::RateLimit {
                    retry_after_seconds: delay,
                });
            }
            if !(200..300).contains(&status) {
                return Err(PcoError::Api { status });
            }
            let invalid =
                || PcoError::response("Planning Center returned an invalid item response.");
            let bytes = response.bytes().await.map_err(|_| invalid())?;
            let document: ItemDocument = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            let item = document.data;
            if !item.valid() || item.id != path.rsplit('/').next().unwrap_or_default() {
                return Err(invalid());
            }
            return Ok(item);
        }
        // Both attempts either returned or continued past the single retry.
        Err(PcoError::Unexpected("unreachable".into()))
    }

    /// One `POST` with a JSON body: the only way StagePilot adds an item or reorders a plan. `write_allowed` is asked
    /// before every attempt. A 429 is waited out once (Retry-After); 401/403 is a permission answer; any other
    /// non-2xx is an error carrying only the status. Never a response body, URL or header in an error.
    async fn write_post(
        &self,
        path: &str,
        body: &serde_json::Value,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<Vec<u8>, PcoError> {
        self.write_json(reqwest::Method::POST, path, body, write_allowed)
            .await
    }

    /// The same for a `PATCH` (an item's description or key, an item note's text). Never any other method.
    async fn write_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &serde_json::Value,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<Vec<u8>, PcoError> {
        debug_assert!(method == reqwest::Method::POST || method == reqwest::Method::PATCH);
        for attempt in 0..2 {
            write_allowed().map_err(PcoError::Configuration)?;
            let url = self.join(path)?;
            let response = self
                .send_authorized(method.clone(), url, Some(body))
                .await
                .map_err(|failure| {
                    failure.into_pco("Planning Center timed out; the change may not be confirmed.")
                })?;
            let status = response.status().as_u16();
            if status == 401 || status == 403 {
                return Err(PcoError::Permission(PERMISSION_WRITE.into()));
            }
            if status == 429 {
                let delay = parse_retry_after(response.headers().get("retry-after"));
                if let (0, Some(seconds)) = (attempt, delay) {
                    tokio::time::sleep(StdDuration::from_secs(seconds.min(60))).await;
                    continue;
                }
                return Err(PcoError::RateLimit {
                    retry_after_seconds: delay,
                });
            }
            if !(200..300).contains(&status) {
                return Err(PcoError::Api { status });
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|_| PcoError::response("Planning Center returned an invalid response."))?;
            if bytes.len() > DETAIL_BODY_CAP {
                return Err(PcoError::response(
                    "Planning Center returned an invalid response.",
                ));
            }
            return Ok(bytes.to_vec());
        }
        Err(PcoError::Unexpected("unreachable".into()))
    }

    // ---- read-only detail reads (AI tools) -----------------------------------------------------

    /// One GET, JSON, at most `DETAIL_BODY_CAP` bytes. Errors never carry a body, URL or header.
    async fn read_value(&self, url: Url) -> Result<serde_json::Value, PcoError> {
        let mut response = self
            .send_authorized(reqwest::Method::GET, url, None)
            .await
            .map_err(|failure| {
                failure.into_pco("Planning Center did not respond before the request timeout.")
            })?;
        match response.status().as_u16() {
            401 => {
                return Err(PcoError::Authentication(
                    "Planning Center rejected the configured application ID or secret.".into(),
                ))
            }
            403 => {
                return Err(PcoError::Permission(
                    "The Planning Center user cannot access the requested Services resource."
                        .into(),
                ))
            }
            429 => {
                return Err(PcoError::RateLimit {
                    retry_after_seconds: parse_retry_after(response.headers().get("retry-after")),
                })
            }
            s if !(200..300).contains(&s) => return Err(PcoError::Api { status: s }),
            _ => {}
        }
        let invalid = || PcoError::response("Planning Center returned an invalid response.");
        if response
            .content_length()
            .is_some_and(|n| n > DETAIL_BODY_CAP as u64)
        {
            return Err(invalid());
        }
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                PcoError::Timeout(
                    "Planning Center did not respond before the request timeout.".into(),
                )
            } else {
                invalid()
            }
        })? {
            if body.len() + chunk.len() > DETAIL_BODY_CAP {
                return Err(invalid());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| invalid())
    }

    /// Up to `cap` records of a collection (and what was included with them), following Planning
    /// Center's own next-page links on the same origin, at most `MAX_READ_PAGES` pages.
    async fn read_pages(
        &self,
        path: &str,
        params: Vec<(&'static str, String)>,
        cap: usize,
    ) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>, bool), PcoError> {
        self.read_pages_counted(path, params, cap, false)
            .await
            .map(|(data, included, omitted)| (data, included, omitted.is_some()))
    }

    async fn read_pages_counted(
        &self,
        path: &str,
        params: Vec<(&'static str, String)>,
        cap: usize,
        strict_collection: bool,
    ) -> Result<CountedPage, PcoError> {
        let mut first = params;
        first.push(("per_page", MAX_PAGE_SIZE.min(cap + 1).to_string()));
        let mut url = with_params(&self.join(path)?, Some(&first));
        let mut data: Vec<serde_json::Value> = Vec::new();
        let mut included: Vec<serde_json::Value> = Vec::new();
        let collection = url.path().to_string();
        let mut total = None;
        for _ in 0..crate::details::MAX_READ_PAGES {
            let document = self.read_value(url.clone()).await?;
            total = total.or(document
                .pointer("/meta/total_count")
                .and_then(serde_json::Value::as_u64));
            let page = document
                .get("data")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    PcoError::response("Planning Center returned an invalid response.")
                })?;
            data.extend(page.iter().cloned());
            if let Some(more) = document
                .get("included")
                .and_then(serde_json::Value::as_array)
            {
                included.extend(more.iter().cloned());
            }
            let next = document
                .pointer("/links/next")
                .and_then(serde_json::Value::as_str)
                .filter(|link| !link.is_empty())
                .map(str::to_string);
            if data.len() > cap {
                let seen = data.len();
                data.truncate(cap);
                return Ok((
                    data,
                    included,
                    Some(omission_note(seen, cap, total, next.is_some())),
                ));
            }
            match next {
                Some(link) => {
                    url = self.validated_next_url(&link)?;
                    if strict_collection && url.path() != collection {
                        return Err(PcoError::response(
                            "Planning Center changed collections while paging.",
                        ));
                    }
                }
                None => return Ok((data, included, None)),
            }
        }
        // Pages ran out before the list did.
        let note = omission_note(data.len(), data.len(), total, true);
        Ok((data, included, Some(note)))
    }

    async fn plan_details_read(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<crate::details::PlanDetails, PcoError> {
        use crate::details::*;
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        let base = format!("services/v2/service_types/{service_type_id}/plans/{plan_id}");
        let document = self.read_value(self.join(&base)?).await?;
        let plan = document
            .get("data")
            .and_then(parse_overview)
            .ok_or_else(|| {
                PcoError::response("Planning Center returned an invalid plan response.")
            })?;
        let (items, included, items_more) = self
            .read_pages(
                &format!("{base}/items"),
                vec![("include", "song,arrangement,item_notes".to_string())],
                MAX_ITEMS,
            )
            .await?;
        let mut truncated = items_more;
        let mut unavailable = Vec::new();
        let times = match self
            .read_pages(
                &format!("{base}/plan_times"),
                vec![("order", "starts_at".to_string())],
                MAX_TIMES,
            )
            .await
        {
            Ok((data, _, more)) => {
                truncated |= more;
                parse_times(&data)
            }
            Err(error) if hidden(&error) => {
                unavailable.push("times");
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        let notes = match self
            .read_pages(&format!("{base}/notes"), Vec::new(), MAX_PLAN_NOTES)
            .await
        {
            Ok((data, _, more)) => {
                truncated |= more;
                parse_plan_notes(&data)
            }
            Err(error) if hidden(&error) => {
                unavailable.push("notes");
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        Ok(PlanDetails {
            plan,
            times,
            items: parse_items(&items, &included),
            notes,
            truncated,
            unavailable,
        })
    }

    async fn plan_team_read(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<crate::details::TeamRead, PcoError> {
        use crate::details::*;
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        let (data, included, more) = self
            .read_pages(
                &format!(
                    "services/v2/service_types/{service_type_id}/plans/{plan_id}/team_members"
                ),
                vec![("include", "team".to_string())],
                MAX_TEAM,
            )
            .await?;
        Ok(TeamRead {
            members: parse_team(&data, &included),
            truncated: more,
        })
    }

    async fn song_read(&self, song_id: &str) -> Result<crate::details::SongDetails, PcoError> {
        use crate::details::*;
        Self::validate_identifier(song_id, "song")?;
        let base = format!("services/v2/songs/{song_id}");
        let document = self.read_value(self.join(&base)?).await?;
        let song = document.get("data").and_then(parse_song).ok_or_else(|| {
            PcoError::response("Planning Center returned an invalid song response.")
        })?;
        let mut truncated = false;
        let mut unavailable = Vec::new();
        let arrangements = match self
            .read_pages(
                &format!("{base}/arrangements"),
                Vec::new(),
                MAX_ARRANGEMENTS,
            )
            .await
        {
            Ok((data, _, more)) => {
                truncated |= more;
                parse_arrangements(&data)
            }
            Err(error) if hidden(&error) => {
                unavailable.push("arrangements");
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        let attachments = match self
            .read_pages(&format!("{base}/attachments"), Vec::new(), MAX_ATTACHMENTS)
            .await
        {
            Ok((data, _, more)) => {
                truncated |= more;
                parse_attachments(&data)
            }
            Err(error) if hidden(&error) => {
                unavailable.push("attachments");
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        Ok(SongDetails {
            song,
            arrangements,
            attachments,
            truncated,
            unavailable,
        })
    }

    // ---- collections -----------------------------------------------------------------------------

    async fn get_collection<T>(
        &self,
        request_path: &str,
        params: Vec<(&'static str, String)>,
        resource_label: &str,
    ) -> Result<Vec<T>, PcoError>
    where
        T: DeserializeOwned + Resource,
    {
        let collection = request_path.to_string();
        let mut request_url = self.join(request_path)?;
        let mut explicit_params: Option<Vec<(&'static str, String)>> = Some(params.clone());
        let mut resources: Vec<T> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for _page in 0..MAX_PAGES {
            let target = with_params(&request_url, explicit_params.as_deref());
            let key = target.to_string();
            if !seen.insert(key) {
                return Err(PcoError::response(
                    "Planning Center returned a repeated pagination request.",
                ));
            }
            let offset = request_offset(&request_url, explicit_params.as_deref())?;
            let document: CollectionDocument<T> =
                self.get_collection_page(target, resource_label).await?;
            let count = document.data.len();
            let next_link = document.links.next.clone().filter(|link| !link.is_empty());
            let next_offset_meta = document.meta.next.as_ref().map(|n| n.offset);
            let total_count = document.meta.total_count;
            resources.extend(document.data);
            if let Some(link) = next_link {
                request_url = self.validated_next_url(&link)?;
                explicit_params = None;
                continue;
            }
            let next_offset = match next_offset_meta {
                Some(next) => Some(next),
                None if total_count.is_some_and(|total| (offset + count as u64) < total)
                    || count == MAX_PAGE_SIZE =>
                {
                    Some(offset + count as u64)
                }
                None => None,
            };
            let Some(next_offset) = next_offset else {
                return Ok(resources);
            };
            if next_offset <= offset {
                return Err(PcoError::response(
                    "Planning Center returned a non-advancing pagination offset.",
                ));
            }
            request_url = self.join(&collection)?;
            let mut next_params: Vec<(&'static str, String)> = params
                .iter()
                .filter(|(k, _)| *k != "per_page" && *k != "offset")
                .cloned()
                .collect();
            next_params.push(("per_page", MAX_PAGE_SIZE.to_string()));
            next_params.push(("offset", next_offset.to_string()));
            explicit_params = Some(next_params);
        }
        Err(PcoError::response(
            "Planning Center pagination exceeded the safety limit.",
        ))
    }

    async fn get_collection_page<T>(
        &self,
        url: Url,
        resource_label: &str,
    ) -> Result<CollectionDocument<T>, PcoError>
    where
        T: DeserializeOwned + Resource,
    {
        let response = self
            .send_authorized(reqwest::Method::GET, url, None)
            .await
            .map_err(|failure| {
                failure.into_pco("Planning Center did not respond before the request timeout.")
            })?;
        let status = response.status().as_u16();
        match status {
            401 => {
                return Err(PcoError::Authentication(
                    "Planning Center rejected the configured application ID or secret.".into(),
                ))
            }
            403 => {
                return Err(PcoError::Permission(
                    "The Planning Center user cannot access the requested Services resource."
                        .into(),
                ))
            }
            429 => {
                return Err(PcoError::RateLimit {
                    retry_after_seconds: parse_retry_after(response.headers().get("retry-after")),
                })
            }
            s if !(200..300).contains(&s) => return Err(PcoError::Api { status: s }),
            _ => {}
        }
        let invalid = || {
            PcoError::Response(format!(
                "Planning Center returned an invalid {resource_label} response."
            ))
        };
        let bytes = response.bytes().await.map_err(|error| {
            if error.is_timeout() {
                PcoError::Timeout(
                    "Planning Center did not respond before the request timeout.".into(),
                )
            } else {
                invalid()
            }
        })?;
        let parsed: Result<CollectionDocument<T>, _> = serde_json::from_slice(&bytes);
        match parsed {
            Ok(document) if document.data.iter().all(Resource::valid) => Ok(document),
            _ => {
                // Never log bodies, validation inputs, messages or URLs: only the JSON field
                // path (field names and list positions) and a fixed reason word.
                let (field_path, reason) = describe_rejection::<T>(&bytes);
                tracing::warn!(
                    resource_kind = resource_label,
                    http_status = status,
                    field_path = field_path.as_str(),
                    reason,
                    "planning_center_response_validation_diagnostic"
                );
                Err(invalid())
            }
        }
    }

    fn validated_next_url(&self, value: &str) -> Result<Url, PcoError> {
        let url = self.base.join(value).map_err(|_| {
            PcoError::response("Planning Center returned an invalid pagination URL.")
        })?;
        let same_origin = url.scheme() == self.base.scheme()
            && url.host_str() == self.base.host_str()
            && url.port_or_known_default() == self.base.port_or_known_default();
        if !same_origin {
            return Err(PcoError::response(
                "Planning Center returned an unsafe pagination URL.",
            ));
        }
        Ok(url)
    }

    fn ensure_unique_ids<T: Resource>(resources: &[T], label: &str) -> Result<(), PcoError> {
        let ids: HashSet<&str> = resources.iter().map(Resource::resource_id).collect();
        if ids.len() != resources.len() {
            return Err(PcoError::Response(format!(
                "Planning Center returned duplicate {label}."
            )));
        }
        Ok(())
    }

    // ---- service types and plans -------------------------------------------------------------------

    async fn list_plans(
        &self,
        service_type_id: &str,
        target_date: NaiveDate,
        timezone: Tz,
        lookahead_days: i64,
    ) -> Result<Vec<PlanResource>, PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        let start = local_midnight(target_date, timezone);
        let end = local_midnight(target_date + Duration::days(lookahead_days + 1), timezone);
        let resources: Vec<PlanResource> = self
            .get_collection(
                &format!("services/v2/service_types/{service_type_id}/plans"),
                vec![
                    ("filter", "after,before".to_string()),
                    ("after", utc_parameter(start - Duration::seconds(1))),
                    ("before", utc_parameter(end)),
                    ("order", "sort_date".to_string()),
                    ("per_page", MAX_PAGE_SIZE.to_string()),
                    ("offset", "0".to_string()),
                ],
                "plan",
            )
            .await?;
        Self::ensure_unique_ids(&resources, "plans")?;
        Ok(resources)
    }

    async fn list_plan_times(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<Vec<PlanTimeResource>, PcoError> {
        Self::validate_identifier(plan_id, "plan")?;
        let resources: Vec<PlanTimeResource> = self
            .get_collection(
                &format!("services/v2/service_types/{service_type_id}/plans/{plan_id}/plan_times"),
                vec![
                    ("where[time_type]", "service".to_string()),
                    ("order", "starts_at".to_string()),
                    ("per_page", MAX_PAGE_SIZE.to_string()),
                    ("offset", "0".to_string()),
                ],
                "plan time",
            )
            .await?;
        Self::ensure_unique_ids(&resources, "plan times")?;
        Ok(resources)
    }

    async fn list_items(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<Vec<ItemResource>, PcoError> {
        let resources: Vec<ItemResource> = self
            .get_collection(
                &format!("services/v2/service_types/{service_type_id}/plans/{plan_id}/items"),
                vec![
                    ("include", "song".to_string()),
                    ("per_page", MAX_PAGE_SIZE.to_string()),
                    ("offset", "0".to_string()),
                ],
                "plan item",
            )
            .await?;
        Self::ensure_unique_ids(&resources, "plan items")?;
        Ok(resources)
    }

    /// The plans of one service type in a date range, dated by `sort_date`.
    async fn upcoming_for_service_type(
        &self,
        service_type: &ServiceType,
        from: NaiveDate,
        days: i64,
        timezone: Tz,
    ) -> Result<Vec<PlanCandidate>, PcoError> {
        let until = from + Duration::days(days);
        let plans = self
            .list_plans(&service_type.id, from, timezone, days)
            .await?;
        let mut found = Vec::new();
        for plan in &plans {
            // A sort date at exactly 00:00 UTC is a date without a time; in a western zone it
            // would read as the day before, so such a plan is dated by its service times.
            let sort_time = plan
                .attributes
                .sort_date
                .filter(|t| t.with_timezone(&chrono::Utc).time() != chrono::NaiveTime::MIN);
            let times: Vec<DateTime<FixedOffset>> = match sort_time {
                Some(t) => vec![t.with_timezone(&timezone).fixed_offset()],
                None => {
                    let plan_times = self.list_plan_times(&service_type.id, &plan.id).await?;
                    matching_service_times(&plan_times, from, until, timezone)
                }
            };
            let Some(first) = times.first() else {
                continue;
            };
            let date = first.date_naive();
            if date < from || date > until {
                continue;
            }
            found.push(PlanCandidate {
                id: plan.id.clone(),
                title: plan_title(plan),
                service_type_id: service_type.id.clone(),
                service_type_name: service_type.name.clone(),
                target_date: date,
                service_times: times
                    .iter()
                    .copied()
                    .filter(|t| t.date_naive() == date)
                    .collect(),
            });
        }
        Ok(found)
    }

    async fn plan_candidates_for_date(
        &self,
        service_type: &ServiceType,
        target_date: NaiveDate,
        timezone_name: &str,
        lookahead_days: i64,
    ) -> Result<Vec<PlanCandidate>, PcoError> {
        if !(0..=365).contains(&lookahead_days) {
            return Err(PcoError::configuration(
                "The Planning Center plan lookahead must be between 0 and 365 days.",
            ));
        }
        let timezone = parse_timezone(timezone_name)?;
        let search_end = target_date + Duration::days(lookahead_days);
        let plans = self
            .list_plans(&service_type.id, target_date, timezone, lookahead_days)
            .await?;
        let mut candidates = Vec::new();
        for plan in &plans {
            let plan_times = self.list_plan_times(&service_type.id, &plan.id).await?;
            let matching = matching_service_times(&plan_times, target_date, search_end, timezone);
            let Some(first) = matching.first() else {
                continue;
            };
            let candidate_date = first.date_naive();
            candidates.push(PlanCandidate {
                id: plan.id.clone(),
                title: plan_title(plan),
                service_type_id: service_type.id.clone(),
                service_type_name: service_type.name.clone(),
                target_date: candidate_date,
                service_times: matching
                    .iter()
                    .copied()
                    .filter(|t| t.date_naive() == candidate_date)
                    .collect(),
            });
        }
        Ok(candidates)
    }

    async fn resolve_plan_candidates(
        &self,
        mut candidates: Vec<PlanCandidate>,
        service_types_by_id: &[(String, ServiceType)],
        target_date: NaiveDate,
        selected_plan_id: Option<&str>,
        not_found_service_type: Option<&ServiceType>,
    ) -> Result<PlanDiscoveryResult, PcoError> {
        if let Some(id) = selected_plan_id {
            Self::validate_identifier(id, "selected plan")?;
        }
        if let Some(nearest) = candidates.iter().map(|c| c.target_date).min() {
            candidates.retain(|c| c.target_date == nearest);
        }
        candidates.sort_by(|a, b| {
            (a.service_times[0], a.id.as_str()).cmp(&(b.service_times[0], b.id.as_str()))
        });
        if candidates.is_empty() {
            return Ok(PlanDiscoveryResult::NotFound {
                service_type: not_found_service_type.cloned(),
                target_date,
            });
        }
        let candidate_date = candidates[0].target_date;
        let selected = match selected_plan_id {
            Some(id) => match candidates.iter().find(|c| c.id == id) {
                Some(found) => found.clone(),
                None => {
                    return Err(PcoError::PlanSelection(
                        "The selected Planning Center plan does not match a candidate on the \
                         nearest available service date."
                            .into(),
                    ))
                }
            },
            None if candidates.len() > 1 => {
                return Ok(PlanDiscoveryResult::Ambiguous {
                    service_type: not_found_service_type.cloned(),
                    target_date: candidate_date,
                    candidates,
                })
            }
            None => candidates[0].clone(),
        };
        let service_type = service_types_by_id
            .iter()
            .find(|(id, _)| *id == selected.service_type_id)
            .map(|(_, value)| value)
            .ok_or_else(|| PcoError::Unexpected("unknown service type".into()))?;
        let items = self.list_items(&service_type.id, &selected.id).await?;
        let (songs, skipped_items) = extract_songs(&items);
        let plan = ServicePlan {
            id: selected.id.clone(),
            title: selected.title.clone(),
            date: selected.target_date,
            service_type: service_type.name.clone(),
            service_type_id: Some(service_type.id.clone()),
            service_times: selected
                .service_times
                .iter()
                .map(|t| t.format("%H:%M").to_string())
                .collect(),
            duration_source: DURATION_SOURCE.to_string(),
            songs,
        };
        Ok(PlanDiscoveryResult::Loaded {
            candidate: selected,
            plan,
            skipped_items,
        })
    }
}

#[async_trait]
impl PcoApi for PcoClient {
    async fn list_service_types(&self) -> Result<Vec<ServiceType>, PcoError> {
        let resources: Vec<ServiceTypeResource> = self
            .get_collection(
                SERVICE_TYPES_PATH,
                vec![
                    ("order", "sequence".to_string()),
                    ("per_page", MAX_PAGE_SIZE.to_string()),
                    ("offset", "0".to_string()),
                ],
                "service type",
            )
            .await?;
        Self::ensure_unique_ids(&resources, "service types")?;
        Ok(resources
            .into_iter()
            .map(|r| ServiceType {
                id: r.id,
                name: r.attributes.name,
                sequence: u32::try_from(r.attributes.sequence).unwrap_or(u32::MAX),
                archived: r.attributes.archived_at.is_some() || r.attributes.deleted_at.is_some(),
            })
            .collect())
    }

    async fn load_plan_for_date(
        &self,
        service_type: &ServiceType,
        target_date: NaiveDate,
        timezone_name: &str,
        selected_plan_id: Option<&str>,
        lookahead_days: i64,
    ) -> Result<PlanDiscoveryResult, PcoError> {
        let candidates = self
            .plan_candidates_for_date(service_type, target_date, timezone_name, lookahead_days)
            .await?;
        self.resolve_plan_candidates(
            candidates,
            &[(service_type.id.clone(), service_type.clone())],
            target_date,
            selected_plan_id,
            Some(service_type),
        )
        .await
    }

    /// One service type's failure must not discard every other service type's valid candidates;
    /// only when every type fails is the first failure raised.
    async fn load_plan_for_service_types(
        &self,
        service_types: &[ServiceType],
        target_date: NaiveDate,
        timezone_name: &str,
        selected_plan_id: Option<&str>,
        lookahead_days: i64,
    ) -> Result<PlanDiscoveryResult, PcoError> {
        let mut candidates = Vec::new();
        let mut failures: Vec<PcoError> = Vec::new();
        for service_type in service_types {
            match self
                .plan_candidates_for_date(service_type, target_date, timezone_name, lookahead_days)
                .await
            {
                Ok(found) => candidates.extend(found),
                Err(error) if error.is_planning_center_error() => {
                    tracing::warn!(
                        exception_type = error.type_name(),
                        http_status = error.http_status(),
                        "planning_center_service_type_load_failed"
                    );
                    failures.push(error);
                }
                Err(error) => return Err(error),
            }
        }
        if !failures.is_empty() && failures.len() == service_types.len() {
            return Err(failures.remove(0));
        }
        let by_id: Vec<(String, ServiceType)> = service_types
            .iter()
            .map(|s| (s.id.clone(), s.clone()))
            .collect();
        self.resolve_plan_candidates(candidates, &by_id, target_date, selected_plan_id, None)
            .await
    }

    async fn resolve_selected_plan(
        &self,
        candidates: &[PlanCandidate],
        service_types: &[ServiceType],
        target_date: NaiveDate,
        selected_plan_id: &str,
    ) -> Result<PlanDiscoveryResult, PcoError> {
        let by_id: Vec<(String, ServiceType)> = service_types
            .iter()
            .map(|s| (s.id.clone(), s.clone()))
            .collect();
        self.resolve_plan_candidates(
            candidates.to_vec(),
            &by_id,
            target_date,
            Some(selected_plan_id),
            None,
        )
        .await
    }

    async fn list_upcoming_plans(
        &self,
        service_types: &[ServiceType],
        from: NaiveDate,
        days: i64,
        timezone_name: &str,
    ) -> Result<Vec<PlanCandidate>, PcoError> {
        if !(0..=365).contains(&days) {
            return Err(PcoError::configuration(
                "The Planning Center plan lookahead must be between 0 and 365 days.",
            ));
        }
        let timezone = parse_timezone(timezone_name)?;
        let mut found = Vec::new();
        let mut failures: Vec<PcoError> = Vec::new();
        for service_type in service_types {
            match self
                .upcoming_for_service_type(service_type, from, days, timezone)
                .await
            {
                Ok(plans) => found.extend(plans),
                Err(error) if error.is_planning_center_error() => {
                    tracing::warn!(
                        exception_type = error.type_name(),
                        http_status = error.http_status(),
                        "planning_center_service_type_list_failed"
                    );
                    failures.push(error);
                }
                Err(error) => return Err(error),
            }
        }
        if !failures.is_empty() && failures.len() == service_types.len() {
            return Err(failures.remove(0));
        }
        Ok(found)
    }

    async fn get_plan_item(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
    ) -> Result<ItemResource, PcoError> {
        let path = Self::item_path(service_type_id, plan_id, item_id)?;
        self.length_request(reqwest::Method::GET, &path, None, None, &|| true)
            .await
    }

    async fn update_plan_item_length(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
        length: i64,
        expected_length: Option<i64>,
        write_allowed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<ItemResource, PcoError> {
        if !(0..=86_400).contains(&length) {
            return Err(PcoError::configuration("Invalid plan item length."));
        }
        let path = Self::item_path(service_type_id, plan_id, item_id)?;
        self.length_request(
            reqwest::Method::PATCH,
            &path,
            Some(length),
            expected_length,
            write_allowed,
        )
        .await
    }

    async fn list_plan_items(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<Vec<ItemResource>, PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        self.list_items(service_type_id, plan_id).await
    }

    async fn reorder_plan_items(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_ids: &[String],
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        for id in item_ids {
            Self::validate_identifier(id, "item")?;
        }
        let body = serde_json::json!({"data": {"type": "PlanItemReorder",
            "attributes": {"sequence": item_ids}}});
        self.write_post(
            &format!("services/v2/service_types/{service_type_id}/plans/{plan_id}/item_reorder"),
            &body,
            write_allowed,
        )
        .await
        .map(|_| ())
    }

    async fn create_plan_item(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item: &NewPlanItem,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<ItemResource, PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        let mut attributes = serde_json::Map::new();
        match &item.kind {
            NewItemKind::Header => {
                attributes.insert("title".into(), item.title.clone().into());
                attributes.insert("item_type".into(), "header".into());
            }
            NewItemKind::Plain => {
                attributes.insert("title".into(), item.title.clone().into());
            }
            NewItemKind::Song {
                song_id,
                arrangement_id,
            } => {
                Self::validate_identifier(song_id, "song")?;
                attributes.insert("song_id".into(), song_id.clone().into());
                if let Some(arrangement) = arrangement_id {
                    Self::validate_identifier(arrangement, "arrangement")?;
                    attributes.insert("arrangement_id".into(), arrangement.clone().into());
                }
            }
        }
        if let Some(length) = item.length {
            if !(0..=86_400).contains(&length) {
                return Err(PcoError::configuration("Invalid plan item length."));
            }
            attributes.insert("length".into(), length.into());
        }
        let body = serde_json::json!({"data": {"type": "Item", "attributes": attributes}});
        let bytes = self
            .write_post(
                &format!("services/v2/service_types/{service_type_id}/plans/{plan_id}/items"),
                &body,
                write_allowed,
            )
            .await?;
        let invalid = || PcoError::response("Planning Center returned an invalid item response.");
        let document: ItemDocument = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if !document.data.valid() {
            return Err(invalid());
        }
        Ok(document.data)
    }

    async fn read_item_fields(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<Vec<crate::item_fields::ItemFields>, PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        Self::validate_identifier(plan_id, "plan")?;
        let path = format!("services/v2/service_types/{service_type_id}/plans/{plan_id}/items");
        let (data, included, more) = self
            .read_pages(
                &path,
                vec![("include", "item_notes".to_string())],
                crate::order::MAX_ITEMS,
            )
            .await?;
        if more {
            return Err(PcoError::response(
                "This plan has more items than StagePilot reads at once.",
            ));
        }
        Ok(crate::item_fields::parse_item_fields(&data, &included))
    }

    async fn list_item_note_categories(
        &self,
        service_type_id: &str,
    ) -> Result<Vec<crate::item_fields::NoteCategory>, PcoError> {
        Self::validate_identifier(service_type_id, "service type")?;
        let (data, _, _) = self
            .read_pages(
                &format!("services/v2/service_types/{service_type_id}/item_note_categories"),
                Vec::new(),
                100,
            )
            .await?;
        Ok(crate::item_fields::parse_categories(&data))
    }

    async fn patch_plan_item(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
        patch: &crate::item_fields::ItemPatch,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        let path = Self::item_path(service_type_id, plan_id, item_id)?;
        let mut attributes = serde_json::Map::new();
        if let Some(text) = &patch.description {
            if text.chars().count() > crate::item_fields::MAX_DESCRIPTION {
                return Err(PcoError::configuration("The description is too long."));
            }
            attributes.insert("description".into(), text.clone().into());
        }
        if let Some(key) = &patch.key_id {
            Self::validate_identifier(key, "key")?;
            attributes.insert("key_id".into(), key.clone().into());
        }
        if let Some(title) = &patch.title {
            let text = title.trim();
            if text.is_empty() || text.chars().count() > crate::item_fields::MAX_TITLE {
                return Err(PcoError::configuration("The name is empty or too long."));
            }
            attributes.insert("title".into(), text.into());
        }
        if attributes.len() != 1 {
            return Err(PcoError::configuration(
                "An item change names exactly one field.",
            ));
        }
        let body = serde_json::json!({"data": {"type": "Item", "attributes": attributes}});
        self.write_json(reqwest::Method::PATCH, &path, &body, write_allowed)
            .await
            .map(|_| ())
    }

    async fn create_item_note(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
        category_id: &str,
        content: &str,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<String, PcoError> {
        let path = format!(
            "{}/item_notes",
            Self::item_path(service_type_id, plan_id, item_id)?
        );
        Self::validate_identifier(category_id, "note category")?;
        if content.chars().count() > crate::item_fields::MAX_NOTE {
            return Err(PcoError::configuration("The note is too long."));
        }
        let body = serde_json::json!({"data": {"type": "ItemNote", "attributes": {
            "content": content, "item_note_category_id": category_id}}});
        let bytes = self
            .write_json(reqwest::Method::POST, &path, &body, write_allowed)
            .await?;
        let invalid = || PcoError::response("Planning Center returned an invalid note response.");
        let document: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let id = crate::details::id_of(&document["data"]).ok_or_else(invalid)?;
        Self::validate_identifier(&id, "note")?;
        Ok(id)
    }

    async fn update_item_note(
        &self,
        service_type_id: &str,
        plan_id: &str,
        item_id: &str,
        note_id: &str,
        content: &str,
        write_allowed: &(dyn Fn() -> Result<(), String> + Send + Sync),
    ) -> Result<(), PcoError> {
        Self::validate_identifier(note_id, "note")?;
        let path = format!(
            "{}/item_notes/{note_id}",
            Self::item_path(service_type_id, plan_id, item_id)?
        );
        if content.chars().count() > crate::item_fields::MAX_NOTE {
            return Err(PcoError::configuration("The note is too long."));
        }
        let body =
            serde_json::json!({"data": {"type": "ItemNote", "attributes": {"content": content}}});
        self.write_json(reqwest::Method::PATCH, &path, &body, write_allowed)
            .await
            .map(|_| ())
    }

    async fn read_plan_details(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<crate::details::PlanDetails, PcoError> {
        self.plan_details_read(service_type_id, plan_id).await
    }

    async fn read_plan_team(
        &self,
        service_type_id: &str,
        plan_id: &str,
    ) -> Result<crate::details::TeamRead, PcoError> {
        self.plan_team_read(service_type_id, plan_id).await
    }

    async fn read_song(&self, song_id: &str) -> Result<crate::details::SongDetails, PcoError> {
        self.song_read(song_id).await
    }

    async fn read_song_arrangements(
        &self,
        song_id: &str,
    ) -> Result<crate::details::SongArrangements, PcoError> {
        use crate::details::*;
        Self::validate_identifier(song_id, "song")?;
        let base = format!("services/v2/songs/{song_id}");
        // Check visibility of the parent first, even if a child collection would answer 200.
        let song = self.read_value(self.join(&base)?).await?;
        let invalid = || PcoError::response("Planning Center returned an invalid song collection.");
        if song["data"]["type"] != "Song" || id_of(&song["data"]).as_deref() != Some(song_id) {
            return Err(invalid());
        }
        let (data, _, arrangements_note) = self
            .read_pages_counted(
                &format!("{base}/arrangements"),
                Vec::new(),
                MAX_ARRANGEMENTS,
                true,
            )
            .await?;
        let mut truncated = arrangements_note.is_some();
        let mut arrangements = Vec::new();
        let mut seen = HashSet::new();
        for entry in &data {
            let arrangement = parse_arrangements(std::slice::from_ref(entry))
                .pop()
                .ok_or_else(invalid)?;
            if entry["type"] != "Arrangement" || !seen.insert(arrangement.id.clone()) {
                return Err(invalid());
            }
            Self::validate_identifier(&arrangement.id, "arrangement")?;
            let omitted = sequence_omitted(entry);
            let sequence_note = (omitted > 0).then(|| format!("{omitted} more not shown"));
            let (keys, keys_note, keys_available) = match self
                .read_pages_counted(
                    &format!("{base}/arrangements/{}/keys", arrangement.id),
                    Vec::new(),
                    MAX_ARRANGEMENT_KEYS,
                    true,
                )
                .await
            {
                Ok((data, _, note)) => {
                    let mut keys = Vec::new();
                    let mut seen = HashSet::new();
                    for entry in &data {
                        let key = parse_key(entry).ok_or_else(invalid)?;
                        if entry["type"] != "Key" || !seen.insert(key.id.clone()) {
                            return Err(invalid());
                        }
                        Self::validate_identifier(&key.id, "key")?;
                        keys.push(key);
                    }
                    (keys, note, true)
                }
                Err(error) if hidden(&error) => (
                    vec![],
                    Some("Planning Center did not show the keys for this arrangement.".into()),
                    false,
                ),
                Err(error) => return Err(error),
            };
            truncated |= sequence_note.is_some() || (keys_available && keys_note.is_some());
            arrangements.push(ArrangementWithKeys {
                arrangement,
                sequence_note,
                keys,
                keys_available,
                keys_note,
            });
        }
        Ok(SongArrangements {
            song_id: song_id.into(),
            arrangements,
            arrangements_note,
            truncated,
        })
    }

    async fn close(&self) {}
}

type CountedPage = (
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
    Option<String>,
);

fn omission_note(seen: usize, shown: usize, total: Option<u64>, has_next: bool) -> String {
    match total.filter(|n| *n >= seen as u64 + u64::from(has_next)) {
        Some(n) => format!("{} more not shown", n - shown as u64),
        None if has_next => format!("At least {} more not shown", seen - shown + 1),
        None => format!("{} more not shown", seen - shown),
    }
}

/// A part Planning Center will not show to this connection (no permission, or not there).
fn hidden(error: &PcoError) -> bool {
    matches!(
        error,
        PcoError::Permission(_) | PcoError::Api { status: 404 }
    )
}

// ---- helpers (module level so tests can reach them) --------------------------------------------------

fn with_params(url: &Url, params: Option<&[(&'static str, String)]>) -> Url {
    let Some(params) = params else {
        return url.clone();
    };
    let mut merged = url.clone();
    // `copy_merge_params`: a name in `params` replaces the same name already in the URL.
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !params.iter().any(|(name, _)| *name == k))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    merged.set_query(None);
    {
        let mut pairs = merged.query_pairs_mut();
        for (k, v) in &existing {
            pairs.append_pair(k, v);
        }
        for (k, v) in params {
            pairs.append_pair(k, v);
        }
    }
    merged
}

fn request_offset(url: &Url, params: Option<&[(&'static str, String)]>) -> Result<u64, PcoError> {
    let invalid = || PcoError::response("Planning Center returned an invalid pagination offset.");
    let raw = match params {
        Some(params) => params
            .iter()
            .find(|(k, _)| *k == "offset")
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| "0".to_string()),
        None => url
            .query_pairs()
            .find(|(k, _)| k == "offset")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_else(|| "0".to_string()),
    };
    raw.trim()
        .parse::<i64>()
        .map_err(|_| invalid())
        .and_then(|v| u64::try_from(v).map_err(|_| invalid()))
}

/// `Retry-After` as non-negative integer seconds; anything else (including HTTP dates) is absent.
pub fn parse_retry_after(value: Option<&HeaderValue>) -> Option<u64> {
    let text = value?.to_str().ok()?;
    let parsed: i64 = text.trim().parse().ok()?;
    u64::try_from(parsed).ok()
}

pub fn parse_timezone(name: &str) -> Result<Tz, PcoError> {
    name.parse::<Tz>()
        .map_err(|_| PcoError::configuration("The configured Planning Center timezone is invalid."))
}

fn local_midnight(date: NaiveDate, timezone: Tz) -> DateTime<Utc> {
    let naive = date.and_time(NaiveTime::MIN);
    match timezone.from_local_datetime(&naive) {
        chrono::LocalResult::Single(t) => t.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        // A nonexistent local midnight (a DST gap at 00:00): read it with the offset in force
        // just before the gap, which is what zoneinfo's `fold=0` does.
        chrono::LocalResult::None => {
            let before = naive - Duration::hours(3);
            let offset = match timezone.from_local_datetime(&before) {
                chrono::LocalResult::Single(t) => t.offset().fix(),
                chrono::LocalResult::Ambiguous(first, _) => first.offset().fix(),
                chrono::LocalResult::None => utc_offset(),
            };
            offset
                .from_local_datetime(&naive)
                .single()
                .map(|t| t.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive))
        }
    }
}

fn utc_offset() -> FixedOffset {
    FixedOffset::east_opt(0).expect("zero is a valid UTC offset")
}

use chrono::Offset;

fn utc_parameter(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn plan_title(resource: &PlanResource) -> String {
    let title = resource.attributes.title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    let dates = resource.attributes.dates.trim();
    if !dates.is_empty() {
        return dates.to_string();
    }
    format!("Plan {}", resource.id)
}

/// Service times (in `timezone`) whose local date is within `[start_date, end_date]`, sorted.
pub fn matching_service_times(
    resources: &[PlanTimeResource],
    start_date: NaiveDate,
    end_date: NaiveDate,
    timezone: Tz,
) -> Vec<DateTime<FixedOffset>> {
    let mut matching: Vec<DateTime<FixedOffset>> = resources
        .iter()
        .filter(|r| r.attributes.time_type.to_lowercase() == "service")
        .map(|r| {
            r.attributes
                .starts_at
                .with_timezone(&timezone)
                .fixed_offset()
        })
        .filter(|t| start_date <= t.date_naive() && t.date_naive() <= end_date)
        .collect();
    matching.sort();
    matching
}

/// Ordered songs and the visible explanation for each skipped item.
pub fn extract_songs(resources: &[ItemResource]) -> (Vec<Song>, Vec<SkippedPlanItem>) {
    let mut ordered: Vec<(usize, &ItemResource)> = resources.iter().enumerate().collect();
    ordered.sort_by_key(|(index, r)| (r.attributes.sequence, *index));
    let mut songs: Vec<Song> = Vec::new();
    let mut skipped: Vec<SkippedPlanItem> = Vec::new();
    for (_, resource) in ordered {
        let attributes = &resource.attributes;
        let item_type = attributes.item_type.to_lowercase();
        let title = attributes.title.trim().to_string();
        let source_song = resource.relationships.song.data.as_ref();
        let reason = if item_type == "header" {
            Some(SkippedItemReason::Header)
        } else if item_type == "media" {
            Some(SkippedItemReason::Media)
        } else if item_type != "song" && source_song.is_none() {
            Some(SkippedItemReason::NotSong)
        } else if title.is_empty() {
            Some(SkippedItemReason::MissingTitle)
        } else {
            None
        };
        let description = attributes
            .description
            .as_deref()
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty());
        let length = attributes
            .length
            .map(|l| u32::try_from(l).unwrap_or(u32::MAX));
        let sequence = u32::try_from(attributes.sequence).unwrap_or(u32::MAX);
        if let Some(reason) = reason {
            skipped.push(SkippedPlanItem {
                item_id: resource.id.clone(),
                title: if title.is_empty() {
                    "(untitled)".to_string()
                } else {
                    title
                },
                description,
                item_type: attributes.item_type.clone(),
                sequence,
                duration_seconds: length,
                reason,
            });
            continue;
        }
        let mut song = Song::new(&resource.id, &title, length, songs.len() as u32 + 1);
        song.service_sequence = Some(sequence);
        song.is_generic = source_song.is_none();
        song.source_song_id = source_song.map(|s| s.id.clone());
        song.description = description;
        song.key_name = attributes.key_name.clone();
        songs.push(song);
    }
    (songs, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rejection_diagnostic_names_the_field_and_never_a_value() {
        let secret = "Sunday Worship SECRET-TITLE";
        let wrong_type = format!(
            r#"{{"data":[{{"type":"Plan","id":"1","attributes":{{"title":7,"dates":"{secret}"}}}}]}}"#
        );
        let (path, reason) = describe_rejection::<PlanResource>(wrong_type.as_bytes());
        assert_eq!(
            (path.as_str(), reason),
            ("data[0].attributes.title", "wrong_type")
        );

        // Raw text in the wrong place must not be echoed through the reason either.
        let quoted = format!(r#"{{"data":[{{"type":"Plan","id":"{secret}","attributes":[]}}]}}"#);
        let (path, reason) = describe_rejection::<PlanResource>(quoted.as_bytes());
        assert!(
            !path.contains("SECRET") && !reason.contains("SECRET"),
            "{path} {reason}"
        );

        let missing = br#"{"data":[{"type":"Plan","id":"1"}]}"#;
        assert_eq!(
            describe_rejection::<PlanResource>(missing),
            ("data[0]".to_string(), "missing_field")
        );

        let invalid_constraint = br#"{"data":[{"type":"Other","id":"1","attributes":{}}]}"#;
        assert_eq!(
            describe_rejection::<PlanResource>(invalid_constraint),
            ("data[0]".to_string(), "constraint_failed")
        );
        assert_eq!(
            describe_rejection::<PlanResource>(b"{not json").1,
            "malformed_json"
        );
    }
}
