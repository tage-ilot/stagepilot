//! ProPresenter's folder in the Mac App Store edition.
//!
//! The App Store edition runs in the App Sandbox: it cannot open `~/Documents/ProPresenter` on its own. The person chooses the
//! folder once in the system's open dialog and the app keeps a security-scoped bookmark of it (in `settings.json`, see
//! `ProPresenterLinkSettings::data_folder_bookmark`). [`resolve`] is the one place that turns the saved settings into the folder
//! every reader uses (the Link, the follow engine, the song index), and [`SecurityScope`] is what the desktop shell implements
//! with the system's bookmark calls: resolve the bookmark at start, and open and close the access around each read.
//!
//! The direct-download edition never reaches the bookmark: [`resolve`] answers with the plain folder it always used.

use super::local::resolve_data_folder;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use ts_rs::TS;

/// What the shell does with the system's bookmark calls. The shell installs one at start ([`install`]); tests use their own.
pub trait SecurityScope: Send + Sync {
    /// Opens the saved bookmark: the folder it names now. `Err` is one plain sentence for the person (the folder was moved to
    /// the Trash, the disk is gone, the bookmark is damaged).
    fn resolve(&self, bookmark: &str) -> Result<PathBuf, String>;
    /// Starts access to a folder [`resolve`](Self::resolve) returned. The access ends when the returned value is dropped.
    /// `None`: nothing to hold (the folder is not one this scope opened).
    fn begin(&self, folder: &Path) -> Option<Box<dyn Send + Sync>>;
}

static SCOPE: OnceLock<Arc<dyn SecurityScope>> = OnceLock::new();

/// Installs the shell's scope. The first one wins; `false` when one was installed already.
pub fn install(scope: Arc<dyn SecurityScope>) -> bool {
    SCOPE.set(scope).is_ok()
}

/// The installed scope, when the shell installed one.
pub fn installed() -> Option<Arc<dyn SecurityScope>> {
    SCOPE.get().cloned()
}

/// Where the person's choice of ProPresenter's folder stands (App Store edition only; the direct edition leaves it out).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FolderAccess {
    /// No folder was chosen yet.
    NotChosen,
    /// A folder was chosen and macOS lets StagePilot open it.
    Chosen,
    /// A folder was chosen once but macOS no longer lets StagePilot open it (moved, deleted, disk gone, permission withdrawn).
    Lost,
}

impl FolderAccess {
    /// One plain sentence for the person, for the states that need them to act.
    pub fn words(self) -> &'static str {
        match self {
            Self::NotChosen => "Choose the ProPresenter folder so StagePilot can read your songs.",
            Self::Chosen => "StagePilot can open the ProPresenter folder.",
            Self::Lost => "StagePilot can no longer open the ProPresenter folder. Choose it again.",
        }
    }
}

/// The folder the Link reads, how it was found, and the scope that opens it.
#[derive(Clone)]
pub struct DataFolder {
    /// Empty when no folder is chosen (App Store edition).
    pub path: PathBuf,
    /// `None` in the direct-download edition.
    pub access: Option<FolderAccess>,
    /// Why access was lost, when it was.
    pub why: Option<String>,
    pub scope: Option<Arc<dyn SecurityScope>>,
}

/// The one resolver. `mas` is the App Store edition: only the folder the person chose (the bookmark) is used, never the
/// default `~/Documents/ProPresenter` (inside the sandbox that is an empty folder of StagePilot's own). Otherwise the saved
/// path or the default, as before.
pub fn resolve(
    mas: bool,
    setting: Option<&str>,
    bookmark: Option<&str>,
    scope: Option<Arc<dyn SecurityScope>>,
) -> DataFolder {
    if !mas {
        return DataFolder {
            path: resolve_data_folder(setting),
            access: None,
            why: None,
            scope: None,
        };
    }
    let lost = |why: String| DataFolder {
        path: PathBuf::new(),
        access: Some(FolderAccess::Lost),
        why: Some(why),
        scope: None,
    };
    let Some(bookmark) = bookmark.map(str::trim).filter(|b| !b.is_empty()) else {
        return DataFolder {
            path: PathBuf::new(),
            access: Some(FolderAccess::NotChosen),
            why: None,
            scope: None,
        };
    };
    let Some(scope) = scope else {
        return lost("macOS did not give StagePilot access to that folder.".into());
    };
    match scope.resolve(bookmark) {
        Ok(path) => DataFolder {
            path,
            access: Some(FolderAccess::Chosen),
            why: None,
            scope: Some(scope),
        },
        Err(why) => lost(why),
    }
}

#[cfg(test)]
mod tests {
    use super::super::local::Folder;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A scope that "opens" one folder and counts the accesses that are open.
    struct Fake {
        folder: Option<PathBuf>,
        open: Arc<AtomicUsize>,
        opened_ever: Arc<AtomicUsize>,
    }

