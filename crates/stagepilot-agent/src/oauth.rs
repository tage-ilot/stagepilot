//! OAuth 2.1 authorization server state for web AI apps (claude.ai, ChatGPT): public clients only,
//! dynamic registration (RFC 7591), authorization code + PKCE S256, rotating refresh tokens with reuse
//! detection. Pure logic over the agent database: no HTTP and no clock (every call is given `now`).
//!
//! Secrets (authorization codes, refresh tokens, access tokens) are random 32-byte values that are stored
//! as SHA-256 only and compared in constant time. A client app is never trusted: its name is untrusted text
//! and its redirect addresses must pass a strict grammar and an allow-list.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{
    registry::safe_text,
    store::Store,
    tokens::{random_secret, Scope, PREFIX},
};

/// An access token lives one hour.
pub const ACCESS_SECONDS: i64 = 60 * 60;
/// A refresh token chain lives 30 days from the moment the person said yes, however often it is rotated.
pub const REFRESH_SECONDS: i64 = 30 * 24 * 60 * 60;
pub const CODE_SECONDS: i64 = 60;
pub const REQUEST_SECONDS: i64 = 10 * 60;
pub const MAX_CLIENTS: i64 = 50;
pub const MAX_PENDING: i64 = 10;
pub const MAX_GRANTS: i64 = 32;
/// An honest retry of a refresh whose answer was lost: the same token again, this soon after it was rotated.
pub const REFRESH_GRACE_SECONDS: i64 = 10;
/// An app that registered but was never approved is forgotten after a day. ChatGPT registers when the person presses Create and
/// uses that registration when they press Connect, which can be hours later.
pub const UNUSED_CLIENT_SECONDS: i64 = 24 * 60 * 60;
const USED_CLIENT_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Used authorization codes are kept this long past their expiry, to notice a replay.
const CODE_MEMORY_SECONDS: i64 = 24 * 60 * 60;
/// The longest `state` an app may send. Gemini sends 1,155 characters; the whole sign-in address is capped at 4,096 (`QUERY_CAP`).
pub const MAX_STATE: usize = 2048;
pub const MAX_NAME: usize = 80;
pub const MAX_REDIRECT: usize = 200;
pub const MAX_EXTRA_REDIRECTS: usize = 5;
/// Gemini registers six addresses for one app (the live, sandbox and test relays, each in two forms).
pub const MAX_CLIENT_REDIRECTS: usize = 6;
const ALLOW_KEY: &str = "oauth_redirect_allow";
const SWITCH_KEY: &str = "web_ai";

const CLAUDE: &str = "https://claude.ai/api/mcp/auth_callback";
const CHATGPT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
/// Antigravity finishes every sign-in on its own page; Cursor's web agents do the same (the desktop apps use loopback).
const ANTIGRAVITY: &str = "https://antigravity.google/oauth-callback";
const CURSOR_WEB: &str = "https://www.cursor.com/agents/mcp/oauth/callback";

// ---- small helpers ---------------------------------------------------------------------------------------

fn random_hex(bytes: usize) -> Result<String, getrandom::Error> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw)?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// The PKCE S256 challenge of a verifier (RFC 7636).
pub fn s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A challenge is the base64url of a SHA-256: exactly 43 characters.
pub fn challenge_ok(challenge: &str) -> bool {
    challenge.len() == 43
        && URL_SAFE_NO_PAD
            .decode(challenge)
            .is_ok_and(|b| b.len() == 32)
}

/// RFC 7636: 43 to 128 unreserved characters.
pub fn verifier_ok(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn secret_ok(value: &str) -> bool {
    value.len() == 43 && URL_SAFE_NO_PAD.decode(value).is_ok_and(|b| b.len() == 32)
}

pub fn client_id_ok(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn request_id_ok(value: &str) -> bool {
    client_id_ok(value)
}

/// The app's name for itself: untrusted text. No control characters, no secrets, at most 80 characters.
pub fn clean_name(name: &str) -> String {
    let text: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let text = safe_text(text.trim());
    let text: String = text.chars().take(MAX_NAME).collect();
    if text.trim().is_empty() {
        "Unnamed app".into()
    } else {
        text
    }
}

// ---- redirect addresses ------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub https: bool,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
}

/// A deliberately tiny grammar instead of a general URL parser: ASCII letters, digits and `-._~/` only (plus
/// `:port`). No userinfo, query, fragment, percent-escapes, backslashes, `.`/`..` or empty path segments.
pub fn parse_redirect(uri: &str) -> Option<Redirect> {
    if uri.is_empty()
        || uri.len() > MAX_REDIRECT
        || !uri.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':')
        })
    {
        return None;
    }
    let (https, rest) = match (uri.strip_prefix("https://"), uri.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return None,
    };
    let (authority, tail) = rest.split_once('/')?;
    if tail.contains(':') {
        return None;
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host_ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
        && host
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'));
    if !host_ok {
        return None;
    }
    let port = match port {
        None => None,
        Some(p) => {
            if p.is_empty()
                || p.len() > 5
                || p.starts_with('0')
                || !p.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            Some(p.parse::<u16>().ok().filter(|p| *p > 0)?)
        }
    };
    let path = format!("/{tail}");
    if path != "/"
        && tail
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return None;
    }
    Some(Redirect {
        https,
        host: host.to_string(),
        port,
        path,
    })
}

fn loopback(r: &Redirect) -> bool {
    !r.https && matches!(r.host.as_str(), "localhost" | "127.0.0.1")
}

