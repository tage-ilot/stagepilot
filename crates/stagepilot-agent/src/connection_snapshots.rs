//! Copies of the connection SETTINGS an AI request replaced (the values of one allow-listed group such as the
//! ProPresenter address and port), so a later request can put them back exactly. Same rules as the lighting and song
//! order copies: one row per (request, group) holding the group's values just BEFORE the write as JSON text plus a hash
//! of what the request wrote, size-capped, kept for 30 days, the oldest go first when all together pass a total cap.
//!
//! A copy holds only the keys an AI may change (addresses, ports, switches, names, ranges). It is built from an
//! allow-list, never from a whole settings block, so no credential, password, key or token can be in it.

use crate::lights_snapshots::{Saved, KEEP_SECONDS, MAX_SNAPSHOT_BYTES, MAX_TOTAL_BYTES};
use crate::store::Store;
use rusqlite::{params, Connection};

/// The connection groups whose settings an AI may change and that keep a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConnKind {
    PlanningCenter,
    ProPresenter,
    Playback,
    Midi,
    General,
}

impl ConnKind {
    pub const ALL: [ConnKind; 5] = [
        ConnKind::PlanningCenter,
        ConnKind::ProPresenter,
        ConnKind::Playback,
        ConnKind::Midi,
        ConnKind::General,
    ];

    pub fn word(self) -> &'static str {
        match self {
            ConnKind::PlanningCenter => "planning_center",
            ConnKind::ProPresenter => "propresenter",
            ConnKind::Playback => "playback",
            ConnKind::Midi => "midi",
            ConnKind::General => "general",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.word() == word)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnSnapshot {
    pub proposal_id: String,
    pub kind: ConnKind,
    pub created_at: i64,
    /// Hash of the values the request wrote, to tell whether they were changed since.
    pub written_sha: String,
    /// The group's allow-listed values before the write, as JSON text.
    pub before: String,
}

pub(crate) fn migrate_v10(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE connection_snapshots (proposal_id TEXT NOT NULL CHECK(length(proposal_id)=32),
           kind TEXT NOT NULL CHECK(kind IN ('planning_center','propresenter','playback','midi','general')),
           created_at INTEGER NOT NULL, bytes INTEGER NOT NULL, written_sha TEXT NOT NULL,
           before_json TEXT NOT NULL, PRIMARY KEY(proposal_id, kind));
         CREATE INDEX connection_snapshots_created ON connection_snapshots(created_at);
         INSERT INTO schema_version VALUES (10);",
    )
}

impl Store {
    /// Keep `before` for `proposal_id` and `kind`. `TooLarge` (nothing kept) for a value over the cap: the caller then
    /// does not write. An error means nothing was kept, and the caller must not write either.
    pub fn save_connection_snapshot(
        &self,
        proposal_id: &str,
        kind: ConnKind,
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
            "DELETE FROM connection_snapshots WHERE created_at <= ?1",
            [now - KEEP_SECONDS],
        )?;
        loop {
            let total: i64 = tx.query_row(
                "SELECT COALESCE(SUM(bytes),0) FROM connection_snapshots",
                [],
                |r| r.get(0),
            )?;
            if total + before.len() as i64 <= MAX_TOTAL_BYTES {
                break;
            }
            let dropped = tx.execute(
                "DELETE FROM connection_snapshots WHERE rowid = (SELECT rowid FROM connection_snapshots ORDER BY created_at, rowid LIMIT 1)",
                [],
            )?;
            if dropped == 0 {
                break;
            }
        }
        tx.execute(
            "INSERT INTO connection_snapshots(proposal_id, kind, created_at, bytes, written_sha, before_json)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                proposal_id,
                kind.word(),
                now,
                before.len() as i64,
                written_sha,
                before
            ],
        )?;
        tx.commit()?;
        Ok(Saved::Kept)
    }

    /// Every copy a request kept, in the order they were made, while within their 30 days.
    pub fn connection_snapshots(
        &self,
        proposal_id: &str,
        now: i64,
    ) -> rusqlite::Result<Vec<ConnSnapshot>> {
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT proposal_id, kind, created_at, written_sha, before_json
             FROM connection_snapshots WHERE proposal_id=?1 AND created_at > ?2 ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map(params![proposal_id, now - KEEP_SECONDS], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (proposal_id, kind, created_at, written_sha, before) = row?;
            if let Some(kind) = ConnKind::parse(&kind) {
                out.push(ConnSnapshot {
                    proposal_id,
                    kind,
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
    fn copies_are_kept_per_group_and_read_back_exactly() {
        let store = Store::open(None).unwrap();
        for (kind, before) in [
            (
                ConnKind::ProPresenter,
                "{\"host\":\"10.0.0.5\",\"port\":1025}",
            ),
            (ConnKind::General, "{\"timezone\":\"UTC\"}\n \u{1f4a1}"),
        ] {
            assert_eq!(
                store
                    .save_connection_snapshot(ID, kind, before, "w", 1_000)
                    .unwrap(),
                Saved::Kept
            );
        }
        let all = store.connection_snapshots(ID, 1_001).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].kind, ConnKind::ProPresenter);
        assert_eq!(all[1].before, "{\"timezone\":\"UTC\"}\n \u{1f4a1}");
        // The same group twice in one request is refused: a request cannot overwrite its own copy.
        assert!(store
            .save_connection_snapshot(ID, ConnKind::General, "x", "w", 1_002)
            .is_err());
        assert!(store
            .connection_snapshots(&"b".repeat(32), 1_001)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_copy_is_gone_after_thirty_days_and_one_over_the_cap_is_refused() {
        let store = Store::open(None).unwrap();
        store
            .save_connection_snapshot(ID, ConnKind::Midi, "{}", "w", 1_000)
            .unwrap();
        assert_eq!(
            store
                .connection_snapshots(ID, 1_000 + 30 * 24 * 60 * 60 - 1)
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .connection_snapshots(ID, 1_000 + 30 * 24 * 60 * 60)
            .unwrap()
            .is_empty());
        let big = "x".repeat(MAX_SNAPSHOT_BYTES + 1);
        assert_eq!(
            store
                .save_connection_snapshot(&"b".repeat(32), ConnKind::Playback, &big, "w", 2_000)
                .unwrap(),
            Saved::TooLarge
        );
    }

    #[test]
    fn the_oldest_copies_go_first_when_all_together_pass_the_total_cap() {
        let store = Store::open(None).unwrap();
        let chunk = "x".repeat(MAX_SNAPSHOT_BYTES);
        let id = |n: usize| format!("{n:032x}");
        for n in 0..17 {
            store
                .save_connection_snapshot(&id(n), ConnKind::Midi, &chunk, "w", 10_000 + n as i64)
                .unwrap();
        }
        assert!(store
            .connection_snapshots(&id(0), 10_100)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.connection_snapshots(&id(16), 10_100).unwrap().len(),
            1
        );
    }
}
