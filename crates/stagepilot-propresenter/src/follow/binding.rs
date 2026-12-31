//! Where a song lives in ProPresenter: the binding of a plan song (by its MultiTracks number, Playback's `content_id`) to the
//! playlist item and the `Playback` copy of its file (design `SPEC.md`, rule 7).
//!
//! * (a) **Remembered** when the Presenter Link adds the song to a playlist ([`BindingStore`], persisted beside the settings
//!   file; a missing or damaged file means nothing is remembered).
//! * (b) **Found on demand** in the ACTIVE playlist ([`find_in_active_playlist`]): the playlist item whose presentation file
//!   (read through the Presenter Link host, local or helper) carries that MultiTracks number and a selected `Playback`
//!   arrangement.
//!
//! The arrangement hash is part of the binding: a file whose arrangement is not the one that was remembered is not followed.

use super::key::SongKey;
use super::slides::{bound_groups, file_slides, BoundGroup, Own, Slide, Unsure};
use super::{arrangement_hash_of, MapError, SongMap, HASH_VERSION};
use crate::link::api::{ApiError, ProPresenterApi};
use crate::link::{LibraryFile, LinkError, ProPresenterHost, PLAYBACK_LIBRARY};
use crate::pro_file::Song;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A plan song's place in ProPresenter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// The MultiTracks number (Playback's `content_id`).
    pub content_id: u64,
    pub playlist_id: String,
    /// The item's position in the playlist when it was seen (it is looked up again before the item is triggered).
    pub item_index: usize,
    /// The presentation's uuid: what `GET /v1/presentation/active` says while the song is on screen.
    pub presentation_uuid: String,
    /// The song file in the `Playback` library, with `.pro`.
    pub file: String,
    /// `SongMap::arrangement_hash` of the file when the song was bound: the ordered ids of the groups the `Playback`
    /// arrangement plays.
    pub arrangement_hash: String,
    /// Which version of the hash `arrangement_hash` is. Bindings saved before the hash stopped depending on cue counts have none
    /// (0): they are rebuilt from the file as it is, silently, the first time the song is judged.
    #[serde(default)]
    pub hash_version: u8,
    /// The cue count of each group of the file, in file order, when the song was bound. All a binding from before `slides` knows of
    /// them.
    #[serde(default)]
    pub group_cues: Vec<usize>,
    /// Every slide of every group when the song was bound: what tells the song's own slides from added ones ([`super::slides`]).
    /// Empty in a binding saved by an older StagePilot, until the file is seen to be as it was then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<BoundGroup>,
}

impl Binding {
    /// The song's own slides in its file as it is now.
    pub fn own(&self, map: &SongMap, slides: &[Vec<Slide>]) -> Result<Own, Unsure> {
        let known = self.hash_version >= HASH_VERSION;
        let own = if known && !self.slides.is_empty() {
            Own::from_bound(&self.slides, &self.arrangement_hash, map, slides)
        } else {
            let hash = known.then_some(self.arrangement_hash.as_str());
            Own::from_counts(&self.group_cues, hash, map)
        };
        own.map(|own| own.saying(slides))
    }

    /// Brings a binding saved by an older StagePilot up to date, as far as the file still says what it was: the fingerprint of the
    /// arrangement, and the slides only when no group has another number of them than it had. A file that was changed since is
    /// never taken for the original. Says whether anything changed.
    pub(super) fn bring_up_to_date(&mut self, map: &SongMap, slides: &[Vec<Slide>]) -> bool {
        if self.hash_version >= HASH_VERSION && !self.slides.is_empty() {
            return false;
        }
        let Ok(own) = self.own(map, slides) else {
            return false;
        };
        let before = (self.hash_version, self.slides.len());
        if self.hash_version < HASH_VERSION {
            self.arrangement_hash = own.map.arrangement_hash();
            self.hash_version = HASH_VERSION;
        }
        if own.is_unchanged() && !self.group_cues.is_empty() {
            self.slides = bound_groups(map, slides);
        }
        before != (self.hash_version, self.slides.len())
    }

