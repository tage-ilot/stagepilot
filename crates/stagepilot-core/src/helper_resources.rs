//! What the three helpers (Library Link, ProPresenter Link, Lightkey helper) say about their own open files and restarts, read from the
//! signed `/health` answer (helpers 0.6.2 / 0.1.8 and newer). An allow-list: only the fields below are ever kept, numbers are bounded,
//! words are cut to printable ASCII of a fixed length, and anything else in the answer is dropped, so a helper (or a fake one) cannot
//! put a path, a key or an address into the status the window or an AI reads. A helper that does not send them has no `resources`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

const REASON_LIMIT: usize = 120;
const TIME_LIMIT: usize = 40;

/// The last time the helper restarted itself, as it wrote it down before it stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HelperRestart {
    /// ISO time (UTC).
    pub at: String,
    /// The helper's own words, e.g. `open files 218/256` or `restart requested`.
    pub reason: String,
}

/// Counts and words about the helper's open files and restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HelperResources {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub open_files: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub file_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub connections: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub uptime_s: Option<u32>,
    /// How many times the helper restarted itself in the last 24 hours (a restart somebody asked for is not counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub restarts_24h: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<HelperRestart>")]
    pub last_restart: Option<HelperRestart>,
    /// The helper wants to restart itself but has already done it three times this hour, so it stays up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub restart_held: bool,
    /// One plain line for the helper setup box, made from the fields above.
    pub summary: String,
}

