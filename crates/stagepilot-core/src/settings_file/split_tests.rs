use super::*;
use serde_json::json;
use std::cell::Cell;
use std::fs;
use std::process::Command;

#[derive(Clone, Copy)]
enum Fault {
    None,
    Exit,
    DiskFull,
    Denied,
}
thread_local! {
    static FAIL: Cell<(usize, usize, Fault)> = const { Cell::new((0, 0, Fault::None)) };
}

pub(super) fn checkpoint() -> io::Result<()> {
    FAIL.with(|state| {
        let (n, stop, fault) = state.get();
        state.set((n + 1, stop, fault));
        if n + 1 != stop {
            return Ok(());
        }
        match fault {
            Fault::None => Ok(()),
            Fault::Exit => std::process::exit(71),
            Fault::DiskFull => Err(io::ErrorKind::StorageFull.into()),
            Fault::Denied => Err(io::ErrorKind::PermissionDenied.into()),
        }
    })
}

/// Too long to be a file name; its folder is named after a hash.
fn long_id() -> String {
    "🎵".repeat(256)
}

fn old_file() -> Vec<u8> {
    serde_json::to_vec(&json!({"schema_version":2,"server_port":8822,"lights":{
        "method":"osc", "cue_revisions":{"../X":7}, "cue_maps":{
            "../X":{"song_key":"../X","song_title":"First","future":123},
            "../x":{"song_key":"../x","song_title":"Second"},
            (long_id()):{"song_key":long_id(),"song_title":"Long"}
        }
    }}))
    .unwrap()
}

fn fixture() -> (tempfile::TempDir, SettingsFileStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsFileStore::new(dir.path().join("settings.json"));
    fs::write(&store.path, old_file()).unwrap();
    (dir, store)
}

fn check_complete(store: &SettingsFileStore) {
    let new = fs::read(&store.path).unwrap();
    let value: Value = serde_json::from_slice(&new).unwrap();
    let id = SettingsFileStore::cue_generation(&value).unwrap();
    assert!(store.cue_root(id).is_dir());
    assert!(value.pointer("/lights/cue_maps").is_none());
    assert_eq!(
        fs::read(store.sibling(".pre-cue-maps.bak")).unwrap(),
        old_file()
    );
    assert_eq!(fs::read(store.backup_path()).unwrap(), old_file());
    let settings = store.load().unwrap().unwrap();
    assert_eq!(settings.server_port, 8822);
    assert_eq!(settings.lights.cue_maps.len(), 3);
    assert_eq!(settings.lights.cue_maps[&long_id()].song_title, "Long");
    assert_eq!(settings.lights.cue_maps["../X"].song_title, "First");
    assert_eq!(settings.lights.cue_maps["../x"].song_title, "Second");
    assert_eq!(settings.lights.cue_revisions["../X"], 7);
    assert!(guard(&store.memory)
        .extras
        .iter()
        .any(|(p, v)| dotted(p).ends_with(".future") && v == 123));
}

#[test]
fn migration_child() {
    if let Ok(path) = std::env::var("SP_MIGRATION_CRASH_PATH") {
        let stop = std::env::var("SP_MIGRATION_CRASH_STEP")
            .unwrap()
            .parse()
            .unwrap();
        FAIL.set((0, stop, Fault::Exit));
        SettingsFileStore::new(path).load().unwrap().unwrap();
        panic!("migration never reached crash checkpoint {stop}");
    }
}

#[test]
fn every_migration_step_survives_process_death_disk_full_and_access_denied() {
    let (_dir, store) = fixture();
    FAIL.set((0, 0, Fault::None));
    store.load().unwrap().unwrap();
    let (steps, _, _) = FAIL.get();
    assert!(steps > 20);
    check_complete(&store);
    for stop in 1..=steps {
        for fault in [Fault::Exit, Fault::DiskFull, Fault::Denied] {
            let (_dir, store) = fixture();
            if matches!(fault, Fault::Exit) {
                let result = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "settings_file::split_tests::migration_child"])
                    .env("SP_MIGRATION_CRASH_PATH", &store.path)
                    .env("SP_MIGRATION_CRASH_STEP", stop.to_string())
                    .output()
                    .unwrap();
                assert_eq!(
                    result.status.code(),
                    Some(71),
                    "checkpoint {stop}: {:?}",
                    result
                );
            } else {
                FAIL.set((0, stop, fault));
                let settings = store.load().unwrap().unwrap();
                FAIL.set((0, 0, Fault::None));
                assert_eq!(settings.lights.cue_maps.len(), 3);
                if fs::read(&store.path).unwrap() == old_file() {
                    assert!(store.save(&settings).is_err());
                }
            }
            if fs::read(&store.path).unwrap() != old_file() {
                check_complete(&SettingsFileStore::new(&store.path));
            }
            let restarted = SettingsFileStore::new(&store.path);
            restarted.load().unwrap().unwrap();
            check_complete(&restarted);
        }
    }
    eprintln!("Tested {steps} checkpoints, each with a process exit, disk full and access denied");
}

#[test]
fn interrupted_multi_song_save_never_publishes_half_of_the_change() {
    let (_dir, store) = fixture();
    let mut settings = store.load().unwrap().unwrap();
    let old = fs::read(&store.path).unwrap();
    settings.lights.cue_maps.get_mut("../X").unwrap().song_title = "New first".into();
    settings.lights.cue_maps.get_mut("../x").unwrap().song_title = "New second".into();
    settings.server_port = 8899;
    // A failure after the first replacement has been staged (but not published).
    FAIL.set((0, 8, Fault::DiskFull));
    let result = store.save(&settings);
    FAIL.set((0, 0, Fault::None));
    assert!(result.is_err());
    assert_eq!(fs::read(&store.path).unwrap(), old);
    let reopened = SettingsFileStore::new(&store.path).load().unwrap().unwrap();
    assert_eq!(reopened.lights.cue_maps["../X"].song_title, "First");
    assert_eq!(reopened.lights.cue_maps["../x"].song_title, "Second");
    store.save(&settings).unwrap();
    assert_eq!(
        SettingsFileStore::new(&store.path).load().unwrap().unwrap(),
        settings
    );
}

#[test]
fn a_long_song_id_survives_a_damaged_map_and_a_damaged_id_file() {
    for damaged in ["map", "id"] {
        let (_dir, store) = fixture();
        let settings = store.load().unwrap().unwrap();
        let id = guard(&store.memory).generation.unwrap();
        let dir = fs::read_dir(store.cue_root(id))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("h-"))
            .unwrap();
        let folder = dir.file_name().to_string_lossy().into_owned();
        let map = dir.path().join(format!("{folder}.json"));
        let (file, reported) = if damaged == "map" {
            (map, long_id())
        } else {
            (dir.path().join("song-id.json"), folder)
        };
        fs::write(&file, "damaged").unwrap();
        let reopened = SettingsFileStore::new(&store.path);
        let loaded = reopened.load().unwrap().unwrap();
        assert_eq!(loaded.lights.cue_maps.len(), 2, "{damaged}");
        assert_eq!(guard(&reopened.memory).set_aside[0].0, reported);
        assert_eq!(fs::read(&file).unwrap(), b"damaged");
        // Recording it again brings it back and keeps what was there.
        reopened.save(&settings).unwrap();
        let again = SettingsFileStore::new(&store.path);
        assert_eq!(again.load().unwrap().unwrap(), settings, "{damaged}");
        let id = guard(&again.memory).generation.unwrap();
        let kept = fs::read_dir(again.cue_root(id).join(dir.file_name()))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("damaged-"))
            .count();
        assert_eq!(kept, 1, "{damaged}");
    }
}
