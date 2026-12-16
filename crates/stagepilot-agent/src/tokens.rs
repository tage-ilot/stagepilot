//! Agent credentials. Fixed-size digests are compared without prefix-dependent timing.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{registry::safe_text, store::Store};

pub(crate) const PREFIX: &str = "spa_";
pub(crate) const FIELDS: &str =
    "id,name,scopes,created_at,expires_at,revoked_at,last_used_at,source,client_name,remote_ok";
const MAX_ACTIVE: i64 = 128;
const MAX_LISTED: i64 = 256;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Propose,
}

impl Scope {
    pub fn allows(self, needed: Self) -> bool {
        self == Self::Propose || needed == Self::Read
    }

    pub fn names(self) -> &'static [Self] {
        match self {
            Self::Read => &[Self::Read],
            Self::Propose => &[Self::Read, Self::Propose],
        }
    }

    fn db_value(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Propose => "propose",
        }
    }
}

#[derive(Serialize)]
pub struct Token {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    #[serde(skip)]
    pub scope: Scope,
    pub scopes: &'static [Scope],
    /// `manual` (made by a person in StagePilot) or `oauth` (a web AI app's connection).
    pub source: &'static str,
    /// The app's own name for itself, as untrusted text (OAuth connections only).
    pub client_name: Option<String>,
    /// May this token be used through Remote Access? Always true for a web AI app's connection.
    pub remote_ok: bool,
}

#[derive(Serialize)]
pub struct Created {
    #[serde(flatten)]
    pub token: Token,
    pub secret: String,
}

pub enum CreateError {
    Invalid,
    Full,
    Store,
}

impl From<rusqlite::Error> for CreateError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}

