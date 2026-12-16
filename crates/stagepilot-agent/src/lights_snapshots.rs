//! Copies of the lighting data an AI request replaced, so a later request can put it back exactly.
//!
//! One row per (request, kind): the value as it was just BEFORE the write, as the JSON text the Lighting settings
//! hold, plus a hash of what the request wrote (so a restore can say when somebody changed it since). Copies are
//! size-capped (a value too big to keep is never changed by an AI: the writer refuses first), kept for 30 days, and
//! the oldest go first when all of them together pass a total cap. Nothing here reaches the lights.

use crate::store::Store;
use rusqlite::{params, Connection, OptionalExtension};

pub const KEEP_SECONDS: i64 = 30 * 24 * 60 * 60;
/// The largest value one copy may hold. A bigger value is not changed by an AI at all.
pub const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
/// All copies together; the oldest are dropped first when a new one would pass this.
pub const MAX_TOTAL_BYTES: i64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    CueMap,
    Pads,
    Settings,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::CueMap => "cue_map",
            Kind::Pads => "pads",
            Kind::Settings => "settings",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub proposal_id: String,
    pub kind: String,
    /// What the copy is about: the song key for a cue map, empty for the others.
    pub subject: String,
    pub created_at: i64,
    /// Hash of the value the request wrote, to tell whether it was changed since.
    pub written_sha: String,
    /// The value before the write, as JSON text.
    pub before: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    Kept,
    TooLarge,
}

pub(crate) fn migrate_v8(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE lights_snapshots (proposal_id TEXT NOT NULL CHECK(length(proposal_id)=32),
           kind TEXT NOT NULL CHECK(kind IN ('cue_map','pads','settings')), subject TEXT NOT NULL,
           created_at INTEGER NOT NULL, bytes INTEGER NOT NULL, written_sha TEXT NOT NULL,
           before_json TEXT NOT NULL, PRIMARY KEY(proposal_id, kind));
         CREATE INDEX lights_snapshots_created ON lights_snapshots(created_at);
         INSERT INTO schema_version VALUES (8);",
    )
}

impl Store {
    /// Keep `before` for `proposal_id`. Refuses (`TooLarge`) a value over [`MAX_SNAPSHOT_BYTES`]; the caller then does
    /// not write. An error means nothing was kept, and the caller must not write either.
    pub fn save_lights_snapshot(
        &self,
        proposal_id: &str,
        kind: Kind,
        subject: &str,
        before: &str,
        written_sha: &str,
        now: i64,
    ) -> rusqlite::Result<Saved> {
        if before.len() > MAX_SNAPSHOT_BYTES {
            return Ok(Saved::TooLarge);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM lights_snapshots WHERE created_at <= ?1",
            [now - KEEP_SECONDS],
        )?;
        // Make room: drop the oldest copies until this one fits under the total cap.
        loop {
            let total: i64 = tx.query_row(
                "SELECT COALESCE(SUM(bytes),0) FROM lights_snapshots",
                [],
                |r| r.get(0),
            )?;
            if total + before.len() as i64 <= MAX_TOTAL_BYTES {
                break;
            }
            let dropped = tx.execute(
                "DELETE FROM lights_snapshots WHERE rowid = (SELECT rowid FROM lights_snapshots ORDER BY created_at, rowid LIMIT 1)",
                [],
            )?;
            if dropped == 0 {
                break;
            }
        }
        tx.execute(
            "INSERT INTO lights_snapshots(proposal_id, kind, subject, created_at, bytes, written_sha, before_json)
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

    /// The copy a request kept, while it is still within its 30 days.
    pub fn lights_snapshot(
        &self,
        proposal_id: &str,
        kind: Kind,
        now: i64,
    ) -> rusqlite::Result<Option<Snapshot>> {
        self.db()
            .query_row(
                "SELECT proposal_id, kind, subject, created_at, written_sha, before_json
                 FROM lights_snapshots WHERE proposal_id=?1 AND kind=?2 AND created_at > ?3",
                params![proposal_id, kind.word(), now - KEEP_SECONDS],
                |r| {
                    Ok(Snapshot {
                        proposal_id: r.get(0)?,
                        kind: r.get(1)?,
                        subject: r.get(2)?,
                        created_at: r.get(3)?,
                        written_sha: r.get(4)?,
                        before: r.get(5)?,
                    })
                },
            )
            .optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_copy_is_kept_and_read_back_exactly() {
        let store = Store::open(None).unwrap();
        let before = "{\"a\":1}\n \u{1f4a1}";
        assert_eq!(
            store
                .save_lights_snapshot(ID, Kind::CueMap, "song-1", before, "w", 1_000)
                .unwrap(),
            Saved::Kept
        );
        let found = store
            .lights_snapshot(ID, Kind::CueMap, 1_001)
            .unwrap()
            .unwrap();
        assert_eq!(found.before, before);
        assert_eq!(found.subject, "song-1");
        assert_eq!(found.written_sha, "w");
        // The same request keeps one copy per kind, and another kind is another copy.
        assert!(store
            .lights_snapshot(ID, Kind::Pads, 1_001)
            .unwrap()
            .is_none());
        assert!(store
            .save_lights_snapshot(ID, Kind::CueMap, "song-1", before, "w", 1_002)
            .is_err());
    }

    #[test]
    fn a_copy_is_gone_after_thirty_days_and_one_over_the_cap_is_refused() {
        let store = Store::open(None).unwrap();
        store
            .save_lights_snapshot(ID, Kind::Pads, "", "[]", "w", 1_000)
            .unwrap();
        assert!(store
            .lights_snapshot(ID, Kind::Pads, 1_000 + 30 * 24 * 60 * 60 - 1)
            .unwrap()
            .is_some());
        assert!(store
            .lights_snapshot(ID, Kind::Pads, 1_000 + 30 * 24 * 60 * 60)
            .unwrap()
            .is_none());
        let big = "x".repeat(MAX_SNAPSHOT_BYTES + 1);
        assert_eq!(
            store
                .save_lights_snapshot(&"b".repeat(32), Kind::CueMap, "k", &big, "w", 2_000)
                .unwrap(),
            Saved::TooLarge
        );
        assert!(store
            .lights_snapshot(&"b".repeat(32), Kind::CueMap, 2_001)
            .unwrap()
            .is_none());
    }

    #[test]
    fn the_oldest_copies_go_first_when_all_of_them_pass_the_total_cap() {
        let store = Store::open(None).unwrap();
        let chunk = "y".repeat(MAX_SNAPSHOT_BYTES);
        let id = |n: usize| format!("{n:032x}");
        // 16 copies of 4 MiB fill the 64 MiB; the 17th makes the oldest leave.
        for n in 0..17 {
            store
                .save_lights_snapshot(&id(n), Kind::CueMap, "k", &chunk, "w", 10_000 + n as i64)
                .unwrap();
        }
        assert!(store
            .lights_snapshot(&id(0), Kind::CueMap, 10_100)
            .unwrap()
            .is_none());
        assert!(store
            .lights_snapshot(&id(1), Kind::CueMap, 10_100)
            .unwrap()
            .is_some());
        assert!(store
            .lights_snapshot(&id(16), Kind::CueMap, 10_100)
            .unwrap()
            .is_some());
    }
}
