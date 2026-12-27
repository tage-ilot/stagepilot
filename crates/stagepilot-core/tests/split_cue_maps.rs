//! Public store/service contracts shared with the inline implementation for red-run proof.
use serde_json::{json, Value};
use stagepilot_core::settings::{MemoryCredentialStore, SettingsFileStore, SettingsService};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Barrier},
};

fn fixture() -> (tempfile::TempDir, PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let rows = (0..1000).map(|i| json!({
        "id": format!("00000000-0000-4000-8000-{i:012x}"), "at_seconds": i, "label": "Lighting row", "note": 10, "velocity": 100
    })).collect::<Vec<_>>();
    let inline = serde_json::to_vec(
        &json!({"schema_version":2,"lights":{"method":"midi", "cue_maps":{
            "one":{"song_key":"one","song_title":"First","cues":rows},
            "two":{"song_key":"two","song_title":"Second","cues":rows}
        }}}),
    )
    .unwrap();
    fs::write(&path, &inline).unwrap();
    (dir, path, inline)
}

fn open(path: &Path) -> SettingsService {
    let service = SettingsService::new(
        Box::new(SettingsFileStore::new(path)),
        Box::new(MemoryCredentialStore::default()),
        BTreeMap::new(),
    );
    service.load();
    service
}

fn saved(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn song(path: &Path, encoded: &str) -> PathBuf {
    let header = saved(path);
    assert_eq!(header["schema_version"], 3);
    let generation = header["cue_map_generation"].as_str().unwrap();
    path.with_file_name("settings.json.cue-maps")
        .join(generation)
        .join(encoded)
        .join(format!("{encoded}.json"))
}

#[derive(Debug, PartialEq)]
struct Fingerprint {
    bytes: Vec<u8>,
    changed: std::time::SystemTime,
    #[cfg(unix)]
    inode: u64,
}

fn fingerprint(path: &Path) -> Fingerprint {
    let meta = fs::metadata(path).unwrap();
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Fingerprint {
        bytes: fs::read(path).unwrap(),
        changed: meta.modified().unwrap(),
        #[cfg(unix)]
        inode: meta.ino(),
    }
}

#[test]
fn migration_and_small_save_put_no_cue_bytes_in_settings_or_write_song_files() {
    let (_dir, path, inline) = fixture();
    let service = open(&path);
    let before = service.snapshot();
    assert_eq!(before.lights.cue_maps["one"].cues.len(), 1000);
    assert!(
        saved(&path)["lights"].get("cue_maps").is_none(),
        "startup must move the inline maps"
    );
    let one = song(&path, "s-6f6e65");
    let two = song(&path, "s-74776f");
    let files = [fingerprint(&one), fingerprint(&two)];
    service
        .change(|s| s.timezone = "America/Denver".into())
        .unwrap();
    assert_eq!(saved(&path)["timezone"], "America/Denver");
    assert!(fs::metadata(&path).unwrap().len() < inline.len() as u64 / 10);
    assert_eq!(files, [fingerprint(&one), fingerprint(&two)]);
    assert!(std::ptr::eq(
        before.lights.cue_maps["one"].cues.as_ptr(),
        service.snapshot().lights.cue_maps["one"].cues.as_ptr()
    ));
    assert!(std::ptr::eq(
        before.lights.cue_maps["one"].cues.as_ptr(),
        service.effective_snapshot().lights.cue_maps["one"]
            .cues
            .as_ptr()
    ));
    let rollback = path.with_file_name("settings.json.pre-cue-maps.bak");
    assert_eq!(fs::read(&rollback).unwrap(), inline);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&path, &one, &two, &rollback] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

#[test]
fn a_missing_or_bad_file_only_disables_its_song_and_rerecord_keeps_the_damage() {
    for damage in [Some(b"truncated".as_slice()), None] {
        let (_dir, path, _) = fixture();
        drop(open(&path));
        let one = song(&path, "s-6f6e65");
        let two = song(&path, "s-74776f");
        let original = fingerprint(&one);
        let other = fingerprint(&two);
        if let Some(bytes) = damage {
            fs::write(&one, bytes).unwrap();
        } else {
            fs::remove_file(&one).unwrap();
        }
        let service = open(&path);
        assert!(!service.snapshot().lights.cue_maps.contains_key("one"));
        assert_eq!(service.snapshot().lights.cue_maps["two"].cues.len(), 1000);
        assert_eq!(service.set_aside(), [("one".into(), "one".into())]);
        assert!(service.notice().unwrap().contains("missing or damaged"));
        service.change(|s| s.server_port = 8877).unwrap();
        assert_eq!(fs::read(&one).ok().as_deref(), damage);
        assert_eq!(fingerprint(&two), other);
        let map = serde_json::from_value(
            serde_json::from_slice::<Value>(&original.bytes).unwrap()["map"].clone(),
        )
        .unwrap();
        let mut lights = service.snapshot().lights;
        lights.cue_maps.insert("one".into(), map);
        service.persist_lights(lights).unwrap();
        assert_eq!(
            open(&path).snapshot().lights.cue_maps["one"].cues.len(),
            1000
        );
        if let Some(bytes) = damage {
            assert!(fs::read_dir(one.parent().unwrap())
                .unwrap()
                .flatten()
                .any(|entry| {
                    entry.file_name().to_string_lossy().starts_with("damaged-")
                        && fs::read(entry.path()).unwrap() == bytes
                }));
        }
    }
}

#[test]
fn overlapping_settings_and_song_saves_keep_both_and_do_not_rewrite_the_other_song() {
    let (_dir, path, _) = fixture();
    let service = Arc::new(open(&path));
    let two = song(&path, "s-74776f");
    let before = fingerprint(&two);
    let rendezvous = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            service
                .change(|s| {
                    rendezvous.wait();
                    s.server_port = 8877;
                })
                .unwrap()
        });
        scope.spawn(|| {
            rendezvous.wait();
            let mut lights = service.snapshot().lights;
            lights.cue_maps.get_mut("one").unwrap().cues[0].note = 15;
            service.persist_lights(lights).unwrap();
        });
    });
    let after = open(&path).snapshot();
    assert_eq!(after.server_port, 8877);
    assert_eq!(after.lights.cue_maps["one"].cues[0].note, 15);
    assert_eq!(after.lights.cue_revisions["one"], 1);
    assert_eq!(fingerprint(&two), before);
}

