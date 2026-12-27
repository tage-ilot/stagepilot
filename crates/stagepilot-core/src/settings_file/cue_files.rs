//! Disk-only layout. The settings file points at one complete generation. A song directory is
//! also the record that its file should exist; no global catalog needs rewriting on a song save.
//! Removed songs have a small tombstone so their revisions survive and they cannot reappear.
use super::{Extras, Memory, SettingsFileStore};
use crate::config::{validate_cue_map, SongLightingCueMap};
use crate::settings::{PersistentSettings, SETTINGS_SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(super) const SCHEMA: u64 = 3;
pub(super) const POINTER: &str = "cue_map_generation";
/// Longest hex song ID used directly as a name (the ID is then at most 60 bytes).
const LONGEST: usize = 120;
/// The ID of a song whose folder is named after a hash, beside its map.
const ID_FILE: &str = "song-id.json";

pub(super) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid lighting file layout")
}

pub(crate) fn new_private(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        opts.mode(0o600);
        let file = opts.open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    opts.open(path)
}

pub(super) fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = File::open(path)?;
        if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Sync the file before publication. An exclusive copy uses a hard link as an atomic
/// no-replace operation; after a crash its temporary name can never be mistaken for data.
pub(super) fn atomic_file(
    path: &Path,
    exclusive: bool,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let dir = parent(path);
    let tmp = dir.join(format!(".{}.tmp", Uuid::new_v4().simple()));
    checkpoint()?;
    let result = (|| {
        let mut out = BufWriter::with_capacity(256 * 1024, new_private(&tmp)?);
        checkpoint()?;
        write(&mut out)?;
        out.flush()?;
        checkpoint()?;
        out.get_ref().sync_all()?;
        drop(out);
        checkpoint()?;
        if exclusive {
            fs::hard_link(&tmp, path)?;
        } else {
            fs::rename(&tmp, path)?;
        }
        // Once rename succeeds readers have the entire new file, not a failed save. On Unix
        // fsync of the parent makes that rename durable; a failed sync must not remove anything
        // the newly visible file points to. Exclusive backups are synced before proceeding.
        if exclusive {
            checkpoint()?;
            sync_dir(dir)?;
        } else if let Err(error) = checkpoint().and_then(|()| sync_dir(dir)) {
            tracing::warn!(kind = %error.kind(), "StagePilot saved a file but could not sync its folder.");
        }
        Ok(())
    })();
    let _ = fs::remove_file(&tmp);
    result
}

pub(super) fn copy_once(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    if path.try_exists()? {
        return sync_dir(parent(path));
    }
    match atomic_file(path, true, write) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => sync_dir(parent(path)),
        result => result,
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(
    deny_unknown_fields,
    bound(deserialize = "M: Deserialize<'de>, X: Deserialize<'de>")
)]
struct Song<M, X> {
    revision: Option<u32>,
    // Required even for a tombstone: an object without a map is not a deletion.
    #[serde(deserialize_with = "present")]
    map: Option<M>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extras: Vec<X>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

type SavedSong = Song<SongLightingCueMap, (Vec<Value>, Value)>;

fn read_song(path: &Path) -> io::Result<SavedSong> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(invalid());
    }
    serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)
}

/// Lowercase hex is reversible and unique on case-insensitive filesystems. A long ID would
/// not fit: macOS allows 1024 bytes for a whole path. Its folder has the ID's hash instead.
pub(super) fn song_folder(key: &str) -> String {
    let hex = hex::encode(key);
    if hex.len() > LONGEST {
        format!("h-{}", hash(key))
    } else {
        format!("s-{hex}")
    }
}

fn song_dir(root: &Path, key: &str) -> io::Result<PathBuf> {
    if key.is_empty() || key.len() > 1024 {
        return Err(invalid());
    }
    Ok(root.join(song_folder(key)))
}

fn hash(key: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(key))
}

fn read_id(dir: &Path) -> Option<String> {
    serde_json::from_slice(&fs::read(dir.join(ID_FILE)).ok()?).ok()
}

/// Only a folder named after a hash needs the ID written out.
fn write_id(dir: &Path, name: &Path, key: &str) -> io::Result<()> {
    let hashed = name
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("h-"));
    if !hashed || read_id(dir).as_deref() == Some(key) {
        return Ok(());
    }
    atomic_file(&dir.join(ID_FILE), false, |out| {
        serde_json::to_writer(out, key).map_err(io::Error::other)
    })
}

fn song_filename(dir: &Path) -> std::ffi::OsString {
    let mut name = dir
        .file_name()
        .expect("encoded song directory")
        .to_os_string();
    name.push(".json");
    name
}

fn is_hex(s: &str) -> bool {
    s.len() <= LONGEST
        && !s.is_empty()
        && s.len().is_multiple_of(2)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => sync_dir(parent(path)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => real_dir(path),
        Err(e) => Err(e),
    }
}