    /// This binding, just made from the file as it is now, with what `old` knows of the same presentation: slides added since then
    /// stay added ones when the song is found again or added again. The arrangement is the one the file has now.
    pub(super) fn knowing(
        mut self,
        old: Option<&Binding>,
        map: &SongMap,
        slides: &[Vec<Slide>],
    ) -> Self {
        let Some(old) =
            old.filter(|o| o.file == self.file && o.presentation_uuid == self.presentation_uuid)
        else {
            return self;
        };
        if old.slides.is_empty() || old.hash_version < HASH_VERSION {
            let changed = match old.own(map, slides) {
                Ok(own) => !own.is_unchanged(),
                Err(unsure) => unsure == Unsure::Slides,
            };
            if changed {
                self.arrangement_hash.clone_from(&old.arrangement_hash);
                self.hash_version = old.hash_version;
                self.group_cues.clone_from(&old.group_cues);
                self.slides = Vec::new();
            }
            return self;
        }
        let known: Vec<&str> = map
            .arrangement()
            .iter()
            .map(|g| map.groups()[*g].uuid.as_str())
            .filter(|uuid| old.slides.iter().any(|b| b.uuid.eq_ignore_ascii_case(uuid)))
            .collect();
        if !known.is_empty() {
            self.arrangement_hash = arrangement_hash_of(known.into_iter());
            self.group_cues.clone_from(&old.group_cues);
            self.slides.clone_from(&old.slides);
        }
        self
    }
}

/// The most keys that are kept, for all songs together.
const MAX_KEYS: usize = 400;

/// What is remembered between runs.
pub trait BindingStore: Send + Sync {
    /// Every remembered binding by MultiTracks number. A file that is missing or damaged remembers nothing.
    fn all(&self) -> BTreeMap<u64, Binding>;
    /// Remembers (or replaces) the binding of a song.
    fn remember(&self, binding: Binding) -> Result<(), String>;
    fn forget(&self, content_id: u64);
    /// The keys learned for songs ([`SongKey`]), the newest first.
    fn keys(&self) -> Vec<SongKey>;
    /// Keeps a key. One for the same song and lines per slide is replaced.
    fn learn(&self, key: SongKey) -> Result<(), String>;
}

/// `keys` with a new one in front, in place of an older one for the same song and lines per slide.
fn with_key(keys: Vec<SongKey>, key: SongKey) -> Vec<SongKey> {
    let other = |k: &SongKey| (k.content_id, k.lines) != (key.content_id, key.lines);
    let older: Vec<SongKey> = keys.into_iter().filter(other).collect();
    std::iter::once(key).chain(older).take(MAX_KEYS).collect()
}

/// Bindings kept in memory only (tests, the demo).
#[derive(Default)]
pub struct MemoryBindingStore {
    songs: Mutex<BTreeMap<u64, Binding>>,
    keys: Mutex<Vec<SongKey>>,
}

impl BindingStore for MemoryBindingStore {
    fn all(&self) -> BTreeMap<u64, Binding> {
        self.songs.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn remember(&self, binding: Binding) -> Result<(), String> {
        self.songs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(binding.content_id, binding);
        Ok(())
    }

    fn forget(&self, content_id: u64) {
        self.songs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&content_id);
    }

    fn keys(&self) -> Vec<SongKey> {
        self.keys.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn learn(&self, key: SongKey) -> Result<(), String> {
        let mut keys = self.keys.lock().unwrap_or_else(|p| p.into_inner());
        *keys = with_key(std::mem::take(&mut *keys), key);
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
struct FileBody {
    schema_version: u8,
    songs: Vec<Binding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    keys: Vec<SongKey>,
}

/// `presenter-follow-bindings.json` beside the settings file, replaced atomically (temp file, then rename). Holds ids, file
/// and group names, counts and fingerprints of slides (also those of [`SongKey`]), never a lyric and never a secret.
pub struct FileBindingStore {
    path: PathBuf,
    warned: Mutex<bool>,
    /// Held from reading the file to writing it: the reader and a job both keep things in it.
    changing: Mutex<()>,
}

impl FileBindingStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            warned: Mutex::new(false),
            changing: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// What the file holds; nothing when it is missing or damaged.
    fn body(&self) -> FileBody {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return FileBody::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|_| {
            let mut warned = self.warned.lock().unwrap_or_else(|p| p.into_inner());
            if !std::mem::replace(&mut *warned, true) {
                tracing::warn!("presenter_follow_bindings_unreadable");
            }
            FileBody::default()
        })
    }

    /// Changes the file; it is written only when `change` says that something is another one now.
    fn change(&self, change: impl FnOnce(&mut FileBody) -> bool) -> Result<(), String> {
        let _changing = self.changing.lock().unwrap_or_else(|p| p.into_inner());
        let mut body = self.body();
        body.schema_version = 1;
        if change(&mut body) {
            self.write(&body)
        } else {
            Ok(())
        }
    }

    fn write(&self, body: &FileBody) -> Result<(), String> {
        // In one line: with every song's slides in it the file is read often and by nobody.
        let text = serde_json::to_string(body).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("the folder could not be made: {e}"))?;
        }
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, text).map_err(|e| format!("the file could not be written: {e}"))?;
        std::fs::rename(&temp, &self.path).map_err(|e| format!("the file could not be saved: {e}"))
    }
}

