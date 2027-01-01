//! The watchdog is independent of the feed and HTTP requests. Time is monotonic.
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Report {
    pub at: usize,
    pub song: String,
    pub watched: bool,
    pub received: Instant,
}

impl Report {
    pub fn parse(line: &str, received: Instant) -> Option<Self> {
        let mut words = line.split_ascii_whitespace();
        let (Some("watched"), Some(watched @ ("0" | "1")), Some("at"), Some(at), Some(song), None) = (
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
        ) else {
            return None;
        };
        Some(Self {
            at: at.parse().ok()?,
            song: song.to_owned(),
            watched: watched == "1",
            received,
        })
    }
}

pub const STOPPED: &str = "The picture helper stopped.";
pub const SILENT: &str = "The picture helper stopped answering.";
pub const NOT_TAKEN: &str = "ProPresenter did not take the picture.";
pub const WRONG_LINE: &str = "The picture helper showed the wrong line.";
pub const NO_NEWS: &str = "No new slide reports from ProPresenter.";

#[derive(Default)]
pub struct Guard {
    no_source: Option<Instant>,
    wrong_line: Option<Instant>,
    api_answer: Option<Instant>,
    api_returned: Option<Instant>,
    no_truth: Option<Instant>,
}

impl Guard {
    pub fn answer(&mut self, now: Instant) {
        if self
            .api_answer
            .is_none_or(|t| now.duration_since(t) > Duration::from_secs(1))
        {
            self.api_returned = Some(now);
        }
        self.api_answer = Some(now);
    }

    pub fn fault(
        &mut self,
        now: Instant,
        helper: Option<&Report>,
        expected: Option<(usize, &str, Instant)>,
    ) -> Option<&'static str> {
        let Some(r) = helper else {
            return Some(STOPPED);
        };
        if now.duration_since(r.received) > Duration::from_millis(500) {
            return Some(SILENT);
        }
        fn lasting(start: &mut Option<Instant>, now: Instant, bad: bool, ms: u64) -> bool {
            if !bad {
                *start = None;
                return false;
            }
            now.duration_since(*start.get_or_insert(now)) >= Duration::from_millis(ms)
        }
        if lasting(&mut self.no_source, now, !r.watched, 700) {
            return Some(NOT_TAKEN);
        }
        if lasting(
            &mut self.wrong_line,
            now,
            expected.is_some_and(|(at, song, _)| r.at != at || r.song != song),
            600,
        ) {
            return Some(WRONG_LINE);
        }
        if expected.is_none_or(|(_, _, t)| now.duration_since(t) > Duration::from_millis(1500))
            && self
                .api_answer
                .is_some_and(|t| now.duration_since(t) < Duration::from_millis(600))
            && self
                .api_returned
                .is_some_and(|t| now.duration_since(t) > Duration::from_secs(1))
        {
            return Some(NO_NEWS);
        }
        // ProPresenter closed or stopped answering altogether. Nothing can be switched now, but when it
        // comes back it has to come back to the person's own layout.
        if lasting(
            &mut self.no_truth,
            now,
            expected.is_none_or(|(_, _, t)| now.duration_since(t) > Duration::from_millis(600)),
            3000,
        ) {
            return Some(NO_NEWS);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_matches_the_prototype_deadlines() {
        let t = Instant::now();
        let run = |line: &str, limit, reason| {
            let mut guard = Guard::default();
            let start = Some(Report::parse(line, t).unwrap());
            assert_eq!(guard.fault(t, start.as_ref(), Some((1, "demo", t))), None);
            for (ms, want) in [(limit - 1, None), (limit, Some(reason))] {
                let now = t + Duration::from_millis(ms);
                assert_eq!(
                    guard.fault(
                        now,
                        Report::parse(line, now).as_ref(),
                        Some((1, "demo", now))
                    ),
                    want
                );
            }
        };
        run("watched 1 at 2 demo", 600, WRONG_LINE);
        run("watched 0 at 1 demo", 700, NOT_TAKEN);
        let mut guard = Guard::default();
        assert_eq!(guard.fault(t, None, None), Some(STOPPED));
        let r = Report::parse("watched 1 at 1 demo", t).unwrap();
        assert_eq!(
            guard.fault(t + Duration::from_millis(501), Some(&r), None),
            Some(SILENT)
        );
        guard.answer(t);
        for (ms, answered, want) in [
            (600, true, None),
            (3500, false, None),
            (3600, true, None),
            (4200, true, None),
            (4650, true, Some(NO_NEWS)),
        ] {
            let now = t + Duration::from_millis(ms);
            if answered {
                guard.answer(now);
            }
            assert_eq!(
                guard.fault(
                    now,
                    Report::parse("watched 1 at 1 demo", now).as_ref(),
                    Some((1, "demo", t))
                ),
                want
            );
        }
        // No answer of any kind: the lease ends, whether the last slide is known or not.
        for last in [Some((1, "demo", t)), None] {
            let mut guard = Guard::default();
            guard.answer(t);
            let first = if last.is_some() { 700 } else { 0 };
            for (ms, want) in [
                (first, None),
                (first + 2999, None),
                (first + 3000, Some(NO_NEWS)),
            ] {
                let now = t + Duration::from_millis(ms);
                let report = Report::parse("watched 1 at 1 demo", now);
                assert_eq!(guard.fault(now, report.as_ref(), last), want, "{ms}");
            }
        }
        for line in [
            "watched 2 at 0 demo",
            "watched 1 at x demo",
            "watched 1 from 1 demo",
            "watched 1 at 1 demo extra",
        ] {
            assert!(Report::parse(line, t).is_none());
        }
    }
}
