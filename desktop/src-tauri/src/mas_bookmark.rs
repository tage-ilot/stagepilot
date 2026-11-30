//! The system's security-scoped bookmark calls for the folder the person chose (Mac App Store edition, macOS only).
//!
//! Inside the App Sandbox the open dialog hands StagePilot one folder for as long as it runs. To open the same folder again at the next
//! start, the app keeps a *bookmark* (an opaque blob, saved base64 in `settings.json`) and, at every read, starts and stops access to
//! the folder the bookmark names. [`make`] creates the bookmark from the folder just chosen; [`MacScope`] is the
//! [`SecurityScope`] the ProPresenter Link uses: it opens a saved bookmark ([`SecurityScope::resolve`]) and holds the access open for
//! the length of one read ([`SecurityScope::begin`], the access ends when the returned value is dropped).
//!
//! Nothing here touches Tauri, so the file is checked on its own against the system's headers by the tests below (macOS only).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{
    NSData, NSString, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions, NSURL,
};
use stagepilot_propresenter::link::folder_scope::SecurityScope;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The bookmark of a folder the person just chose, as the text kept in the settings.
pub fn make(folder: &Path) -> Result<String, String> {
    let text = folder
        .to_str()
        .ok_or_else(|| "That folder's name cannot be used.".to_string())?;
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(text), true);
    let data = url
        .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
            NSURLBookmarkCreationOptions::WithSecurityScope,
            None,
            None,
        )
        .map_err(|error| {
            format!(
                "macOS would not remember that folder: {} (code {})",
                error.localizedDescription(),
                error.code()
            )
        })?;
    Ok(STANDARD.encode(data.to_vec()))
}

/// The access one read holds: ends when dropped.
struct Access(Retained<NSURL>);

impl Drop for Access {
    fn drop(&mut self) {
        // SAFETY: balances the successful `startAccessingSecurityScopedResource` that created this value.
        unsafe { self.0.stopAccessingSecurityScopedResource() };
    }
}

/// The folders this process opened from bookmarks, by path.
#[derive(Default)]
pub struct MacScope {
    opened: Mutex<HashMap<PathBuf, Retained<NSURL>>>,
}

impl SecurityScope for MacScope {
    fn resolve(&self, bookmark: &str) -> Result<PathBuf, String> {
        let bytes = STANDARD
            .decode(bookmark.trim().as_bytes())
            .map_err(|_| "The saved folder permission is damaged.".to_string())?;
        let data = NSData::with_bytes(&bytes);
        let mut stale = Bool::NO;
        // SAFETY: `stale` is a valid pointer for the length of the call.
        let url = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &data,
                NSURLBookmarkResolutionOptions::WithSecurityScope,
                None,
                &mut stale,
            )
        }
        .map_err(|error| {
            format!(
                "macOS no longer lets StagePilot open that folder ({}).",
                error.localizedDescription()
            )
        })?;
        let path = url
            .path()
            .map(|path| PathBuf::from(path.to_string()))
            .ok_or_else(|| "macOS gave no name for that folder.".to_string())?;
        self.opened
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.clone(), url);
        Ok(path)
    }

    fn begin(&self, folder: &Path) -> Option<Box<dyn Send + Sync>> {
        let url = self
            .opened
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(folder)
            .cloned()?;
        // SAFETY: a `false` answer is not paired with a stop below.
        if unsafe { url.startAccessingSecurityScopedResource() } {
            Some(Box::new(Access(url)))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outside the sandbox every folder can be bookmarked, so this proves the calls are the right ones and that the text round-trips.
    /// What the sandbox itself does with the bookmark can only be seen in the sandboxed app (docs/mac-app-store.md).
    #[test]
    fn a_folder_survives_the_round_trip_through_a_bookmark() {
        // A plain (not hidden) folder, by its real path: the place the system's own temporary folder resolves to. If the system
        // refuses one place (a runner whose temporary folder is on a volume without bookmarks) the build folder is tried too.
        let first = tempfile::Builder::new()
            .prefix("stagepilot-bookmark-")
            .tempdir()
            .unwrap();
        let second = tempfile::Builder::new()
            .prefix("stagepilot-bookmark-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let mut refusals = vec![];
        let mut proven = false;
        for dir in [first.path(), second.path()] {
            let dir = dir.canonicalize().unwrap();
            let bookmark = match make(&dir) {
                Ok(bookmark) => bookmark,
                Err(refusal) => {
                    refusals.push(format!("{}: {refusal}", dir.display()));
                    continue;
                }
            };
            assert!(bookmark.len() > 100 && bookmark.len() < 16 * 1024);
            let scope = MacScope::default();
            let found = scope.resolve(&bookmark).unwrap();
            assert_eq!(found.canonicalize().unwrap(), dir);
            assert!(
                scope.begin(&found).is_some(),
                "access starts for a resolved folder"
            );
            assert!(scope.begin(Path::new("/never/opened")).is_none());
            proven = true;
            break;
        }
        // CI's Intel Mac runs the test binary without any code signature (the linker signs only on Apple Silicon), and macOS
        // refuses a security-scoped bookmark to an unsigned program with error 256 whatever the folder is. A signed build (the App
        // Store build, or the Apple Silicon test binary) is where this is proven; the refusal is not a fault of the code.
        let unsigned_intel =
            cfg!(target_arch = "x86_64") && refusals.iter().all(|r| r.contains("(code 256)"));
        assert!(
            proven || unsigned_intel,
            "the system made no bookmark: {refusals:?}"
        );
    }

    #[test]
    fn a_damaged_bookmark_is_refused_in_plain_words() {
        let scope = MacScope::default();
        assert!(scope
            .resolve("not base64 !!")
            .unwrap_err()
            .contains("damaged"));
        assert!(scope
            .resolve("AAAA")
            .unwrap_err()
            .contains("no longer lets"));
    }
}