fn count(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn words(value: Option<&Value>, limit: usize) -> Option<String> {
    let text: String = value?
        .as_str()?
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .take(limit)
        .collect();
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The protocol level the helper reports as `"restart"` (`POST /restart` exists from level 1); false on an older helper.
pub fn restart_supported(health: &Value) -> bool {
    health
        .get("restart")
        .and_then(Value::as_u64)
        .is_some_and(|level| level >= 1)
}

/// `resources` of a `/health` answer, or `None` when the helper does not send it (older helper) or it is not an object.
pub fn parse_resources(health: &Value) -> Option<HelperResources> {
    let object = health.get("resources")?.as_object()?;
    let last_restart = object
        .get("last_restart")
        .and_then(Value::as_object)
        .and_then(|last| {
            Some(HelperRestart {
                at: words(last.get("at"), TIME_LIMIT)?,
                reason: words(last.get("reason"), REASON_LIMIT).unwrap_or_default(),
            })
        });
    let mut resources = HelperResources {
        open_files: count(object.get("open_files")),
        file_limit: count(object.get("file_limit")),
        connections: count(object.get("connections")),
        uptime_s: count(object.get("uptime_s")),
        restarts_24h: count(object.get("restarts_24h")),
        last_restart,
        restart_held: object.get("restart_held").and_then(Value::as_bool) == Some(true),
        summary: String::new(),
    };
    resources.summary = summary(&resources);
    Some(resources)
}

fn times(n: u32) -> String {
    if n == 1 {
        "1 time".to_string()
    } else {
        format!("{n} times")
    }
}

/// `Open files 40 of 4096, restarted by itself 1 time in 24 hours: open files 218/256`. Empty when the helper said nothing usable.
pub fn summary(resources: &HelperResources) -> String {
    let mut parts: Vec<String> = Vec::new();
    match (resources.open_files, resources.file_limit) {
        (Some(open), Some(limit)) => parts.push(format!("Open files {open} of {limit}")),
        (Some(open), None) => parts.push(format!("Open files {open}")),
        _ => {}
    }
    let reason = resources
        .last_restart
        .as_ref()
        .map(|r| r.reason.as_str())
        .filter(|r| !r.is_empty());
    match resources.restarts_24h {
        Some(n) if n > 0 => {
            let mut text = format!("restarted by itself {} in 24 hours", times(n));
            if let Some(reason) = reason {
                text.push_str(": ");
                text.push_str(reason);
            }
            parts.push(text);
        }
        _ => {
            if let Some(reason) = reason {
                parts.push(format!("last restart: {reason}"));
            }
        }
    }
    if resources.restart_held {
        parts.push("it has restarted itself three times this hour and stays up now".to_string());
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CANARY: &str = "CANARY-key-0123456789-never-in-a-status";

    #[test]
    fn a_full_answer_is_read_and_worded() {
        let health = json!({"restart": 1, "resources": {
            "open_files": 40, "file_limit": 4096, "connections": 3, "uptime_s": 900, "restarts_24h": 1,
            "last_restart": {"at": "2026-12-19T10:00:00Z", "reason": "open files 218/256"}}});
        let r = parse_resources(&health).unwrap();
        assert_eq!(
            (
                r.open_files,
                r.file_limit,
                r.connections,
                r.uptime_s,
                r.restarts_24h
            ),
            (Some(40), Some(4096), Some(3), Some(900), Some(1))
        );
        assert_eq!(
            r.summary,
            "Open files 40 of 4096, restarted by itself 1 time in 24 hours: open files 218/256"
        );
        assert!(restart_supported(&health));
    }

    #[test]
    fn an_older_helper_has_no_resources_and_no_restart() {
        let health = json!({"ok": true, "version": "0.6.1", "updater": 1});
        assert!(parse_resources(&health).is_none());
        assert!(!restart_supported(&health));
    }

    #[test]
    fn garbage_gives_nothing_or_bounded_words_never_a_panic() {
        for bad in [
            json!({"resources": 5}),
            json!({"resources": "x"}),
            json!({"resources": [1]}),
            json!({"resources": null}),
            json!({}),
        ] {
            assert!(parse_resources(&bad).is_none(), "{bad}");
        }
        let r = parse_resources(&json!({"resources": {
            "open_files": -1, "file_limit": "many", "connections": 1e30, "uptime_s": 99999999999u64, "restarts_24h": {"a": 1},
            "last_restart": {"at": 5, "reason": "x"}, "restart_held": "yes"}}))
        .unwrap();
        assert_eq!(
            (
                r.open_files,
                r.file_limit,
                r.connections,
                r.uptime_s,
                r.restarts_24h
            ),
            (None, None, None, None, None)
        );
        assert!(r.last_restart.is_none() && !r.restart_held && r.summary.is_empty());
        let long = format!("open files {}\n\u{1b}[31m{}", "9".repeat(500), "é");
        let r = parse_resources(
            &json!({"resources": {"last_restart": {"at": "2026-12-19T10:00:00Z", "reason": long}}}),
        )
        .unwrap();
        let reason = r.last_restart.unwrap().reason;
        assert!(reason.len() <= REASON_LIMIT && reason.chars().all(|c| (' '..='~').contains(&c)));
        assert!(
            !restart_supported(&json!({"restart": "1"}))
                && !restart_supported(&json!({"restart": 0}))
        );
    }

    #[test]
    fn only_the_allow_list_gets_through_a_secret_in_the_answer_never_reaches_the_status() {
        let health = json!({"key": CANARY, "resources": {
            "open_files": 4, "key": CANARY, "path": format!("/Users/x/{CANARY}"), "address": "10.0.0.7",
            "last_restart": {"at": "2026-12-19T10:00:00Z", "reason": "open files 9/10", "key": CANARY, "path": CANARY}}});
        let r = parse_resources(&health).unwrap();
        let text = serde_json::to_string(&r).unwrap();
        assert!(
            !text.contains(CANARY) && !text.contains("10.0.0.7") && !text.contains("/Users"),
            "{text}"
        );
        assert_eq!(r.summary, "Open files 4, last restart: open files 9/10");
    }

    #[test]
    fn a_hold_is_said_in_words() {
        let r = parse_resources(&json!({"resources": {"open_files": 90, "file_limit": 100, "restarts_24h": 3, "restart_held": true}})).unwrap();
        assert_eq!(
            r.summary,
            "Open files 90 of 100, restarted by itself 3 times in 24 hours, it has restarted itself three times this hour and stays up now"
        );
    }
}
