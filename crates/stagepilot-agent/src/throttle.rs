//! Bounded fixed windows: repeated bearer failures lock out their source, plus a global ceiling
//! across sources. Successful authentication does not clear the global failure budget.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

pub const BAD_PER_ADDRESS: u32 = 5;
const BAD_GLOBAL: u32 = 120;
pub const CALLS_PER_MINUTE: u32 = 120;
const WINDOW: Duration = Duration::from_secs(60);

struct Window {
    since: Instant,
    global: u32,
    addresses: HashMap<Option<IpAddr>, u32>,
    calls: HashMap<i64, u32>,
}

impl Window {
    fn new(since: Instant) -> Self {
        Self {
            since,
            global: 0,
            addresses: HashMap::new(),
            calls: HashMap::new(),
        }
    }
}

pub struct Throttle(Mutex<Window>);

impl Default for Throttle {
    fn default() -> Self {
        Self(Mutex::new(Window::new(Instant::now())))
    }
}

impl Throttle {
    fn in_window<T>(&self, f: impl FnOnce(&mut Window) -> T) -> T {
        let mut window = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if now.duration_since(window.since) >= WINDOW {
            *window = Window::new(now);
        }
        f(&mut window)
    }

    pub fn check_bearer(&self, address: Option<IpAddr>) -> bool {
        self.in_window(|w| {
            w.global < BAD_GLOBAL
                && w.addresses.get(&address).copied().unwrap_or(0) < BAD_PER_ADDRESS
        })
    }

    /// Returns whether this attempt still fit in the failure budget (also bounds the map).
    pub fn failure(&self, address: Option<IpAddr>) -> bool {
        self.in_window(|w| {
            if w.global >= BAD_GLOBAL
                || w.addresses.get(&address).copied().unwrap_or(0) >= BAD_PER_ADDRESS
            {
                return false;
            }
            w.global += 1;
            *w.addresses.entry(address).or_default() += 1;
            true
        })
    }

    pub fn allow_call(&self, id: i64) -> bool {
        self.allow_calls(id, 1)
    }

    pub fn allow_calls(&self, id: i64, extra: u32) -> bool {
        self.in_window(|w| {
            let count = w.calls.entry(id).or_default();
            let next = count.saturating_add(extra);
            if next > CALLS_PER_MINUTE {
                return false;
            }
            *count = next;
            true
        })
    }
}

/// The limits of the web AI apps' unauthenticated doors. Global, not per address: the tunnel hides addresses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Metadata,
    Register,
    Authorize,
    Token,
    TokenFailure,
}

impl Limit {
    const fn cap(self) -> u32 {
        match self {
            Self::Metadata => 120,
            Self::Register => 10,
            Self::Authorize => 30,
            Self::Token => 60,
            Self::TokenFailure => 10,
        }
    }

    const fn slot(self) -> usize {
        self as usize
    }
}

pub struct OauthLimits(Mutex<(Instant, [u32; 5])>);

impl Default for OauthLimits {
    fn default() -> Self {
        Self(Mutex::new((Instant::now(), [0; 5])))
    }
}

impl OauthLimits {
    fn with<T>(&self, f: impl FnOnce(&mut [u32; 5]) -> T) -> T {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if now.duration_since(state.0) >= WINDOW {
            *state = (now, [0; 5]);
        }
        f(&mut state.1)
    }

    /// Count one use. False when this minute's budget is already spent (the use is not counted).
    pub fn allow(&self, limit: Limit) -> bool {
        self.with(|counts| {
            let count = &mut counts[limit.slot()];
            if *count >= limit.cap() {
                return false;
            }
            *count += 1;
            true
        })
    }

    /// Is this minute's budget spent? (No count.)
    pub fn spent(&self, limit: Limit) -> bool {
        self.with(|counts| counts[limit.slot()] >= limit.cap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_limits_are_global_and_per_door() {
        let limits = OauthLimits::default();
        for _ in 0..Limit::Register.cap() {
            assert!(limits.allow(Limit::Register));
        }
        assert!(!limits.allow(Limit::Register));
        assert!(limits.spent(Limit::Register));
        assert!(
            limits.allow(Limit::Token),
            "another door has its own budget"
        );
        for _ in 0..Limit::TokenFailure.cap() {
            assert!(!limits.spent(Limit::TokenFailure));
            assert!(limits.allow(Limit::TokenFailure));
        }
        assert!(limits.spent(Limit::TokenFailure));
        limits.0.lock().unwrap().0 -= WINDOW;
        assert!(limits.allow(Limit::Register));
    }

    #[test]
    fn failures_limit_each_address_and_the_global_budget() {
        let throttle = Throttle::default();
        for _ in 0..BAD_PER_ADDRESS {
            assert!(throttle.failure(None));
        }
        assert!(!throttle.check_bearer(None));
        let ip = |n| Some(IpAddr::from([192, 0, 2, n]));
        for n in 0..(BAD_GLOBAL - BAD_PER_ADDRESS) as u8 {
            assert!(throttle.check_bearer(ip(n)));
            assert!(throttle.failure(ip(n)));
        }
        assert!(!throttle.check_bearer(ip(200)));
        throttle.0.lock().unwrap().since -= WINDOW;
        assert!(throttle.check_bearer(None));
    }
}
