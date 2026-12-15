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
    /// Failed code or refresh attempts. It caps what failures WRITE (audit rows), never who is answered:
    /// the secrets are 256-bit random, so guessing is no threat, and a valid caller must never be locked out.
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

/// Who a token request is counted against, as a FAIRNESS key only (never a credential, never logged).
/// The tunnel client is the only TCP peer on the remote listener and it is on this computer, so the address
/// the tunnel puts in `CF-Connecting-IP` is believed ONLY when the peer is loopback; from any other peer the
/// header is ignored. A missing or malformed header means the one shared bucket.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    Shared,
    Header(IpAddr),
}

impl Source {
    pub fn from_request(peer: Option<IpAddr>, header: Option<&str>) -> Self {
        if !peer.is_some_and(|ip| ip.is_loopback()) {
            return Self::Shared;
        }
        match header.and_then(|text| text.trim().parse::<IpAddr>().ok()) {
            Some(ip) => Self::Header(ip),
            None => Self::Shared,
        }
    }
}

/// One source may use this many token requests a minute, so one noisy caller cannot spend the whole door.
pub const TOKEN_PER_SOURCE: u32 = 20;
/// Sources tracked at once; more than this share the one bucket (memory stays bounded).
const MAX_SOURCES: usize = 64;

type Sources = (Instant, HashMap<Source, u32>);

pub struct OauthLimits {
    counts: Mutex<(Instant, [u32; 5])>,
    sources: Mutex<Sources>,
}

impl Default for OauthLimits {
    fn default() -> Self {
        Self {
            counts: Mutex::new((Instant::now(), [0; 5])),
            sources: Mutex::new((Instant::now(), HashMap::new())),
        }
    }
}

impl OauthLimits {
    fn with<T>(&self, f: impl FnOnce(&mut [u32; 5]) -> T) -> T {
        let mut state = self.counts.lock().unwrap_or_else(|p| p.into_inner());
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

    /// Count one token request against its source. False when that source has used its share this minute.
    pub fn allow_source(&self, source: Source) -> bool {
        let mut state = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if now.duration_since(state.0) >= WINDOW {
            *state = (now, HashMap::new());
        }
        let key = if state.1.contains_key(&source) || state.1.len() < MAX_SOURCES {
            source
        } else {
            Source::Shared
        };
        let count = state.1.entry(key).or_default();
        if *count >= TOKEN_PER_SOURCE {
            return false;
        }
        *count += 1;
        true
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
        limits.counts.lock().unwrap().0 -= WINDOW;
        assert!(limits.allow(Limit::Register));
    }

    #[test]
    fn a_source_key_trusts_the_header_only_from_a_loopback_peer() {
        let loopback = Some(IpAddr::from([127, 0, 0, 1]));
        let outside = Some(IpAddr::from([203, 0, 113, 9]));
        let ip = IpAddr::from([198, 51, 100, 7]);
        assert_eq!(
            Source::from_request(loopback, Some(" 198.51.100.7 ")),
            Source::Header(ip)
        );
        assert_eq!(
            Source::from_request(
                Some(IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1])),
                Some("198.51.100.7")
            ),
            Source::Header(ip)
        );
        assert_eq!(
            Source::from_request(outside, Some("198.51.100.7")),
            Source::Shared,
            "a header from a peer that is not the tunnel is ignored"
        );
        assert_eq!(
            Source::from_request(None, Some("198.51.100.7")),
            Source::Shared
        );
        for bad in ["", "not an address", "1.2.3.4, 5.6.7.8", "999.1.1.1"] {
            assert_eq!(Source::from_request(loopback, Some(bad)), Source::Shared);
        }
        assert_eq!(Source::from_request(loopback, None), Source::Shared);
    }

    #[test]
    fn each_source_has_its_own_share_and_the_table_is_bounded() {
        let limits = OauthLimits::default();
        let a = Source::Header(IpAddr::from([198, 51, 100, 1]));
        let b = Source::Header(IpAddr::from([198, 51, 100, 2]));
        for _ in 0..TOKEN_PER_SOURCE {
            assert!(limits.allow_source(a));
        }
        assert!(!limits.allow_source(a), "a is spent");
        assert!(limits.allow_source(b), "b is not affected by a");
        assert!(limits.allow_source(Source::Shared), "nor the shared bucket");
        for n in 0..MAX_SOURCES as u8 * 2 {
            limits.allow_source(Source::Header(IpAddr::from([10, 0, 0, n])));
        }
        assert!(limits.sources.lock().unwrap().1.len() <= MAX_SOURCES);
        limits.sources.lock().unwrap().0 -= WINDOW;
        assert!(limits.allow_source(a));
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
