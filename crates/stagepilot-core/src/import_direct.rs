//! The one-time import of the settings of the direct-download StagePilot into the Mac App Store edition.
//!
//! The App Store edition runs in the App Sandbox: it cannot see the direct-download edition's files, so nothing is ever read
//! on its own. The person presses a button, chooses a folder (or the `settings.json` file) in the system's open dialog, and only
//! then does StagePilot read what was chosen ([`import`]). What is copied into this edition's own settings folder:
//!
//! * `settings.json`, checked first with the same loader StagePilot starts with (a file that would not load is refused);
//! * the three small files that live beside it: `presenter-follow-bindings.json`, `playback-pairs.json`, `playback-keys.json`
//!   (each only when it is there and is valid JSON).
//!
//! Not copied, on purpose: passwords and keys (they live in the Keychain, which the sandbox cannot share: they are entered
//! again), the Remote Access identity (two installs must never share one), logs and caches. What was in this edition's folder
//! before is moved to `before-import-<seconds>/` beside it, never deleted.
//!
//! The caller stops the engine before the import and starts it again after: the engine owns these files while it runs.

use crate::settings::PersistentSettings;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The settings file.
pub const SETTINGS_FILE: &str = "settings.json";
/// The files beside it that come with it (the person's bindings and pairings).
pub const COMPANION_FILES: [&str; 3] = [
    "presenter-follow-bindings.json",
    "playback-pairs.json",
    "playback-keys.json",
];
/// Where `settings.json` is looked for below the folder the person chose, in this order. The direct-download edition keeps it in
/// `~/.config/StagePilot` (the hidden folder), so a person who chooses their home folder, `.config` or `StagePilot` is understood.
const SEARCH: [&str; 5] = [
    "settings.json",
    "StagePilot/settings.json",
    ".config/StagePilot/settings.json",
    "Library/Application Support/StagePilot/settings.json",
    "Library/Application Support/org.stagepilot.desktop/settings.json",
];
/// More than this is not a settings file (a very full one is about 100 MB).
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const BOOKMARK_PATH: [&str; 3] = ["propresenter", "link", "data_folder_bookmark"];

/// Why an import did not happen. Nothing was changed in any of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// No `settings.json` in what was chosen.
    NotFound,
    /// What was chosen is this edition's own folder.
    OwnFolder,
    /// The file could not be read (the sandbox allowed no access, or the file is damaged on disk).
    Unreadable(String),
    /// The file is not StagePilot settings this edition can use.
    Invalid(String),
    TooBig,
    /// This edition's own folder could not be written.
    Write(String),
}

impl ImportError {
    /// One plain sentence for the person.
    pub fn words(&self) -> String {
        match self {
            Self::NotFound => "StagePilot did not find settings.json there. The direct-download StagePilot keeps it in the hidden folder .config/StagePilot in your home folder; in the open dialog press Command-Shift-G and type ~/.config/StagePilot.".into(),
            Self::OwnFolder => "That is this StagePilot's own folder. Choose the folder of the direct-download StagePilot.".into(),
            Self::Unreadable(why) => format!("StagePilot could not read that file: {why}"),
            Self::Invalid(why) => format!("That settings file cannot be used: {why}"),
            Self::TooBig => "That file is too big to be a StagePilot settings file.".into(),
            Self::Write(why) => format!("StagePilot could not save the imported settings: {why}"),
        }
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words())
    }
}

impl std::error::Error for ImportError {}

/// What an import did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    /// The files copied, by name (`settings.json` first).
    pub copied: Vec<String>,
    /// Where the files that were here before went, when there were any.
    pub backup: Option<PathBuf>,
    /// The folder they were read from.
    pub from: PathBuf,
}

/// The `settings.json` that `chosen` means: the file itself, or the first one found below the chosen folder.
pub fn find_settings(chosen: &Path) -> Result<PathBuf, ImportError> {
    if chosen.is_file() {
        return if chosen.file_name().is_some_and(|n| n == SETTINGS_FILE) {
            Ok(chosen.to_path_buf())
        } else {
            Err(ImportError::NotFound)
        };
    }
    SEARCH
        .iter()
        .map(|relative| chosen.join(relative))
        .find(|path| path.is_file())
        .ok_or(ImportError::NotFound)
}

