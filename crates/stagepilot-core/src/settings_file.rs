//! The settings file: loading that never destroys data, and atomic saving (M4).
//!
//! In rc.4 any unknown key, newer schema or damaged file made the whole file fall back to the
//! built-in defaults with only an API warning; the next save then overwrote the file and nothing
//! was logged. The rules here:
//!
//! * **Unknown keys are kept.** They are removed before validation, remembered with their path,
//!   written back on every save, and listed once in a WARN (paths only, never values). The legacy
//!   `release_channel` is still dropped silently.
//! * **An unreadable or invalid file, or one from a newer StagePilot, is quarantined.** The
//!   original is copied to `settings.json.corrupt-<UTC timestamp>` (the last five are kept), an
//!   ERROR `settings_corrupt` names the path, the app starts on defaults and reports
//!   `settings_degraded`. A file from a newer schema is never overwritten.
//! * **A damaged song does not take the settings with it.** When the only invalid values are
//!   inside one song's lighting cue map (`lights.cue_maps.<key>...`), a lossless repair is tried
//!   first (an effect offset past its period is the same phase inside it). A map that cannot be
//!   repaired is copied to `settings.json.song-<key>-<UTC>.json` (the newest five are kept),
//!   left out, and everything else loads normally; a notice says which song. Anything invalid
//!   outside the cue maps is quarantined as above.
//! * Inline cue maps are moved on first load, after a verified copy of every song and the
//!   original settings have reached disk. Other migrations are written on the next save.
//! * The first overwrite is still copied once to `settings.json.pre-rust.bak`.

use crate::settings::{
    PersistentSettings, SettingsFileError, SettingsStore, BACKUP_SUFFIX, SETTINGS_SCHEMA_VERSION,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) mod cue_files;
use cue_files::{atomic_file, checkpoint, copy_once, parent};
#[cfg(test)]
mod split_tests;

pub const CORRUPT: &str = "Saved settings are corrupt or invalid; built-in defaults were used.";
const NEWER: &str = "Saved settings were written by a newer version of StagePilot; built-in defaults are used and the file is left untouched.";
const PROTECTED: &str = "Settings were not saved: the settings file on disk was written by a newer version of StagePilot (or could not be preserved) and is not overwritten.";
/// How many `settings.json.corrupt-*` copies are kept.
pub const QUARANTINE_KEEP: usize = 5;

/// Why the saved settings are not in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDegraded {
    /// A short, value-free reason (`not valid JSON`, `schema_version 3 is newer than 2`, ...).
    pub reason: String,
    /// The preserved copy of the original file, when one was made.
    pub quarantine: Option<PathBuf>,
    /// Saving is refused: the file on disk is newer than this build or could not be preserved.
    pub write_protected: bool,
}

type Extras = Vec<(Vec<Value>, Value)>;

#[derive(Default)]
struct Memory {
    /// Keys the typed settings do not know: `(path, value)`, written back on save.
    extras: Extras,
    degraded: Option<SettingsDegraded>,
    /// Songs whose lighting data was set aside by the last load, in plain words.
    notices: Vec<String>,
    /// The same songs as `(song key, song title)`, so the screen can stop mentioning one once it is recorded again.
    set_aside: Vec<(String, String)>,
    generation: Option<uuid::Uuid>,
    previous: Option<PersistentSettings>,
    migration_failed: bool,
    /// Folders of the songs whose file could not be used; re-recording keeps what is in them.
    bad: BTreeSet<String>,
}

/// How many `settings.json.song-*` copies are kept.
pub const SONG_ASIDE_KEEP: usize = 5;

