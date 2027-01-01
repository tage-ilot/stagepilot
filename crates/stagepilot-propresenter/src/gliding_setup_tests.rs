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
        if let Outcome::Installed(i, _) = outcome {
            let stage = self.paths.read()?.0;
            assert!(gliding_layout::choices(&stage)?
                .iter()
                .any(|l| l.id == i.copy_id));
        }
        Ok(())
    }
}

impl Files for Fake<'_> {
    fn read(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        self.paths.read()
    }
    fn backup(&self, a: &[u8], b: &[u8]) -> Result<()> {
        assert!(!self.running.load(SeqCst));
        assert_eq!(b, self.fresh_workspace);
        self.paths.backup(a, b)
    }
    fn write_stage(&self, b: &[u8]) -> Result<()> {
        assert!(!self.running.load(SeqCst));
        self.attempted_write.store(true, SeqCst);
        self.paths.write_stage(b)
    }
    fn write_workspace(&self, b: &[u8]) -> Result<()> {
        assert!(!self.running.load(SeqCst));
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
                original: &id,
                previous: None,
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
                original: "unused",
                previous: None,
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