fn read_limited(path: &Path) -> Result<Vec<u8>, ImportError> {
    let meta =
        std::fs::metadata(path).map_err(|e| ImportError::Unreadable(e.kind().to_string()))?;
    if meta.len() > MAX_BYTES {
        return Err(ImportError::TooBig);
    }
    std::fs::read(path).map_err(|e| ImportError::Unreadable(e.kind().to_string()))
}

/// The settings bytes to write: as read, except that a bookmark (an App Store edition's own, never portable) is taken out.
fn checked_settings(source: &Path, bytes: Vec<u8>) -> Result<Vec<u8>, ImportError> {
    let mut value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| ImportError::Invalid("it is not valid JSON.".into()))?;
    if !value.is_object() {
        return Err(ImportError::Invalid("it is not a settings file.".into()));
    }
    use crate::settings::SettingsFileStore;
    let split = SettingsFileStore::cue_generation(&value).is_some();
    if split {
        value = SettingsFileStore::new(source).inline_split(value).map_err(|_| {
            ImportError::Invalid("its lighting maps could not be read. Choose the whole settings folder and check that the maps are there.".into())
        })?;
    }
    if value
        .get("schema_version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v > u64::from(crate::settings::SETTINGS_SCHEMA_VERSION))
    {
        return Err(ImportError::Invalid(
            "it was saved by a newer StagePilot. Update StagePilot first.".into(),
        ));
    }
    if let Err(errors) = PersistentSettings::from_value_ref(&value) {
        let at = errors
            .first()
            .map(|e| {
                e.loc
                    .iter()
                    .map(|part| part.to_string().trim_matches('"').to_string())
                    .collect::<Vec<_>>()
                    .join(" > ")
            })
            .filter(|at| !at.is_empty());
        return Err(ImportError::Invalid(match at {
            Some(at) => format!("StagePilot could not read it (at {at})."),
            None => "StagePilot could not read it.".into(),
        }));
    }
    let has_bookmark = BOOKMARK_PATH
        .iter()
        .try_fold(&value, |at, key| at.get(key))
        .is_some();
    if !has_bookmark && !split {
        return Ok(bytes);
    }
    if let Some(link) = value
        .get_mut(BOOKMARK_PATH[0])
        .and_then(|p| p.get_mut(BOOKMARK_PATH[1]))
        .and_then(Value::as_object_mut)
    {
        link.remove(BOOKMARK_PATH[2]);
    }
    serde_json::to_vec(&value)
        .map_err(|_| ImportError::Invalid("it could not be rewritten.".into()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = crate::settings_file::cue_files::new_private(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Copies the settings and bindings the person chose (`chosen`: a folder or `settings.json`) to `destination`, this edition's own
/// `settings.json`. Everything is read and checked before anything is written, so a refusal changes nothing.
pub fn import(chosen: &Path, destination: &Path) -> Result<ImportReport, ImportError> {
    let source = find_settings(chosen)?;
    if same_file(&source, destination) {
        return Err(ImportError::OwnFolder);
    }
    let source_dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    let destination_dir = destination
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();

    // 1. Read and check everything.
    let mut staged: Vec<(String, Vec<u8>)> = vec![(
        SETTINGS_FILE.to_string(),
        checked_settings(&source, read_limited(&source)?)?,
    )];
    for name in COMPANION_FILES {
        // Beside a chosen file the sandbox may allow only that one file: the others are simply not there to read.
        let Ok(bytes) = read_limited(&source_dir.join(name)) else {
            continue;
        };
        if serde_json::from_slice::<Value>(&bytes).is_ok() {
            staged.push((name.to_string(), bytes));
        }
    }

    // 2. Write each to a temporary name beside its place.
    std::fs::create_dir_all(&destination_dir)
        .map_err(|e| ImportError::Write(e.kind().to_string()))?;
    let import_id = uuid::Uuid::new_v4().simple();
    let temp_name = |name: &str| destination_dir.join(format!(".{name}.{import_id}.import-tmp"));
    for (name, bytes) in &staged {
        if let Err(e) = write_new(&temp_name(name), bytes) {
            for (name, _) in &staged {
                let _ = std::fs::remove_file(temp_name(name));
            }
            return Err(ImportError::Write(e.kind().to_string()));
        }
    }

    // 3. Put what was here aside (never delete it), then put the new files in place.
    // A file that the source does not have keeps its place: only files that are replaced are put aside.
    let replaced: Vec<&String> = staged
        .iter()
        .map(|(name, _)| name)
        .filter(|name| destination_dir.join(name.as_str()).is_file())
        .collect();
    let backup = if replaced.is_empty() {
        None
    } else {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut dir = destination_dir.join(format!("before-import-{seconds}"));
        let mut n = 1;
        while dir.exists() {
            dir = destination_dir.join(format!("before-import-{seconds}-{n}"));
            n += 1;
        }
        let made = std::fs::create_dir_all(&dir).and_then(|()| {
            if let Ok(bytes) = std::fs::read(destination) {
                if let Ok(value) = serde_json::from_slice(&bytes) {
                    use crate::settings::SettingsFileStore;
                    if let Some(id) = SettingsFileStore::cue_generation(&value) {
                        SettingsFileStore::new(destination).copy_cue_backup(
                            &SettingsFileStore::new(dir.join(SETTINGS_FILE)),
                            id,
                        )?;
                    }
                }
            }
            replaced.iter().try_for_each(|name| {
                std::fs::rename(destination_dir.join(name.as_str()), dir.join(name.as_str()))
            })
        });
        if let Err(e) = made {
            for (name, _) in &staged {
                let _ = std::fs::remove_file(temp_name(name));
            }
            return Err(ImportError::Write(e.kind().to_string()));
        }
        Some(dir)
    };
    let mut copied = vec![];
    for (name, _) in &staged {
        std::fs::rename(temp_name(name), destination_dir.join(name))
            .map_err(|e| ImportError::Write(e.kind().to_string()))?;
        copied.push(name.clone());
    }
    Ok(ImportReport {
        copied,
        backup,
        from: source_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn settings_text() -> String {
        json!({"schema_version": 2, "propresenter": {"enabled": true, "host": "10.0.0.5", "port": 1025}}).to_string()
    }

    #[test]
    fn a_chosen_folder_with_settings_and_bindings_is_copied() {
        let source = tempfile::tempdir().unwrap();
        let mine = tempfile::tempdir().unwrap();
        write(&source.path().join("settings.json"), &settings_text());
        write(
            &source.path().join("presenter-follow-bindings.json"),
            "{\"a\":1}",
        );
        write(&source.path().join("playback-pairs.json"), "{}");
        write(&source.path().join("unrelated.txt"), "not copied");
        let destination = mine.path().join("StagePilot/settings.json");
        let report = import(source.path(), &destination).unwrap();
        assert_eq!(
            report.copied,
            [
                "settings.json",
                "presenter-follow-bindings.json",
                "playback-pairs.json"
            ]
        );
        assert_eq!(report.backup, None);
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            settings_text()
        );
        assert!(destination
            .with_file_name("presenter-follow-bindings.json")
            .is_file());
        assert!(!destination.with_file_name("unrelated.txt").exists());
        let leftovers: Vec<_> = std::fs::read_dir(destination.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".import-tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn the_hidden_config_folder_is_found_from_the_home_folder_the_config_folder_or_the_file() {
        for relative in [
            ".config/StagePilot",
            "StagePilot",
            "Library/Application Support/StagePilot",
        ] {
            let home = tempfile::tempdir().unwrap();
            write(
                &home.path().join(relative).join("settings.json"),
                &settings_text(),
            );
            assert!(
                find_settings(home.path())
                    .unwrap()
                    .ends_with("settings.json"),
                "{relative}"
            );
        }
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".config/StagePilot/settings.json");
        write(&file, &settings_text());
        assert_eq!(find_settings(&home.path().join(".config")).unwrap(), file);
        assert_eq!(
            find_settings(&home.path().join(".config/Other")),
            Err(ImportError::NotFound)
        );
        assert_eq!(
            find_settings(&home.path().join(".config/StagePilot")).unwrap(),
            file
        );
        assert_eq!(find_settings(&file).unwrap(), file);
    }

    #[test]
    fn a_chosen_file_that_is_not_settings_json_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("other.json"), &settings_text());
        assert_eq!(
            find_settings(&dir.path().join("other.json")),
            Err(ImportError::NotFound)
        );
        assert_eq!(find_settings(dir.path()), Err(ImportError::NotFound));
        assert_eq!(
            find_settings(&dir.path().join("missing")),
            Err(ImportError::NotFound)
        );
    }

    #[test]
    fn a_chosen_file_copies_the_files_beside_it_that_can_be_read() {
        let source = tempfile::tempdir().unwrap();
        let mine = tempfile::tempdir().unwrap();
        write(&source.path().join("settings.json"), &settings_text());
        write(&source.path().join("playback-keys.json"), "{}");
        let destination = mine.path().join("settings.json");
        let report = import(&source.path().join("settings.json"), &destination).unwrap();
        assert_eq!(report.copied, ["settings.json", "playback-keys.json"]);
    }

    #[test]
    fn nothing_is_written_when_the_settings_cannot_be_used() {
        for (text, why) in [
            ("{not json", "valid JSON"),
            ("[1,2]", "not a settings file"),
            ("{\"schema_version\": 3}", "newer StagePilot"),
            (
                "{\"schema_version\": 2, \"midi\": {\"enabled\": \"maybe\"}}",
                "could not read it",
            ),
        ] {
            let source = tempfile::tempdir().unwrap();
            let mine = tempfile::tempdir().unwrap();
            write(&source.path().join("settings.json"), text);
            write(&source.path().join("playback-pairs.json"), "{}");
            let destination = mine.path().join("settings.json");
            let error = import(source.path(), &destination).unwrap_err();
            assert!(
                matches!(error, ImportError::Invalid(_)),
                "{text}: {error:?}"
            );
            assert!(error.words().contains(why), "{text}: {}", error.words());
            assert_eq!(
                std::fs::read_dir(mine.path()).unwrap().count(),
                0,
                "{text}: nothing written"
            );
        }
    }

    #[test]
    fn what_was_here_before_is_put_aside_not_deleted() {
        let source = tempfile::tempdir().unwrap();
        let mine = tempfile::tempdir().unwrap();
        write(&source.path().join("settings.json"), &settings_text());
        write(&source.path().join("playback-pairs.json"), "{\"new\":true}");
        let destination = mine.path().join("settings.json");
        write(&destination, "{\"old\":\"settings\"}");
        write(
            &mine.path().join("playback-pairs.json"),
            "{\"old\":\"pairs\"}",
        );
        write(
            &mine.path().join("presenter-follow-bindings.json"),
            "{\"keep\":1}",
        );
        let report = import(source.path(), &destination).unwrap();
        let backup = report.backup.unwrap();
        assert_eq!(
            std::fs::read_to_string(backup.join("settings.json")).unwrap(),
            "{\"old\":\"settings\"}"
        );
        assert_eq!(
            std::fs::read_to_string(backup.join("playback-pairs.json")).unwrap(),
            "{\"old\":\"pairs\"}"
        );
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            settings_text()
        );
        assert_eq!(
            std::fs::read_to_string(mine.path().join("presenter-follow-bindings.json")).unwrap(),
            "{\"keep\":1}",
            "a file the source does not have is left where it is"
        );
    }

    #[test]
    fn the_own_folder_is_refused_and_a_bookmark_never_comes_across() {
        let mine = tempfile::tempdir().unwrap();
        let destination = mine.path().join("settings.json");
        write(&destination, &settings_text());
        assert_eq!(
            import(mine.path(), &destination),
            Err(ImportError::OwnFolder)
        );
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            settings_text()
        );

        let source = tempfile::tempdir().unwrap();
        let with_bookmark = json!({"schema_version": 2, "propresenter": {"link": {"data_folder": "/Users/x/PP", "data_folder_bookmark": "AAAA"}}});
        write(
            &source.path().join("settings.json"),
            &with_bookmark.to_string(),
        );
        let other = tempfile::tempdir().unwrap();
        let target = other.path().join("settings.json");
        import(source.path(), &target).unwrap();
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            saved["propresenter"]["link"],
            json!({"data_folder": "/Users/x/PP"})
        );
    }

    #[test]
    fn a_companion_that_is_not_json_is_skipped() {
        let source = tempfile::tempdir().unwrap();
        let mine = tempfile::tempdir().unwrap();
        write(&source.path().join("settings.json"), &settings_text());
        write(&source.path().join("playback-pairs.json"), "garbage");
        let report = import(source.path(), &mine.path().join("settings.json")).unwrap();
        assert_eq!(report.copied, ["settings.json"]);
    }
}