impl BindingStore for FileBindingStore {
    fn all(&self) -> BTreeMap<u64, Binding> {
        let songs = self.body().songs.into_iter();
        songs.map(|b| (b.content_id, b)).collect()
    }

    fn remember(&self, binding: Binding) -> Result<(), String> {
        self.change(|body| {
            body.songs.retain(|b| b.content_id != binding.content_id);
            body.songs.push(binding);
            body.songs.sort_by_key(|b| b.content_id);
            true
        })
    }

    fn forget(&self, content_id: u64) {
        let _ = self.change(|body| {
            let before = body.songs.len();
            body.songs.retain(|b| b.content_id != content_id);
            body.songs.len() < before
        });
    }

    fn keys(&self) -> Vec<SongKey> {
        self.body().keys
    }

    fn learn(&self, key: SongKey) -> Result<(), String> {
        self.change(|body| {
            body.keys = with_key(std::mem::take(&mut body.keys), key);
            true
        })
    }
}

/// Why a song could not be bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookError {
    /// ProPresenter's API did not answer or answered oddly.
    Api(ApiError),
    /// The ProPresenter computer's files could not be read.
    Host(LinkError),
}

impl LookError {
    pub fn words(&self) -> String {
        match self {
            Self::Api(e) => e.words(),
            Self::Host(e) => e.words(),
        }
    }
}

impl From<ApiError> for LookError {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<LinkError> for LookError {
    fn from(e: LinkError) -> Self {
        Self::Host(e)
    }
}

/// What is read of a `Playback` song file.
#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub multitracks_id: Option<u64>,
    /// The presentation's uuid (empty when the file has none).
    pub uuid: String,
    pub map: Result<SongMap, MapError>,
    /// Every slide of every group, in file order.
    pub slides: Vec<Vec<Slide>>,
}

/// The song files already read, by name, valid while the file's size and time stay the same. One cache serves every look.
#[derive(Default)]
pub struct FileCache {
    parsed: HashMap<String, (u64, i64, Arc<ParsedFile>)>,
    listing: Vec<LibraryFile>,
}

impl FileCache {
    /// Lists the `Playback` library once (so the next reads know which files changed).
    pub async fn refresh(&mut self, host: &dyn ProPresenterHost) -> Result<(), LinkError> {
        self.listing = host.list_library(PLAYBACK_LIBRARY).await?;
        let names: BTreeSet<&str> = self.listing.iter().map(|f| f.name.as_str()).collect();
        self.parsed.retain(|name, _| names.contains(name.as_str()));
        Ok(())
    }

    pub fn has_file(&self, file: &str) -> bool {
        self.listing.iter().any(|f| f.name == file)
    }

    /// The parsed file; read through the host only when it is new or changed. `Ok(None)` when the library has no such file
    /// or the bytes are not a song.
    pub async fn parsed(
        &mut self,
        host: &dyn ProPresenterHost,
        file: &str,
    ) -> Result<Option<Arc<ParsedFile>>, LinkError> {
        let Some(listed) = self.listing.iter().find(|f| f.name == file) else {
            return Ok(None);
        };
        let (size, mtime) = (listed.size, listed.mtime);
        if let Some((s, m, parsed)) = self.parsed.get(file) {
            if *s == size && *m == mtime {
                return Ok(Some(parsed.clone()));
            }
        }
        let bytes = host.read_file(PLAYBACK_LIBRARY, file).await?;
        let Ok(song) = Song::read(&bytes) else {
            return Ok(None);
        };
        let parsed = Arc::new(ParsedFile {
            multitracks_id: song.multitracks_id,
            uuid: song.uuid.clone(),
            map: SongMap::from_song(&song),
            slides: file_slides(&song),
        });
        self.parsed
            .insert(file.to_string(), (size, mtime, parsed.clone()));
        Ok(Some(parsed))
    }
}

