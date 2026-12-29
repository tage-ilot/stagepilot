//! The names of the fixtures StagePilot holds with overrides, in a small file next to the settings.
//!
//! Lightkey keeps an override until it is cleared. When StagePilot ends without its normal quit (a crash, a power cut) nobody
//! clears them, and after the restart it no longer knew which fixtures it had held. The plugin writes the names down when the set
//! changes (never per cue), a normal quit takes the file away, and a start that finds one releases exactly those fixtures.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "lightkey-held-fixtures.json";

#[derive(Serialize, Deserialize)]
struct Saved {
    schema_version: u8,
    fixtures: BTreeSet<String>,
}

pub(crate) struct HeldFile {
    path: PathBuf,
}

impl HeldFile {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The names a run before this one left behind. A damaged file is logged and counts as empty: nothing is released on a guess.
    pub(crate) fn load(&self) -> BTreeSet<String> {
        let text = match std::fs::read(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return BTreeSet::new(),
            Err(error) => {
                tracing::warn!(%error, "lightkey_held_fixtures_unreadable");
                return BTreeSet::new();
            }
        };
        match serde_json::from_slice::<Saved>(&text) {
            Ok(saved) => saved
                .fixtures
                .into_iter()
                .filter(|n| !n.is_empty())
                .collect(),
            Err(_) => {
                tracing::warn!("lightkey_held_fixtures_damaged");
                let _ = std::fs::remove_file(&self.path);
                BTreeSet::new()
            }
        }
    }

    /// Replaces the file in one step; no names, no file.
    pub(crate) fn save(&self, fixtures: &BTreeSet<String>) -> std::io::Result<()> {
        if fixtures.is_empty() {
            return match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let temporary = parent.join(format!(
            ".{FILE_NAME}.{}.tmp",
            uuid::Uuid::new_v4().simple()
        ));
        let written = write_private(&temporary, fixtures)
            .and_then(|()| std::fs::rename(&temporary, &self.path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        written
    }
}

fn write_private(path: &Path, fixtures: &BTreeSet<String>) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let text = serde_json::to_vec(&Saved {
        schema_version: 1,
        fixtures: fixtures.clone(),
    })?;
    file.write_all(&text)?;
    file.sync_all()
}
