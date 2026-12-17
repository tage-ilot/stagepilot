//! Copies of the song-order data an AI request replaced (a pair, the skips, the chosen setlist, the saved scan's
//! order), so a later request can put it back. Same rules as the lighting copies (`lights_snapshots`): one row per
//! (request, kind, subject) holding the value just BEFORE the write as JSON text plus a hash of what the request
//! wrote; size-capped (a value too big to keep is never changed by an AI), kept for 30 days, the oldest go first when
//! all together pass a total cap. Nothing here reaches Playback or Planning Center.

use crate::lights_snapshots::{Saved, KEEP_SECONDS, MAX_SNAPSHOT_BYTES, MAX_TOTAL_BYTES};
use crate::store::Store;
use rusqlite::{params, Connection};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OrderKind {
    /// A plan song's hand pair (subject: the plan song's key).
    Pair,
    /// The skipped Playback songs and plan songs.
    Skips,
    /// The Playback setlist chosen for the loaded plan (none: the one on the plan's date).
    Setlist,
    /// The order, lengths and version a scan of the Library Link replaced.
    Scan,
}

impl OrderKind {
    pub fn word(self) -> &'static str {
        match self {
            OrderKind::Pair => "pair",
            OrderKind::Skips => "skips",
            OrderKind::Setlist => "setlist",
            OrderKind::Scan => "scan",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        [Self::Pair, Self::Skips, Self::Setlist, Self::Scan]
            .into_iter()
            .find(|k| k.word() == word)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderSnapshot {
    pub proposal_id: String,
    pub kind: OrderKind,
    pub subject: String,
    pub created_at: i64,
    /// Hash of the value the request wrote, to tell whether it was changed since.
    pub written_sha: String,
    /// The value before the write, as JSON text.
    pub before: String,
}

pub(crate) fn migrate_v9(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE order_snapshots (proposal_id TEXT NOT NULL CHECK(length(proposal_id)=32),
           kind TEXT NOT NULL CHECK(kind IN ('pair','skips','setlist','scan')), subject TEXT NOT NULL,
           created_at INTEGER NOT NULL, bytes INTEGER NOT NULL, written_sha TEXT NOT NULL,
           before_json TEXT NOT NULL, PRIMARY KEY(proposal_id, kind, subject));
         CREATE INDEX order_snapshots_created ON order_snapshots(created_at);
         INSERT INTO schema_version VALUES (9);",
    )
}

impl Store {
    /// Keep `before` for `proposal_id`. `TooLarge` (nothing kept) for a value over the cap: the caller then does not
    /// write. An error means nothing was kept, and the caller must not write either.
    pub fn save_order_snapshot(
        &self,
        proposal_id: &str,
        kind: OrderKind,
        subject: &str,
        before: &str,
        written_sha: &str,
        now: i64,
    ) -> rusqlite::Result<Saved> {
        if before.len() > MAX_SNAPSHOT_BYTES || subject.len() > 512 {
            return Ok(Saved::TooLarge);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM order_snapshots WHERE created_at <= ?1",
            [now - KEEP_SECONDS],
        )?;
        loop {
            let total: i64 = tx.query_row(
                "SELECT COALESCE(SUM(bytes),0) FROM order_snapshots",
                [],
                |r| r.get(0),
            )?;
            if total + before.len() as i64 <= MAX_TOTAL_BYTES {
                break;
            }
            let dropped = tx.execute(
                "DELETE FROM order_snapshots WHERE rowid = (SELECT rowid FROM order_snapshots ORDER BY created_at, rowid LIMIT 1)",
                [],
            )?;
            if dropped == 0 {
                break;
            }
        }
        tx.execute(
            "INSERT INTO order_snapshots(proposal_id, kind, subject, created_at, bytes, written_sha, before_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                proposal_id,
                kind.word(),
                subject,
                now,
                before.len() as i64,
                written_sha,
                before
            ],
        )?;
        tx.commit()?;
        Ok(Saved::Kept)
    }

    /// Set the hash of what the request wrote, once it is known (a scan only knows it after it has read the order).
    pub fn set_order_snapshot_written(
        &self,
        proposal_id: &str,
        kind: OrderKind,
        subject: &str,
        written_sha: &str,
    ) -> rusqlite::Result<()> {
        self.db().execute(
            "UPDATE order_snapshots SET written_sha=?4 WHERE proposal_id=?1 AND kind=?2 AND subject=?3",
            params![proposal_id, kind.word(), subject, written_sha],
        )?;
        Ok(())
    }

    /// Every copy a request kept, in the order they were made, while within their 30 days.
    pub fn order_snapshots(
        &self,
        proposal_id: &str,
        now: i64,
    ) -> rusqlite::Result<Vec<OrderSnapshot>> {
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT proposal_id, kind, subject, created_at, written_sha, before_json
             FROM order_snapshots WHERE proposal_id=?1 AND created_at > ?2 ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map(params![proposal_id, now - KEEP_SECONDS], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (proposal_id, kind, subject, created_at, written_sha, before) = row?;
            if let Some(kind) = OrderKind::parse(&kind) {
                out.push(OrderSnapshot {
                    proposal_id,
                    kind,
                    subject,
                    created_at,
                    written_sha,
                    before,
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn copies_are_kept_per_kind_and_subject_and_read_back_exactly() {
        let store = Store::open(None).unwrap();
        for (kind, subject, before) in [
            (OrderKind::Pair, "song-a", "null"),
            (OrderKind::Pair, "song-b", "{\"content_id\":7}"),
            (OrderKind::Skips, "", "{\"plan\":[\"x\"]}\n \u{1f4a1}"),
        ] {
            assert_eq!(
                store
                    .save_order_snapshot(ID, kind, subject, before, "w", 1_000)
                    .unwrap(),
                Saved::Kept
            );
        }
        let all = store.order_snapshots(ID, 1_001).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].before, "{\"plan\":[\"x\"]}\n \u{1f4a1}");
        assert_eq!(all[1].subject, "song-b");
        // The same (kind, subject) twice in one request is refused, so a request cannot overwrite its own copy.
        assert!(store
            .save_order_snapshot(ID, OrderKind::Pair, "song-a", "x", "w", 1_002)
            .is_err());
        assert!(store
            .order_snapshots(&"b".repeat(32), 1_001)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_copy_is_gone_after_thirty_days_and_one_over_the_cap_is_refused() {
        let store = Store::open(None).unwrap();
        store
            .save_order_snapshot(ID, OrderKind::Setlist, "", "null", "w", 1_000)
            .unwrap();
        assert_eq!(
            store
                .order_snapshots(ID, 1_000 + KEEP_SECONDS - 1)
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .order_snapshots(ID, 1_000 + KEEP_SECONDS)
            .unwrap()
            .is_empty());
        let big = "x".repeat(MAX_SNAPSHOT_BYTES + 1);
        assert_eq!(
            store
                .save_order_snapshot(&"b".repeat(32), OrderKind::Scan, "", &big, "w", 2_000)
                .unwrap(),
            Saved::TooLarge
        );
    }
}