pub struct SettingsFileStore {
    pub path: PathBuf,
    memory: Mutex<Memory>,
    /// Also serializes callers of the store that do not go through SettingsService.
    disk: Mutex<()>,
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `a.b.0.c` for logs.
pub fn dotted(path: &[Value]) -> String {
    path.iter()
        .map(|p| match p {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

impl SettingsFileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            memory: Mutex::new(Memory::default()),
            disk: Mutex::new(()),
        }
    }

    pub fn backup_path(&self) -> PathBuf {
        self.sibling(&format!(".{BACKUP_SUFFIX}"))
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(suffix);
        self.path.with_file_name(name)
    }

    /// The quarantine copies next to the settings file, oldest first.
    pub fn quarantine_files(&self) -> Vec<PathBuf> {
        let prefix = self
            .sibling(".corrupt-")
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let dir = if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        };
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            })
            .collect();
        files.sort();
        files
    }

    /// Copy the original aside (reusing an identical earlier copy) and keep the newest five.
    fn quarantine(&self, original: &[u8]) -> Option<PathBuf> {
        let existing = self.quarantine_files();
        if let Some(same) = existing
            .iter()
            .find(|p| std::fs::read(p).is_ok_and(|b| b == original))
        {
            return Some(same.clone());
        }
        // Names sort oldest-first, so a new copy must sort after every existing one even when the
        // clock repeats a timestamp or an older copy was pruned.
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ").to_string();
        let mut target = self.sibling(&format!(".corrupt-{stamp}"));
        if let Some(newest) = existing.last() {
            if target <= *newest {
                target = PathBuf::from(format!("{}-1", newest.display()));
            }
        }
        while target.exists() {
            target = PathBuf::from(format!("{}-1", target.display()));
        }
        if atomic_file(&target, false, |out| out.write_all(original)).is_err() {
            return None;
        }
        let files = self.quarantine_files();
        for old in files
            .iter()
            .take(files.len().saturating_sub(QUARANTINE_KEEP))
        {
            let _ = std::fs::remove_file(old);
        }
        Some(target)
    }

    /// The `settings.json.song-*` copies next to the settings file, oldest first.
    pub fn song_aside_files(&self) -> Vec<PathBuf> {
        let prefix = self
            .sibling(".song-")
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = match self.path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter_map(|p| {
                let name = p.file_name()?.to_string_lossy().into_owned();
                let rest = name.strip_prefix(&prefix)?;
                // `<key>-<UTC stamp>.json`: order by the stamp, whatever the key.
                let stamp = rest.strip_suffix(".json")?.rsplit('-').next()?.to_string();
                Some((format!("{stamp}{name}"), p))
            })
            .collect();
        files.sort();
        files.into_iter().map(|(_, p)| p).collect()
    }

    /// Write one song's map to its own file next to the settings and keep the newest five.
    fn write_song_aside(&self, key: &str, song: &Value) -> Option<PathBuf> {
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect();
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ").to_string();
        let mut target = self.sibling(&format!(".song-{safe}-{stamp}.json"));
        while target.exists() {
            let name = target.file_name()?.to_string_lossy().into_owned();
            target = target.with_file_name(name.replace(".json", "x.json"));
        }
        let bytes = serde_json::to_vec_pretty(song).ok()?;
        atomic_file(&target, false, |out| out.write_all(&bytes)).ok()?;
        let files = self.song_aside_files();
        for old in files
            .iter()
            .take(files.len().saturating_sub(SONG_ASIDE_KEEP))
        {
            let _ = std::fs::remove_file(old);
        }
        Some(target)
    }

    /// Refuse the file: preserve it, log, remember, and tell the caller to use defaults.
    fn reject(&self, original: &[u8], reason: &str, newer: bool) -> SettingsFileError {
        let quarantine = self.quarantine(original);
        tracing::error!(
            path = %self.path.display(),
            reason,
            quarantine = %quarantine
                .as_ref()
                .map_or_else(|| "none (copy failed)".to_string(), |p| p.display().to_string()),
            "settings_corrupt"
        );
        let mut memory = guard(&self.memory);
        memory.extras.clear();
        memory.degraded = Some(SettingsDegraded {
            reason: reason.to_string(),
            write_protected: newer || quarantine.is_none(),
            quarantine,
        });
        SettingsFileError(if newer { NEWER } else { CORRUPT }.into())
    }

    fn backup_once(&self) -> io::Result<()> {
        if self.path.is_file() && !self.backup_path().try_exists()? {
            copy_once(&self.backup_path(), |out| {
                io::copy(&mut std::fs::File::open(&self.path)?, out)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn write_value(&self, value: &Value) -> io::Result<()> {
        std::fs::create_dir_all(parent(&self.path))?;
        atomic_file(&self.path, false, |out| {
            use serde::Serialize;
            value
                .serialize(&mut serde_json::Serializer::with_formatter(
                    &mut *out,
                    RowsOnOneLine::new(),
                ))
                .map_err(io::Error::other)?;
            out.write_all(b"\n")
        })
    }

    fn migrate_song_files(
        &self,
        bytes: &[u8],
        settings: &PersistentSettings,
        memory: &Memory,
    ) -> io::Result<uuid::Uuid> {
        use sha2::{Digest, Sha256};
        checkpoint()?;
        let mut rollback = self.sibling(".pre-cue-maps.bak");
        if rollback.try_exists()? && std::fs::read(&rollback)? != bytes {
            // A later rollback/import may bring back a different inline file. Keep both originals.
            rollback = self.sibling(&format!(
                ".pre-cue-maps-{}.bak",
                hex::encode(Sha256::digest(bytes))
            ));
        }
        copy_once(&rollback, |out| out.write_all(bytes))?;
        checkpoint()?;
        if std::fs::read(&rollback)? != bytes {
            return Err(cue_files::invalid());
        }
        self.backup_once()?;
        let keys = settings
            .lights
            .cue_maps
            .keys()
            .chain(settings.lights.cue_revisions.keys())
            .cloned()
            .collect();
        self.stage_songs(settings, memory, &keys, true, |id| {
            self.write_value(&Self::split_value(settings, id, &memory.extras))
        })
    }
}

/// Remove the keys the typed settings reject (`extra_forbidden`), one validation round at a time.
/// `None` means a different error: the file is invalid. Returns the settings and the migration.
/// On `Err`: the reason, and the location of every error (for the song-level recovery).
type Invalid = (String, Vec<Vec<Value>>);

fn strip_unknown(
    payload: &mut Value,
    extras: &mut Vec<(Vec<Value>, Value)>,
) -> Result<(PersistentSettings, Option<crate::settings::Migration>), Invalid> {
    for _ in 0..10_000 {
        match PersistentSettings::from_value_ref(payload) {
            Ok(parsed) => return Ok(parsed),
            Err(errors) => {
                let mut removed = false;
                for error in errors.iter().filter(|e| e.kind == "extra_forbidden") {
                    if let Some(value) = take_path(payload, &error.loc) {
                        extras.push((error.loc.clone(), value));
                        removed = true;
                    }
                }
                if !removed {
                    // Locations and error kinds only: the input values stay out of the log.
                    let first = errors.first();
                    return Err((
                        format!(
                            "invalid value at {} ({})",
                            first.map_or(String::new(), |e| dotted(&e.loc)),
                            first.map_or("unknown", |e| e.kind.as_str())
                        ),
                        errors.iter().map(|e| e.loc.clone()).collect(),
                    ));
                }
            }
        }
    }
    Err(("too many unknown keys".into(), Vec::new()))
}

/// The song keys when EVERY error lies inside one song's cue map (`lights.cue_maps.<key>...`);
/// `None` when any error is elsewhere (then the whole file is refused, as before).
fn bad_songs(locs: &[Vec<Value>]) -> Option<Vec<String>> {
    let mut keys: Vec<String> = Vec::new();
    if locs.is_empty() {
        return None;
    }
    for loc in locs {
        match loc.as_slice() {
            [Value::String(a), Value::String(b), Value::String(key), ..]
                if a == "lights" && b == "cue_maps" =>
            {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
            _ => return None,
        }
    }
    Some(keys)
}

/// Repair the one thing that is repairable without losing anything, directly on the JSON of a
/// song's map (so nothing else in it is rewritten): an effect member offset outside its period
/// becomes the same phase inside it. Returns what changed.
fn repair_song_json(song: &mut Value) -> Vec<String> {
    use crate::config::{reduce_phase, round_millis};
    let mut changes = Vec::new();
    let Some(effects) = song.get_mut("effects").and_then(Value::as_array_mut) else {
        return changes;
    };
    for (i, effect) in effects.iter_mut().enumerate() {
        let Some(period) = effect.get("period_seconds").and_then(Value::as_f64) else {
            continue;
        };
        let period = round_millis(period);
        let Some(members) = effect.get_mut("members").and_then(Value::as_array_mut) else {
            continue;
        };
        for member in members {
            let Some(offset) = member.get("offset_seconds").and_then(Value::as_f64) else {
                continue;
            };
            let Some(fixed) = reduce_phase(offset, period) else {
                continue;
            };
            if fixed != offset {
                let name = member
                    .get("fixture")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                changes.push(format!(
                    "effect {i}, {name}: offset {offset} s reduced to {fixed} s (same phase, period {period} s)"
                ));
                if let Some(slot) = member.get_mut("offset_seconds") {
                    *slot = serde_json::json!(fixed);
                }
            }
        }
    }
    changes
}

fn take_path(root: &mut Value, path: &[Value]) -> Option<Value> {
    let (last, parents) = path.split_last()?;
    let mut node = root;
    for step in parents {
        node = step_into(node, step)?;
    }
    match (node, last) {
        (Value::Object(map), Value::String(key)) => map.remove(key),
        _ => None,
    }
}

fn step_into<'a>(node: &'a mut Value, step: &Value) -> Option<&'a mut Value> {
    match (node, step) {
        (Value::Object(map), Value::String(key)) => map.get_mut(key),
        (Value::Array(items), Value::Number(n)) => {
            items.get_mut(usize::try_from(n.as_u64()?).ok()?)
        }
        _ => None,
    }
}

/// Keys in `original` that `typed` (the same settings serialised back) no longer has: fields the
/// model silently ignores. The legacy top-level `release_channel` is dropped on purpose.
fn ignored_keys(
    original: &Value,
    typed: &Value,
    path: &mut Vec<Value>,
    out: &mut Vec<(Vec<Value>, Value)>,
) {
    match (original, typed) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                if path.is_empty() && key == "release_channel" {
                    continue;
                }
                path.push(Value::String(key.clone()));
                match b.get(key) {
                    None => out.push((path.clone(), value.clone())),
                    Some(t) => ignored_keys(value, t, path, out),
                }
                path.pop();
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                path.push(Value::from(index));
                ignored_keys(x, y, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

/// Pretty printing down to a nesting depth, compact below it. Depth 1 is the file, 2 a section
/// (`lights`), 3 its `cue_maps`, 4 one song, 5 its `osc_cues`: so every row of a song's timeline
/// (depth 6) is one compact line, and the settings stay readable everywhere else.
struct RowsOnOneLine<'a> {
    pretty: serde_json::ser::PrettyFormatter<'a>,
    compact: serde_json::ser::CompactFormatter,
    depth: usize,
}

const PRETTY_DEPTH: usize = 5;

impl RowsOnOneLine<'_> {
    fn new() -> Self {
        Self {
            pretty: serde_json::ser::PrettyFormatter::new(),
            compact: serde_json::ser::CompactFormatter,
            depth: 0,
        }
    }

    fn is_pretty(&self) -> bool {
        self.depth <= PRETTY_DEPTH
    }
}

macro_rules! by_depth {
    ($($name:ident),+) => {$(
        fn $name<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
            if self.is_pretty() {
                self.pretty.$name(writer)
            } else {
                self.compact.$name(writer)
            }
        }
    )+};
}

impl serde_json::ser::Formatter for RowsOnOneLine<'_> {
    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        if self.is_pretty() {
            self.pretty.begin_array(writer)
        } else {
            self.compact.begin_array(writer)
        }
    }

    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
        let result = if self.is_pretty() {
            self.pretty.end_array(writer)
        } else {
            self.compact.end_array(writer)
        };
        self.depth -= 1;
        result
    }

    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        if self.is_pretty() {
            self.pretty.begin_object(writer)
        } else {
            self.compact.begin_object(writer)
        }
    }

    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
        let result = if self.is_pretty() {
            self.pretty.end_object(writer)
        } else {
            self.compact.end_object(writer)
        };
        self.depth -= 1;
        result
    }

    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if self.is_pretty() {
            self.pretty.begin_array_value(writer, first)
        } else {
            self.compact.begin_array_value(writer, first)
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if self.is_pretty() {
            self.pretty.begin_object_key(writer, first)
        } else {
            self.compact.begin_object_key(writer, first)
        }
    }

    by_depth!(end_array_value, begin_object_value, end_object_value);
}

