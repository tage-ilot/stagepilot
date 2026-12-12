//! BUILD-22E: why a screen step of an add cannot be made, said ONE way. The job's step, the job's message, every song's result and
//! its `do_this` all take their words from [`classify_screen_words`] (or the constructors beside it), never from two places.
//!
//! The classes (all of them make every screen step fail the same way, so the job says them once):
//! - `screen_locked`: the macOS lock screen is up. ProPresenter then has no window at all, so the script's "main window did not
//!   open" is only a symptom; the lock check decides which story is told.
//! - `no_window`: ProPresenter is running but has no open main window.
//! - `no_access`: macOS does not let StagePilot control ProPresenter (the permission check's own words are kept whole).

use super::apply::Block;
use crate::link::screen::{ACCESS_ASKING, NO_ACCESS, NO_AUTOMATION, NO_MAIN_WINDOW};

/// The code of a result or block whose reason is the locked screen.
pub(super) const LOCKED: &str = "screen_locked";
/// The code when ProPresenter has no open main window and the screen is not locked.
pub(super) const NO_WINDOW: &str = "no_window";
/// The code when macOS does not let StagePilot control ProPresenter.
pub(super) const NO_ACCESS_CODE: &str = "no_access";

/// The codes of the reasons that hold for every screen step of a job (not for one song).
pub(super) const SCREEN_CODES: [&str; 3] = [LOCKED, NO_WINDOW, NO_ACCESS_CODE];

/// Whether a result's code is one of the shared screen reasons.
pub(super) fn is_screen_code(code: &str) -> bool {
    SCREEN_CODES.contains(&code)
}

/// The sentence, then what to do, as one text: what the step, the job message and the song's result say.
pub const LOCKED_WORDS: &str =
    "The screen of the ProPresenter computer is locked. Unlock it, then press Try again.";
/// ProPresenter has no open window: the words of the job's step, message and result.
pub const NO_WINDOW_WORDS: &str =
    "ProPresenter has no open window; open ProPresenter's main window (Window > ProPresenter) and press Try again.";

/// Words the permission check uses on its own. They name the exact buttons to press, so they are shown whole.
pub(super) fn is_permission_words(text: &str) -> bool {
    [NO_ACCESS, NO_AUTOMATION, ACCESS_ASKING].contains(&text)
}

/// The screen is locked.
pub(super) fn locked_block() -> Block {
    Block {
        code: LOCKED,
        text: "The screen of the ProPresenter computer is locked.".into(),
        do_this: "Unlock it, then press Try again.".into(),
    }
}

/// ProPresenter is running without an open main window.
pub(super) fn no_window_block() -> Block {
    Block {
        code: NO_WINDOW,
        // One sentence: the reason and what to do read as the words the job says everywhere.
        text: NO_WINDOW_WORDS.into(),
        do_this: String::new(),
    }
}

/// macOS does not let StagePilot control ProPresenter. `said` is what the host or the script said; a permission sentence of
/// the permission check is kept whole.
pub(super) fn no_access_block(said: &str) -> Block {
    let own = [NO_ACCESS, NO_AUTOMATION, ACCESS_ASKING]
        .into_iter()
        .find(|words| said.contains(*words));
    match own {
        Some(words) => Block {
            code: NO_ACCESS_CODE,
            text: words.to_string(),
            do_this: "Do that on the ProPresenter computer, then press Try again.".into(),
        },
        None => Block {
            code: NO_ACCESS_CODE,
            text: "StagePilot is not allowed to control ProPresenter on screen.".into(),
            do_this: "On the ProPresenter computer allow StagePilot in System Settings > Privacy & Security > Accessibility and Automation, then press Try again.".into(),
        },
    }
}

/// Whether a text says that ProPresenter's main window could not be found or did not open (the script's own words).
pub(super) fn says_no_window(said: &str) -> bool {
    let lower = said.to_lowercase();
    said.contains(NO_MAIN_WINDOW)
        || lower.contains("main window did not open")
        || lower.contains("main window was not found")
}

