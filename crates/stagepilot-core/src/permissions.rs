//! The macOS permissions StagePilot asks for itself (BUILD-18).
//!
//! macOS shows its own prompt only when the app that needs the permission asks for it from its OWN process
//! (`AXIsProcessTrustedWithOptions` with the prompt option; a child such as `osascript` or `xcrun swift` never shows it), so the desktop
//! shell, which is allowed to call the system, installs a [`SystemPermissions`] here and everything else (the Presenter Link, the
//! loudness recording, the routes) goes through the rules in this file. Without an installed API (a server without the app, tests,
//! other systems) nothing here does anything and the old by-hand words stay.
//!
//! The rules:
//! * Asking raises the prompt at most once a minute ([`ASK_EVERY`]). A second press inside that minute changes nothing (no reset, no
//!   second prompt: that would throw away what the person is just answering).
//! * Only when the check fails, and only for StagePilot's own bundle id, the stale entry is reset first
//!   (`tccutil reset Accessibility org.stagepilot.desktop`): after the first update to the Developer ID build the switch can look on
//!   while macOS no longer matches it to the app, and such an entry never prompts again by itself.
//! * The screen steps ask once by themselves (the first time one is needed and the check fails); the button asks whenever pressed.
//! * After asking, the card waits ([`WAIT_FOR`]) and turns to *Allowed* by itself as soon as the check passes; no restart.
//! * The pane of System Settings is opened by StagePilot only when no prompt can be expected (the reset did not work); macOS opens it
//!   itself from its prompt.
//! * Microphone: only reset, once per run, when the recording was refused. The prompt comes with the next use.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

/// StagePilot's own bundle id: the only one anything here ever resets.
pub const BUNDLE_ID: &str = "org.stagepilot.desktop";
/// The `tccutil` names of the two permissions.
pub const ACCESSIBILITY: &str = "Accessibility";
pub const MICROPHONE: &str = "Microphone";
/// Where macOS keeps `tccutil`.
pub const TCCUTIL: &str = "/usr/bin/tccutil";
/// The prompt is raised at most this often.
pub const ASK_EVERY: Duration = Duration::from_secs(60);
/// How long the card waits for the person after asking (the window checks every few seconds meanwhile).
pub const WAIT_FOR: Duration = Duration::from_secs(5 * 60);

pub const WORDS_NOT_ALLOWED: &str =
    "macOS does not trust StagePilot for Accessibility yet. Press Ask macOS to allow it.";
pub const WORDS_WAITING: &str =
    "Waiting for you: answer the macOS prompt, then switch StagePilot on in the pane that opens.";
pub const WORDS_ALLOWED: &str = "Allowed.";
pub const WORDS_PANE: &str =
    "macOS showed no prompt, so Accessibility settings was opened: switch StagePilot on there.";

/// What the system can be asked, behind one door so tests use a stand-in. The product's is in the desktop crate.
pub trait SystemPermissions: Send + Sync {
    /// `AXIsProcessTrusted()`: does macOS honour StagePilot's Accessibility entry right now?
    fn accessibility_trusted(&self) -> bool;
    /// `AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true})` from this process. Returns whether it is trusted now.
    fn raise_accessibility_prompt(&self) -> bool;
    /// `/usr/bin/tccutil reset <service> org.stagepilot.desktop`. `true` when it ran and succeeded.
    fn reset(&self, service: &str) -> bool;
    /// Opens Privacy & Security > Accessibility. `true` when it was started.
    fn open_accessibility_pane(&self) -> bool;
}