fn put_path(root: &mut Value, path: &[Value], value: &Value) {
    let Some((Value::String(key), parents)) = path.split_last() else {
        return;
    };
    let mut node = root;
    for step in parents {
        match step_into(node, step) {
            Some(next) => node = next,
            None => return,
        }
    }
    if let Value::Object(map) = node {
        map.entry(key.clone()).or_insert_with(|| value.clone());
    }
}

impl SettingsStore for SettingsFileStore {
    fn path(&self) -> Option<PathBuf> {
        Some(self.path.clone())
    }

    fn degraded(&self) -> Option<SettingsDegraded> {
        guard(&self.memory).degraded.clone()
    }

    fn notices(&self) -> Vec<String> {
        guard(&self.memory).notices.clone()
    }

    fn set_aside(&self) -> Vec<(String, String)> {
        guard(&self.memory).set_aside.clone()
    }

    fn load(&self) -> Result<Option<PersistentSettings>, SettingsFileError> {
        let _disk = guard(&self.disk);
        self.load_locked()
    }

    fn save(&self, settings: &PersistentSettings) -> Result<(), SettingsFileError> {
        let _disk = guard(&self.disk);
        if guard(&self.memory).previous.is_none() && self.path.exists() {
            // A caller can save without first asking for a snapshot. Still respect the disk's
            // layout and refusal to overwrite an unreadable file or one from a newer version.
            let _ = self.load_locked();
        }
        let mut memory = guard(&self.memory);
        if memory.migration_failed || memory.degraded.as_ref().is_some_and(|d| d.write_protected) {
            return Err(SettingsFileError(PROTECTED.into()));
        }
        let keys = |s: &PersistentSettings| -> BTreeSet<String> {
            s.lights
                .cue_maps
                .keys()
                .chain(s.lights.cue_revisions.keys())
                .cloned()
                .collect()
        };
        let mut changed = keys(settings);
        let mut general_changed = true;
        if let Some(before) = &memory.previous {
            changed.extend(keys(before));
            changed.retain(|key| {
                !settings
                    .lights
                    .cue_maps
                    .same_song(&before.lights.cue_maps, key)
                    || settings.lights.cue_revisions.get(key)
                        != before.lights.cue_revisions.get(key)
            });
            general_changed = before.without_cue_data() != settings.without_cue_data();
        }
        let result = match memory.generation {
            Some(id) if changed.is_empty() => {
                if general_changed {
                    self.write_value(&Self::split_value(settings, id, &memory.extras))
                } else {
                    Ok(())
                }
            }
            Some(id) if changed.len() == 1 && !general_changed => self.update_song(
                id,
                changed.first().expect("one changed song"),
                settings,
                &memory,
            ),
            generation if generation.is_some() || !changed.is_empty() => {
                // No split generation exists on a fresh install until the first map is saved.
                // An inline document already on disk has either migrated on load or has no maps.
                let backup = if generation.is_none() {
                    self.backup_once()
                } else {
                    Ok(())
                };
                backup
                    .and_then(|()| {
                        self.stage_songs(settings, &memory, &changed, false, |id| {
                            self.write_value(&Self::split_value(settings, id, &memory.extras))
                        })
                    })
                    .map(|id| memory.generation = Some(id))
            }
            None => self.backup_once().and_then(|()| {
                let mut value = settings.to_file_value();
                for (path, extra) in &memory.extras {
                    put_path(&mut value, path, extra);
                }
                self.write_value(&value)
            }),
            Some(_) => unreachable!(),
        };
        result.map_err(|error| {
            tracing::warn!(kind = %error.kind(), "StagePilot could not save settings.");
            SettingsFileError("Settings could not be saved atomically.".into())
        })?;
        for key in &changed {
            memory.bad.remove(&cue_files::song_folder(key));
        }
        memory.previous = Some(settings.clone());
        Ok(())
    }
}