fn view(row: &Row<'_>) -> rusqlite::Result<Token> {
    let scope = match row.get::<_, String>(2)?.as_str() {
        "read" => Scope::Read,
        "propose" => Scope::Propose,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(Token {
        id: row.get(0)?,
        name: row.get(1)?,
        scope,
        scopes: scope.names(),
        created_at: row.get(3)?,
        expires_at: row.get(4)?,
        revoked_at: row.get(5)?,
        last_used_at: row.get(6)?,
        source: match row.get::<_, String>(7)?.as_str() {
            "manual" => "manual",
            "oauth" => "oauth",
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
        client_name: row.get(8)?,
        remote_ok: row.get::<_, i64>(9)? != 0,
    })
}

pub fn random_secret() -> Result<String, getrandom::Error> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn format_ok(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Desktop launch credentials are independent of agent tokens and must be generated the same way.
pub struct LaunchSecret([u8; 32]);

impl LaunchSecret {
    pub fn parse(value: &str) -> Option<Self> {
        format_ok(value).then(|| Self(Sha256::digest(value.as_bytes()).into()))
    }

    pub fn matches(&self, value: &[u8]) -> bool {
        let hash: [u8; 32] = Sha256::digest(value).into();
        bool::from(self.0.ct_eq(&hash))
    }
}

fn valid_name(name: &str, expires_at: Option<i64>, now: i64) -> Result<String, CreateError> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 120
        || name.chars().any(char::is_control)
        || expires_at.is_some_and(|x| x <= now)
    {
        return Err(CreateError::Invalid);
    }
    Ok(safe_text(name))
}

fn new_secret() -> Result<String, CreateError> {
    Ok(format!(
        "{PREFIX}{}",
        random_secret().map_err(|_| CreateError::Store)?
    ))
}

/// The one place a manual access is inserted (inside the caller's transaction).
fn insert_token(
    tx: &rusqlite::Transaction<'_>,
    name: String,
    secret: &str,
    scope: Scope,
    expires_at: Option<i64>,
    remote_ok: bool,
    now: i64,
) -> Result<Created, CreateError> {
    let hash: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
    let active: i64 = tx.query_row("SELECT COUNT(*) FROM tokens WHERE source='manual' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?1)", [now], |r| r.get(0))?;
    if active >= MAX_ACTIVE {
        return Err(CreateError::Full);
    }
    tx.execute(
        "INSERT INTO tokens(name,hash,scopes,created_at,expires_at,remote_ok) VALUES (?1,?2,?3,?4,?5,?6)",
        params![name, hash.as_slice(), scope.db_value(), now, expires_at, remote_ok],
    )?;
    let id = tx.last_insert_rowid();
    Ok(Created {
        token: Token {
            id,
            name,
            scope,
            scopes: scope.names(),
            created_at: now,
            expires_at,
            revoked_at: None,
            last_used_at: None,
            source: "manual",
            client_name: None,
            remote_ok,
        },
        secret: secret.to_string(),
    })
}

impl Store {
    pub fn create(
        &self,
        name: &str,
        scope: Scope,
        expires_at: Option<i64>,
        now: i64,
    ) -> Result<Created, CreateError> {
        self.create_with(name, scope, expires_at, false, now)
    }

    /// `remote_ok`: a person ticked "also allow from the internet" (only matters while web AI apps are switched on).
    pub fn create_with(
        &self,
        name: &str,
        scope: Scope,
        expires_at: Option<i64>,
        remote_ok: bool,
        now: i64,
    ) -> Result<Created, CreateError> {
        let name = valid_name(name, expires_at, now)?;
        let secret = new_secret()?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = insert_token(&tx, name, &secret, scope, expires_at, remote_ok, now)?;
        tx.commit()?;
        Ok(created)
    }

    pub fn verify(&self, bearer: &str, now: i64) -> rusqlite::Result<Option<Token>> {
        if !bearer.strip_prefix(PREFIX).is_some_and(format_ok) {
            return Ok(None);
        }
        let hash: [u8; 32] = Sha256::digest(bearer.as_bytes()).into();
        let db = self.db();
        let mut stmt = db.prepare_cached(&format!("SELECT {FIELDS},hash FROM tokens WHERE revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?1)"))?;
        let mut rows = stmt.query([now])?;
        let mut matched = None;
        while let Some(row) = rows.next()? {
            let stored: [u8; 32] = row.get("hash")?;
            if bool::from(stored.ct_eq(&hash)) {
                matched = Some(view(row)?);
            }
        }
        if let Some(token) = &mut matched {
            if token.last_used_at.is_none_or(|last| last <= now - 60) {
                db.execute(
                    "UPDATE tokens SET last_used_at=?1 WHERE id=?2",
                    params![now, token.id],
                )?;
                token.last_used_at = Some(now);
            }
        }
        Ok(matched)
    }

    /// Is this token still valid right now (not revoked, not expired)? Read fresh every time it is asked.
    pub fn token_active(&self, id: i64, now: i64) -> rusqlite::Result<bool> {
        let live: i64 = self.db().query_row(
            "SELECT COUNT(*) FROM tokens WHERE id=?1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?2)",
            params![id, now],
            |r| r.get(0),
        )?;
        Ok(live == 1)
    }

    pub fn list(&self, now: i64) -> rusqlite::Result<Vec<Token>> {
        let db = self.db();
        let mut stmt = db.prepare(&format!("SELECT {FIELDS} FROM tokens ORDER BY (revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?1)) DESC,id DESC LIMIT ?2"))?;
        let rows = stmt.query_map(params![now, MAX_LISTED], view)?;
        rows.collect()
    }

    /// Revoking an OAuth connection's token also ends the connection: its refresh token dies with it.
    pub fn revoke(&self, id: i64, now: i64) -> rusqlite::Result<bool> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE tokens SET revoked_at=?1 WHERE id=?2 AND revoked_at IS NULL",
            params![now, id],
        )? == 1;
        let grant: Option<i64> = tx
            .query_row("SELECT grant_id FROM tokens WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        if let Some(grant) = grant {
            crate::oauth::revoke_grant(&tx, grant, now)?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The person's one cut-off: in ONE transaction every access code, every web connection's grant and its whole
    /// refresh family end, and one audit row says so. A connection nobody has used lately counts too (its access
    /// token is short-lived, its grant is not). Unredeemed authorization codes are burned: they could still mint
    /// a new connection. The paused flag, the journal, routines and proposals are not touched. Returns how many
    /// accesses were ended.
    pub fn revoke_all(&self, now: i64) -> rusqlite::Result<i64> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ended = end_everything(&tx, now)?;
        tx.commit()?;
        Ok(ended)
    }

    /// "Revoke MCP Access": the same cut-off as [`Store::revoke_all`] and, in the SAME transaction, ONE new
    /// access (`propose` scope, 90 days) so the person can connect again at once. If anything fails nothing
    /// changes: the old accesses stay valid and no new one exists. The new secret is returned once and never
    /// stored in the clear, logged or audited. Returns how many accesses were ended, and the new one.
    pub fn revoke_all_and_rotate(
        &self,
        name: &str,
        remote_ok: bool,
        now: i64,
    ) -> Result<(i64, Created), CreateError> {
        let name = valid_name(name, Some(now + ROTATED_LIFETIME_SECONDS), now)?;
        let secret = new_secret()?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ended = end_everything(&tx, now)?;
        let created = insert_token(
            &tx,
            name,
            &secret,
            Scope::Propose,
            Some(now + ROTATED_LIFETIME_SECONDS),
            remote_ok,
            now,
        )?;
        tx.commit()?;
        Ok((ended, created))
    }
}

/// How long the access made by "Revoke MCP Access" lasts.
pub const ROTATED_LIFETIME_SECONDS: i64 = 90 * 24 * 3600;

fn end_everything(tx: &rusqlite::Transaction<'_>, now: i64) -> rusqlite::Result<i64> {
    let ended: i64 = tx.query_row(
        "SELECT COUNT(*) FROM tokens t WHERE t.revoked_at IS NULL AND ((t.expires_at IS NULL OR t.expires_at > ?1)
           OR EXISTS (SELECT 1 FROM oauth_grants g WHERE g.id=t.grant_id AND g.revoked_at IS NULL AND g.expires_at > ?1))",
        [now],
        |r| r.get(0),
    )?;
    tx.execute(
        "UPDATE tokens SET revoked_at=?1 WHERE revoked_at IS NULL",
        [now],
    )?;
    tx.execute(
        "UPDATE oauth_grants SET revoked_at=?1 WHERE revoked_at IS NULL",
        [now],
    )?;
    tx.execute("DELETE FROM oauth_refresh", [])?;
    tx.execute("DELETE FROM oauth_codes WHERE used_at IS NULL", [])?;
    tx.execute(
        "INSERT INTO audit(ts,token_id,tool,ok,status,bytes) VALUES (?1,NULL,'revoke_all',1,200,0)",
        [now],
    )?;
    Ok(ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_persists_and_revokes_without_storing_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sqlite");
        let db = Store::open(Some(&path)).unwrap();
        let created = db
            .create("Test", Scope::Propose, Some(101), 1)
            .ok()
            .unwrap();
        assert!(format_ok(created.secret.strip_prefix("spa_").unwrap()));
        let saltless_hash: [u8; 32] = Sha256::digest(created.secret.as_bytes()).into();
        assert_eq!(
            db.db()
                .query_row("SELECT hash FROM tokens", [], |r| r.get::<_, [u8; 32]>(0))
                .unwrap(),
            saltless_hash
        );
        assert!(!serde_json::to_string(&db.list(2).unwrap())
            .unwrap()
            .contains(&created.secret));
        drop(db);
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes
            .windows(created.secret.len())
            .any(|bytes| bytes == created.secret.as_bytes()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let db = Store::open(Some(&path)).unwrap();
        let check = |at| db.verify(&created.secret, at).unwrap();
        assert_eq!(check(5).unwrap().scopes, &[Scope::Read, Scope::Propose]);
        assert_eq!(check(64).unwrap().last_used_at, Some(5));
        assert_eq!(check(65).unwrap().last_used_at, Some(65));
        assert!(check(101).is_none());
        assert!(db.revoke(created.token.id, 70).unwrap());
        assert!(!db.revoke(created.token.id, 71).unwrap());
        assert!(check(71).is_none());
        assert!(db.verify("spa_bad", 2).unwrap().is_none());
    }

    #[test]
    fn token_active_is_read_fresh_and_ends_at_revoke_and_expiry() {
        let db = Store::open(None).unwrap();
        let live = db
            .create("A", Scope::Read, Some(200), 100)
            .ok()
            .unwrap()
            .token
            .id;
        let kept = db
            .create("B", Scope::Read, None, 100)
            .ok()
            .unwrap()
            .token
            .id;
        assert!(db.token_active(live, 150).unwrap());
        assert!(!db.token_active(live, 200).unwrap(), "expired");
        assert!(db.token_active(kept, 150).unwrap());
        db.revoke_all(160).unwrap();
        assert!(!db.token_active(kept, 161).unwrap(), "revoked");
        assert!(!db.token_active(9999, 161).unwrap(), "unknown");
    }

    #[test]
    fn revoke_and_rotate_is_one_step_and_a_failure_changes_nothing() {
        let db = Store::open(None).unwrap();
        let a = db.create("A", Scope::Propose, None, 1).ok().unwrap();
        let b = db
            .create("B", Scope::Read, Some(10_000_000), 1)
            .ok()
            .unwrap();
        // Failure injection: the new access cannot be written. Nothing at all happens: both old accesses stay
        // valid, no access is made and no revoke_all audit row exists.
        db.db()
            .execute_batch(
                "CREATE TRIGGER boom BEFORE INSERT ON tokens WHEN NEW.name LIKE 'MCP access%' BEGIN SELECT RAISE(ABORT,'no'); END;",
            )
            .unwrap();
        assert!(db
            .revoke_all_and_rotate("MCP access now", false, 50)
            .is_err());
        assert!(db.verify(&a.secret, 51).unwrap().is_some());
        assert!(db.verify(&b.secret, 51).unwrap().is_some());
        assert_eq!(db.list(51).unwrap().len(), 2);
        assert!(db
            .audit(51, 50)
            .unwrap()
            .iter()
            .all(|row| row.tool != "revoke_all"));
        db.db().execute_batch("DROP TRIGGER boom").unwrap();
        // Then it works: both end, exactly one new access begins (propose scope, 90 days, remote_ok as sent).
        let (ended, fresh) = db
            .revoke_all_and_rotate("MCP access now", true, 60)
            .ok()
            .unwrap();
        assert_eq!(ended, 2);
        assert!(db.verify(&a.secret, 61).unwrap().is_none());
        assert!(db.verify(&b.secret, 61).unwrap().is_none());
        let token = db.verify(&fresh.secret, 61).unwrap().unwrap();
        assert_eq!(token.scopes, &[Scope::Read, Scope::Propose]);
        assert!(token.remote_ok);
        assert_eq!(token.name, "MCP access now");
        assert_eq!(token.expires_at, Some(60 + ROTATED_LIFETIME_SECONDS));
        assert_eq!(ROTATED_LIFETIME_SECONDS, 90 * 24 * 3600);
        assert_eq!(
            db.list(61)
                .unwrap()
                .iter()
                .filter(|t| t.revoked_at.is_none())
                .count(),
            1
        );
        let audit = db.audit(61, 50).unwrap();
        assert_eq!(
            audit.iter().filter(|row| row.tool == "revoke_all").count(),
            1
        );
        assert!(audit.iter().all(|row| !row.tool.contains(&fresh.secret)));
        // Rotating again ends the one it made, and remote_ok is only what was sent.
        let (ended, second) = db
            .revoke_all_and_rotate("MCP access later", false, 70)
            .ok()
            .unwrap();
        assert_eq!(ended, 1);
        assert!(db.verify(&fresh.secret, 71).unwrap().is_none());
        assert!(!db.verify(&second.secret, 71).unwrap().unwrap().remote_ok);
        // A name it cannot use changes nothing.
        assert!(db.revoke_all_and_rotate("  ", false, 80).is_err());
        assert!(db.verify(&second.secret, 81).unwrap().is_some());
    }
}
