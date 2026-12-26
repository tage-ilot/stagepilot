//! What the connection retry says in the log. The retry itself (every `reconnect_delay`, one second) is not touched here.
//!
//! A Playback computer that is off fails every second, and not always with the same words: "no answer" and "no route" take
//! turns, and so can two addresses. One WARN line per attempt or per change of words filled the rotating
//! `stagepilot-backend.log` files. So, for one streak of failed attempts (no valid heartbeat in between), each address has:
//!
//! * a WARN line for its first failure;
//! * a WARN line when the state really changes ([`Fault`]): at once for a state this streak has not seen, and for one it has seen
//!   when it has lasted [`SETTLED`] without a break, so two states that take turns are not a change each time;
//! * otherwise a reminder at most every [`REPEAT_EVERY`], with the number of attempts so far.
//!
//! The first valid heartbeat after a streak is one INFO line saying how many attempts it took.
//!
//! The time in "since 12:01:04" is the clock the log's own timestamps use (UTC).

use crate::find::ErrorClass;
use std::time::Duration;
use tokio::time::Instant;

/// An address that keeps failing the same way is logged at most this often.
pub(crate) const REPEAT_EVERY: Duration = Duration::from_secs(600);
/// A state that comes back counts as a change once it has lasted this long.
const SETTLED: Duration = Duration::from_secs(30);
/// The most addresses remembered in one streak (the one that failed longest ago is forgotten first).
const MAX_ADDRESSES: usize = 16;

/// One failed attempt, as the log says it.
pub(crate) struct Attempt<'a> {
    pub host: &'a str,
    pub port: u16,
    pub class: ErrorClass,
    pub step: Option<&'a str>,
    pub retry_in_ms: u64,
    pub detail: &'a str,
}

/// What is wrong, as far as a person can act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The computer is off or not on the network. The system says so as "no answer" or as "no route", as it likes.
    Unreachable,
    Other(ErrorClass),
}

impl Fault {
    fn of(class: ErrorClass) -> Self {
        match class {
            ErrorClass::TimedOut | ErrorClass::NoRoute => Self::Unreachable,
            other => Self::Other(other),
        }
    }
}

/// The failed attempts at one address.
struct Address {
    host: String,
    port: u16,
    attempts: u64,
    last_attempt: Instant,
    last_logged: Instant,
    /// The state the log said last, and the ones it has said in this streak.
    said: Fault,
    seen: Vec<Fault>,
    /// The state of the last attempt and since when without a break.
    now: Fault,
    now_since: Instant,
}

struct Streak {
    /// Time of day of the first failure of the streak.
    since: String,
    attempts: u64,
    addresses: Vec<Address>,
}

/// The failed attempts since the last valid heartbeat.
#[derive(Default)]
pub(crate) struct ConnectLog {
    streak: Option<Streak>,
}

fn time_of_day() -> String {
    chrono::Utc::now().format("%H:%M:%S").to_string()
}

impl ConnectLog {
    /// A failed attempt. Says it in the log, or does not.
    pub(crate) fn failed(&mut self, now: Instant, attempt: &Attempt<'_>) {
        self.failed_since(now, attempt, time_of_day);
    }