impl SettingsFileStore {
    /// Read the file, putting split maps back inline for offline tools. Does not migrate or
    /// rewrite anything. Missing song data is an error rather than a partial export.
    pub fn read_portable(&self) -> io::Result<Value> {
        let bytes = std::fs::read(&self.path)?;
        let value = serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .map_err(io::Error::other)?;
        if Self::cue_generation(&value).is_some() {
            self.inline_split(value)
        } else {
            Ok(value)
        }
    }

    /// A portable inline copy for import and offline tools, without migrating the source.
    pub(crate) fn inline_split(&self, mut value: Value) -> io::Result<Value> {
        let id = Self::cue_generation(&value).ok_or_else(cue_files::invalid)?;
        Self::unsplit_header(&mut value)?;
        let mut settings = PersistentSettings::default();
        let mut memory = Memory::default();
        self.load_songs(id, &mut settings, &mut memory)?;
        if !memory.notices.is_empty() {
            return Err(cue_files::invalid());
        }
        value["lights"]["cue_maps"] =
            serde_json::to_value(&settings.lights.cue_maps).map_err(io::Error::other)?;
        if !settings.lights.cue_revisions.is_empty() {
            value["lights"]["cue_revisions"] =
                serde_json::to_value(&settings.lights.cue_revisions).map_err(io::Error::other)?;
        }
        for (p, v) in &memory.extras {
            put_path(&mut value, p, v);
        }
        Ok(value)
    }

