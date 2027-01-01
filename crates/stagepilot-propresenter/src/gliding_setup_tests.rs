use super::*;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

struct Fake<'a> {
    paths: &'a LocalFiles,
    running: AtomicBool,
    unlocked: bool,
    unsaved: bool,
    start_fails: AtomicBool,
    write_fails: AtomicBool,
    attempted_write: AtomicBool,
    fresh_workspace: Vec<u8>,
}

#[async_trait]
impl Presenter for Fake<'_> {
    async fn unlocked(&self) -> bool {
        self.unlocked
    }
    async fn running(&self) -> Result<bool> {
        Ok(self.running.load(SeqCst))
    }
    async fn quit(&self) -> Result<()> {
        if self.unsaved {
            return Err("Save your edits in ProPresenter and try again.");
        }
        self.running.store(false, SeqCst);
        self.paths.write_workspace(&self.fresh_workspace)?;
        Ok(())
    }
    async fn start(&self) -> Result<()> {
        if self.start_fails.swap(false, SeqCst) {
            return Err("ProPresenter did not start.");
        }
        self.running.store(true, SeqCst);
        Ok(())
    }
    async fn remember_timers(&self) -> Result<()> {
        assert!(self.running.load(SeqCst));
        Ok(())
    }
    async fn await_api_and_restore_timers(&self) -> Result<()> {
        assert!(self.running.load(SeqCst));
        Ok(())
    }
    async fn verify(&self, outcome: &Outcome) -> Result<()> {
        if let Outcome::Installed(all) = outcome {
            let choices = gliding_layout::choices(&self.paths.read()?.0)?;
            for (i, _) in all {
                assert!(choices.iter().any(|l| l.id == i.copy_id));
            }
        }
        Ok(())
    }
}

impl Files for Fake<'_> {
    fn read(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        self.paths.read()
    }
    fn backup(&self, a: &[u8], b: &[u8], outcome: &Outcome) -> Result<()> {
        assert!(!self.running.load(SeqCst));
        assert_eq!(b, self.fresh_workspace);
        self.paths.backup(a, b, outcome)
    }
    fn write_stage(&self, b: &[u8]) -> Result<()> {
        assert!(!self.running.load(SeqCst));
        self.attempted_write.store(true, SeqCst);
        self.paths.write_stage(b)
    }
    fn write_workspace(&self, b: &[u8]) -> Result<()> {
        assert!(!self.running.load(SeqCst));
        self.attempted_write.store(true, SeqCst);
        if self.write_fails.swap(false, SeqCst) {
            return Err(WRITE_ERROR);
        }
        self.paths.write_workspace(b)
    }
    fn clear_backup(&self) -> Result<()> {
        self.paths.clear_backup()
    }
}

#[tokio::test]
async fn setup_restarts_and_restores_the_fresh_backup_on_any_failed_write_or_start() {
    for failure in [None, Some("start"), Some("write"), Some("persist")] {
        let dir = tempfile::tempdir().unwrap();
        let paths = LocalFiles {
            configuration: dir.path().into(),
            recovery: dir.path().join("recovery"),
        };
        let (s, w) = gliding_layout::tests::fixture();
        paths.write_stage(&s).unwrap();
        paths.write_workspace(&w).unwrap();
        let fake = Fake {
            paths: &paths,
            running: AtomicBool::new(true),
            unlocked: true,
            unsaved: false,
            start_fails: AtomicBool::new(failure == Some("start")),
            write_fails: AtomicBool::new(failure == Some("write")),
            attempted_write: AtomicBool::new(false),
            fresh_workspace: [w, vec![0x08, 0x02]].concat(),
        };
        let id = gliding_layout::choices(&s).unwrap().remove(0).id;
        let r = transact(
            eligible(true, false, "127.0.0.1"),
            &fake,
            &fake,
            Operation::Install {
                originals: std::slice::from_ref(&id),
                previous: &[],
            },
            |_| {
                if failure == Some("persist") {
                    Err("settings write refused")
                } else {
                    Ok(())
                }
            },
        )
        .await;
        assert_eq!(r.is_ok(), failure.is_none());
        assert!(fake.running.load(SeqCst));
        assert!(fake.attempted_write.load(SeqCst));
        assert!(!paths.recovery.exists());
        let (a, b) = paths.read().unwrap();
        assert!(b.starts_with(&fake.fresh_workspace));
        if failure.is_some() {
            assert_eq!((a, b), (s, fake.fresh_workspace));
        }
    }
}

