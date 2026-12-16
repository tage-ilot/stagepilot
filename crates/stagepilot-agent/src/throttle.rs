//! Failure and call budgets for Agent Access bearers.
//!
//! **A wrong token only ever counts against its own sender.** A sender is the real caller's address (see
//! [`Address`]) plus the route family it used ([`Route`]); five wrong tokens from one sender make THAT sender's
//! further wrong tokens answer 429 until a minute after its first failure (the lock never grows while it holds).
//! The throttle is consulted only for a token that did NOT verify: a correct token is never asked about it, so no
//! number of wrong tokens, from one address or from all of them, can refuse a valid client. The counters are
//! bounded in memory ([`MAX_SENDERS`]) and in what a flood may write to the audit table ([`AUDITED_FAILURES`] a
//! minute). A valid token still has its own calls-a-minute budget, which only that token's holder can spend.
//!
//! What stops guessing is the token itself (256 random bits), not this counter: see `docs/agent-api.md`.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Wrong tokens one sender may send in a minute before its further wrong tokens are answered 429.
pub const BAD_PER_ADDRESS: u32 = 5;
/// Wrong tokens a minute that may each write one audit row (all senders together): a flood never grows the file.
pub const AUDITED_FAILURES: u32 = 120;
/// Senders remembered at once; more share one overflow bucket per route family (memory stays bounded).
pub const MAX_SENDERS: usize = 512;
pub const CALLS_PER_MINUTE: u32 = 120;
const WINDOW: Duration = Duration::from_secs(60);

/// Who sent a request, as a fairness key only (never a credential, never logged). Through Remote Access the TCP
/// peer is always the local tunnel client, so the address the tunnel reports in `CF-Connecting-IP` is believed
/// ONLY when the peer is loopback; from any other peer the header is ignored.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Address {
    /// The TCP peer itself (the local computer, or a device on the LAN).
    Peer(IpAddr),
    /// The internet caller the tunnel reported.
    Forwarded(IpAddr),
    /// No peer address, or the overflow bucket.
    Unknown,
}

impl Address {
    pub fn from_request(peer: Option<IpAddr>, header: Option<&str>) -> Self {
        let Some(peer) = peer else {
            return Self::Unknown;
        };
        if peer.is_loopback() {
            if let Some(ip) = header.and_then(|text| text.trim().parse::<IpAddr>().ok()) {
                return Self::Forwarded(ip);
            }
        }
        Self::Peer(peer)
    }
}

/// The route family a wrong token was sent to; a sender's failures on one family do not count on the other.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Route {
    Mcp,
    Rest,
}

pub type Sender = (Address, Route);

/// What to do with a token that did not verify.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Answer 401. `audit`: it may be written to the audit table (the budget for writes is not spent).
    Plain { audit: bool },
    /// This sender has used its wrong-token budget: answer 429.
    Locked,
}

struct Failures {
    since: Instant,
    count: u32,
}

struct Window {
    since: Instant,
    audited: u32,
    calls: HashMap<i64, u32>,
    senders: HashMap<Sender, Failures>,
}

