//! Gliding lyrics setup transaction. Never edit files while ProPresenter is running.

use crate::gliding_layout::{self, Installed, Scene};
use async_trait::async_trait;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
pub const MAC_ONLY: &str = "On a Mac with ProPresenter on the same computer";
const RECOVERY: &str = "Setup stopped. Close ProPresenter and restore Stage and Workspace from the Gliding lyrics recovery folder before trying again.";
const READ_ERROR: &str = "StagePilot could not read the ProPresenter configuration files.";
const WRITE_ERROR: &str = "StagePilot could not write the ProPresenter configuration files.";
const CAP: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub enum Operation<'a> {
    Install {
        original: &'a str,
        previous: Option<&'a Installed>,
    },
    Remove(&'a Installed),
}

pub enum Outcome {
    Installed(Installed, Scene),
    Removed { input_left: bool },
}

/// Callbacks are kept separate from file mutation so the exact workflow can be exercised
/// against a loopback fake, including the standalone helper protocol check at startup.
#[async_trait]
pub trait Presenter: Send + Sync {
    async fn unlocked(&self) -> bool;
    async fn running(&self) -> Result<bool>;
    /// Must acknowledge ONLY the known ordinary quit confirmation. A save dialog is an error.
    async fn quit(&self) -> Result<()>;
    async fn start(&self) -> Result<()>;
    async fn remember_timers(&self) -> Result<()>;
    async fn await_api_and_restore_timers(&self) -> Result<()>;
    async fn verify(&self, outcome: &Outcome) -> Result<()>;
}

pub trait Files: Send + Sync {
    fn read(&self) -> Result<(Vec<u8>, Vec<u8>)>;
    /// Create a durable recovery journal, never overwrite an old one. No app config writes yet.
    fn backup(&self, stage: &[u8], workspace: &[u8]) -> Result<()>;
    fn write_stage(&self, b: &[u8]) -> Result<()>;
    fn write_workspace(&self, b: &[u8]) -> Result<()>;
    fn clear_backup(&self) -> Result<()>;
}

pub fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn eligible(mac: bool, mas: bool, host: &str) -> Result<()> {
    if !mac || mas {
        return Err(MAC_ONLY);
    }
    if !loopback(host) {
        return Err("Connect StagePilot to ProPresenter on this Mac to use Gliding lyrics.");
    }
    Ok(())
}

/// Call with a human's explicit confirmation and with gliding already off. The caller serializes
/// transactions and owns the task even if the dashboard client disconnects mid-request.
pub async fn transact(
    supported: Result<()>,
    presenter: &dyn Presenter,
    files: &dyn Files,
    operation: Operation<'_>,
    persist: impl FnOnce(&Outcome) -> Result<()> + Send,
) -> Result<Outcome> {
    supported?;
    if !presenter.unlocked().await {
        return Err("Unlock the Mac before changing Gliding lyrics setup.");
    }
    if !presenter.running().await? {
        return Err("Open ProPresenter before changing Gliding lyrics setup.");
    }
    presenter.remember_timers().await?;
    // Check paths before quit; discard these bytes. ProPresenter writes Workspace on exit.
    files.read()?;
    if !presenter.unlocked().await {
        return Err("Unlock the Mac before changing Gliding lyrics setup.");
    }
    presenter.quit().await?;
    if presenter.running().await? {
        return Err("ProPresenter has not closed. No configuration files were written.");
    }
    let original = match files.read() {
        Ok(b) => b,
        Err(e) => return restart_unedited(presenter, e).await,
    };
    let (stage, workspace, outcome) = match edits(&original, operation) {
        Ok(edited) => edited,
        Err(e) => return restart_unedited(presenter, e).await,
    };
    if let Err(e) = files.backup(&original.0, &original.1) {
        return restart_unedited(presenter, e).await;
    }
    let change = async {
        if presenter.running().await? {
            return Err("ProPresenter reopened. Setup stopped.");
        }
        files.write_stage(&stage)?;
        files.write_workspace(&workspace)?;
        presenter.start().await?;
        presenter.await_api_and_restore_timers().await?;
        presenter.verify(&outcome).await?;
        persist(&outcome)
    }
    .await;
    if let Err(e) = change {
        // Do not overwrite running files, or accept another dialog to save changes.
        if presenter.running().await.map_err(|_| RECOVERY)? {
            presenter.quit().await.map_err(|_| RECOVERY)?;
        }
        if presenter.running().await.map_err(|_| RECOVERY)? {
            return Err(RECOVERY);
        }
        let a = files.write_stage(&original.0);
        let b = files.write_workspace(&original.1);
        if a.is_err() || b.is_err() {
            return Err(RECOVERY);
        }
        if presenter.start().await.is_err()
            || presenter.await_api_and_restore_timers().await.is_err()
        {
            return Err("The original files are back, but ProPresenter did not restart. Open it before trying again.");
        }
        let _ = files.clear_backup();
        return Err(e);
    }
    // A cleanup failure must not roll back a successful, persisted install.
    let _ = files.clear_backup();
    Ok(outcome)
}

