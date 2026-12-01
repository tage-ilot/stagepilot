//! StagePilot asks macOS for its own permissions (Accessibility, Microphone) instead of telling the person to open System Settings.
//!
//! The first update to the Developer ID build leaves the old grant listed with its switch on, but macOS no longer matches it to the
//! app ("Failed to match existing code requirement"), and it will not ask again by itself. So, when the check fails:
//!
//! * **Accessibility:** the entry is reset (`tccutil reset Accessibility org.stagepilot.desktop`: this app only, no admin) and then
//!   StagePilot raises the real macOS prompt from its own process (`AXIsProcessTrustedWithOptions`). A child process never shows that
//!   prompt, which is why the desktop shell supplies the [`PermissionApi`] and nothing here spawns anything itself. The prompt only
//!   leads to the switch in Privacy & Security > Accessibility (macOS does that part); the card then waits and watches the check, and
//!   turns to "Allowed" by itself, no restart needed.
//! * **Microphone:** reset only; macOS asks at the next use.
//!
//! Asking is rate limited to once a minute, and the automatic ask (a screen step needed the permission) is made once until the check
//! has passed again. Builds that cannot raise the prompt (no [`PermissionApi`] installed) keep the old words and buttons.

use serde::Serialize;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use ts_rs::TS;

/// StagePilot's own bundle id: the only one ever reset.
pub const BUNDLE_ID: &str = "org.stagepilot.desktop";
pub const SERVICE_ACCESSIBILITY: &str = "Accessibility";
pub const SERVICE_MICROPHONE: &str = "Microphone";
/// The least time between two asks (a reset and a prompt).
pub const ASK_EVERY: Duration = Duration::from_secs(60);
/// How long the card waits for the person after the prompt was raised.
pub const WAIT_FOR: Duration = Duration::from_secs(300);

/// Shown while macOS has been asked and the person has not finished.
pub const WAITING_WORDS: &str =
    "Waiting for you: answer the macOS prompt, then switch StagePilot on in the pane that opens.";
pub const ALLOWED_WORDS: &str = "Allowed. macOS lets StagePilot control this computer.";
pub const NEEDED_WORDS: &str =
    "macOS does not let StagePilot control this computer yet. Press Ask macOS to allow it.";
pub const EXPIRED_WORDS: &str = "macOS got no answer. Press Ask macOS to allow it to ask again.";
pub const PANE_WORDS: &str = "StagePilot could not raise the macOS prompt, so the Accessibility pane was opened. Switch StagePilot on there; this card turns to Allowed by itself.";
/// Why a screen step stopped while the prompt is up (the words of the failing row and of the status blocker).
pub const STEP_WAITING_WORDS: &str = "macOS was asked to let StagePilot control this computer. Answer its prompt and switch StagePilot on in Privacy & Security > Accessibility, then try again.";

/// What raising the prompt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    /// macOS already trusts StagePilot (the answer of the call itself).
    Trusted,
    /// The call was made; macOS shows its prompt.
    Raised,
    /// This build cannot raise the prompt.
    Unavailable,
}

/// What only the desktop shell can do. The product's implementation links ApplicationServices; tests use a fake.
pub trait PermissionApi: Send + Sync {
    /// `AXIsProcessTrusted()`.
    fn accessibility_trusted(&self) -> bool;
    /// `AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true})`, from this process.
    fn raise_accessibility_prompt(&self) -> Prompt;
    /// `/usr/bin/tccutil reset <service> org.stagepilot.desktop`; whether it succeeded.
    fn reset(&self, service: &str) -> bool;
    /// Opens Privacy & Security > Accessibility; whether it could.
    fn open_accessibility_pane(&self) -> bool;
}

/// Time, so tests need not wait.
pub trait Clock: Send + Sync {
    /// A monotonic time from an arbitrary start.
    fn now(&self) -> Duration;
}

struct Monotonic(Instant);

impl Clock for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Why StagePilot is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The person pressed "Ask macOS to allow it".
    Button,
    /// A screen step needed the permission and the check failed.
    Step,
}

