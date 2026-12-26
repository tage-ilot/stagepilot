//! Two saves at the same time keep both changes, and nothing that can wait for a person is done while a save holds the others up.

use serde_json::json;
use stagepilot_core::settings::{
    keep_changes, with_changes, CredentialStore, CredentialStoreError, MemoryCredentialStore,
    PersistentSettings, SettingsFileError, SettingsService, SettingsStore, UpdateError,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

/// A disk that takes a while.
#[derive(Clone, Default)]
struct SlowDisk(Arc<Mutex<PersistentSettings>>);

impl SettingsStore for SlowDisk {
    fn load(&self) -> Result<Option<PersistentSettings>, SettingsFileError> {
        Ok(Some(self.0.lock().unwrap().clone()))
    }
    fn save(&self, settings: &PersistentSettings) -> Result<(), SettingsFileError> {
        std::thread::sleep(Duration::from_millis(60));
        *self.0.lock().unwrap() = settings.clone();
        Ok(())
    }
}

fn service(credentials: Box<dyn CredentialStore>) -> (Arc<SettingsService>, SlowDisk) {
    let disk = SlowDisk::default();
    let service = SettingsService::new(Box::new(disk.clone()), credentials, BTreeMap::new());
    service.load();
    (Arc::new(service), disk)
}

type Save = Box<dyn FnOnce(&SettingsService) + Send>;

/// Runs the saves at the same moment, each on its own thread.
fn at_once(service: &Arc<SettingsService>, saves: Vec<Save>) {
    let start = Arc::new(Barrier::new(saves.len()));
    let threads: Vec<_> = saves
        .into_iter()
        .map(|save| {
            let (service, start) = (service.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                save(&service);
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn saves_that_overlap_keep_every_change_in_memory_and_on_disk() {
    let (service, disk) = service(Box::new(MemoryCredentialStore::default()));
    at_once(
        &service,
        vec![
            Box::new(|s| s.persist_midi_input(Some("Keys".into())).unwrap()),
            Box::new(|s| {
                s.update_dashboard_access(false, Some("hash".into()))
                    .unwrap()
            }),
            Box::new(|s| {
                let mut lights = s.snapshot().lights;
                lights.channel = 7;
                s.persist_lights(lights).unwrap();
            }),
            Box::new(|s| {
                let mut propresenter = s.snapshot().propresenter;
                propresenter.port = 1234;
                s.persist_propresenter(propresenter).unwrap();
            }),
            Box::new(|s| {
                let mut pc = s.snapshot().planning_center;
                pc.service_type_id = Some("42".into());
                s.update_planning_center(pc, Some("secret"), false).unwrap();
            }),
        ],
    );
    for (place, saved) in [
        ("memory", service.snapshot()),
        ("disk", disk.0.lock().unwrap().clone()),
    ] {
        assert_eq!(saved.midi.input_name.as_deref(), Some("Keys"), "{place}");
        assert!(!saved.web_dashboard_pin_enabled, "{place}");
        assert_eq!(
            saved.web_dashboard_pin_hash.as_deref(),
            Some("hash"),
            "{place}"
        );
        assert_eq!(saved.lights.channel, 7, "{place}");
        assert_eq!(saved.propresenter.port, 1234, "{place}");
        assert_eq!(
            saved.planning_center.service_type_id.as_deref(),
            Some("42"),
            "{place}"
        );
    }
    assert_eq!(service.revision(), 5);
}

/// A keychain that waits for a person, who then says no.
struct Refused;

impl CredentialStore for Refused {
    fn get_secret(&self) -> Result<Option<String>, CredentialStoreError> {
        Ok(None)
    }
    fn set_secret(&self, _: &str) -> Result<(), CredentialStoreError> {
        std::thread::sleep(Duration::from_millis(900));
        Err(CredentialStoreError("no".into()))
    }
    fn remove_secret(&self) -> Result<(), CredentialStoreError> {
        Ok(())
    }
}

#[test]
fn a_keychain_that_waits_holds_up_no_other_save_and_a_refusal_undoes_only_its_own_change() {
    let (service, _) = service(Box::new(Refused));
    let asking = {
        let service = service.clone();
        std::thread::spawn(move || {
            let mut pc = service.snapshot().planning_center;
            pc.service_type_id = Some("42".into());
            service.update_planning_center(pc, Some("secret"), false)
        })
    };
    std::thread::sleep(Duration::from_millis(250));
    let began = Instant::now();
    service.persist_midi_input(Some("Keys".into())).unwrap();
    assert!(
        began.elapsed() < Duration::from_millis(500),
        "{:?}",
        began.elapsed()
    );
    assert!(matches!(
        asking.join().unwrap(),
        Err(UpdateError::Credential(_))
    ));
    let saved = service.snapshot();
    assert_eq!(saved.planning_center.service_type_id, None);
    assert_eq!(saved.midi.input_name.as_deref(), Some("Keys"));
}

#[test]
fn a_change_that_fails_saves_nothing() {
    let (service, disk) = service(Box::new(MemoryCredentialStore::default()));
    let result: Result<(), SettingsFileError> = service.update(|s| {
        s.server_port = 1;
        Err(SettingsFileError("no".into()))
    });
    assert!(result.is_err());
    assert_eq!(service.snapshot().server_port, 8765);
    assert_eq!(disk.0.lock().unwrap().server_port, 8765);
    assert_eq!(service.revision(), 0);
}

#[test]
fn only_what_was_changed_is_laid_over_the_newer_settings() {
    let base = json!({"a": 1, "b": {"x": 1, "y": 1, "gone": 1}, "list": [1, 2], "same": 1});
    let mine = json!({"a": 1, "b": {"x": 2, "y": 1}, "list": [1], "same": 1, "new": true});
    let mut now =
        json!({"a": 9, "b": {"x": 7, "y": 9, "gone": 1, "z": 9}, "list": [1, 2, 3], "same": 1});
    keep_changes(&base, &mine, &mut now);
    assert_eq!(
        now,
        json!({"a": 9, "b": {"x": 2, "y": 9, "z": 9}, "list": [1], "same": 1, "new": true})
    );

    let base = PersistentSettings::default();
    let (mut mine, mut now) = (base.clone(), base.clone());
    mine.midi.debounce_ms = 99;
    now.midi.channel = 5;
    now.propresenter.presenter_follow.enabled = true;
    let merged = with_changes(&base, &mine, &now);
    now.midi.debounce_ms = 99;
    assert_eq!(merged, now);
}
