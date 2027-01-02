//! Another import of a song that is only read for how Playback counts its slides (AG-40, `follow::key`).
//!
//! The file stays in the Songs library, because StagePilot deletes nothing. It carries the song's MultiTracks number, so without care it
//! would be a second file of that song. Its name says what it is, and [`AddSongs::songs_index`] is where every plan, title look-up and
//! import gets its files from: a key file is never in it. No playlist, copy or existing file is touched here.

use super::apply::{explain_import, Failure, Run};
use super::plan::{clean_name, lower, stem};
use super::{AddSongs, Guard, Progress};
use crate::link::api::ApiError;
use crate::link::{ImportRequest, IndexEntry, LinkError, SONGS_LIBRARY};
use serde_json::Value;

/// What the name of every key file has in it. ProPresenter cuts a name at a dot, so there is none.
const KEY_MARK: &str = "(stagepilot key";
/// The longest name of a key file, in letters (as `plan::MAX_NAME`).
const LONGEST: usize = 80;
/// What the import dialog's script says when the song has no version with that many lines.
const NO_SUCH_LINES: &str = "lines per slide could not be set";

/// Whether a file of a library is only a key: never the source of a song and never offered as one.
pub fn is_key_file(file: &str) -> bool {
    file.to_lowercase().contains(KEY_MARK)
}

/// `Song (StagePilot key, 2 lines)`, with a number when that is taken. The song's name is cut, never the rest.
fn key_name(title: &str, lines: u8, taken: &[String]) -> String {
    let unit = if lines == 1 { "line" } else { "lines" };
    let name = |n: usize| {
        let mark = match n {
            1 => format!(" (StagePilot key, {lines} {unit})"),
            n => format!(" (StagePilot key, {lines} {unit}, no {n})"),
        };
        let room = LONGEST.saturating_sub(mark.chars().count());
        let base: String = clean_name(title).chars().take(room).collect();
        format!("{}{mark}", base.trim_end()).trim().to_string()
    };
    let free = |name: &String| !taken.iter().any(|t| lower(stem(t)) == lower(name));
    (1..).map(name).find(free).unwrap_or_default()
}

/// How one import went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyImport {
    /// The file in the Songs library and what is in it. `notes`: what else is not as it was before, for the person to look at.
    Made {
        file: String,
        bytes: Vec<u8>,
        notes: Vec<String>,
    },
    /// ProPresenter has no version of the song with that many lines. Nothing was imported.
    NotPossible,
    /// It did not happen, or what came is not the song, and why. `file`: something was imported all the same.
    Stopped { why: String, file: Option<String> },
}

fn stopped(why: impl Into<String>) -> KeyImport {
    KeyImport::Stopped {
        why: why.into(),
        file: None,
    }
}

/// The reason without what to press in the import window.
fn reason(failed: &Failure) -> String {
    failed.text.replace("press Try again", "try again")
}

impl AddSongs {
    /// Every song file but the key files, and the names of those.
    pub(super) async fn songs_index(&self) -> Result<(Vec<IndexEntry>, Vec<String>), LinkError> {
        let (keys, songs): (Vec<IndexEntry>, _) = self
            .host
            .song_index()
            .await?
            .into_iter()
            .partition(|e| is_key_file(&e.file));
        Ok((songs, keys.into_iter().map(|e| e.file).collect()))
    }