/// `https://chatgpt.com/connector/oauth/{callback_id}`: a short id of letters, digits, `_` and `-`.
fn chatgpt_callback(r: &Redirect) -> bool {
    r.https
        && r.host == "chatgpt.com"
        && r.port.is_none()
        && r.path.strip_prefix("/connector/oauth/").is_some_and(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

/// Google's relay for a custom app in Gemini: `https://oauth-redirect[-sandbox|-test].googleusercontent.com/{r|a}/user_bound_custom-mcp-{id}`.
fn gemini_callback(r: &Redirect) -> bool {
    r.https
        && r.port.is_none()
        && matches!(
            r.host.as_str(),
            "oauth-redirect.googleusercontent.com"
                | "oauth-redirect-sandbox.googleusercontent.com"
                | "oauth-redirect-test.googleusercontent.com"
        )
        && r.path
            .strip_prefix("/r/")
            .or_else(|| r.path.strip_prefix("/a/"))
            .and_then(|id| id.strip_prefix("user_bound_custom-mcp-"))
            .is_some_and(|id| {
                (1..=100).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
}

/// May an app register this redirect address? The known apps, a loopback address (any port), or an
/// exact address a person added.
pub fn allowed_redirect(uri: &str, extras: &[String]) -> bool {
    let Some(r) = parse_redirect(uri) else {
        return false;
    };
    if uri == CLAUDE
        || uri == CHATGPT
        || uri == ANTIGRAVITY
        || uri == CURSOR_WEB
        || loopback(&r)
        || chatgpt_callback(&r)
        || gemini_callback(&r)
    {
        return true;
    }
    extras.iter().any(|extra| extra == uri)
}

/// An address a person may add: exact `https://` with a real host, nothing else.
pub fn valid_extra(uri: &str) -> bool {
    parse_redirect(uri).is_some_and(|r| r.https && r.host.contains('.'))
}

/// The registered address must equal the requested one exactly; a loopback address matches on any port.
pub fn redirect_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return parse_redirect(requested).is_some();
    }
    match (parse_redirect(registered), parse_redirect(requested)) {
        (Some(a), Some(b)) => loopback(&a) && loopback(&b) && a.host == b.host && a.path == b.path,
        _ => false,
    }
}

/// Which well-known app this address belongs to (exact match only), for the consent screen.
pub fn known_app(uri: &str) -> Option<&'static str> {
    if uri == CLAUDE {
        Some("Claude")
    } else if uri == CHATGPT || parse_redirect(uri).is_some_and(|r| chatgpt_callback(&r)) {
        Some("ChatGPT")
    } else if parse_redirect(uri).is_some_and(|r| gemini_callback(&r)) {
        Some("Gemini")
    } else if uri == ANTIGRAVITY {
        Some("Antigravity")
    } else if uri == CURSOR_WEB {
        Some("Cursor")
    } else {
        None
    }
}

// ---- storage ---------------------------------------------------------------------------------------------

pub(crate) fn migrate_v6(tx: &Connection) -> rusqlite::Result<()> {
    // Additive only. Existing tokens become `manual`, not usable from the internet.
    tx.execute_batch(
        "ALTER TABLE tokens ADD COLUMN source TEXT NOT NULL DEFAULT 'manual' CHECK(source IN ('manual','oauth'));
         ALTER TABLE tokens ADD COLUMN client_name TEXT;
         ALTER TABLE tokens ADD COLUMN remote_ok INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE tokens ADD COLUMN grant_id INTEGER;
         CREATE TABLE oauth_clients (pk INTEGER PRIMARY KEY, client_id TEXT NOT NULL UNIQUE CHECK(length(client_id)=32),
           name TEXT NOT NULL, redirect_uris TEXT NOT NULL, created_at INTEGER NOT NULL, used_at INTEGER);
         CREATE TABLE oauth_requests (id TEXT PRIMARY KEY CHECK(length(id)=32), client_pk INTEGER NOT NULL,
           redirect_uri TEXT NOT NULL, code_challenge TEXT NOT NULL, resource TEXT,
           scope TEXT NOT NULL CHECK(scope IN ('read','propose')), state TEXT, issuer TEXT NOT NULL, created_at INTEGER NOT NULL,
           expires_at INTEGER NOT NULL, decided INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX oauth_requests_expiry ON oauth_requests(expires_at);
         CREATE TABLE oauth_codes (hash BLOB PRIMARY KEY CHECK(length(hash)=32), client_pk INTEGER NOT NULL,
           redirect_uri TEXT NOT NULL, code_challenge TEXT NOT NULL, resource TEXT,
           scope TEXT NOT NULL CHECK(scope IN ('read','propose')), user_id TEXT NOT NULL,
           created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, used_at INTEGER, grant_id INTEGER);
         CREATE TABLE oauth_grants (id INTEGER PRIMARY KEY, client_pk INTEGER NOT NULL,
           scope TEXT NOT NULL CHECK(scope IN ('read','propose')), user_id TEXT NOT NULL,
           created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, revoked_at INTEGER);
         CREATE TABLE oauth_refresh (hash BLOB PRIMARY KEY CHECK(length(hash)=32), grant_id INTEGER NOT NULL,
           created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, rotated_at INTEGER);
         CREATE INDEX oauth_refresh_grant ON oauth_refresh(grant_id);
         INSERT INTO schema_version VALUES (6);",
    )
}

/// End a connection: its grant, its access token and its whole refresh family. Safe to repeat.
pub(crate) fn revoke_grant(tx: &Connection, grant: i64, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE oauth_grants SET revoked_at=?1 WHERE id=?2 AND revoked_at IS NULL",
        params![now, grant],
    )?;
    tx.execute(
        "UPDATE tokens SET revoked_at=?1 WHERE grant_id=?2 AND revoked_at IS NULL",
        params![now, grant],
    )?;
    tx.execute("DELETE FROM oauth_refresh WHERE grant_id=?1", [grant])?;
    Ok(())
}

/// Hourly-or-sooner housekeeping: lapsed requests, codes, refresh rows and forgotten clients.
pub(crate) fn purge(tx: &Connection, now: i64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM oauth_requests WHERE expires_at<=?1", [now])?;
    tx.execute(
        "DELETE FROM oauth_codes WHERE expires_at<=?1",
        [now - CODE_MEMORY_SECONDS],
    )?;
    tx.execute("DELETE FROM oauth_refresh WHERE expires_at<=?1", [now])?;
    purge_clients(tx, now)
}

/// Never-used clients older than a day go; so do old clients that no longer have a live grant.
/// A client with a live grant or a waiting request is never touched.
fn purge_clients(tx: &Connection, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM oauth_clients WHERE
           ((used_at IS NULL AND created_at<=?1) OR (used_at IS NOT NULL AND used_at<=?2))
           AND pk NOT IN (SELECT client_pk FROM oauth_grants WHERE revoked_at IS NULL AND expires_at>?3)
           AND pk NOT IN (SELECT client_pk FROM oauth_requests WHERE expires_at>?3)
           AND pk NOT IN (SELECT client_pk FROM oauth_codes WHERE expires_at>?3)",
        params![now - UNUSED_CLIENT_SECONDS, now - USED_CLIENT_SECONDS, now],
    )?;
    tx.execute(
        "DELETE FROM oauth_grants WHERE client_pk NOT IN (SELECT pk FROM oauth_clients)",
        [],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Client {
    pub pk: i64,
    pub client_id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

/// Forget the oldest app that nobody ever approved, so a full table always has room for the app a person is adding now. An app
/// that was approved once, and one whose question is waiting for a person right now, are never taken. False when there is none.
fn drop_oldest_unapproved(tx: &Connection, now: i64) -> rusqlite::Result<bool> {
    let oldest: Option<i64> = tx
        .query_row(
            "SELECT pk FROM oauth_clients WHERE used_at IS NULL
               AND pk NOT IN (SELECT client_pk FROM oauth_requests WHERE decided=0 AND expires_at>?1)
               AND pk NOT IN (SELECT client_pk FROM oauth_grants)
               AND pk NOT IN (SELECT client_pk FROM oauth_codes)
             ORDER BY created_at, pk LIMIT 1",
            [now],
            |r| r.get(0),
        )
        .optional()?;
    let Some(pk) = oldest else {
        return Ok(false);
    };
    // Its answered or lapsed questions go too: a later app can get the same row number.
    tx.execute("DELETE FROM oauth_requests WHERE client_pk=?1", [pk])?;
    tx.execute("DELETE FROM oauth_clients WHERE pk=?1", [pk])?;
    Ok(true)
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegisterError {
    /// Every place is held by an app that was approved or is being approved.
    Full,
    Store,
}

impl From<rusqlite::Error> for RegisterError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    Busy,
    UnknownClient,
    Store,
}

impl From<rusqlite::Error> for StartError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecisionError {
    NotFound,
    Decided,
    Expired,
    Escalation,
    Full,
    Store,
}

impl From<rusqlite::Error> for DecisionError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TokenError {
    InvalidGrant,
    InvalidClient,
    Store,
}

impl From<rusqlite::Error> for TokenError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

#[derive(Debug)]
pub struct Registered {
    pub client_id: String,
    pub issued_at: i64,
    pub name: String,
}

/// What the consent screen shows. Only a request nobody has decided and that has not lapsed.
#[derive(Debug)]
pub struct PendingView {
    pub id: String,
    pub client_name: String,
    pub redirect_uri: String,
    pub scope: Scope,
    pub expires_at: i64,
}

#[derive(Debug)]
pub struct Decision {
    pub redirect_uri: String,
    pub state: Option<String>,
    /// The issuer the app was shown when it asked (`iss` in the answer).
    pub issuer: String,
    /// `Some` only when the person said yes.
    pub code: Option<String>,
}

pub struct CodeGrant<'a> {
    pub code: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub verifier: &'a str,
    pub resource: Option<&'a str>,
}

#[derive(Debug)]
pub struct Issued {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub scope: Scope,
    pub token_id: i64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub clients: i64,
    pub pending: i64,
    pub grants: i64,
}

/// A database as it was before web AI apps: no OAuth tables, no source/remote_ok columns on tokens (and so
/// before "Allow MCP actions" too: no `by_setting` column).
#[cfg(test)]
pub(crate) const OLDER_THAN_OAUTH: &str = "DROP TABLE connection_snapshots; DELETE FROM schema_version WHERE version=10;
    DROP TABLE order_snapshots; DELETE FROM schema_version WHERE version=9;
    DROP TABLE lights_snapshots; DELETE FROM schema_version WHERE version=8;
    ALTER TABLE proposals DROP COLUMN by_setting; DELETE FROM schema_version WHERE version=7;
    DROP TABLE oauth_clients; DROP TABLE oauth_requests; DROP TABLE oauth_codes; DROP TABLE oauth_grants; DROP TABLE oauth_refresh;
    ALTER TABLE tokens DROP COLUMN source; ALTER TABLE tokens DROP COLUMN client_name; ALTER TABLE tokens DROP COLUMN remote_ok; ALTER TABLE tokens DROP COLUMN grant_id;
    DELETE FROM agent_state WHERE key IN ('web_ai','oauth_redirect_allow');";

/// grant id, expiry, rotated-at, client, scope, revoked-at.
type RefreshRow = (i64, i64, Option<i64>, i64, String, Option<i64>);

fn scope_of(text: &str) -> rusqlite::Result<Scope> {
    match text {
        "read" => Ok(Scope::Read),
        "propose" => Ok(Scope::Propose),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn scope_word(scope: Scope) -> &'static str {
    match scope {
        Scope::Read => "read",
        Scope::Propose => "propose",
    }
}

impl Store {
    /// Dynamic client registration. `uris` were already checked by [`allowed_redirect`].
    pub fn oauth_register(
        &self,
        name: &str,
        uris: &[String],
        now: i64,
    ) -> Result<Registered, RegisterError> {
        let name = clean_name(name);
        let client_id = random_hex(16).map_err(|_| RegisterError::Store)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        purge_clients(&tx, now)?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM oauth_clients", [], |r| r.get(0))?;
        if count >= MAX_CLIENTS && !drop_oldest_unapproved(&tx, now)? {
            // The purge above is kept.
            tx.commit()?;
            return Err(RegisterError::Full);
        }
        tx.execute(
            "INSERT INTO oauth_clients(client_id,name,redirect_uris,created_at) VALUES (?1,?2,?3,?4)",
            params![
                client_id,
                name,
                serde_json::to_string(uris).map_err(|_| RegisterError::Store)?,
                now
            ],
        )?;
        tx.commit()?;
        Ok(Registered {
            client_id,
            issued_at: now,
            name,
        })
    }

    pub fn oauth_client(&self, client_id: &str) -> rusqlite::Result<Option<Client>> {
        if !client_id_ok(client_id) {
            return Ok(None);
        }
        let db = self.db();
        db.query_row(
            "SELECT pk,client_id,name,redirect_uris FROM oauth_clients WHERE client_id=?1",
            [client_id],
            |r| {
                let uris: String = r.get(3)?;
                Ok(Client {
                    pk: r.get(0)?,
                    client_id: r.get(1)?,
                    name: r.get(2)?,
                    redirect_uris: serde_json::from_str(&uris)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                })
            },
        )
        .optional()
    }

    /// A valid authorization request waits for a person. Returns the request id.
    #[allow(clippy::too_many_arguments)]
    pub fn oauth_start(
        &self,
        client_id: &str,
        redirect_uri: &str,
        challenge: &str,
        resource: Option<&str>,
        scope: Scope,
        state: Option<&str>,
        issuer: &str,
        now: i64,
    ) -> Result<String, StartError> {
        let id = random_hex(16).map_err(|_| StartError::Store)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Resolve the registration in the same transaction that creates the request. An app may
        // have been retired since the route checked its registered redirect.
        let client_pk: i64 = tx
            .query_row(
                "SELECT pk FROM oauth_clients WHERE client_id=?1",
                [client_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StartError::UnknownClient)?;
        tx.execute("DELETE FROM oauth_requests WHERE expires_at<=?1", [now])?;
        // One waiting question per app: a new one replaces the old (the old id then answers 404), so one
        // registered app can never hold all the places.
        tx.execute(
            "DELETE FROM oauth_requests WHERE client_pk=?1 AND decided=0",
            [client_pk],
        )?;
        let waiting: i64 = tx.query_row(
            "SELECT COUNT(*) FROM oauth_requests WHERE decided=0 AND expires_at>?1",
            [now],
            |r| r.get(0),
        )?;
        if waiting >= MAX_PENDING {
            tx.commit()?;
            return Err(StartError::Busy);
        }
        tx.execute(
            "INSERT INTO oauth_requests(id,client_pk,redirect_uri,code_challenge,resource,scope,state,issuer,created_at,expires_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                id,
                client_pk,
                redirect_uri,
                challenge,
                resource,
                scope_word(scope),
                state,
                issuer,
                now,
                now + REQUEST_SECONDS
            ],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn oauth_request(&self, id: &str, now: i64) -> rusqlite::Result<Option<PendingView>> {
        if !request_id_ok(id) {
            return Ok(None);
        }
        let db = self.db();
        db.query_row(
            "SELECT r.id,c.name,r.redirect_uri,r.scope,r.expires_at FROM oauth_requests r
             JOIN oauth_clients c ON c.pk=r.client_pk WHERE r.id=?1 AND r.decided=0 AND r.expires_at>?2",
            params![id, now],
            |r| {
                Ok(PendingView {
                    id: r.get(0)?,
                    client_name: r.get(1)?,
                    redirect_uri: r.get(2)?,
                    scope: scope_of(&r.get::<_, String>(3)?)?,
                    expires_at: r.get(4)?,
                })
            },
        )
        .optional()
    }

    /// A person decides, once. Saying yes with a lower scope than asked is allowed, a higher one never.
    pub fn oauth_decide(
        &self,
        id: &str,
        allow: bool,
        chosen: Option<Scope>,
        user: &str,
        now: i64,
    ) -> Result<Decision, DecisionError> {
        if !request_id_ok(id) {
            return Err(DecisionError::NotFound);
        }
        let code = random_secret().map_err(|_| DecisionError::Store)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        type Row = (
            i64,
            String,
            String,
            Option<String>,
            String,
            Option<String>,
            String,
            i64,
            i64,
        );
        let row: Option<Row> = tx
            .query_row(
                "SELECT client_pk,redirect_uri,code_challenge,resource,scope,state,issuer,expires_at,decided
                 FROM oauth_requests WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            client_pk,
            redirect_uri,
            challenge,
            resource,
            scope,
            state,
            issuer,
            expires_at,
            decided,
        )) = row
        else {
            return Err(DecisionError::NotFound);
        };
        if decided != 0 {
            return Err(DecisionError::Decided);
        }
        if expires_at <= now {
            return Err(DecisionError::Expired);
        }
        let requested = scope_of(&scope)?;
        let scope = chosen.unwrap_or(requested);
        if allow {
            if !requested.allows(scope) {
                return Err(DecisionError::Escalation);
            }
            let live: i64 = tx.query_row(
                "SELECT (SELECT COUNT(*) FROM oauth_grants WHERE revoked_at IS NULL AND expires_at>?1)
                      + (SELECT COUNT(*) FROM oauth_codes WHERE used_at IS NULL AND expires_at>?1)",
                [now],
                |r| r.get(0),
            )?;
            if live >= MAX_GRANTS {
                return Err(DecisionError::Full);
            }
        }
        if tx.execute(
            "UPDATE oauth_requests SET decided=1 WHERE id=?1 AND decided=0",
            [id],
        )? != 1
        {
            return Err(DecisionError::Decided);
        }
        let code = if allow {
            tx.execute(
                "INSERT INTO oauth_codes(hash,client_pk,redirect_uri,code_challenge,resource,scope,user_id,created_at,expires_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    digest(&code).as_slice(),
                    client_pk,
                    redirect_uri,
                    challenge,
                    resource,
                    scope_word(scope),
                    user,
                    now,
                    now + CODE_SECONDS
                ],
            )?;
            tx.execute(
                "UPDATE oauth_clients SET used_at=?1 WHERE pk=?2",
                params![now, client_pk],
            )?;
            Some(code)
        } else {
            None
        };
        tx.commit()?;
        Ok(Decision {
            redirect_uri,
            state,
            issuer,
            code,
        })
    }

    /// The authorization-code grant. The code is burned by the first try, right or wrong. A second use of a
    /// code that already produced a connection ends that connection.
    pub fn oauth_exchange(&self, g: &CodeGrant<'_>, now: i64) -> Result<Issued, TokenError> {
        let client = self
            .oauth_client(g.client_id)?
            .ok_or(TokenError::InvalidClient)?;
        if !secret_ok(g.code) {
            return Err(TokenError::InvalidGrant);
        }
        let hash = digest(g.code);
        let access = random_secret().map_err(|_| TokenError::Store)?;
        let refresh = random_secret().map_err(|_| TokenError::Store)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        type Row = (
            i64,
            String,
            String,
            Option<String>,
            String,
            String,
            i64,
            Option<i64>,
            Option<i64>,
        );
        let row: Option<Row> = tx
            .query_row(
                "SELECT client_pk,redirect_uri,code_challenge,resource,scope,user_id,expires_at,used_at,grant_id
                 FROM oauth_codes WHERE hash=?1",
                [hash.as_slice()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            client_pk,
            redirect_uri,
            challenge,
            resource,
            scope,
            user,
            expires_at,
            used_at,
            grant,
        )) = row
        else {
            return Err(TokenError::InvalidGrant);
        };
        if used_at.is_some() {
            if let Some(grant) = grant {
                revoke_grant(&tx, grant, now)?;
            }
            tx.commit()?;
            return Err(TokenError::InvalidGrant);
        }
        // Burn it first: a wrong verifier or redirect never gets a second guess.
        if tx.execute(
            "UPDATE oauth_codes SET used_at=?1 WHERE hash=?2 AND used_at IS NULL",
            params![now, hash.as_slice()],
        )? != 1
        {
            return Err(TokenError::InvalidGrant);
        }
        let verified = verifier_ok(g.verifier)
            && bool::from(s256(g.verifier).as_bytes().ct_eq(challenge.as_bytes()));
        let valid = expires_at > now
            && client_pk == client.pk
            && bool::from(redirect_uri.as_bytes().ct_eq(g.redirect_uri.as_bytes()))
            && verified
            // There is one resource (the MCP door); the route already checked that a sent one is that address.
            // An app that names it at only one of the two steps is fine; two different names are not.
            && g.resource.is_none_or(|sent| resource.as_deref().is_none_or(|bound| bound == sent));
        if !valid {
            tx.commit()?;
            return Err(TokenError::InvalidGrant);
        }
        let scope = scope_of(&scope)?;
        tx.execute(
            "INSERT INTO oauth_grants(client_pk,scope,user_id,created_at,expires_at) VALUES (?1,?2,?3,?4,?5)",
            params![client_pk, scope_word(scope), user, now, now + REFRESH_SECONDS],
        )?;
        let grant = tx.last_insert_rowid();
        let token_id = insert_token(&tx, &client, scope, &access, grant, now)?;
        tx.execute(
            "INSERT INTO oauth_refresh(hash,grant_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
            params![
                digest(&refresh).as_slice(),
                grant,
                now,
                now + REFRESH_SECONDS
            ],
        )?;
        tx.execute(
            "UPDATE oauth_codes SET grant_id=?1 WHERE hash=?2",
            params![grant, hash.as_slice()],
        )?;
        tx.commit()?;
        Ok(Issued {
            access_token: format!("{PREFIX}{access}"),
            refresh_token: refresh,
            expires_in: ACCESS_SECONDS,
            scope,
            token_id,
        })
    }

    /// The refresh grant: the token is single-use. Presenting one that was already rotated ends the connection.
    pub fn oauth_refresh(
        &self,
        refresh: &str,
        client_id: &str,
        now: i64,
    ) -> Result<Issued, TokenError> {
        let client = self
            .oauth_client(client_id)?
            .ok_or(TokenError::InvalidClient)?;
        if !secret_ok(refresh) {
            return Err(TokenError::InvalidGrant);
        }
        let hash = digest(refresh);
        let access = random_secret().map_err(|_| TokenError::Store)?;
        let next = random_secret().map_err(|_| TokenError::Store)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<RefreshRow> = tx
            .query_row(
                "SELECT f.grant_id,f.expires_at,f.rotated_at,g.client_pk,g.scope,g.revoked_at
                 FROM oauth_refresh f JOIN oauth_grants g ON g.id=f.grant_id WHERE f.hash=?1",
                [hash.as_slice()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((grant, expires_at, rotated_at, client_pk, scope, revoked_at)) = row else {
            return Err(TokenError::InvalidGrant);
        };
        if client_pk != client.pk {
            return Err(TokenError::InvalidGrant);
        }
        if let Some(rotated) = rotated_at {
            // An honest retry after a lost answer: the same client, within seconds, and the token that came
            // out of this rotation has not been used yet. Refuse it, but leave the connection alone.
            let within = (0..=REFRESH_GRACE_SECONDS).contains(&(now - rotated));
            let successor_unused = || -> rusqlite::Result<bool> {
                Ok(tx
                    .query_row(
                        "SELECT rotated_at IS NULL FROM oauth_refresh WHERE grant_id=?1
                         AND rowid>(SELECT rowid FROM oauth_refresh WHERE hash=?2) ORDER BY rowid LIMIT 1",
                        params![grant, hash.as_slice()],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()?
                    .unwrap_or(false))
            };
            if revoked_at.is_none() && within && successor_unused()? {
                return Err(TokenError::InvalidGrant);
            }
            // Otherwise someone presented a refresh token that was already used (and the new one was used,
            // or too long ago): it may have been copied. End it all.
            revoke_grant(&tx, grant, now)?;
            tx.commit()?;
            return Err(TokenError::InvalidGrant);
        }
        if revoked_at.is_some() || expires_at <= now {
            return Err(TokenError::InvalidGrant);
        }
        let scope = scope_of(&scope)?;
        if tx.execute(
            "UPDATE oauth_refresh SET rotated_at=?1 WHERE hash=?2 AND rotated_at IS NULL",
            params![now, hash.as_slice()],
        )? != 1
        {
            return Err(TokenError::InvalidGrant);
        }
        tx.execute(
            "INSERT INTO oauth_refresh(hash,grant_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
            params![digest(&next).as_slice(), grant, now, expires_at],
        )?;
        // The connection keeps one token row (one id in the activity log); the old access token dies here.
        let token_id: i64 = tx.query_row(
            "SELECT id FROM tokens WHERE grant_id=?1 AND revoked_at IS NULL",
            [grant],
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE tokens SET hash=?1,expires_at=?2,last_used_at=NULL WHERE id=?3",
            params![
                digest(&format!("{PREFIX}{access}")).as_slice(),
                now + ACCESS_SECONDS,
                token_id
            ],
        )?;
        tx.commit()?;
        Ok(Issued {
            access_token: format!("{PREFIX}{access}"),
            refresh_token: next,
            expires_in: ACCESS_SECONDS,
            scope,
            token_id,
        })
    }

    pub fn oauth_summary(&self, now: i64) -> rusqlite::Result<Summary> {
        let db = self.db();
        db.query_row(
            "SELECT (SELECT COUNT(*) FROM oauth_clients),
                    (SELECT COUNT(*) FROM oauth_requests WHERE decided=0 AND expires_at>?1),
                    (SELECT COUNT(*) FROM oauth_grants WHERE revoked_at IS NULL AND expires_at>?1)",
            [now],
            |r| {
                Ok(Summary {
                    clients: r.get(0)?,
                    pending: r.get(1)?,
                    grants: r.get(2)?,
                })
            },
        )
    }

    /// Is the switch for web AI apps on? Off when it was never set.
    pub fn web_ai(&self) -> rusqlite::Result<bool> {
        Ok(self
            .db()
            .query_row(
                "SELECT value FROM agent_state WHERE key=?1",
                [SWITCH_KEY],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|v| v == "1"))
    }

    pub fn set_web_ai(&self, on: bool) -> rusqlite::Result<()> {
        self.db().execute(
            "INSERT INTO agent_state(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![SWITCH_KEY, if on { "1" } else { "0" }],
        )?;
        Ok(())
    }

    /// Extra redirect addresses a person allowed (exact `https://`, at most five).
    pub fn redirect_allow(&self) -> rusqlite::Result<Vec<String>> {
        let text: Option<String> = self
            .db()
            .query_row(
                "SELECT value FROM agent_state WHERE key=?1",
                [ALLOW_KEY],
                |r| r.get(0),
            )
            .optional()?;
        Ok(text
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|u| valid_extra(u))
            .take(MAX_EXTRA_REDIRECTS)
            .collect())
    }

    /// Replaces the list. `None` when an address is not allowed or there are too many.
    pub fn set_redirect_allow(&self, uris: &[String]) -> rusqlite::Result<Option<Vec<String>>> {
        let mut clean: Vec<String> = Vec::new();
        for uri in uris {
            if !valid_extra(uri) || clean.contains(uri) {
                return Ok(None);
            }
            clean.push(uri.clone());
        }
        if clean.len() > MAX_EXTRA_REDIRECTS {
            return Ok(None);
        }
        self.db().execute(
            "INSERT INTO agent_state(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![
                ALLOW_KEY,
                serde_json::to_string(&clean).unwrap_or_else(|_| "[]".into())
            ],
        )?;
        Ok(Some(clean))
    }
}

fn insert_token(
    tx: &Connection,
    client: &Client,
    scope: Scope,
    secret: &str,
    grant: i64,
    now: i64,
) -> rusqlite::Result<i64> {
    tx.execute(
        "INSERT INTO tokens(name,hash,scopes,created_at,expires_at,source,client_name,remote_ok,grant_id)
         VALUES (?1,?2,?3,?4,?5,'oauth',?6,1,?7)",
        params![
            client.name,
            digest(&format!("{PREFIX}{secret}")).as_slice(),
            scope_word(scope),
            now,
            now + ACCESS_SECONDS,
            client.name,
            grant
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Change = Box<dyn Fn(&mut CodeGrant<'_>)>;
    const REDIRECT: &str = "http://127.0.0.1:4000/callback";
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

    fn store() -> Store {
        Store::open(None).unwrap()
    }

    fn client(db: &Store, now: i64) -> Client {
        let made = db
            .oauth_register("Test app", &[REDIRECT.to_string()], now)
            .unwrap();
        db.oauth_client(&made.client_id).unwrap().unwrap()
    }

    /// Register, ask, say yes: returns (client, code).
    fn code(db: &Store, now: i64) -> (Client, String) {
        let c = client(db, now);
        let id = db
            .oauth_start(
                &c.client_id,
                REDIRECT,
                &s256(VERIFIER),
                Some("https://x.test/mcp"),
                Scope::Propose,
                Some("st"),
                "https://x.test",
                now,
            )
            .unwrap();
        let d = db
            .oauth_decide(&id, true, Some(Scope::Read), "user-1", now)
            .unwrap();
        (c, d.code.unwrap())
    }

    fn exchange<'a>(c: &'a Client, code: &'a str) -> CodeGrant<'a> {
        CodeGrant {
            code,
            client_id: &c.client_id,
            redirect_uri: REDIRECT,
            verifier: VERIFIER,
            resource: Some("https://x.test/mcp"),
        }
    }

    #[test]
    fn pkce_matches_the_rfc_7636_example() {
        assert_eq!(
            s256(VERIFIER),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(challenge_ok(&s256(VERIFIER)));
        assert!(!challenge_ok("short"));
        assert!(verifier_ok(VERIFIER));
        assert!(!verifier_ok("too-short"));
        assert!(!verifier_ok(&"a".repeat(129)));
        assert!(!verifier_ok(&format!("{VERIFIER}!")));
    }

    #[test]
    fn redirect_grammar_allows_the_known_apps_and_nothing_sneaky() {
        for good in [
            CLAUDE,
            CHATGPT,
            "https://chatgpt.com/connector/oauth/abc_DEF-123",
            "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-eb981b65bf6db3a42d519743",
            "https://oauth-redirect-sandbox.googleusercontent.com/r/user_bound_custom-mcp-eb981b65bf6db3a42d519743",
            "https://oauth-redirect-test.googleusercontent.com/a/user_bound_custom-mcp-eb981b65bf6db3a42d519743-example_com",
            "http://localhost/callback",
            "http://localhost:8080/callback",
            "http://127.0.0.1:54321/cb/x",
        ] {
            assert!(allowed_redirect(good, &[]), "{good}");
        }
        for bad in [
            "http://claude.ai/api/mcp/auth_callback",
            "https://evil.test/cb",
            "https://claude.ai.evil.com/api/mcp/auth_callback",
            "https://claude.ai/api/mcp/auth_callback/../x",
            "https://claude.ai/api/mcp/auth_callback/",
            "https://claude.ai/api/mcp/auth_callback?x=1",
            "https://claude.ai/api/mcp/auth_callback#f",
            "https://user@claude.ai/api/mcp/auth_callback",
            "https://claude.ai:443/api/mcp/auth_callback",
            "https://claude.ai/api/mcp/auth_callback%2f",
            "https://CLAUDE.ai/api/mcp/auth_callback",
            "https://chatgpt.com/connector/oauth/",
            "http://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com/r/other-abc",
            "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-",
            "https://oauth-redirect.googleusercontent.com/x/user_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-a/b",
            "https://oauth-redirect.googleusercontent.com:443/r/user_bound_custom-mcp-abc",
            "https://oauth-redirect.googleusercontent.com.evil.com/r/user_bound_custom-mcp-abc",
            "https://googleusercontent.com/r/user_bound_custom-mcp-abc",
            "https://evil.googleusercontent.com/r/user_bound_custom-mcp-abc",
            "https://chatgpt.com/connector/oauth/a.b",
            "https://chatgpt.com/connector/oauth/a/b",
            &format!("https://chatgpt.com/connector/oauth/{}", "a".repeat(65)),
            "http://localhost.evil.com/cb",
            "http://127.0.0.1.evil.com/cb",
            "http://[::1]:80/cb",
            "http://localhost:0/cb",
            "http://localhost:99999/cb",
            "http://localhost:08080/cb",
            "http://localhost//cb",
            "ftp://localhost/cb",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!allowed_redirect(bad, &[]), "{bad}");
        }
        let extra = "https://app.example.com/oauth/callback".to_string();
        assert!(allowed_redirect(&extra, std::slice::from_ref(&extra)));
        assert!(!allowed_redirect(&extra, &[]));
        assert!(valid_extra(&extra));
        assert!(!valid_extra("http://app.example.com/cb"));
        assert!(!valid_extra("https://localhost/cb"));
        assert!(!valid_extra("https://app.example.com/cb?x=1"));
        assert!(!valid_extra("https://*.example.com/cb"));
    }

    #[test]
    fn redirect_match_is_exact_except_the_port_of_a_loopback_address() {
        assert!(redirect_matches(REDIRECT, REDIRECT));
        assert!(redirect_matches(REDIRECT, "http://127.0.0.1:9/callback"));
        assert!(redirect_matches(
            "http://localhost/callback",
            "http://localhost:5/callback"
        ));
        assert!(!redirect_matches(REDIRECT, "http://127.0.0.1:9/other"));
        assert!(!redirect_matches(
            REDIRECT,
            "http://localhost:4000/callback"
        ));
        assert!(!redirect_matches(
            CLAUDE,
            "https://claude.ai:444/api/mcp/auth_callback"
        ));
        assert!(!redirect_matches(
            CLAUDE,
            "https://claude.ai/api/mcp/auth_callback/x"
        ));
        assert!(!redirect_matches(
            CLAUDE,
            "http://claude.ai/api/mcp/auth_callback"
        ));
        assert_eq!(known_app(CLAUDE), Some("Claude"));
        assert_eq!(
            known_app(
                "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-abc123"
            ),
            Some("Gemini")
        );
        assert_eq!(
            known_app("https://chatgpt.com/connector/oauth/x1"),
            Some("ChatGPT")
        );
        assert_eq!(known_app(REDIRECT), None);
    }

    #[test]
    fn hostile_client_names_are_inert_and_capped() {
        let spa = format!("spa_{}", "A".repeat(43));
        let name = clean_name(&format!(
            "\u{7}<script>alert(1)</script>\n{spa}{}",
            "x".repeat(200)
        ));
        assert!(name.chars().count() <= MAX_NAME);
        assert!(!name.contains('\n') && !name.contains('\u{7}') && !name.contains(&spa));
        assert_eq!(clean_name("  \n\t "), "Unnamed app");
    }

    #[test]
    fn registration_is_bounded_and_purges_unused_clients_but_never_one_with_a_grant() {
        let db = store();
        let (granted, c) = code(&db, 1000);
        db.oauth_exchange(&exchange(&granted, &c), 1001).unwrap();
        for _ in 0..(MAX_CLIENTS + 5) {
            db.oauth_register("n", &[REDIRECT.to_string()], 1002)
                .unwrap();
        }
        assert_eq!(db.oauth_summary(1003).unwrap().clients, MAX_CLIENTS);
        // Unused ones older than a day go; the one with a live grant stays.
        let later = 1002 + UNUSED_CLIENT_SECONDS + 1;
        db.oauth_register("fresh", &[REDIRECT.to_string()], later)
            .unwrap();
        assert!(db.oauth_client(&granted.client_id).unwrap().is_some());
        assert_eq!(db.oauth_summary(later).unwrap().clients, 2);
    }

    #[test]
    fn a_retired_registration_cannot_start_an_authorization() {
        let db = store();
        let retired = client(&db, 100);
        let now = 100 + UNUSED_CLIENT_SECONDS + 1;
        let current = client(&db, now);
        assert_ne!(retired.client_id, current.client_id);
        assert!(db.oauth_client(&retired.client_id).unwrap().is_none());
        let started = db.oauth_start(
            &retired.client_id,
            REDIRECT,
            &s256(VERIFIER),
            None,
            Scope::Read,
            None,
            "https://x.test",
            now,
        );
        assert_eq!(started, Err(StartError::UnknownClient));
        assert!(db
            .oauth_request(&ask(&db, &current, now), now)
            .unwrap()
            .is_some());
    }

    fn ask(db: &Store, c: &Client, now: i64) -> String {
        db.oauth_start(
            &c.client_id,
            REDIRECT,
            &s256(VERIFIER),
            None,
            Scope::Read,
            None,
            "https://x.test",
            now,
        )
        .unwrap()
    }

    #[test]
    fn a_full_table_gives_the_place_of_the_oldest_app_nobody_approved() {
        let db = store();
        let known = |c: &Client| db.oauth_client(&c.client_id).unwrap().is_some();
        // The four oldest: one connected, one approved whose connection ended, one that is being approved, one refused.
        let (connected, first) = code(&db, 1000);
        db.oauth_exchange(&exchange(&connected, &first), 1000)
            .unwrap();
        let (ended, second) = code(&db, 1001);
        db.oauth_exchange(&exchange(&ended, &second), 1001).unwrap();
        let grant: i64 = db
            .db()
            .query_row(
                "SELECT id FROM oauth_grants WHERE client_pk=?1",
                [ended.pk],
                |r| r.get(0),
            )
            .unwrap();
        revoke_grant(&db.db(), grant, 1002).unwrap();
        let waiting = client(&db, 1002);
        let question = ask(&db, &waiting, 1002);
        let refused = client(&db, 1003);
        let no = ask(&db, &refused, 1003);
        db.oauth_decide(&no, false, None, "user-1", 1003).unwrap();
        let unused: Vec<Client> = (4..MAX_CLIENTS).map(|n| client(&db, 1000 + n)).collect();

        client(&db, 1100);
        assert!(!known(&refused), "the oldest one nobody approved");
        client(&db, 1101);
        assert!(!known(&unused[0]) && known(&unused[1]), "then the next");
        for n in 0..(2 * MAX_CLIENTS) {
            client(&db, 1102 + n);
        }
        assert!(known(&connected) && known(&ended) && known(&waiting));
        assert_eq!(db.oauth_summary(1300).unwrap().clients, MAX_CLIENTS);
        // The person who was reading the question can still say yes.
        assert!(db
            .oauth_decide(&question, true, None, "user-1", 1300)
            .is_ok());
        assert!(
            db.oauth_request(&no, 1300).unwrap().is_none(),
            "nothing of a forgotten app is left"
        );
    }

    #[test]
    fn a_table_of_approved_apps_stays_as_it_is_and_the_next_app_is_told_to_wait() {
        let db = store();
        let approved: Vec<Client> = (0..MAX_CLIENTS)
            .map(|n| {
                let (c, _) = code(&db, 1000 + n * (CODE_SECONDS + 1));
                c
            })
            .collect();
        let now = 1000 + MAX_CLIENTS * (CODE_SECONDS + 1);
        assert_eq!(
            db.oauth_register("n", &[REDIRECT.to_string()], now)
                .unwrap_err(),
            RegisterError::Full
        );
        for c in &approved {
            assert!(db.oauth_client(&c.client_id).unwrap().is_some());
        }
    }

    #[test]
    fn the_code_works_once_with_the_right_verifier_and_the_grant_carries_the_chosen_scope() {
        let db = store();
        let (c, code) = code(&db, 100);
        let issued = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        assert_eq!(
            issued.scope,
            Scope::Read,
            "the person chose less than the app asked for"
        );
        assert_eq!(issued.expires_in, 3600);
        let token = db.verify(&issued.access_token, 111).unwrap().unwrap();
        assert!(token.remote_ok && token.source == "oauth" && token.scope == Scope::Read);
        assert_eq!(token.expires_at, Some(110 + 3600));
        assert!(
            db.verify(&issued.access_token, 110 + 3600)
                .unwrap()
                .is_none(),
            "one hour"
        );
        // Nothing secret at rest.
        let stored: Vec<u8> = db
            .db()
            .query_row("SELECT hash FROM oauth_refresh", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored.as_slice(), digest(&issued.refresh_token).as_slice());
    }

    #[test]
    fn a_wrong_verifier_redirect_client_resource_or_a_late_code_fails_and_burns_the_code() {
        let wrong: [(&str, Change); 4] = [
            ("verifier", Box::new(|g| g.verifier = "a".repeat(43).leak())),
            (
                "redirect",
                Box::new(|g| g.redirect_uri = "http://127.0.0.1:4001/callback"),
            ),
            (
                "resource",
                Box::new(|g| g.resource = Some("https://other.test/mcp")),
            ),
            ("missing verifier", Box::new(|g| g.verifier = "")),
        ];
        for (what, change) in wrong {
            let db = store();
            let (c, code) = code(&db, 100);
            let mut grant = exchange(&c, &code);
            change(&mut grant);
            assert_eq!(
                db.oauth_exchange(&grant, 110).unwrap_err(),
                TokenError::InvalidGrant,
                "{what}"
            );
            assert_eq!(
                db.oauth_exchange(&exchange(&c, &code), 111).unwrap_err(),
                TokenError::InvalidGrant,
                "{what}: the code is burned"
            );
        }
        let db = store();
        let (c, code) = code(&db, 100);
        assert_eq!(
            db.oauth_exchange(&exchange(&c, &code), 100 + CODE_SECONDS)
                .unwrap_err(),
            TokenError::InvalidGrant,
            "expired"
        );
        // Another client's code is not redeemable by this one.
        let (_, code) = self::code(&db, 200);
        let other = client(&db, 200);
        assert_eq!(
            db.oauth_exchange(&exchange(&other, &code), 201)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert_eq!(
            db.oauth_exchange(
                &CodeGrant {
                    client_id: &"0".repeat(32),
                    ..exchange(&other, &code)
                },
                201
            )
            .unwrap_err(),
            TokenError::InvalidClient
        );
    }

    #[test]
    fn reusing_a_code_ends_the_connection_it_produced() {
        let db = store();
        let (c, code) = code(&db, 100);
        let issued = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        assert!(db.verify(&issued.access_token, 111).unwrap().is_some());
        assert_eq!(
            db.oauth_exchange(&exchange(&c, &code), 112).unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(
            db.verify(&issued.access_token, 113).unwrap().is_none(),
            "the access token died"
        );
        assert_eq!(
            db.oauth_refresh(&issued.refresh_token, &c.client_id, 114)
                .unwrap_err(),
            TokenError::InvalidGrant,
            "so did the refresh token"
        );
    }

    #[test]
    fn refresh_rotates_and_reuse_of_an_old_one_ends_the_family() {
        let db = store();
        let (c, code) = code(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        let second = db
            .oauth_refresh(&first.refresh_token, &c.client_id, 200)
            .unwrap();
        assert_ne!(first.refresh_token, second.refresh_token);
        assert_eq!(
            first.token_id, second.token_id,
            "one token row per connection"
        );
        assert!(
            db.verify(&first.access_token, 201).unwrap().is_none(),
            "the old access token is dead"
        );
        assert!(db.verify(&second.access_token, 201).unwrap().is_some());
        let third = db
            .oauth_refresh(&second.refresh_token, &c.client_id, 300)
            .unwrap();
        // The first refresh token comes back: it may have been copied.
        assert_eq!(
            db.oauth_refresh(&first.refresh_token, &c.client_id, 301)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(db.verify(&third.access_token, 302).unwrap().is_none());
        assert_eq!(
            db.oauth_refresh(&third.refresh_token, &c.client_id, 303)
                .unwrap_err(),
            TokenError::InvalidGrant,
            "the whole family is dead"
        );
    }

    #[test]
    fn refresh_expires_after_thirty_days_from_the_yes_and_belongs_to_one_client() {
        let db = store();
        let (c, code) = code(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        let other = client(&db, 120);
        assert_eq!(
            db.oauth_refresh(&first.refresh_token, &other.client_id, 130)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        let mid = db
            .oauth_refresh(
                &first.refresh_token,
                &c.client_id,
                110 + REFRESH_SECONDS - 5,
            )
            .unwrap();
        assert_eq!(
            db.oauth_refresh(&mid.refresh_token, &c.client_id, 110 + REFRESH_SECONDS)
                .unwrap_err(),
            TokenError::InvalidGrant,
            "rotating does not extend the life"
        );
    }

    #[test]
    fn revoking_the_access_token_kills_the_refresh_family() {
        let db = store();
        let (c, code) = code(&db, 100);
        let issued = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        assert!(db.revoke(issued.token_id, 120).unwrap());
        assert!(db.verify(&issued.access_token, 121).unwrap().is_none());
        assert_eq!(
            db.oauth_refresh(&issued.refresh_token, &c.client_id, 122)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
    }

    #[test]
    fn revoke_all_ends_every_access_code_connection_refresh_family_and_unredeemed_code_in_one_step()
    {
        let db = store();
        db.set_paused(true, 99).unwrap();
        let manual = db.create("Mine", Scope::Propose, None, 100).ok().unwrap();
        let expiring = db
            .create("Short", Scope::Read, Some(100_000), 100)
            .ok()
            .unwrap();
        let (c, first) = code(&db, 100);
        let issued = db.oauth_exchange(&exchange(&c, &first), 110).unwrap();
        // A second connection whose access token is long expired but whose grant still lives: it counts too.
        let (c2, second) = code(&db, 100);
        let lapsed = db.oauth_exchange(&exchange(&c2, &second), 110).unwrap();
        let now = 110 + ACCESS_SECONDS + 5;
        // A yes that was never exchanged (and has not lapsed): it could still mint a new connection.
        let (c3, waiting) = code(&db, now - 1);
        assert!(db.verify(&manual.secret, now).unwrap().is_some());
        assert!(db.verify(&issued.access_token, now).unwrap().is_none());
        assert!(db.verify(&lapsed.access_token, now).unwrap().is_none());
        assert_eq!(db.revoke_all(now).unwrap(), 4);
        for secret in [&manual.secret, &expiring.secret, &issued.access_token] {
            assert!(db.verify(secret, 111).unwrap().is_none());
        }
        for (client, refresh) in [(&c, &issued.refresh_token), (&c2, &lapsed.refresh_token)] {
            assert_eq!(
                db.oauth_refresh(refresh, &client.client_id, now + 1)
                    .unwrap_err(),
                TokenError::InvalidGrant
            );
        }
        assert_eq!(
            db.oauth_exchange(&exchange(&c3, &waiting), now + 1)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(db.list(now).unwrap().iter().all(|t| t.revoked_at.is_some()));
        assert!(db.paused().unwrap(), "the paused flag is not touched");
        let audit = db.audit(now + 2, 10).unwrap();
        assert_eq!(audit.iter().filter(|a| a.tool == "revoke_all").count(), 1);
        // Nothing left: zero, and a second audit row.
        assert_eq!(db.revoke_all(now + 3).unwrap(), 0);
    }

    #[test]
    fn decisions_are_once_bounded_and_never_escalate() {
        let db = store();
        let c = client(&db, 100);
        let ask = |scope, now| {
            db.oauth_start(
                &c.client_id,
                REDIRECT,
                &s256(VERIFIER),
                None,
                scope,
                None,
                "https://x.test",
                now,
            )
        };
        let id = ask(Scope::Read, 100).unwrap();
        assert_eq!(
            db.oauth_decide(&id, true, Some(Scope::Propose), "u", 101)
                .unwrap_err(),
            DecisionError::Escalation
        );
        assert!(
            db.oauth_request(&id, 101).unwrap().is_some(),
            "an escalation does not use the request up"
        );
        assert!(db
            .oauth_decide(&id, true, None, "u", 102)
            .unwrap()
            .code
            .is_some());
        assert_eq!(
            db.oauth_decide(&id, true, None, "u", 103).unwrap_err(),
            DecisionError::Decided
        );
        assert_eq!(
            db.oauth_decide(&id, false, None, "u", 103).unwrap_err(),
            DecisionError::Decided
        );
        assert!(db.oauth_request(&id, 103).unwrap().is_none());
        let id = ask(Scope::Propose, 200).unwrap();
        let denied = db.oauth_decide(&id, false, None, "u", 201).unwrap();
        assert!(denied.code.is_none());
        let id = ask(Scope::Propose, 300).unwrap();
        assert_eq!(
            db.oauth_decide(&id, true, None, "u", 300 + REQUEST_SECONDS)
                .unwrap_err(),
            DecisionError::Expired,
            "a request lasts ten minutes"
        );
        assert_eq!(
            db.oauth_decide(&"0".repeat(32), true, None, "u", 1)
                .unwrap_err(),
            DecisionError::NotFound
        );
        assert_eq!(
            db.oauth_decide("../x", true, None, "u", 1).unwrap_err(),
            DecisionError::NotFound
        );
    }

    #[test]
    fn at_most_ten_requests_wait_and_expired_ones_make_room() {
        let db = store();
        let ask = |c: &Client, now: i64| {
            db.oauth_start(
                &c.client_id,
                REDIRECT,
                &s256(VERIFIER),
                None,
                Scope::Read,
                None,
                "https://x.test",
                now,
            )
        };
        let apps: Vec<Client> = (0..=MAX_PENDING).map(|_| client(&db, 100)).collect();
        for app in &apps[..MAX_PENDING as usize] {
            ask(app, 100).unwrap();
        }
        let last = &apps[MAX_PENDING as usize];
        assert_eq!(ask(last, 101).unwrap_err(), StartError::Busy);
        ask(last, 100 + REQUEST_SECONDS).unwrap();
    }

    #[test]
    fn one_app_has_one_waiting_request_and_the_new_one_replaces_the_old() {
        let db = store();
        let c = client(&db, 100);
        let ask = |now: i64| {
            db.oauth_start(
                &c.client_id,
                REDIRECT,
                &s256(VERIFIER),
                None,
                Scope::Read,
                None,
                "https://x.test",
                now,
            )
            .unwrap()
        };
        let first = ask(100);
        let second = ask(101);
        assert_ne!(first, second);
        assert!(
            db.oauth_request(&first, 102).unwrap().is_none(),
            "the old question is gone"
        );
        assert!(db.oauth_request(&second, 102).unwrap().is_some());
        assert_eq!(
            db.oauth_decide(&first, true, None, "user-1", 102)
                .unwrap_err(),
            DecisionError::NotFound
        );
        // Asking again and again never fills the ten places, so another app still gets one.
        for n in 0..(MAX_PENDING * 3) {
            ask(110 + n);
        }
        assert_eq!(db.oauth_summary(200).unwrap().pending, 1);
        let other = client(&db, 100);
        db.oauth_start(
            &other.client_id,
            REDIRECT,
            &s256(VERIFIER),
            None,
            Scope::Read,
            None,
            "https://x.test",
            200,
        )
        .unwrap();
        // A question that was already answered is not replaced and does not count as waiting.
        let answered = ask(300);
        db.oauth_decide(&answered, false, None, "user-1", 301)
            .unwrap();
        let again = ask(302);
        assert!(db.oauth_request(&again, 303).unwrap().is_some());
    }

    #[test]
    fn the_same_refresh_token_again_right_after_a_lost_answer_is_refused_but_keeps_the_connection()
    {
        let db = store();
        let (c, code) = code(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        let second = db
            .oauth_refresh(&first.refresh_token, &c.client_id, 200)
            .unwrap();
        // The answer was lost; the app asks again with the same token, a few seconds later.
        assert_eq!(
            db.oauth_refresh(&first.refresh_token, &c.client_id, 205)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(
            db.verify(&second.access_token, 206).unwrap().is_some(),
            "nothing was revoked"
        );
        let third = db
            .oauth_refresh(&second.refresh_token, &c.client_id, 207)
            .expect("the new refresh token still works");
        assert!(db.verify(&third.access_token, 208).unwrap().is_some());
    }

    #[test]
    fn the_rotated_token_replayed_after_the_new_one_was_used_or_after_the_grace_ends_the_connection(
    ) {
        // After the new refresh token was used, even within the grace.
        let db = store();
        let (c, text) = code(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &text), 110).unwrap();
        let second = db
            .oauth_refresh(&first.refresh_token, &c.client_id, 200)
            .unwrap();
        let third = db
            .oauth_refresh(&second.refresh_token, &c.client_id, 202)
            .unwrap();
        assert_eq!(
            db.oauth_refresh(&first.refresh_token, &c.client_id, 203)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(db.verify(&third.access_token, 204).unwrap().is_none());
        assert_eq!(
            db.oauth_refresh(&third.refresh_token, &c.client_id, 205)
                .unwrap_err(),
            TokenError::InvalidGrant,
            "the whole connection ended"
        );
        // After the grace, the new token not yet used.
        let db = store();
        let (c, text) = code(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &text), 110).unwrap();
        let second = db
            .oauth_refresh(&first.refresh_token, &c.client_id, 200)
            .unwrap();
        assert_eq!(
            db.oauth_refresh(
                &first.refresh_token,
                &c.client_id,
                200 + REFRESH_GRACE_SECONDS + 1
            )
            .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(db.verify(&second.access_token, 215).unwrap().is_none());
        assert_eq!(
            db.oauth_refresh(&second.refresh_token, &c.client_id, 216)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        // Another client never gets the grace.
        let db = store();
        let (c, text) = code(&db, 100);
        let other = client(&db, 100);
        let first = db.oauth_exchange(&exchange(&c, &text), 110).unwrap();
        let second = db
            .oauth_refresh(&first.refresh_token, &c.client_id, 200)
            .unwrap();
        assert_eq!(
            db.oauth_refresh(&first.refresh_token, &other.client_id, 201)
                .unwrap_err(),
            TokenError::InvalidGrant
        );
        assert!(db.verify(&second.access_token, 202).unwrap().is_some());
    }

    #[test]
    fn two_threads_redeeming_the_same_code_get_exactly_one_connection() {
        let db = std::sync::Arc::new(store());
        let (c, code) = code(&db, 100);
        let wins: usize = (0..8)
            .map(|_| {
                let (db, c, code) = (db.clone(), c.clone(), code.clone());
                std::thread::spawn(move || db.oauth_exchange(&exchange(&c, &code), 110).is_ok())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(wins, 1);
        // The losers saw a used code, so the connection the winner got has been ended.
        let live: i64 = db
            .db()
            .query_row(
                "SELECT COUNT(*) FROM tokens WHERE revoked_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live, 0);
    }

    #[test]
    fn the_switch_and_the_extra_redirects_persist_and_are_validated() {
        let db = store();
        assert!(!db.web_ai().unwrap());
        db.set_web_ai(true).unwrap();
        assert!(db.web_ai().unwrap());
        let ok: Vec<String> = (0..5)
            .map(|n| format!("https://a{n}.example.com/cb"))
            .collect();
        assert_eq!(db.set_redirect_allow(&ok).unwrap(), Some(ok.clone()));
        assert_eq!(db.redirect_allow().unwrap(), ok);
        let six: Vec<String> = (0..6)
            .map(|n| format!("https://a{n}.example.com/cb"))
            .collect();
        assert_eq!(db.set_redirect_allow(&six).unwrap(), None);
        for bad in [
            "http://a.example.com/cb",
            "https://a.example.com/cb?q=1",
            "https://a.example.com/*",
            "https://u@a.example.com/cb",
        ] {
            assert_eq!(
                db.set_redirect_allow(&[bad.to_string()]).unwrap(),
                None,
                "{bad}"
            );
        }
        assert_eq!(
            db.redirect_allow().unwrap(),
            ok,
            "a refused list changes nothing"
        );
    }

    #[test]
    fn the_migration_is_additive_and_existing_tokens_stay_manual_and_not_remote() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sqlite");
        let manual = {
            let s = Store::open(Some(&path)).unwrap();
            s.create("Old", Scope::Propose, None, 10).ok().unwrap()
        };
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(&format!(
                "DELETE FROM schema_version WHERE version=6; {}",
                OLDER_THAN_OAUTH
            ))
            .unwrap();
        }
        let s = Store::open(Some(&path)).unwrap();
        let token = s.verify(&manual.secret, 20).unwrap().unwrap();
        assert!(!token.remote_ok && token.source == "manual" && token.client_name.is_none());
        assert!(!s.web_ai().unwrap());
        assert_eq!(s.oauth_summary(20).unwrap(), Summary::default());
        drop(s);
        assert!(
            Store::open(Some(&path)).is_ok(),
            "opening again changes nothing"
        );
    }

    #[test]
    fn purge_removes_lapsed_rows() {
        let db = store();
        let (c, code) = code(&db, 100);
        let issued = db.oauth_exchange(&exchange(&c, &code), 110).unwrap();
        let far = 110 + REFRESH_SECONDS + CODE_MEMORY_SECONDS + 10;
        {
            let mut conn = db.db();
            let tx = conn.transaction().unwrap();
            purge(&tx, far).unwrap();
            tx.commit().unwrap();
        }
        let count = |table: &str| -> i64 {
            db.db()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            (
                count("oauth_codes"),
                count("oauth_refresh"),
                count("oauth_requests")
            ),
            (0, 0, 0)
        );
        assert_eq!(
            count("oauth_clients"),
            0,
            "no live grant is left to protect the client"
        );
        assert!(db.verify(&issued.access_token, far).unwrap().is_none());
    }
}