fn edits(
    original: &(Vec<u8>, Vec<u8>),
    operation: Operation<'_>,
) -> Result<(Vec<u8>, Vec<u8>, Outcome)> {
    let (stage, workspace) = (&original.0, &original.1);
    match operation {
        Operation::Install { original, previous } => {
            let removed = previous
                .map(|p| gliding_layout::remove(stage, workspace, p))
                .transpose()?;
            let (stage, workspace) = removed
                .as_ref()
                .map_or((stage, workspace), |r| (&r.stage, &r.workspace));
            let reused = previous
                .filter(|_| removed.as_ref().is_some_and(|r| r.input_left))
                .map(|p| p.input_id.as_str());
            let r = gliding_layout::install_with_input(stage, workspace, original, reused)?;
            Ok((
                r.stage,
                r.workspace,
                Outcome::Installed(r.installed, r.scene),
            ))
        }
        Operation::Remove(i) => {
            let r = gliding_layout::remove(stage, workspace, i)?;
            Ok((
                r.stage,
                r.workspace,
                Outcome::Removed {
                    input_left: r.input_left,
                },
            ))
        }
    }
}

async fn restart_unedited(presenter: &dyn Presenter, error: &'static str) -> Result<Outcome> {
    if presenter.start().await.is_err() || presenter.await_api_and_restore_timers().await.is_err() {
        return Err("No configuration files were changed, but ProPresenter did not restart. Open it before trying again.");
    }
    Err(error)
}

pub struct LocalFiles {
    pub configuration: PathBuf,
    pub recovery: PathBuf,
}

pub fn read_limited(path: &Path) -> std::io::Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut b = Vec::new();
    std::fs::File::open(path)?
        .take(CAP + 1)
        .read_to_end(&mut b)?;
    if b.len() as u64 > CAP {
        return Err(std::io::Error::other("file too large"));
    }
    Ok(b)
}

pub fn atomic_write(path: &Path, b: &[u8]) -> std::io::Result<()> {
    let temp = path.with_file_name(format!(".stagepilot-{}", Uuid::new_v4()));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&temp)?;
        if let Ok(metadata) = path.symlink_metadata() {
            if !metadata.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            f.set_permissions(metadata.permissions())?;
        }
        f.write_all(b)?;
        f.sync_all()?;
        std::fs::rename(&temp, path)?;
        #[cfg(unix)]
        std::fs::File::open(
            path.parent()
                .ok_or_else(|| std::io::Error::other("missing folder"))?,
        )?
        .sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

impl Files for LocalFiles {
    fn read(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        Ok((
            read_limited(&self.configuration.join("Stage")).map_err(|_| READ_ERROR)?,
            read_limited(&self.configuration.join("Workspace")).map_err(|_| READ_ERROR)?,
        ))
    }
    fn backup(&self, stage: &[u8], workspace: &[u8]) -> Result<()> {
        let dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let dir = {
            use std::os::unix::fs::DirBuilderExt;
            let mut dir = dir;
            dir.mode(0o700);
            dir
        };
        dir.create(&self.recovery).map_err(|_| "StagePilot could not create a new Gliding lyrics recovery folder. Check for an earlier backup before trying again.")?;
        if atomic_write(&self.recovery.join("Stage"), stage)
            .and_then(|()| atomic_write(&self.recovery.join("Workspace"), workspace))
            .is_err()
        {
            let _ = self.clear_backup();
            return Err("StagePilot could not back up the ProPresenter configuration files.");
        }
        Ok(())
    }
    fn write_stage(&self, b: &[u8]) -> Result<()> {
        atomic_write(&self.configuration.join("Stage"), b).map_err(|_| WRITE_ERROR)
    }
    fn write_workspace(&self, b: &[u8]) -> Result<()> {
        atomic_write(&self.configuration.join("Workspace"), b).map_err(|_| WRITE_ERROR)
    }
    fn clear_backup(&self) -> Result<()> {
        std::fs::remove_dir_all(&self.recovery)
            .map_err(|_| "StagePilot could not clear the Gliding lyrics recovery folder.")
    }
}

#[cfg(test)]
#[path = "gliding_setup_tests.rs"]
mod tests;