/// What an ask did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// macOS already trusts StagePilot.
    Allowed,
    /// Reset (when the grant was stale) and the prompt was raised.
    Prompted,
    /// The prompt could not be raised; the Accessibility pane was opened instead.
    PaneOpened,
    /// An ask was made less than a minute ago.
    TooSoon,
    /// A step asked automatically and that was already done since the check last passed.
    AlreadyAskedForSteps,
    /// Nothing could be done (no prompt, no pane).
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AccessAskState {
    /// macOS trusts StagePilot.
    Allowed,
    /// It does not, and nobody has been asked (or the wait ran out).
    Needed,
    /// macOS was asked; the person has not finished.
    Waiting,
}

/// What the Presenter Link card says about asking macOS (this computer only; absent where StagePilot cannot raise the prompt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct AccessAsk {
    pub state: AccessAskState,
    /// One plain sentence.
    pub message: String,
    /// Seconds the card keeps waiting for the person (while `waiting`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub seconds_left: Option<u32>,
}

#[derive(Default)]
struct Inner {
    last_ask: Option<Duration>,
    waiting_since: Option<Duration>,
    /// A step already asked on its own since the check last passed.
    auto_done: bool,
    expired: bool,
    pane: bool,
    last_microphone_reset: Option<Duration>,
}