/// Whether lower-case text says "locked" as a word ("blocked" is not it) or names the login window.
fn says_locked(lower: &str) -> bool {
    lower.contains("login window")
        || lower.match_indices("locked").any(|(at, _)| {
            !lower[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphabetic)
        })
}

/// The one classification: what a host or a screen script said, and whether the screen is locked (`None`: it cannot be told), as
/// the reason shared by every screen step. `None` when it is none of the three (a reason of one step only: the caller keeps its
/// own story for it).
///
/// A missing window while the screen IS locked is the lock (a locked Mac shows no window of any app).
pub(super) fn classify_screen_words(said: &str, locked: Option<bool>) -> Option<Block> {
    let lower = said.to_lowercase();
    if [NO_ACCESS, NO_AUTOMATION, ACCESS_ASKING]
        .iter()
        .any(|words| said.contains(*words))
    {
        return Some(no_access_block(said));
    }
    if says_locked(&lower) {
        return Some(locked_block());
    }
    let access = lower.contains("assistive")
        || lower.contains("not allowed")
        || lower.contains("accessibility")
        || lower.contains("not trusted")
        || lower.contains("-25211")
        || lower.contains("-1719")
        || is_permission_words(said);
    if access {
        return Some(no_access_block(said));
    }
    if says_no_window(said) {
        return Some(if locked == Some(true) {
            locked_block()
        } else {
            no_window_block()
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_class_has_the_same_words_in_every_form() {
        let locked = locked_block();
        assert_eq!(format!("{} {}", locked.text, locked.do_this), LOCKED_WORDS);
        let window = no_window_block();
        assert_eq!(window.words(), NO_WINDOW_WORDS);
        assert!(NO_WINDOW_WORDS.contains("ProPresenter has no open window"));
        assert!(NO_WINDOW_WORDS.contains("Window > ProPresenter"));
    }

    /// BUILD-26A: a slow add is a reason of that one step; it is never taken for a locked screen, a missing window or a missing
    /// permission (which would stop every screen step and name the wrong button).
    #[test]
    fn a_slow_add_is_not_a_reason_that_holds_for_every_screen_step() {
        use crate::link::screen::{cut_off_words, slow_words};
        for text in [
            slow_words("the Add to list (menu level 2), Down key 3 of 5"),
            slow_words("looking at the window for the song's row (nothing was pressed yet)"),
            cut_off_words(),
        ] {
            assert!(classify_screen_words(&text, None).is_none(), "{text}");
            assert!(classify_screen_words(&text, Some(true)).is_none(), "{text}");
        }
    }

    #[test]
    fn a_missing_window_is_the_lock_only_when_the_screen_is_locked() {
        let said = "The library row was not found on screen (step \"open the main window\": ProPresenter's main window did not open.).";
        assert_eq!(
            classify_screen_words(said, Some(true)).unwrap().code,
            LOCKED
        );
        assert_eq!(
            classify_screen_words(said, Some(false)).unwrap().code,
            NO_WINDOW
        );
        assert_eq!(classify_screen_words(said, None).unwrap().code, NO_WINDOW);
        let found = format!("step: {NO_MAIN_WINDOW}, so nothing was clicked.");
        assert_eq!(classify_screen_words(&found, None).unwrap().code, NO_WINDOW);
    }

    #[test]
    fn permission_words_stay_whole_and_other_reasons_are_not_taken() {
        let block = classify_screen_words(NO_ACCESS, None).unwrap();
        assert_eq!(
            (block.code, block.text.as_str()),
            (NO_ACCESS_CODE, NO_ACCESS)
        );
        let other = classify_screen_words(NO_AUTOMATION, None).unwrap();
        assert_eq!(other.text, NO_AUTOMATION);
        let own = classify_screen_words("macOS said: assistive access is off", None).unwrap();
        assert_eq!(own.code, NO_ACCESS_CODE);
        assert!(
            classify_screen_words("The playlist is not exactly once on screen.", None).is_none()
        );
        assert!(classify_screen_words("The write was blocked by ProPresenter.", None).is_none());
        assert_eq!(
            classify_screen_words("The login window is showing: the screen is locked.", None)
                .unwrap()
                .code,
            LOCKED
        );
    }
}