#[test]
fn adding_and_removing_one_song_only_changes_its_file_and_keeps_its_revision() {
    let (_dir, path, _) = fixture();
    let service = open(&path);
    let main = fingerprint(&path);
    let first = song(&path, "s-6f6e65");
    let before = fingerprint(&first);
    let mut lights = service.snapshot().lights;
    let key = "🎵".repeat(256);
    let mut map = lights.cue_maps["one"].clone();
    map.song_key = key.clone();
    lights.cue_maps.insert(key.clone(), map);
    service.persist_lights(lights).unwrap();
    // macOS allows 1024 bytes for a whole path, however long the song ID is.
    let root = first.parent().unwrap().parent().unwrap();
    for song in fs::read_dir(root).unwrap().flatten() {
        assert!(song.file_type().unwrap().is_dir());
        for file in fs::read_dir(song.path()).unwrap().flatten() {
            assert!(file.file_type().unwrap().is_file(), "no nested folders");
            let below = file.path().strip_prefix(root).unwrap().as_os_str().len();
            assert!(below < 300, "{below} bytes below the settings folder");
        }
    }
    let loaded = open(&path);
    let mut lights = loaded.snapshot().lights;
    assert_eq!(lights.cue_maps[&key].cues.len(), 1000);
    lights.cue_maps.remove(&key);
    loaded.persist_lights(lights).unwrap();
    let reloaded = open(&path).snapshot();
    assert!(!reloaded.lights.cue_maps.contains_key(&key));
    assert_eq!(reloaded.lights.cue_revisions[&key], 2);
    assert_eq!(fingerprint(&path), main);
    assert_eq!(fingerprint(&first), before);
}

#[test]
fn split_settings_import_keeps_both_the_incoming_maps_and_the_destination_backup() {
    let (source, source_path, _) = fixture();
    let (_target, target_path, _) = fixture();
    open(&source_path)
        .change(|s| s.lights.cue_maps.get_mut("one").unwrap().song_title = "Incoming".into())
        .unwrap();
    open(&target_path)
        .change(|s| s.lights.cue_maps.get_mut("one").unwrap().song_title = "Prior".into())
        .unwrap();
    let src = fingerprint(&source_path);
    let report = stagepilot_core::import_direct::import(source.path(), &target_path).unwrap();
    assert_eq!(fingerprint(&source_path), src);
    let imported = open(&target_path).snapshot();
    assert_eq!(imported.lights.cue_maps["one"].song_title, "Incoming");
    assert_eq!(imported.lights.cue_maps["two"].cues.len(), 1000);
    let backup = open(&report.backup.unwrap().join("settings.json")).snapshot();
    assert_eq!(backup.lights.cue_maps["one"].song_title, "Prior");
    assert_eq!(backup.lights.cue_maps["two"].cues.len(), 1000);
}