impl FileCache {
    /// Whether ProPresenter plays another file than the one in the folder: it keeps a document it has opened in memory by its file name,
    /// so a new file with an old name is played as the old one, under the old uuid (AG-36). `item_uuid` is the presentation uuid a
    /// playlist item states. Letter case says nothing, and neither does a file whose uuid another file has too: a copy a person made in
    /// Finder, for which ProPresenter may have its own uuid.
    pub async fn plays_an_older_file(
        &mut self,
        host: &dyn ProPresenterHost,
        file: &str,
        item_uuid: &str,
    ) -> bool {
        let own = match self.parsed(host, file).await {
            Ok(Some(parsed)) => parsed.uuid.clone(),
            _ => return false,
        };
        if own.is_empty() || item_uuid.is_empty() || own.eq_ignore_ascii_case(item_uuid) {
            return false;
        }
        let others: Vec<String> = self
            .listing
            .iter()
            .map(|f| f.name.clone())
            .filter(|name| name != file)
            .collect();
        for other in others {
            if let Ok(Some(parsed)) = self.parsed(host, &other).await {
                if parsed.uuid.eq_ignore_ascii_case(&own) {
                    return false;
                }
            }
        }
        true
    }
}

/// The presentation uuids the items of a playlist STATE (`presentation_info`), upper case. An item ProPresenter has not opened yet may
/// have none; its own id is then no word about its file.
pub fn stated_uuids(playlist: &Value) -> BTreeSet<String> {
    let items = playlist.get("items").and_then(Value::as_array);
    items
        .into_iter()
        .flatten()
        .filter_map(|item| item["presentation_info"]["presentation_uuid"].as_str())
        .filter(|uuid| !uuid.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

/// One presentation item of a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistItem {
    pub index: usize,
    /// The song's name: the file without `.pro`.
    pub name: String,
    pub presentation_uuid: String,
}

/// The presentation items of a playlist read from `GET /v1/playlist/{id}` (headers and placeholders left out).
pub fn playlist_items(playlist: &Value) -> Vec<PlaylistItem> {
    let Some(items) = playlist.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(position, item)| {
            let kind = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("presentation");
            if kind != "presentation" {
                return None;
            }
            let id = item.get("id")?;
            let name = id.get("name")?.as_str()?.to_string();
            let presentation_uuid = item
                .get("presentation_info")
                .and_then(|p| p.get("presentation_uuid"))
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .or_else(|| id.get("uuid").and_then(Value::as_str))
                .filter(|u| !u.is_empty())?
                .to_string();
            let index = id
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(position);
            Some(PlaylistItem {
                index,
                name,
                presentation_uuid,
            })
        })
        .collect()
}

/// The bindings of the song items of one playlist that are `Playback` copies StagePilot can follow: the file is in the
/// `Playback` library, carries a MultiTracks number and has the `Playback` arrangement selected. `only` limits it to these
/// file names (with `.pro`). The first item wins when a song is in the playlist twice.
pub async fn bindings_in_playlist(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    cache: &mut FileCache,
    playlist_id: &str,
    only: Option<&BTreeSet<String>>,
) -> Result<Vec<Binding>, LookError> {
    let playlist = api.playlist(playlist_id).await?;
    bindings_of_items(host, cache, playlist_id, &playlist_items(&playlist), only).await
}

/// [`bindings_in_playlist`] for items already read.
pub async fn bindings_of_items(
    host: &dyn ProPresenterHost,
    cache: &mut FileCache,
    playlist_id: &str,
    items: &[PlaylistItem],
    only: Option<&BTreeSet<String>>,
) -> Result<Vec<Binding>, LookError> {
    let mut out: Vec<Binding> = Vec::new();
    for item in items {
        let file = format!("{}.pro", item.name);
        if only.is_some_and(|set| !set.contains(&file)) || !cache.has_file(&file) {
            continue;
        }
        let Some(parsed) = cache.parsed(host, &file).await? else {
            continue;
        };
        let (Some(content_id), Ok(map)) = (parsed.multitracks_id, parsed.map.as_ref()) else {
            continue;
        };
        if out.iter().any(|b| b.content_id == content_id) {
            continue;
        }
        out.push(Binding {
            content_id,
            playlist_id: playlist_id.to_string(),
            item_index: item.index,
            presentation_uuid: item.presentation_uuid.clone(),
            file,
            arrangement_hash: map.arrangement_hash(),
            hash_version: HASH_VERSION,
            group_cues: map.groups().iter().map(|g| g.cues).collect(),
            slides: bound_groups(map, &parsed.slides),
        });
    }
    Ok(out)
}