/// Asks macOS for StagePilot's permissions. One per process (see [`install`]); tests make their own.
pub struct Assistant {
    api: Arc<dyn PermissionApi>,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl Assistant {
    pub fn new(api: Arc<dyn PermissionApi>) -> Self {
        Self::with_clock(api, Arc::new(Monotonic(Instant::now())))
    }

    pub fn with_clock(api: Arc<dyn PermissionApi>, clock: Arc<dyn Clock>) -> Self {
        Self {
            api,
            clock,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Where things stand now. Runs the check itself every time, so a person who switched StagePilot on is seen at once.
    pub fn state(&self) -> AccessAsk {
        let now = self.clock.now();
        let trusted = self.api.accessibility_trusted();
        let mut inner = self.lock();
        if trusted {
            *inner = Inner {
                last_microphone_reset: inner.last_microphone_reset,
                last_ask: inner.last_ask,
                ..Inner::default()
            };
            return AccessAsk {
                state: AccessAskState::Allowed,
                message: ALLOWED_WORDS.into(),
                seconds_left: None,
            };
        }
        if let Some(since) = inner.waiting_since {
            let waited = now.saturating_sub(since);
            if waited < WAIT_FOR {
                return AccessAsk {
                    state: AccessAskState::Waiting,
                    message: if inner.pane {
                        PANE_WORDS
                    } else {
                        WAITING_WORDS
                    }
                    .into(),
                    seconds_left: Some(WAIT_FOR.saturating_sub(waited).as_secs() as u32),
                };
            }
            inner.waiting_since = None;
            inner.expired = true;
        }
        AccessAsk {
            state: AccessAskState::Needed,
            message: if inner.expired {
                EXPIRED_WORDS
            } else {
                NEEDED_WORDS
            }
            .into(),
            seconds_left: None,
        }
    }

    /// Asks macOS to let StagePilot control the computer. Nothing is reset or raised unless the check fails, and never more than
    /// once a minute.
    pub fn ask(&self, why: Why) -> Asked {
        let now = self.clock.now();
        if self.api.accessibility_trusted() {
            let mut inner = self.lock();
            inner.auto_done = false;
            inner.waiting_since = None;
            return Asked::Allowed;
        }
        let mut inner = self.lock();
        if why == Why::Step && inner.auto_done {
            return Asked::AlreadyAskedForSteps;
        }
        if inner
            .last_ask
            .is_some_and(|at| now.saturating_sub(at) < ASK_EVERY)
        {
            return Asked::TooSoon;
        }
        inner.last_ask = Some(now);
        if why == Why::Step {
            inner.auto_done = true;
        }
        // A stale grant does not ask again by itself: clear this app's entry, then ask. A failed reset is not the end of it.
        let _ = self.api.reset(SERVICE_ACCESSIBILITY);
        inner.expired = false;
        match self.api.raise_accessibility_prompt() {
            Prompt::Trusted => {
                inner.waiting_since = None;
                Asked::Allowed
            }
            Prompt::Raised => {
                inner.waiting_since = Some(now);
                inner.pane = false;
                Asked::Prompted
            }
            Prompt::Unavailable => {
                if self.api.open_accessibility_pane() {
                    inner.waiting_since = Some(now);
                    inner.pane = true;
                    Asked::PaneOpened
                } else {
                    Asked::Failed
                }
            }
        }
    }

    /// The microphone was refused: clear StagePilot's entry so macOS asks at the next use. Reset only (the prompt comes with the use),
    /// at most once a minute. Whether the entry was reset.
    pub fn reset_microphone(&self) -> bool {
        let now = self.clock.now();
        {
            let mut inner = self.lock();
            if inner
                .last_microphone_reset
                .is_some_and(|at| now.saturating_sub(at) < ASK_EVERY)
            {
                return false;
            }
            inner.last_microphone_reset = Some(now);
        }
        self.api.reset(SERVICE_MICROPHONE)
    }
}

static SHARED: OnceLock<Arc<Assistant>> = OnceLock::new();

/// The desktop shell installs the real [`PermissionApi`] once, before the server starts. A second call changes nothing.
pub fn install(api: Arc<dyn PermissionApi>) -> bool {
    SHARED.set(Arc::new(Assistant::new(api))).is_ok()
}

/// The process's assistant, when the shell installed one (headless and non-macOS builds have none).
pub fn shared() -> Option<Arc<Assistant>> {
    SHARED.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    #[derive(Default)]
    struct Fake {
        trusted: AtomicBool,
        /// What raising the prompt does: 0 raised, 1 unavailable.
        unavailable: AtomicBool,
        pane_ok: AtomicBool,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl PermissionApi for Fake {
        fn accessibility_trusted(&self) -> bool {
            self.trusted.load(Ordering::SeqCst)
        }
        fn raise_accessibility_prompt(&self) -> Prompt {
            self.calls.lock().unwrap().push("prompt".into());
            if self.trusted.load(Ordering::SeqCst) {
                Prompt::Trusted
            } else if self.unavailable.load(Ordering::SeqCst) {
                Prompt::Unavailable
            } else {
                Prompt::Raised
            }
        }
        fn reset(&self, service: &str) -> bool {
            self.calls.lock().unwrap().push(format!("reset {service}"));
            true
        }
        fn open_accessibility_pane(&self) -> bool {
            self.calls.lock().unwrap().push("pane".into());
            self.pane_ok.load(Ordering::SeqCst)
        }
    }

    #[derive(Default)]
    struct Time(AtomicU64);

    impl Time {
        fn advance(&self, seconds: u64) {
            self.0.fetch_add(seconds, Ordering::SeqCst);
        }
    }

    impl Clock for Time {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.load(Ordering::SeqCst))
        }
    }

    fn rig() -> (Arc<Fake>, Arc<Time>, Assistant) {
        let api = Arc::new(Fake::default());
        let time = Arc::new(Time::default());
        time.advance(1000);
        let assistant = Assistant::with_clock(api.clone(), time.clone());
        (api, time, assistant)
    }

    #[test]
    fn allowed_asks_nothing_and_resets_nothing() {
        let (api, _, assistant) = rig();
        api.trusted.store(true, Ordering::SeqCst);
        assert_eq!(assistant.state().state, AccessAskState::Allowed);
        assert_eq!(assistant.ask(Why::Button), Asked::Allowed);
        assert_eq!(assistant.ask(Why::Step), Asked::Allowed);
        assert!(api.calls().is_empty(), "{:?}", api.calls());
    }

    #[test]
    fn a_stale_grant_is_reset_for_this_app_only_and_then_the_prompt_is_raised() {
        let (api, _, assistant) = rig();
        assert_eq!(assistant.state().state, AccessAskState::Needed);
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        // The reset comes first, then the prompt; nothing about the microphone.
        assert_eq!(api.calls(), ["reset Accessibility", "prompt"]);
        let waiting = assistant.state();
        assert_eq!(waiting.state, AccessAskState::Waiting);
        assert_eq!(waiting.message, WAITING_WORDS);
        assert_eq!(waiting.seconds_left, Some(300));
    }

    #[test]
    fn waiting_turns_to_allowed_by_itself() {
        let (api, time, assistant) = rig();
        assistant.ask(Why::Button);
        time.advance(9);
        assert_eq!(assistant.state().state, AccessAskState::Waiting);
        assert_eq!(assistant.state().seconds_left, Some(291));
        // The person answered the prompt and switched StagePilot on.
        api.trusted.store(true, Ordering::SeqCst);
        let allowed = assistant.state();
        assert_eq!(allowed.state, AccessAskState::Allowed);
        assert_eq!(allowed.message, ALLOWED_WORDS);
        assert_eq!(allowed.seconds_left, None);
        // Nothing more was asked on the way.
        assert_eq!(api.calls(), ["reset Accessibility", "prompt"]);
    }

    #[test]
    fn nobody_answering_ends_the_wait_and_asking_again_is_possible() {
        let (_, time, assistant) = rig();
        assistant.ask(Why::Button);
        time.advance(WAIT_FOR.as_secs() + 1);
        let after = assistant.state();
        assert_eq!(after.state, AccessAskState::Needed);
        assert_eq!(after.message, EXPIRED_WORDS);
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        assert_eq!(assistant.state().state, AccessAskState::Waiting);
    }

    #[test]
    fn asking_is_limited_to_once_a_minute() {
        let (api, time, assistant) = rig();
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        time.advance(59);
        assert_eq!(assistant.ask(Why::Button), Asked::TooSoon);
        assert_eq!(api.calls().len(), 2, "no second reset or prompt");
        time.advance(1);
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        assert_eq!(api.calls().len(), 4);
    }

    #[test]
    fn a_step_asks_by_itself_once_until_the_check_has_passed_again() {
        let (api, time, assistant) = rig();
        assert_eq!(assistant.ask(Why::Step), Asked::Prompted);
        time.advance(120);
        assert_eq!(assistant.ask(Why::Step), Asked::AlreadyAskedForSteps);
        assert_eq!(api.calls().len(), 2);
        // The button is not held back by it.
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        // Allowed once, then broken again by the next update: a step may ask again.
        api.trusted.store(true, Ordering::SeqCst);
        assert_eq!(assistant.state().state, AccessAskState::Allowed);
        api.trusted.store(false, Ordering::SeqCst);
        time.advance(120);
        assert_eq!(assistant.ask(Why::Step), Asked::Prompted);
    }

    #[test]
    fn the_pane_is_opened_only_when_no_prompt_could_be_raised() {
        let (api, _, assistant) = rig();
        api.unavailable.store(true, Ordering::SeqCst);
        api.pane_ok.store(true, Ordering::SeqCst);
        assert_eq!(assistant.ask(Why::Button), Asked::PaneOpened);
        assert_eq!(api.calls(), ["reset Accessibility", "prompt", "pane"]);
        assert_eq!(assistant.state().message, PANE_WORDS);

        let (api, _, assistant) = rig();
        assert_eq!(assistant.ask(Why::Button), Asked::Prompted);
        assert!(!api.calls().contains(&"pane".to_string()));

        let (api, _, assistant) = rig();
        api.unavailable.store(true, Ordering::SeqCst);
        assert_eq!(assistant.ask(Why::Button), Asked::Failed);
        assert_eq!(assistant.state().state, AccessAskState::Needed);
    }

    #[test]
    fn the_microphone_is_reset_only_never_prompted_and_not_more_than_once_a_minute() {
        let (api, time, assistant) = rig();
        assert!(assistant.reset_microphone());
        assert!(!assistant.reset_microphone());
        assert_eq!(api.calls(), ["reset Microphone"]);
        time.advance(60);
        assert!(assistant.reset_microphone());
        assert_eq!(api.calls(), ["reset Microphone", "reset Microphone"]);
    }

    #[test]
    fn the_answer_has_plain_words_and_the_wire_names() {
        let (_, _, assistant) = rig();
        let json = serde_json::to_value(assistant.state()).unwrap();
        assert_eq!(json["state"], "needed");
        assert!(json.get("seconds_left").is_none());
        for words in [
            WAITING_WORDS,
            ALLOWED_WORDS,
            NEEDED_WORDS,
            EXPIRED_WORDS,
            PANE_WORDS,
            STEP_WAITING_WORDS,
        ] {
            assert!(!words.contains('\n') && words.ends_with('.'), "{words}");
        }
    }
}