impl Window {
    fn new(since: Instant) -> Self {
        Self {
            since,
            audited: 0,
            calls: HashMap::new(),
            senders: HashMap::new(),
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
    fn in_window<T>(&self, f: impl FnOnce(&mut Window, Instant) -> T) -> T {
        let mut window = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if now.duration_since(window.since) >= WINDOW {
            // Calls and audit writes start a new minute; each sender's lock runs on its own clock.
            window.since = now;
            window.audited = 0;
            window.calls.clear();
        }
        f(&mut window, now)
    }

    /// Has this sender used its wrong-token budget? (No count.) A locked sender's requests are still checked, a
    /// correct token still passes; the caller only uses this to bound how much checking a locked sender may cost.
    pub fn is_locked(&self, sender: Sender) -> bool {
        self.in_window(|w, now| {
            w.senders
                .get(&sender)
                .is_some_and(|f| now.duration_since(f.since) < WINDOW && f.count >= BAD_PER_ADDRESS)
        })
    }

    /// A token did not verify. Count it against its sender (and only its sender). Never call this for a token
    /// that verified.
    pub fn failure(&self, sender: Sender) -> Refusal {
        self.in_window(|w, now| {
            let expired = |f: &Failures| now.duration_since(f.since) >= WINDOW;
            if w.senders.len() >= MAX_SENDERS && !w.senders.contains_key(&sender) {
                w.senders.retain(|_, f| !expired(f));
            }
            let sender = if w.senders.contains_key(&sender) || w.senders.len() < MAX_SENDERS {
                sender
            } else {
                (Address::Unknown, sender.1)
            };
            let entry = w.senders.entry(sender).or_insert(Failures {
                since: now,
                count: 0,
            });
            if expired(entry) {
                *entry = Failures {
                    since: now,
                    count: 0,
                };
            }
            if entry.count >= BAD_PER_ADDRESS {
                return Refusal::Locked;
            }
            entry.count += 1;
            let audit = w.audited < AUDITED_FAILURES;
            if audit {
                w.audited += 1;
            }
            Refusal::Plain { audit }
        })
    }

    pub fn allow_call(&self, id: i64) -> bool {
        self.allow_calls(id, 1)
    }

    pub fn allow_calls(&self, id: i64, extra: u32) -> bool {
        self.in_window(|w, _| {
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

    fn sender(n: u8) -> Sender {
        (Address::Forwarded(IpAddr::from([192, 0, 2, n])), Route::Mcp)
    }

    #[test]
    fn a_wrong_token_counts_only_against_its_own_sender_and_the_lock_is_short() {
        let throttle = Throttle::default();
        for _ in 0..BAD_PER_ADDRESS {
            assert!(matches!(throttle.failure(sender(1)), Refusal::Plain { .. }));
        }
        assert_eq!(throttle.failure(sender(1)), Refusal::Locked);
        assert_eq!(throttle.failure(sender(1)), Refusal::Locked);
        // Another sender, and the same sender on the other route family, are not affected.
        assert!(matches!(throttle.failure(sender(2)), Refusal::Plain { .. }));
        let other_route = (sender(1).0, Route::Rest);
        assert!(matches!(
            throttle.failure(other_route),
            Refusal::Plain { .. }
        ));
        // Failures while locked do not extend the lock: a minute after the FIRST failure it is over.
        throttle
            .0
            .lock()
            .unwrap()
            .senders
            .get_mut(&sender(1))
            .unwrap()
            .since -= WINDOW;
        assert!(matches!(throttle.failure(sender(1)), Refusal::Plain { .. }));
    }

    #[test]
    fn many_senders_never_lock_anybody_else_and_memory_and_audit_writes_are_bounded() {
        let throttle = Throttle::default();
        let mut audited = 0;
        for n in 0..=255u8 {
            for m in 0..4u8 {
                let sender = (Address::Forwarded(IpAddr::from([10, 0, m, n])), Route::Mcp);
                if throttle.failure(sender) == (Refusal::Plain { audit: true }) {
                    audited += 1;
                }
            }
        }
        assert_eq!(
            audited, AUDITED_FAILURES,
            "a flood writes a bounded number of rows"
        );
        // A sender that was never heard of is still answered plainly, not locked, after 1024 others.
        assert!(matches!(
            throttle.failure((
                Address::Forwarded(IpAddr::from([203, 0, 113, 1])),
                Route::Rest
            )),
            Refusal::Plain { audit: false }
        ));
        let state = throttle.0.lock().unwrap();
        assert!(
            state.senders.len() <= MAX_SENDERS + 2,
            "{}",
            state.senders.len()
        );
    }

    #[test]
    fn a_caller_is_the_tunnels_address_only_when_the_peer_is_the_tunnel() {
        let local = IpAddr::from([127, 0, 0, 1]);
        let lan = IpAddr::from([192, 0, 2, 10]);
        let ip = IpAddr::from([198, 51, 100, 7]);
        assert_eq!(
            Address::from_request(Some(local), Some(" 198.51.100.7 ")),
            Address::Forwarded(ip)
        );
        assert_eq!(
            Address::from_request(Some(lan), Some("198.51.100.7")),
            Address::Peer(lan),
            "a header from a peer that is not the tunnel is ignored"
        );
        assert_eq!(
            Address::from_request(Some(local), Some("not an address")),
            Address::Peer(local)
        );
        assert_eq!(
            Address::from_request(Some(local), None),
            Address::Peer(local)
        );
        assert_eq!(
            Address::from_request(None, Some("198.51.100.7")),
            Address::Unknown
        );
    }
}