    fn failed_since(
        &mut self,
        now: Instant,
        attempt: &Attempt<'_>,
        clock: impl FnOnce() -> String,
    ) {
        let Attempt {
            host,
            port,
            class,
            step,
            retry_in_ms,
            detail,
        } = *attempt;
        let fault = Fault::of(class);
        let streak = self.streak.get_or_insert_with(|| Streak {
            since: clock(),
            attempts: 0,
            addresses: Vec::new(),
        });
        streak.attempts += 1;
        let known = streak
            .addresses
            .iter_mut()
            .find(|a| a.host == host && a.port == port);
        if let Some(address) = known {
            address.attempts += 1;
            address.last_attempt = now;
            if address.now != fault {
                address.now = fault;
                address.now_since = now;
            }
            let changed = address.said != fault
                && (!address.seen.contains(&fault)
                    || now.saturating_duration_since(address.now_since) >= SETTLED);
            if !changed && now.saturating_duration_since(address.last_logged) < REPEAT_EVERY {
                return;
            }
            address.last_logged = now;
            address.said = fault;
            if !address.seen.contains(&fault) {
                address.seen.push(fault);
            }
            if !changed {
                tracing::warn!(
                    target: "playback",
                    host = %host,
                    port = port,
                    class = ?class,
                    step = ?step,
                    retry_in_ms = retry_in_ms,
                    "playback_connect_failed: {detail} - still failing ({} attempts since {})",
                    address.attempts,
                    streak.since
                );
                return;
            }
        } else {
            if streak.addresses.len() >= MAX_ADDRESSES {
                let oldest = streak
                    .addresses
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, a)| a.last_attempt)
                    .map_or(0, |(i, _)| i);
                streak.addresses.remove(oldest);
            }
            streak.addresses.push(Address {
                host: host.to_string(),
                port,
                attempts: 1,
                last_attempt: now,
                last_logged: now,
                said: fault,
                seen: vec![fault],
                now: fault,
                now_since: now,
            });
        }
        tracing::warn!(
            target: "playback",
            host = %host,
            port = port,
            class = ?class,
            step = ?step,
            retry_in_ms = retry_in_ms,
            "playback_connect_failed: {detail}"
        );
    }

    /// The first valid heartbeat: a streak, if there was one, is over.
    pub(crate) fn connected(&mut self, host: &str, port: u16) {
        let Some(streak) = self.streak.take() else {
            return;
        };
        tracing::info!(
            target: "playback",
            host = %host,
            port = port,
            "playback_connect_recovered: connected again after {} failed attempt{} since {}",
            streak.attempts,
            if streak.attempts == 1 { "" } else { "s" },
            streak.since
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ConnectionOptions, PlaybackClient};
    use crate::testkit::FakePlayback;
    use std::fmt::Write as _;
    use std::sync::{Arc, Mutex};
    use tracing::{Level, Subscriber};

    /// Every event the code under test logs: its level and its text (message first, then `name=value` for each field).
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<(Level, String)>>>);

    impl Lines {
        fn of(&self, level: Level) -> Vec<String> {
            let all = self.0.lock().unwrap();
            all.iter()
                .filter(|(l, _)| *l == level)
                .map(|(_, text)| text.clone())
                .collect()
        }
    }

    struct Text(String);
    impl tracing::field::Visit for Text {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}{}", self.0);
            } else {
                let _ = write!(self.0, " {}={value:?}", field.name());
            }
        }
    }

    impl Subscriber for Lines {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut text = Text(String::new());
            event.record(&mut text);
            self.0
                .lock()
                .unwrap()
                .push((*event.metadata().level(), text.0));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    fn attempt(class: ErrorClass) -> Attempt<'static> {
        Attempt {
            host: "10.30.0.141",
            port: 8080,
            class,
            step: Some("connect"),
            retry_in_ms: 1000,
            detail: "No answer before the time limit",
        }
    }

    /// The retry's rhythm: one attempt a second, in virtual time.
    async fn attempts(log: &mut ConnectLog, count: u32, class: ErrorClass) {
        for _ in 0..count {
            log.failed_since(Instant::now(), &attempt(class), || "12:01:04".into());
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn twenty_minutes_of_the_same_failure_are_one_line_and_a_reminder_every_ten_minutes() {
        let lines = Lines::default();
        let _guard = tracing::subscriber::set_default(lines.clone());
        let mut log = ConnectLog::default();
        attempts(&mut log, 1199, ErrorClass::TimedOut).await;
        let warns = lines.of(Level::WARN);
        assert_eq!(warns.len(), 2, "{warns:#?}");
        // The first line is the one of today, with the same fields.
        assert!(warns[0].starts_with("playback_connect_failed: No answer before the time limit"));
        assert!(
            warns[0].contains("host=10.30.0.141") && warns[0].contains("port=8080"),
            "{}",
            warns[0]
        );
        assert!(
            warns[0].contains("class=TimedOut") && warns[0].contains("step=Some(\"connect\")"),
            "{}",
            warns[0]
        );
        assert!(warns[0].contains("retry_in_ms=1000"), "{}", warns[0]);
        assert!(!warns[0].contains("still failing"));
        // The repeat counts the attempts and says since when.
        assert!(
            warns[1].contains("still failing (601 attempts since 12:01:04)"),
            "{}",
            warns[1]
        );
        assert!(warns[1].contains("class=TimedOut"), "{}", warns[1]);
    }

    /// The rig: Playback's computer was off, "no answer" and "no route" took turns, and there was a line for each.
    #[tokio::test(start_paused = true)]
    async fn reasons_and_addresses_that_take_turns_are_not_a_change_each_time() {
        let lines = Lines::default();
        let _guard = tracing::subscriber::set_default(lines.clone());
        let mut log = ConnectLog::default();
        for i in 0..1190 {
            let class = if i % 2 == 0 {
                ErrorClass::TimedOut
            } else {
                ErrorClass::NoRoute
            };
            for host in ["10.30.0.141", "10.30.0.142"] {
                let failed = Attempt {
                    host,
                    ..attempt(class)
                };
                log.failed(Instant::now(), &failed);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let warns = lines.of(Level::WARN);
        assert_eq!(
            warns.len(),
            4,
            "a first line and a reminder for each address: {warns:#?}"
        );
        log.connected("10.30.0.141", 8080);
        let info = lines.of(Level::INFO);
        assert_eq!(info.len(), 1);
        assert!(
            info[0].contains("after 2380 failed attempts"),
            "{}",
            info[0]
        );

        // Also when the two are really different states.
        for i in 0..590 {
            let class = if i % 2 == 0 {
                ErrorClass::TimedOut
            } else {
                ErrorClass::Refused
            };
            attempts(&mut log, 1, class).await;
        }
        assert_eq!(lines.of(Level::WARN).len(), 4 + 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_state_is_said_at_once_and_one_that_comes_back_when_it_lasts() {
        let lines = Lines::default();
        let _guard = tracing::subscriber::set_default(lines.clone());
        let mut log = ConnectLog::default();
        attempts(&mut log, 5, ErrorClass::NoRoute).await;
        assert_eq!(lines.of(Level::WARN).len(), 1);
        attempts(&mut log, 5, ErrorClass::Refused).await;
        let warns = lines.of(Level::WARN);
        assert_eq!(warns.len(), 2, "{warns:#?}");
        assert!(warns[1].contains("class=Refused"), "{}", warns[1]);
        // Back to the first state: a change too, once it has lasted half a minute.
        attempts(&mut log, 30, ErrorClass::NoRoute).await;
        assert_eq!(lines.of(Level::WARN).len(), 2);
        attempts(&mut log, 60, ErrorClass::NoRoute).await;
        assert_eq!(lines.of(Level::WARN).len(), 3);
        // Another address has a line of its own.
        let other = Attempt {
            host: "10.30.0.142",
            ..attempt(ErrorClass::NoRoute)
        };
        log.failed(Instant::now(), &other);
        let warns = lines.of(Level::WARN);
        assert_eq!(warns.len(), 4);
        assert!(warns[3].contains("host=10.30.0.142"), "{}", warns[3]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_after_a_streak_is_one_info_line_and_a_quiet_start_says_nothing() {
        let lines = Lines::default();
        let _guard = tracing::subscriber::set_default(lines.clone());
        let mut log = ConnectLog::default();
        log.connected("10.30.0.141", 8080);
        assert!(lines.of(Level::INFO).is_empty(), "nothing failed before");
        attempts(&mut log, 90, ErrorClass::TimedOut).await;
        log.connected("10.30.0.141", 8080);
        let info = lines.of(Level::INFO);
        assert_eq!(info.len(), 1, "{info:#?}");
        assert!(
            info[0].starts_with("playback_connect_recovered: connected again after 90 failed attempts since 12:01:04"),
            "{}",
            info[0]
        );
        assert!(info[0].contains("host=10.30.0.141") && info[0].contains("port=8080"));
        // The streak is over: a second failure is a first failure again, and a second connection says nothing.
        log.connected("10.30.0.141", 8080);
        assert_eq!(lines.of(Level::INFO).len(), 1);
        let before = lines.of(Level::WARN).len();
        attempts(&mut log, 1, ErrorClass::TimedOut).await;
        assert_eq!(lines.of(Level::WARN).len(), before + 1);
        log.connected("10.30.0.141", 8080);
        assert!(lines.of(Level::INFO)[1].contains("after 1 failed attempt since"));
    }

    /// The real retry loop against an address nobody listens on, then against a Playback that comes up on it.
    #[tokio::test]
    async fn the_real_retry_logs_one_line_for_a_hundred_refusals_and_one_when_playback_comes_up() {
        let lines = Lines::default();
        let _guard = tracing::subscriber::set_default(lines.clone());
        let port = {
            let spare = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            spare.local_addr().unwrap().port()
        };
        let mut client = PlaybackClient::start(
            ConnectionOptions {
                port,
                host_override: Some("127.0.0.1".into()),
                heartbeat_timeout: Duration::from_secs(2),
                reconnect_delay: Duration::from_millis(10),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        // The first refusal comes at once on Linux and macOS and after about a second on Windows: wait for it, then let many more
        // attempts (10 ms apart where the refusal is immediate) go by.
        for _ in 0..3000 {
            if !lines.of(Level::WARN).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        let warns = lines.of(Level::WARN);
        assert_eq!(warns.len(), 1, "{warns:#?}");
        assert!(
            // Linux and macOS refuse a closed port at once; Windows retries first and reports no answer.
            (warns[0].contains("class=Refused") || warns[0].contains("class=TimedOut"))
                && warns[0].contains("host=127.0.0.1"),
            "{}",
            warns[0]
        );
        assert!(lines
            .of(Level::INFO)
            .iter()
            .all(|l| !l.contains("recovered")));
        let fake = FakePlayback::start_on(port, None).await;
        fake.auto_beat(Duration::from_millis(50));
        for _ in 0..600 {
            if client.status().connected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(client.status().connected, "Playback came up");
        let recovered: Vec<String> = lines
            .of(Level::INFO)
            .into_iter()
            .filter(|l| l.starts_with("playback_connect_recovered"))
            .collect();
        assert_eq!(recovered.len(), 1, "{recovered:#?}");
        assert!(
            recovered[0].contains("failed attempt") && recovered[0].contains(" since "),
            "{}",
            recovered[0]
        );
        client.stop().await;
    }
}