    /// The key files of a song that are in the Songs library already, with their bytes.
    pub async fn key_files(&self, multitracks_id: u64) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for entry in self.host.song_index().await.unwrap_or_default() {
            if entry.library == SONGS_LIBRARY
                && is_key_file(&entry.file)
                && entry.multitracks_id == Some(multitracks_id)
            {
                if let Ok(bytes) = self.host.read_file(&entry.library, &entry.file).await {
                    out.push((entry.file, bytes));
                }
            }
        }
        out
    }

    /// Why ProPresenter's screen cannot be used now, in a sentence.
    pub async fn screen_blocker(&self) -> Option<String> {
        let block = self.screen_problem().await?;
        Some(reason(&block.failure()))
    }

    /// Imports the song with `lines` per slide under a name of its own. The guards are the ones of any import: no song plays, the screen is
    /// unlocked and shows nothing. `playlist`: one that must be the same afterwards.
    pub async fn import_key(
        &self,
        multitracks_id: u64,
        title: &str,
        lines: u8,
        playlist: Option<&str>,
        guard: &dyn Guard,
        progress: &dyn Progress,
    ) -> KeyImport {
        if let Err(why) = guard.check() {
            return stopped(why);
        }
        if let Err(block) = self.screen_gate().await {
            return stopped(reason(&block.failure()));
        }
        let taken = match self.host.song_index().await {
            Ok(index) => index.into_iter().map(|e| e.file).collect::<Vec<_>>(),
            Err(error) => return stopped(error.words()),
        };
        let before = self.rows_of(playlist).await;
        let run = Run::new(progress);
        let step = super::Step::Import;
        run.say(None, step, super::StepState::Running, "Importing a key.");
        let imported = self
            .host
            .import_song(&ImportRequest {
                multitracks_id: multitracks_id.to_string(),
                name: key_name(title, lines, &taken),
                playlist: None,
                title: Some(title.to_string()),
                lines_per_slide: Some(lines),
            })
            .await;
        let file = match imported {
            Ok(file) => file,
            Err(error) if error.words().to_lowercase().contains(NO_SUCH_LINES) => {
                return KeyImport::NotPossible;
            }
            Err(error) => {
                let locked = self.host.screen_locked().await;
                return stopped(reason(&explain_import(&error, multitracks_id, locked)));
            }
        };
        run.say(None, step, super::StepState::Done, "Imported a key.");
        let with = |why: String| KeyImport::Stopped {
            why,
            file: Some(file.clone()),
        };
        if let Err(failed) = self.is_the_song(&file, multitracks_id).await {
            return with(reason(&failed));
        }
        let mut notes = Vec::new();
        let (why, hazard) = self.settle_import(&file, guard).await;
        notes.extend(why.map(|why| why.words(title)));
        notes.extend(hazard);
        let showing = self.api.layers().await.map(|l| l.on_screen().join(", "));
        if let Some(showing) = showing.ok().filter(|s| !s.is_empty()) {
            notes.push(format!("Something is on ProPresenter's output since the import ({showing}). StagePilot cleared nothing, because someone may be live: look at ProPresenter's outputs."));
        }
        if before != self.rows_of(playlist).await {
            notes.push("The playlist in ProPresenter is not as it was before the import, which was meant to leave it alone: look at it in ProPresenter.".into());
        }
        match self.host.read_file(SONGS_LIBRARY, &file).await {
            Ok(bytes) => KeyImport::Made { file, bytes, notes },
            Err(error) => with(error.words()),
        }
    }

    async fn rows_of(&self, playlist: Option<&str>) -> Option<Result<Value, ApiError>> {
        match playlist {
            Some(id) => Some(self.api.playlist(id).await.map(|p| p["items"].clone())),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_says_what_it_is_and_is_free_and_known_again() {
        let one = key_name("Harbour. Light / Home", 2, &[]);
        assert_eq!(one, "Harbour Light Home (StagePilot key, 2 lines)");
        let taken = ["harbour light home (stagepilot KEY, 2 lines).pro".to_string()];
        let two = key_name("Harbour. Light / Home", 2, &taken);
        assert_eq!(two, "Harbour Light Home (StagePilot key, 2 lines, no 2)");
        let long = key_name(&"word ".repeat(40), 1, &[]);
        assert!(long.chars().count() <= LONGEST, "{long}");
        assert!(long.ends_with("(StagePilot key, 1 line)"), "{long}");
        for name in [one, two, long] {
            assert!(is_key_file(&format!("{name}.pro")), "{name}");
        }
        for song in ["Harbour Light (2).pro", "The Key.pro", "StagePilot.pro"] {
            assert!(!is_key_file(song), "{song}");
        }
    }
}