    fn load_locked(&self) -> Result<Option<PersistentSettings>, SettingsFileError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                *guard(&self.memory) = Memory::default();
                return Ok(None);
            }
            Err(error) => {
                // Cannot read it, so cannot copy it either: never overwrite what we cannot see.
                tracing::error!(
                    path = %self.path.display(),
                    reason = %error.kind(),
                    "settings_corrupt"
                );
                guard(&self.memory).degraded = Some(SettingsDegraded {
                    reason: format!("unreadable ({})", error.kind()),
                    quarantine: None,
                    write_protected: true,
                });
                return Err(SettingsFileError(CORRUPT.into()));
            }
        };
        // Windows editors add a UTF-8 byte-order mark; it is valid, just not part of the JSON.
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let Ok(text) = std::str::from_utf8(body) else {
            return Err(self.reject(&bytes, "not valid UTF-8 text", false));
        };
        let mut payload: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                return Err(self.reject(&bytes, "not valid JSON (empty or truncated?)", false))
            }
        };
        let generation = Self::cue_generation(&payload);
        if generation.is_some() && Self::unsplit_header(&mut payload).is_err() {
            return Err(self.reject(&bytes, "invalid lighting file layout", true));
        }
        let had_inline_maps = payload
            .pointer("/lights/cue_maps")
            .and_then(Value::as_object)
            .is_some_and(|maps| !maps.is_empty());
        let Value::Object(map) = &mut payload else {
            return Err(self.reject(&bytes, "not a JSON object", false));
        };
        match map.get("schema_version") {
            None => {
                map.insert("schema_version".into(), serde_json::json!(1));
            }
            Some(version) => {
                if let Some(n) = version
                    .as_u64()
                    .filter(|n| *n > u64::from(SETTINGS_SCHEMA_VERSION))
                {
                    let reason =
                        format!("schema_version {n} is newer than {SETTINGS_SCHEMA_VERSION}");
                    return Err(self.reject(&bytes, &reason, true));
                }
            }
        }
        let mut extras = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        let mut set_aside: Vec<(String, String)> = Vec::new();
        let mut tried_repair: Vec<String> = Vec::new();
        let (mut settings, migration) = loop {
            match strip_unknown(&mut payload, &mut extras) {
                Ok(parsed) => break parsed,
                Err((reason, locs)) => {
                    let Some(keys) = bad_songs(&locs) else {
                        return Err(self.reject(&bytes, &reason, false));
                    };
                    // First the lossless repair of each song once; what still fails is set aside.
                    let mut progressed = false;
                    for key in keys {
                        let Some(song) = payload.pointer_mut(&format!(
                            "/lights/cue_maps/{}",
                            key.replace('~', "~0").replace('/', "~1")
                        )) else {
                            continue;
                        };
                        if !tried_repair.contains(&key) {
                            tried_repair.push(key.clone());
                            let changes = repair_song_json(song);
                            if !changes.is_empty() {
                                tracing::warn!(
                                    song_key = %key,
                                    changes = %changes.join("; "),
                                    "lightkey_map_repaired"
                                );
                                progressed = true;
                                continue;
                            }
                        }
                        let title = song
                            .get("song_title")
                            .and_then(Value::as_str)
                            .filter(|t| !t.trim().is_empty())
                            .unwrap_or(&key)
                            .to_string();
                        let Some(copy) = self.write_song_aside(&key, song) else {
                            // Cannot keep a copy, so cannot drop it: refuse the file as before.
                            return Err(self.reject(&bytes, &reason, false));
                        };
                        if let Some(Value::Object(maps)) = payload.pointer_mut("/lights/cue_maps") {
                            maps.remove(&key);
                        }
                        // Unknown keys remembered inside the dropped song must not come back.
                        extras.retain(|(path, _)| {
                            !matches!(path.as_slice(),
                                [Value::String(a), Value::String(b), Value::String(k), ..]
                                if a == "lights" && b == "cue_maps" && *k == key)
                        });
                        tracing::error!(
                            path = %self.path.display(),
                            song_key = %key,
                            reason = %reason,
                            copy = %copy.display(),
                            "settings_song_set_aside"
                        );
                        notices.push(format!(
                            "The lighting data for {title} was damaged and set aside; record it again."
                        ));
                        set_aside.push((key.clone(), title));
                        progressed = true;
                    }
                    if !progressed {
                        return Err(self.reject(&bytes, &reason, false));
                    }
                }
            }
        };
        // Fields the model ignores without complaint are preserved too.
        ignored_keys(
            &payload,
            &settings.to_file_value(),
            &mut Vec::new(),
            &mut extras,
        );
        if !extras.is_empty() {
            let paths: Vec<String> = extras.iter().map(|(p, _)| dotted(p)).collect();
            tracing::warn!(
                path = %self.path.display(),
                keys = %paths.join(", "),
                "settings_unknown_keys kept and written back on save"
            );
        }
        if let Some(m) = migration {
            // In memory only: the file is rewritten by the next save (which first keeps the
            // original as settings.json.pre-rust.bak).
            tracing::warn!(
                "settings_migration schema={}->2 chose_midi={} midi_source={:?}",
                m.from_schema,
                m.chose_midi,
                m.midi_source
            );
        }
        drop(payload);
        let mut memory = Memory {
            extras,
            notices,
            set_aside,
            generation,
            ..Memory::default()
        };
        if let Some(id) = generation {
            if self.load_songs(id, &mut settings, &mut memory).is_err() {
                let _ = self.reject(
                    &bytes,
                    "the lighting cue-map folder could not be opened",
                    false,
                );
                if let Some(degraded) = &mut guard(&self.memory).degraded {
                    degraded.write_protected = true;
                }
                return Err(SettingsFileError("The saved lighting folder could not be opened. The settings were left untouched.".into()));
            }
        } else if had_inline_maps || !settings.lights.cue_revisions.is_empty() {
            match self.migrate_song_files(&bytes, &settings, &memory) {
                Ok(id) => memory.generation = Some(id),
                Err(error) => {
                    let message = "StagePilot could not move the lighting maps. Your original settings are still in use. Check disk space and permissions, then restart StagePilot.";
                    tracing::warn!(kind = %error.kind(), "{message}");
                    memory.notices.push(message.into());
                    memory.migration_failed = true;
                }
            }
        }
        if let Err(error) = cue_files::make_private(&self.path) {
            tracing::warn!(kind = %error.kind(), "StagePilot could not make the settings file private.");
        }
        memory.previous = Some(settings.clone());
        *guard(&self.memory) = memory;
        Ok(Some(settings))
    }
}