/// The binding of one song found in the ACTIVE playlist (the one ProPresenter triggered last). `Ok(None)` when there is no
/// active playlist or the song is not in it as a followable `Playback` copy.
pub async fn find_in_active_playlist(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    cache: &mut FileCache,
    content_id: u64,
) -> Result<Option<Binding>, LookError> {
    let Some(active) = api.active_playlist().await? else {
        return Ok(None);
    };
    let found = bindings_in_playlist(host, api, cache, &active.playlist_uuid, None).await?;
    Ok(found.into_iter().find(|b| b.content_id == content_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(id: u64) -> Binding {
        Binding {
            content_id: id,
            playlist_id: "PL".into(),
            item_index: 3,
            presentation_uuid: "PU".into(),
            file: "Song.pro".into(),
            arrangement_hash: "abc".into(),
            hash_version: HASH_VERSION,
            group_cues: vec![1, 4],
            slides: Vec::new(),
        }
    }

    #[test]
    fn the_file_store_remembers_across_instances_and_replaces_by_song_number() {
        let dir = std::env::temp_dir().join(format!("sp-binding-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("presenter-follow-bindings.json");
        let store = FileBindingStore::new(&path);
        assert!(store.all().is_empty(), "a missing file remembers nothing");
        store.remember(binding(7)).unwrap();
        let mut other = binding(8);
        other.file = "Other.pro".into();
        store.remember(other.clone()).unwrap();
        let mut moved = binding(7);
        moved.item_index = 9;
        store.remember(moved.clone()).unwrap();
        let again = FileBindingStore::new(&path).all();
        assert_eq!(again.len(), 2);
        assert_eq!(again[&7], moved);
        assert_eq!(again[&8], other);
        store.forget(8);
        assert_eq!(FileBindingStore::new(&path).all().len(), 1);
        // A damaged file remembers nothing and is replaced by the next write.
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(store.all().is_empty());
        store.remember(binding(1)).unwrap();
        assert_eq!(store.all().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_binding_saved_before_the_hash_had_a_version_reads_as_version_0() {
        let dir = std::env::temp_dir().join(format!("sp-binding-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("b.json");
        std::fs::write(
            &path,
            r#"{"schema_version":1,"songs":[{"content_id":7,"playlist_id":"PL","item_index":3,
                "presentation_uuid":"PU","file":"Song.pro","arrangement_hash":"old","group_cues":[1,4]}]}"#,
        )
        .unwrap();
        let all = FileBindingStore::new(&path).all();
        assert_eq!(all[&7].hash_version, 0);
        assert_eq!(all[&7].arrangement_hash, "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_saved_file_holds_ids_and_counts_only() {
        let dir = std::env::temp_dir().join(format!("sp-binding-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("b.json");
        FileBindingStore::new(&path).remember(binding(5)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for word in [
            "content_id",
            "playlist_id",
            "presentation_uuid",
            "arrangement_hash",
        ] {
            assert!(text.contains(word), "{word}");
        }
        for word in ["key", "secret", "password", "lyric"] {
            assert!(!text.to_lowercase().contains(word), "{word}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playlist_items_skip_headers_and_placeholders_and_read_the_presentation_uuid() {
        let playlist = serde_json::json!({"id": {"uuid": "PL"}, "items": [
            {"id": {"uuid": "", "name": "Worship", "index": 0}, "type": "header"},
            {"id": {"uuid": "I1", "name": "Song A", "index": 1}, "type": "presentation",
             "presentation_info": {"presentation_uuid": "P1", "arrangement_name": "Playback"}},
            {"id": {"uuid": "I2", "name": "Gone", "index": 2}, "type": "placeholder"},
            {"id": {"uuid": "I3", "name": "Song B", "index": 3}, "type": "presentation"}
        ]});
        assert_eq!(
            playlist_items(&playlist),
            vec![
                PlaylistItem {
                    index: 1,
                    name: "Song A".into(),
                    presentation_uuid: "P1".into()
                },
                PlaylistItem {
                    index: 3,
                    name: "Song B".into(),
                    presentation_uuid: "I3".into()
                }
            ]
        );
        assert!(playlist_items(&serde_json::json!({"items": 3})).is_empty());
    }
}