    struct Held(Arc<AtomicUsize>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl SecurityScope for Fake {
        fn resolve(&self, bookmark: &str) -> Result<PathBuf, String> {
            match (&self.folder, bookmark) {
                (Some(folder), "good") => Ok(folder.clone()),
                _ => Err("The folder was moved.".into()),
            }
        }
        fn begin(&self, _folder: &Path) -> Option<Box<dyn Send + Sync>> {
            self.open.fetch_add(1, Ordering::SeqCst);
            self.opened_ever.fetch_add(1, Ordering::SeqCst);
            Some(Box::new(Held(self.open.clone())))
        }
    }

    fn fake(folder: Option<PathBuf>) -> (Arc<Fake>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (open, ever) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        (
            Arc::new(Fake {
                folder,
                open: open.clone(),
                opened_ever: ever.clone(),
            }),
            open,
            ever,
        )
    }

    #[test]
    fn the_direct_edition_keeps_its_folder_and_never_looks_at_a_bookmark() {
        let (scope, _, ever) = fake(Some("/chosen".into()));
        let found = resolve(false, Some("/Users/x/PP"), Some("good"), Some(scope));
        assert_eq!(found.path, PathBuf::from("/Users/x/PP"));
        assert_eq!(found.access, None);
        assert!(found.scope.is_none());
        let default = resolve(false, None, None, None);
        assert!(default.path.ends_with("Documents/ProPresenter"));
        assert_eq!(ever.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_app_store_edition_never_falls_back_to_the_default_folder() {
        for setting in [None, Some("/Users/x/PP"), Some("~/Documents/ProPresenter")] {
            let found = resolve(true, setting, None, None);
            assert_eq!(found.access, Some(FolderAccess::NotChosen), "{setting:?}");
            assert_eq!(found.path, PathBuf::new());
            let blank = resolve(true, setting, Some("  "), None);
            assert_eq!(blank.access, Some(FolderAccess::NotChosen));
        }
    }

    #[test]
    fn a_saved_bookmark_gives_the_chosen_folder() {
        let (scope, _, _) = fake(Some("/Volumes/Church/ProPresenter".into()));
        let found = resolve(true, Some("/old/path"), Some(" good "), Some(scope));
        assert_eq!(found.access, Some(FolderAccess::Chosen));
        assert_eq!(
            found.path,
            PathBuf::from("/Volumes/Church/ProPresenter"),
            "the bookmark decides, not the saved path"
        );
        assert!(found.scope.is_some());
    }

    #[test]
    fn a_bookmark_that_no_longer_opens_is_lost_with_the_reason() {
        let (scope, _, _) = fake(None);
        let found = resolve(true, None, Some("good"), Some(scope));
        assert_eq!(found.access, Some(FolderAccess::Lost));
        assert_eq!(found.why.as_deref(), Some("The folder was moved."));
        assert_eq!(found.path, PathBuf::new());
        let no_scope = resolve(true, None, Some("good"), None);
        assert_eq!(no_scope.access, Some(FolderAccess::Lost));
        assert!(no_scope.why.is_some());
    }

    #[test]
    fn reads_open_the_access_and_close_it_again() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Libraries/Playback")).unwrap();
        std::fs::write(dir.path().join("Libraries/Playback/a.pro"), b"x").unwrap();
        let (scope, open, ever) = fake(Some(dir.path().to_path_buf()));
        let found = resolve(true, None, Some("good"), Some(scope));
        let folder = Folder::new(found.path.clone()).with_access(&found);
        assert_eq!(folder.library_names().unwrap(), ["Playback"]);
        assert_eq!(folder.list_library("Playback").unwrap().len(), 1);
        assert_eq!(folder.read_file("Playback", "a.pro").unwrap(), b"x");
        assert!(
            ever.load(Ordering::SeqCst) >= 3,
            "every read opened the access"
        );
        assert_eq!(open.load(Ordering::SeqCst), 0, "and closed it again");
    }

    #[test]
    fn a_folder_that_is_not_chosen_says_so_instead_of_open_propresenter_once() {
        let found = resolve(true, None, None, None);
        let folder = Folder::new(found.path.clone()).with_access(&found);
        let error = folder.library_names().unwrap_err();
        assert!(
            error.words().contains("Choose the ProPresenter folder"),
            "{}",
            error.words()
        );
        let lost = resolve(true, None, Some("x"), None);
        let error = Folder::new(lost.path.clone())
            .with_access(&lost)
            .library_names()
            .unwrap_err();
        assert!(
            error.words().contains("Choose it again"),
            "{}",
            error.words()
        );
    }
}