#[tokio::test]
async fn unsaved_locked_remote_and_unsupported_do_not_write() {
    for (mac, mas, host, unlocked, unsaved, reason) in [
        (true, false, "localhost", true, true, "Save your edits"),
        (true, false, "localhost", false, false, "Unlock"),
        (true, false, "192.0.2.1", true, false, "on this Mac"),
        (false, false, "localhost", true, false, MAC_ONLY),
        (true, true, "localhost", true, false, MAC_ONLY),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let paths = LocalFiles {
            configuration: dir.path().into(),
            recovery: dir.path().join("recovery"),
        };
        let (s, w) = gliding_layout::tests::fixture();
        paths.write_stage(&s).unwrap();
        paths.write_workspace(&w).unwrap();
        let fake = Fake {
            paths: &paths,
            running: AtomicBool::new(true),
            unlocked,
            unsaved,
            start_fails: AtomicBool::new(false),
            write_fails: AtomicBool::new(false),
            attempted_write: AtomicBool::new(false),
            fresh_workspace: vec![],
        };
        let r = transact(
            eligible(mac, mas, host),
            &fake,
            &fake,
            Operation::Install {
                originals: &["unused".into()],
                previous: &[],
            },
            |_| panic!("must not save"),
        )
        .await;
        assert!(r.err().unwrap().contains(reason));
        assert_eq!(paths.read().unwrap(), (s, w));
        assert!(fake.running.load(SeqCst));
        assert!(!fake.attempted_write.load(SeqCst));
        assert!(!paths.recovery.exists());
    }
}

/// StagePilot or the Mac stops after each single write. What is then on disk is a valid pair of files,
/// StagePilot knows about it, and the next Update or Remove leaves nothing behind.
#[test]
fn a_change_interrupted_at_any_point_is_known_and_can_be_cleaned_up() {
    let (s, w) = gliding_layout::tests::fixture();
    // One layout first, then both.
    let originals = gliding_layout::choices(&s)
        .unwrap()
        .into_iter()
        .map(|l| l.id)
        .collect::<Vec<_>>();
    let install = |files: &(Vec<u8>, Vec<u8>), n: usize, previous: &[Installed]| {
        let op = Operation::Install {
            originals: &originals[..n],
            previous,
        };
        let (a, b, outcome) = edits(files, op).unwrap();
        let Outcome::Installed(all) = outcome else {
            unreachable!()
        };
        ((a, b), all.into_iter().map(|(i, _)| i).collect::<Vec<_>>())
    };
    let clean = (s, w);
    let (first, x) = install(&clean, 1, &[]);
    let (second, y) = install(&first, 2, &x);
    let input = |w: &[u8], i: &Installed| gliding_layout::input_is_registered(w, i).unwrap();
    let copy = |s: &[u8], i: &Installed| {
        let all = gliding_layout::choices(s).unwrap();
        all.iter().any(|l| l.id == i.copy_id)
    };

    // Set up: the input is there before the box that needs it. Remove: the box goes first.
    let half_set_up = (clean.0.clone(), first.1.clone());
    let half_removed = (clean.0.clone(), first.1.clone());
    let half_updated = (first.0.clone(), second.1.clone());
    assert!(input(&half_set_up.1, &x[0]) && !copy(&half_set_up.0, &x[0]));
    assert_eq!(y.len(), 2);
    let known = [x, y].concat();
    for at in [
        &clean,
        &half_set_up,
        &half_removed,
        &half_updated,
        &first,
        &second,
    ] {
        let (a, b, outcome) = edits(at, Operation::Remove(&known)).unwrap();
        assert!(matches!(outcome, Outcome::Removed { input_left: false }));
        assert_eq!((a, b), clean);
        let (again, z) = install(at, 2, &known);
        assert!(z.iter().all(|z| copy(&again.0, z) && input(&again.1, z)));
        assert!(known.iter().all(|i| !copy(&again.0, i)));
    }

    let dir = tempfile::tempdir().unwrap();
    let files = LocalFiles {
        configuration: dir.path().into(),
        recovery: dir.path().join("recovery"),
    };
    assert!(interrupted(&files.recovery).is_none());
    let removed = Outcome::Removed { input_left: false };
    files.backup(&clean.0, &clean.1, &removed).unwrap();
    assert_eq!(interrupted(&files.recovery), Some(vec![]));
    set_aside(&files.recovery).unwrap();
    assert!(interrupted(&files.recovery).is_none());
    files.backup(&clean.0, &clean.1, &removed).unwrap();
    std::fs::write(files.recovery.join(JOURNAL), "{").unwrap();
    assert!(interrupted(&files.recovery).is_none());
    assert!(!files.recovery.exists());
    let kept = std::fs::read_dir(dir.path()).unwrap().count();
    files.backup(&clean.0, &clean.1, &removed).unwrap();
    std::fs::remove_file(files.recovery.join(JOURNAL)).unwrap();
    assert!(interrupted(&files.recovery).is_none());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), kept);
    assert!(
        !files.recovery.exists(),
        "an unfinished backup blocks the next setup"
    );
}