/// The arguments of `tccutil` for the one reset StagePilot may do: Accessibility or Microphone, for its own bundle id (never `All`,
/// never another app's id, never anything that needs an administrator).
pub fn reset_args(service: &str) -> Option<[String; 3]> {
    matches!(service, ACCESSIBILITY | MICROPHONE).then(|| {
        [
            "reset".to_string(),
            service.to_string(),
            BUNDLE_ID.to_string(),
        ]
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AccessState {
    /// macOS honours the entry.
    Allowed,
    /// It does not, and nobody is answering a prompt.
    NotAllowed,
    /// The prompt was raised: the card waits for the person and checks again by itself.
    Waiting,
}

/// Where the Accessibility permission stands, for the Presenter Link card (`permission` of `GET propresenter-link/status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct AccessReport {
    pub state: AccessState,
    /// This run asked macOS at least once (so `allowed` is worth a line: "Allowed.").
    pub asked: bool,
    /// The macOS prompt was raised by this answer.
    pub prompt_raised: bool,
    /// StagePilot opened the Accessibility pane because no prompt could be expected.
    pub pane_opened: bool,
    /// A second press came inside the minute: seconds until a new ask is possible.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub retry_after_s: Option<u32>,
    /// One plain sentence.
    pub message: String,
}

#[derive(Default)]
struct Inner {
    last_ask: Option<Instant>,
    waiting_since: Option<Instant>,
    auto_asked: bool,
    asked: bool,
    /// The reset did not work, so no prompt was promised and the pane was opened (said while the wait lasts).
    pane_opened: bool,
    /// The wait ended with "allowed": the status that sees it must be read afresh once.
    news: bool,
    microphone_reset: bool,
}

/// The rules above, over one [`SystemPermissions`].
pub struct AccessGuard {
    api: Arc<dyn SystemPermissions>,
    inner: Mutex<Inner>,
}

impl AccessGuard {
    pub fn new(api: Arc<dyn SystemPermissions>) -> Self {
        Self {
            api,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The live check (`AXIsProcessTrusted`), nothing else.
    pub fn trusted(&self) -> bool {
        self.api.accessibility_trusted()
    }

    /// Where it stands now: reads the live check, ends a wait that was answered (or ran out).
    pub fn report(&self) -> AccessReport {
        self.report_at(Instant::now())
    }

    pub fn report_at(&self, now: Instant) -> AccessReport {
        let trusted = self.api.accessibility_trusted();
        let mut inner = self.lock();
        self.read(&mut inner, trusted, now, false, false)
    }

    fn read(
        &self,
        inner: &mut Inner,
        trusted: bool,
        now: Instant,
        prompt_raised: bool,
        pane_opened: bool,
    ) -> AccessReport {
        let waiting = inner
            .waiting_since
            .is_some_and(|since| now.saturating_duration_since(since) < WAIT_FOR);
        let pane_opened = pane_opened || (waiting && !trusted && inner.pane_opened);
        if trusted {
            if inner.waiting_since.take().is_some() {
                inner.news = true;
            }
            return AccessReport {
                state: AccessState::Allowed,
                asked: inner.asked,
                prompt_raised,
                pane_opened,
                retry_after_s: None,
                message: if inner.asked { WORDS_ALLOWED } else { "" }.to_string(),
            };
        }
        if !waiting {
            inner.waiting_since = None;
        }
        AccessReport {
            state: if waiting {
                AccessState::Waiting
            } else {
                AccessState::NotAllowed
            },
            asked: inner.asked,
            prompt_raised,
            pane_opened,
            retry_after_s: None,
            message: if pane_opened {
                WORDS_PANE
            } else if waiting {
                WORDS_WAITING
            } else {
                WORDS_NOT_ALLOWED
            }
            .to_string(),
        }
    }

    /// The person pressed *Ask macOS to allow it*.
    pub fn ask(&self) -> AccessReport {
        self.ask_at(Instant::now())
    }

    /// A screen step was needed and the check failed: asks, but only the first time in this run.
    pub fn ask_for_screen_step(&self) -> Option<AccessReport> {
        self.ask_for_screen_step_at(Instant::now())
    }

    pub fn ask_for_screen_step_at(&self, now: Instant) -> Option<AccessReport> {
        {
            let mut inner = self.lock();
            if inner.auto_asked {
                return None;
            }
            inner.auto_asked = true;
        }
        Some(self.ask_at(now))
    }

    /// Resets the stale entry and raises the prompt, at most once a minute. Nothing at all when the check passes.
    pub fn ask_at(&self, now: Instant) -> AccessReport {
        if self.api.accessibility_trusted() {
            let mut inner = self.lock();
            return self.read(&mut inner, true, now, false, false);
        }
        {
            let mut inner = self.lock();
            if let Some(last) = inner.last_ask {
                let gone = now.saturating_duration_since(last);
                if gone < ASK_EVERY {
                    let mut report = self.read(&mut inner, false, now, false, false);
                    let left = (ASK_EVERY - gone).as_secs_f64().ceil() as u32;
                    report.retry_after_s = Some(left);
                    return report;
                }
            }
            inner.last_ask = Some(now);
            inner.asked = true;
            inner.pane_opened = false;
        }
        // The check failed: the old entry (switch on, but not matching this build) would never prompt, so it goes first.
        let reset = self.api.reset(ACCESSIBILITY);
        let trusted_now = self.api.raise_accessibility_prompt();
        // Without a reset no prompt can be promised: open the pane so the person is not left with nothing.
        let pane_opened = !trusted_now && !reset && self.api.open_accessibility_pane();
        let mut inner = self.lock();
        inner.pane_opened = pane_opened;
        if !trusted_now {
            inner.waiting_since = Some(now);
        }
        self.read(&mut inner, trusted_now, now, reset, pane_opened)
    }

    /// `true` once after a wait that ended in *Allowed*: the status that is read next must not come from what was held.
    pub fn take_news(&self) -> bool {
        std::mem::take(&mut self.lock().news)
    }

    /// The recording was refused (the Microphone check failed): resets StagePilot's own stale entry so macOS asks at the next use.
    /// Once per run, so a person who answers Deny is not asked again and again. `true` when the reset ran.
    pub fn microphone_refused(&self) -> bool {
        {
            let mut inner = self.lock();
            if inner.microphone_reset {
                return false;
            }
            inner.microphone_reset = true;
        }
        self.api.reset(MICROPHONE)
    }
}

static GUARD: OnceLock<AccessGuard> = OnceLock::new();

/// The desktop shell installs the system's answers once, at start (macOS only). A second call changes nothing.
pub fn install(api: Arc<dyn SystemPermissions>) {
    let _ = GUARD.set(AccessGuard::new(api));
}

/// The installed guard; `None` outside the app.
pub fn guard() -> Option<&'static AccessGuard> {
    GUARD.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A stand-in for the system: what it is asked is written down in order.
    struct Fake {
        trusted: AtomicBool,
        /// Becomes trusted after this many checks (the person answering meanwhile).
        trusted_after_checks: AtomicUsize,
        checks: AtomicUsize,
        reset_works: AtomicBool,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(trusted: bool) -> Arc<Self> {
            Arc::new(Self {
                trusted: AtomicBool::new(trusted),
                trusted_after_checks: AtomicUsize::new(usize::MAX),
                checks: AtomicUsize::new(0),
                reset_works: AtomicBool::new(true),
                calls: Mutex::new(Vec::new()),
            })
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
        fn note(&self, what: &str) {
            self.calls.lock().unwrap().push(what.to_string());
        }
    }

    impl SystemPermissions for Fake {
        fn accessibility_trusted(&self) -> bool {
            if self.checks.fetch_add(1, Ordering::SeqCst) + 1
                > self.trusted_after_checks.load(Ordering::SeqCst)
            {
                self.trusted.store(true, Ordering::SeqCst);
            }
            self.trusted.load(Ordering::SeqCst)
        }
        fn raise_accessibility_prompt(&self) -> bool {
            self.note("prompt");
            self.accessibility_trusted()
        }
        fn reset(&self, service: &str) -> bool {
            self.note(&format!("reset {service}"));
            self.reset_works.load(Ordering::SeqCst)
        }
        fn open_accessibility_pane(&self) -> bool {
            self.note("pane");
            true
        }
    }

    fn guard_over(fake: &Arc<Fake>) -> AccessGuard {
        AccessGuard::new(fake.clone())
    }

    #[test]
    fn an_allowed_app_is_never_reset_or_asked() {
        let fake = Fake::new(true);
        let guard = guard_over(&fake);
        let report = guard.ask_at(Instant::now());
        assert_eq!(report.state, AccessState::Allowed);
        assert!(!report.prompt_raised);
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        assert!(guard.ask_for_screen_step().is_some());
        assert!(fake.calls().is_empty());
        assert_eq!(
            report.message, "",
            "nothing to say for an app that was never asked"
        );
    }

    #[test]
    fn a_failed_check_resets_its_own_entry_first_and_then_raises_the_prompt() {
        let fake = Fake::new(false);
        let guard = guard_over(&fake);
        let report = guard.ask_at(Instant::now());
        assert_eq!(fake.calls(), ["reset Accessibility", "prompt"]);
        assert_eq!(report.state, AccessState::Waiting);
        assert!(report.prompt_raised && !report.pane_opened);
        assert_eq!(report.message, WORDS_WAITING);
    }

    #[test]
    fn the_wait_turns_to_allowed_by_itself_without_a_second_ask() {
        let fake = Fake::new(false);
        let guard = guard_over(&fake);
        let t0 = Instant::now();
        guard.ask_at(t0);
        assert_eq!(
            guard.report_at(t0 + Duration::from_secs(3)).state,
            AccessState::Waiting
        );
        assert!(!guard.take_news());
        fake.trusted.store(true, Ordering::SeqCst);
        let report = guard.report_at(t0 + Duration::from_secs(9));
        assert_eq!(report.state, AccessState::Allowed);
        assert_eq!(report.message, WORDS_ALLOWED);
        assert!(report.asked);
        assert!(guard.take_news(), "the status read next is read afresh");
        assert!(!guard.take_news(), "once");
        assert_eq!(
            fake.calls(),
            ["reset Accessibility", "prompt"],
            "no second reset or prompt"
        );
    }

    #[test]
    fn the_wait_runs_out_after_a_few_minutes_and_says_not_allowed() {
        let fake = Fake::new(false);
        let guard = guard_over(&fake);
        let t0 = Instant::now();
        guard.ask_at(t0);
        assert_eq!(
            guard
                .report_at(t0 + WAIT_FOR - Duration::from_secs(1))
                .state,
            AccessState::Waiting
        );
        let report = guard.report_at(t0 + WAIT_FOR + Duration::from_secs(1));
        assert_eq!(report.state, AccessState::NotAllowed);
        assert_eq!(report.message, WORDS_NOT_ALLOWED);
    }

    #[test]
    fn asking_is_limited_to_once_a_minute_and_a_second_press_resets_nothing() {
        let fake = Fake::new(false);
        let guard = guard_over(&fake);
        let t0 = Instant::now();
        guard.ask_at(t0);
        let again = guard.ask_at(t0 + Duration::from_secs(20));
        assert_eq!(fake.calls(), ["reset Accessibility", "prompt"]);
        assert_eq!(again.state, AccessState::Waiting);
        assert_eq!(again.retry_after_s, Some(40));
        assert!(!again.prompt_raised);
        guard.ask_at(t0 + Duration::from_secs(61));
        assert_eq!(
            fake.calls().len(),
            4,
            "a minute later it asks again: {:?}",
            fake.calls()
        );
    }

    #[test]
    fn the_screen_step_asks_by_itself_only_the_first_time() {
        let fake = Fake::new(false);
        let guard = guard_over(&fake);
        let t0 = Instant::now();
        assert!(guard.ask_for_screen_step_at(t0).is_some());
        assert!(guard
            .ask_for_screen_step_at(t0 + Duration::from_secs(600))
            .is_none());
        assert_eq!(fake.calls(), ["reset Accessibility", "prompt"]);
        // The button still works after the minute.
        guard.ask_at(t0 + Duration::from_secs(600));
        assert_eq!(fake.calls().len(), 4);
    }

    #[test]
    fn when_the_reset_does_not_work_no_prompt_is_promised_and_the_pane_is_opened() {
        let fake = Fake::new(false);
        fake.reset_works.store(false, Ordering::SeqCst);
        let guard = guard_over(&fake);
        let report = guard.ask_at(Instant::now());
        assert_eq!(fake.calls(), ["reset Accessibility", "prompt", "pane"]);
        assert!(!report.prompt_raised && report.pane_opened);
        assert_eq!(report.message, WORDS_PANE);
        // The status that is read while the wait lasts says the same.
        assert_eq!(guard.report_at(Instant::now()).message, WORDS_PANE);
    }

    #[test]
    fn a_prompt_that_is_answered_at_once_is_allowed_without_the_pane() {
        let fake = Fake::new(false);
        fake.reset_works.store(false, Ordering::SeqCst);
        fake.trusted_after_checks.store(1, Ordering::SeqCst);
        let guard = guard_over(&fake);
        let report = guard.ask_at(Instant::now());
        // The first check failed, the prompt call found it trusted.
        assert!(
            !fake.calls().contains(&"pane".to_string()),
            "{:?}",
            fake.calls()
        );
        assert_eq!(report.state, AccessState::Allowed);
    }

    #[test]
    fn the_microphone_is_only_reset_once_after_a_refusal_and_never_asked() {
        let fake = Fake::new(true);
        let guard = guard_over(&fake);
        assert!(guard.microphone_refused());
        assert!(
            !guard.microphone_refused(),
            "a person who answered Deny is not asked again and again"
        );
        assert_eq!(fake.calls(), ["reset Microphone"]);
    }

    #[test]
    fn only_its_own_two_entries_can_be_reset() {
        assert_eq!(
            reset_args("Accessibility").unwrap(),
            ["reset", "Accessibility", "org.stagepilot.desktop"]
        );
        assert_eq!(
            reset_args("Microphone").unwrap(),
            ["reset", "Microphone", "org.stagepilot.desktop"]
        );
        for other in ["All", "Camera", "ScreenCapture", ""] {
            assert!(reset_args(other).is_none(), "{other}");
        }
    }

    #[test]
    fn nothing_is_installed_outside_the_app() {
        assert!(guard().is_none());
    }
}