fn real_dir(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_dir() {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn each_song(root: &Path, visit: &mut impl FnMut(String, PathBuf)) -> io::Result<()> {
    real_dir(root)?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((kind, part)) = name.to_str().and_then(|name| name.split_once('-')) else {
            continue;
        };
        if !is_hex(part) {
            continue;
        }
        if kind == "s" {
            if let Ok(key) = String::from_utf8(hex::decode(part).map_err(io::Error::other)?) {
                visit(key, entry.path());
            }
        } else if kind == "h" {
            // Without a readable ID the song is reported under its folder's name.
            let key = read_id(&entry.path())
                .filter(|key| hash(key) == part)
                .unwrap_or_else(|| format!("h-{part}"));
            visit(key, entry.path());
        }
    }
    Ok(())
}

type SongView<'a> = Song<&'a SongLightingCueMap, (&'a [Value], &'a Value)>;

fn song_view<'a>(key: &str, settings: &'a PersistentSettings, extras: &'a Extras) -> SongView<'a> {
    let map = settings.lights.cue_maps.get(key);
    Song {
        revision: settings.lights.cue_revisions.get(key).copied(),
        map,
        extras: if map.is_some() {
            extras
                .iter()
                .filter_map(|(p, v)| match p.as_slice() {
                    [a, b, k, rest @ ..]
                        if a == "lights" && b == "cue_maps" && k == key && !rest.is_empty() =>
                    {
                        Some((rest, v))
                    }
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        },
    }
}

fn write_song(
    root: &Path,
    key: &str,
    song: &SongView<'_>,
    preserve_damage: bool,
) -> io::Result<()> {
    checkpoint()?;
    let dir = song_dir(root, key)?;
    let filename = song_filename(&dir);
    let write = |path: &Path| {
        atomic_file(path, false, |out| {
            serde_json::to_writer(&mut *out, song).map_err(io::Error::other)?;
            out.write_all(b"\n")
        })
    };
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_dir() => {
            let path = dir.join(&filename);
            if preserve_damage && path.try_exists()? {
                // Never discard the damaged bytes on a re-record; leave a separate copy here.
                let meta = fs::symlink_metadata(&path)?;
                if !meta.file_type().is_file() {
                    return Err(invalid());
                }
                let saved = dir.join(format!("damaged-{}.json", Uuid::new_v4().simple()));
                fs::hard_link(&path, &saved)?;
                sync_dir(&dir)?;
            }
            write_id(&dir, &dir, key)?;
            write(&path)?;
        }
        Ok(_) => return Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Publish the directory only after it contains the complete file. Empty/stale
            // staging directories aren't expected songs and never produce warnings.
            let stage = root.join(format!(".song-{}", Uuid::new_v4().simple()));
            fs::create_dir(&stage)?;
            let result = (|| -> io::Result<()> {
                write_id(&stage, &dir, key)?;
                write(&stage.join(&filename))?;
                sync_dir(&stage)?;
                checkpoint()?;
                fs::rename(&stage, &dir)?;
                if let Err(error) = sync_dir(root) {
                    tracing::warn!(kind = %error.kind(), "StagePilot saved a song but could not sync its folder.");
                }
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(&stage);
            }
            result?;
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// For a save changing several songs (or a song and general settings), stage a generation.
/// Unchanged files are linked, not serialized or copied; changing a linked file replaces its
/// directory entry. The previous generation remains readable, including by existing backups.
fn clone_tree(from: &Path, to: &Path, link: bool) -> io::Result<()> {
    real_dir(from)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        let ty = entry.file_type()?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if ty.is_dir() {
            fs::create_dir(&dest)?;
            clone_tree(&entry.path(), &dest, link)?;
        } else if ty.is_file() && link {
            fs::hard_link(entry.path(), dest)?;
        } else if ty.is_file() {
            let mut copy = new_private(&dest)?;
            io::copy(&mut File::open(entry.path())?, &mut copy)?;
            copy.sync_all()?;
        } else {
            return Err(invalid());
        }
    }
    sync_dir(to)
}

impl SettingsFileStore {
    pub(super) fn cue_root(&self, generation: Uuid) -> PathBuf {
        self.sibling(".cue-maps")
            .join(generation.simple().to_string())
    }

    /// A before-import backup must still be usable after the settings file moves folders.
    pub(crate) fn copy_cue_backup(&self, to: &Self, id: Uuid) -> io::Result<()> {
        let source = self.cue_root(id);
        let target = to.cue_root(id);
        real_dir(parent(&source))?;
        ensure_dir(parent(&target))?;
        fs::create_dir(&target)?;
        clone_tree(&source, &target, false)?;
        sync_dir(parent(&target))
    }

    pub(crate) fn cue_generation(value: &Value) -> Option<Uuid> {
        (value.get("schema_version")?.as_u64()? == SCHEMA)
            .then(|| value.get(POINTER)?.as_str()?.parse().ok())
            .flatten()
    }

    pub(super) fn load_songs(
        &self,
        id: Uuid,
        settings: &mut PersistentSettings,
        memory: &mut Memory,
    ) -> io::Result<()> {
        let mut pending = Vec::new();
        let root = self.cue_root(id);
        real_dir(parent(&root))?;
        each_song(&root, &mut |key, dir| pending.push((key, dir)))?;
        pending.sort_unstable();
        for (key, dir) in pending {
            let path = dir.join(song_filename(&dir));
            let song = real_dir(&dir).and_then(|()| read_song(&path));
            let folder = dir.file_name().unwrap_or_default().to_string_lossy();
            let mut title = key.clone();
            if let Ok(mut song) = song {
                // Without its ID the song is reported below, and its revision has no owner.
                if let Some(revision) = song.revision.filter(|_| folder != key) {
                    settings.lights.cue_revisions.insert(key.clone(), revision);
                }
                let Some(mut map) = song.map.take() else {
                    continue;
                };
                title.clone_from(&map.song_title);
                map.normalise();
                let mut errors = Vec::new();
                validate_cue_map(&key, &map, &[json!("lights")], &mut errors);
                if errors.is_empty() {
                    for (p, v) in song.extras {
                        let mut path = vec![json!("lights"), json!("cue_maps"), json!(key)];
                        path.extend(p);
                        memory.extras.push((path, v));
                    }
                    settings.lights.cue_maps.insert(key, map);
                    continue;
                }
            }
            let message = format!("The lighting map for {} is missing or damaged. Restore it from a backup or record it again.", title.escape_debug());
            tracing::warn!("{message}");
            memory.notices.push(message);
            memory.set_aside.push((key.clone(), title));
            memory.bad.insert(folder.into_owned());
        }
        Ok(())
    }

    pub(super) fn stage_songs(
        &self,
        settings: &PersistentSettings,
        memory: &Memory,
        keys: &BTreeSet<String>,
        verify: bool,
        commit: impl FnOnce(Uuid) -> io::Result<()>,
    ) -> io::Result<Uuid> {
        checkpoint()?;
        let id = Uuid::new_v4();
        let root = self.cue_root(id);
        // A brand-new install may save its first song before it has a settings folder at all.
        fs::create_dir_all(parent(&self.path))?;
        ensure_dir(parent(&root))?;
        fs::create_dir(&root)?;
        let result = (|| {
            if let Some(before) = memory.generation {
                clone_tree(&self.cue_root(before), &root, true)?;
            }
            for key in keys {
                let song = song_view(key, settings, &memory.extras);
                write_song(&root, key, &song, memory.bad.contains(&song_folder(key)))?;
            }
            checkpoint()?;
            sync_dir(&root)?;
            sync_dir(parent(&root))?;
            if verify {
                for key in keys {
                    checkpoint()?;
                    let dir = song_dir(&root, key)?;
                    let actual = read_song(&dir.join(song_filename(&dir)))?;
                    let expected = song_view(key, settings, &memory.extras);
                    if actual.revision != expected.revision
                        || actual.map.as_ref() != expected.map
                        || !actual
                            .extras
                            .iter()
                            .map(|(p, v)| (p.as_slice(), v))
                            .eq(expected.extras)
                    {
                        return Err(invalid());
                    }
                }
            }
            checkpoint()?;
            commit(id)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(root);
        }
        result.map(|()| id)
    }

    pub(super) fn update_song(
        &self,
        generation: Uuid,
        key: &str,
        settings: &PersistentSettings,
        memory: &Memory,
    ) -> io::Result<()> {
        let root = self.cue_root(generation);
        real_dir(parent(&root))?;
        real_dir(&root)?;
        write_song(
            &root,
            key,
            &song_view(key, settings, &memory.extras),
            memory.bad.contains(&song_folder(key)),
        )
    }

    pub(super) fn split_value(settings: &PersistentSettings, id: Uuid, extras: &Extras) -> Value {
        let mut value = settings.without_cue_data().to_file_value();
        if let Some(lights) = value.get_mut("lights").and_then(Value::as_object_mut) {
            lights.remove("cue_maps");
        }
        for (p, v) in extras
            .iter()
            .filter(|(p, _)| !p.starts_with(&[json!("lights"), json!("cue_maps")]))
        {
            super::put_path(&mut value, p, v);
        }
        value["schema_version"] = json!(SCHEMA);
        value[POINTER] = json!(id.simple().to_string());
        value
    }

    pub(super) fn unsplit_header(value: &mut Value) -> io::Result<()> {
        if value.pointer("/lights/cue_maps").is_some()
            || value.pointer("/lights/cue_revisions").is_some()
        {
            return Err(invalid());
        }
        value.as_object_mut().ok_or_else(invalid)?.remove(POINTER);
        value["schema_version"] = json!(SETTINGS_SCHEMA_VERSION);
        Ok(())
    }
}

#[cfg(not(test))]
pub(super) fn checkpoint() -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(super) use super::split_tests::checkpoint;
