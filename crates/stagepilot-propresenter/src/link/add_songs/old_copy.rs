//! ProPresenter keeps a document it has opened in memory by its FILE NAME (AG-36, measured on ProPresenter 19).
//!
//! When a copy was removed from the Playback folder while ProPresenter runs and another file gets its name, ProPresenter goes on playing
//! the old one: under the old presentation uuid, with the old arrangement. It also still lists removed copies until it restarts. So:
//!
//! * a new copy gets a name that neither the folder nor ProPresenter's own list has, and that StagePilot has not used before as far as
//!   it knows (the songs it remembers, its playlist backups): [`AddSongs::used_copy_names`];
//! * ProPresenter must know a copy by the uuid that is in its file: [`AddSongs::plays_an_older_file`]. If not, the copy is made once more
//!   under a new name, and when that does not help the song is not added and says why.

use super::plan::{is_numbered, items_of, lower, stem};
use super::{AddSongs, SongResult, SongStatus};
use crate::link::api::LibraryEntry;
use crate::link::PLAYBACK_LIBRARY;
use crate::pro_file::{presentation_uuid, with_new_uuids};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

/// The code of a song that was not added because ProPresenter plays an older file under its name.
pub const OLD_COPY_CODE: &str = "old_copy_open";

pub(super) fn old_copy_words(name: &str) -> String {
    format!(
        "ProPresenter still plays an older copy of \"{name}\" that it has in memory. Restart ProPresenter, then add the song again."
    )
}

impl AddSongs {
    /// Names of copies (`Song (2)`), lower case, that must not be given to a new one although no file has them now.
    pub(super) fn used_copy_names(&self, listed: &[LibraryEntry]) -> BTreeSet<String> {
        let listed = listed.iter().map(|e| e.display_name(PLAYBACK_LIBRARY));
        let known = self.used_names.iter().map(|n| stem(n).to_string());
        listed
            .chain(known)
            .chain(self.names_in_backups())
            .filter(|name| is_numbered(name))
            .map(|name| lower(&name))
            .collect()
    }

    /// The names of the songs in the playlist backups (a backup that cannot be read says nothing).
    fn names_in_backups(&self) -> Vec<String> {
        let Ok(files) = std::fs::read_dir(&self.backup_dir) else {
            return Vec::new();
        };
        files
            .filter_map(|f| Some(f.ok()?.path()))
            .filter(|path| path.extension().is_some_and(|x| x == "json"))
            .filter_map(|path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok())
            .flat_map(|playlist| items_of(&playlist))
            .map(|item| super::plan::item_name(&item))
            .collect()
    }

    /// Whether ProPresenter knows the copy `name` by another uuid than the one in its file. A file that a person duplicated has its uuid
    /// in two files, and ProPresenter may give one of them its own: that is no older file.
    pub(super) async fn plays_an_older_file(&self, name: &str, known_by: &str) -> bool {
        let file = format!("{name}.pro");
        let Ok(bytes) = self.host.read_file(PLAYBACK_LIBRARY, &file).await else {
            return false;
        };
        let Some(own) = presentation_uuid(&bytes) else {
            return false;
        };
        if known_by.is_empty() || own.eq_ignore_ascii_case(known_by) {
            return false;
        }
        for other in self
            .host
            .list_library(PLAYBACK_LIBRARY)
            .await
            .unwrap_or_default()
        {
            if other.name == file {
                continue;
            }
            if let Ok(bytes) = self.host.read_file(PLAYBACK_LIBRARY, &other.name).await {
                if presentation_uuid(&bytes).is_some_and(|u| u.eq_ignore_ascii_case(&own)) {
                    return false;
                }
            }
        }
        true
    }

    /// The same song as the copy `name` in a new file with a name that was never used, its uuids all new. `Err`: why not.
    pub(super) async fn copy_under_a_new_name(&self, name: &str) -> Result<String, String> {
        let bytes = self
            .host
            .read_file(PLAYBACK_LIBRARY, &format!("{name}.pro"))
            .await
            .map_err(|e| e.words())?;
        let new_uuid = self.new_uuid.clone();
        let bytes = with_new_uuids(&bytes, &mut || new_uuid()).map_err(|e| e.words())?;
        let digest = hex::encode(Sha256::digest(&bytes));
        let listed = self.playback_entries().await.unwrap_or_default();
        let mut taken = self.used_copy_names(&listed);
        let files = self
            .host
            .list_library(PLAYBACK_LIBRARY)
            .await
            .map_err(|e| e.words())?;
        taken.extend(files.iter().map(|f| lower(stem(&f.name))));
        taken.insert(lower(name));
        let made = super::plan::peek_copy_name(super::plan::strip_copy_suffix(name), &taken);
        self.host
            .create_file(PLAYBACK_LIBRARY, &format!("{made}.pro"), &bytes, &digest)
            .await
            .map_err(|e| e.words())?;
        Ok(made)
    }

    /// After the playlist was written: every added copy whose row ProPresenter shows under another uuid than its file's is not reported
    /// as added. `checked`: the uuids already compared with the files. Returns what differs.
    pub(super) async fn rows_of_older_files(
        &self,
        back: &[Value],
        added: &[(String, String)],
        checked: &HashMap<String, String>,
        results: &mut [SongResult],
    ) -> Vec<String> {
        let mut out = Vec::new();
        for (ref_id, name) in added {
            let Some(result) = results
                .iter_mut()
                .find(|r| &r.ref_id == ref_id && r.status == SongStatus::Added)
            else {
                continue;
            };
            let rows = back.iter().filter(|i| super::plan::item_name(i) == *name);
            let mut uuids = rows
                .filter_map(|i| i["presentation_info"]["presentation_uuid"].as_str())
                .filter(|u| !u.is_empty());
            let Some(uuid) = uuids.next_back() else {
                continue;
            };
            let same = checked
                .get(ref_id)
                .is_some_and(|known| known.eq_ignore_ascii_case(uuid));
            if !same && self.plays_an_older_file(name, uuid).await {
                result.fail_as_old_copy(name);
                out.push(result.text.clone());
            }
        }
        out
    }
}

impl SongResult {
    pub(super) fn fail_as_old_copy(&mut self, name: &str) {
        self.status = SongStatus::Failed;
        self.code = Some(OLD_COPY_CODE.into());
        self.text = old_copy_words(name);
    }
}
