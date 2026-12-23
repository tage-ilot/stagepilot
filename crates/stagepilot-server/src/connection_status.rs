//! One plain status for every connection an AI is told about, so a chat app never has to guess what `connected: null`,
//! `configured: false` or `not_set_up` means.
//!
//! Every entry of `get_connections` and `diagnose_connections` carries the same four fields next to the older ones:
//! `status` (one word), `ok` (true when nothing is wrong), `mark` (`✓` fine, `⚠` works badly, `✗` broken, `?` unknown) and
//! `summary` (one sentence). A connection that was never set up, or is switched off, is `ok`: nothing is wrong with it.

use serde_json::{json, Value};

/// The words a status can be.
pub(crate) mod word {
    pub const CONNECTED: &str = "connected";
    pub const READY: &str = "ready";
    pub const IDLE: &str = "idle";
    pub const OFF: &str = "off";
    pub const NOT_CONFIGURED: &str = "not_configured";
    pub const DEGRADED: &str = "degraded";
    pub const DOWN: &str = "down";
    pub const UNKNOWN: &str = "unknown";
}

/// One connection's status.
pub(crate) struct Line {
    pub status: &'static str,
    pub summary: String,
}

impl Line {
    fn new(status: &'static str, summary: impl Into<String>) -> Self {
        Self {
            status,
            summary: summary.into(),
        }
    }

    /// Nothing is wrong: it works, it is built in, it is waiting, it is off, or it was never set up.
    pub(crate) fn ok(&self) -> bool {
        !matches!(self.status, word::DEGRADED | word::DOWN | word::UNKNOWN)
    }

    pub(crate) fn mark(&self) -> &'static str {
        match self.status {
            word::DEGRADED => "⚠",
            word::DOWN => "✗",
            word::UNKNOWN => "?",
            _ => "✓",
        }
    }

    /// Put the four fields on a connection's JSON.
    pub(crate) fn put(&self, entry: &mut Value) {
        if let Some(map) = entry.as_object_mut() {
            map.insert("status".into(), json!(self.status));
            map.insert("ok".into(), json!(self.ok()));
            map.insert("mark".into(), json!(self.mark()));
            map.insert("summary".into(), json!(self.summary));
        }
    }
}

pub(crate) fn title_of(name: &str) -> &'static str {
    match name {
        "planning_center" => "Planning Center",
        "playback" => "Playback",
        "playback_library" => "Playback Library Link",
        "propresenter" => "ProPresenter",
        "propresenter_link" => "ProPresenter Link",
        "auto_presenter" => "Auto-Presenter",
        "versevision" => "VerseVision",
        "lights" => "Lighting (OSC output)",
        "lightkey" => "Lightkey",
        "midi" => "MIDI",
        "timer" => "Service timer",
        "remote_access" => "Remote access",
        "dashboard_access" => "Dashboard",
        "general" => "General settings",
        _ => "This connection",
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn address(entry: &Value) -> String {
    match (
        text(entry, "host"),
        entry.get("port").and_then(Value::as_u64),
    ) {
        (Some(host), Some(port)) => format!(" ({host}:{port})"),
        (Some(host), None) => format!(" ({host})"),
        _ => String::new(),
    }
}

/// The status of one `get_connections` entry. `template` is whether VerseVision has a presentation template, when known.
pub(crate) fn judge(entry: &Value, template: Option<bool>) -> Line {
    let name = text(entry, "name").unwrap_or("");
    let title = title_of(name);
    let configured = entry["configured"].as_bool().unwrap_or(false);
    let connected = entry["connected"].as_bool();
    let error = text(entry, "last_error");
    let settings = &entry["settings_on"];
    match name {
        "general" => return Line::new(word::READY, "Built in. Nothing to connect."),
        "dashboard_access" => {
            return Line::new(
                word::READY,
                "Built in. The dashboard runs on this computer.",
            )
        }
        "versevision" => {
            return match template {
                Some(false) => Line::new(
                    word::NOT_CONFIGURED,
                    "Built in and running. It has no presentation template yet, so it cannot import verses or sermon points until one is set up (Configuration > Presentation > VerseVision).",
                ),
                _ => Line::new(
                    word::READY,
                    "Built in and running. Nothing to connect.",
                ),
            };
        }
        "planning_center" if text(entry, "note").is_some_and(|n| n.starts_with("Demo")) => {
            return Line::new(
                word::READY,
                "Demo Services is selected, so no real Planning Center is read.",
            );
        }
        "auto_presenter" => {
            if settings["enabled"].as_bool() == Some(false) {
                return Line::new(word::OFF, "Switched off. It is optional.");
            }
            if !configured {
                return Line::new(
                    word::NOT_CONFIGURED,
                    text(entry, "reason").unwrap_or("Not set up. It is optional."),
                );
            }
            return match settings["state"].as_str().unwrap_or("") {
                "ready" => Line::new(word::CONNECTED, "On. A song from the plan is loaded."),
                "following" => Line::new(word::CONNECTED, "On and following the song that is playing."),
                "held" => Line::new(word::CONNECTED, "On. A person's click is holding the slide until the next section."),
                "idle" => Line::new(
                    word::IDLE,
                    "On and waiting. Playback has no song loaded that is in the plan.",
                ),
                "paused" => Line::new(
                    word::DEGRADED,
                    "Paused after a failure. It carries on with the next song, or when a person presses Try again.",
                ),
                "not_followed" => Line::new(
                    word::DEGRADED,
                    "The song that is playing cannot be followed.",
                ),
                _ => Line::new(word::UNKNOWN, "StagePilot could not read its state."),
            };
        }
        "timer" => {
            let simulated = settings["output"].as_str() == Some("simulated");
            if connected == Some(true) {
                return Line::new(
                    word::CONNECTED,
                    if simulated {
                        "Using the built-in simulated timer. No ProPresenter timer is needed."
                    } else {
                        "The ProPresenter timer was found."
                    },
                );
            }
            if text(entry, "reason").is_some() {
                return Line::new(
                    word::NOT_CONFIGURED,
                    "Not set up. It needs ProPresenter connected, or the simulated timer chosen.",
                );
            }
            let timer = text(settings, "propresenter_timer").unwrap_or("the timer");
            return Line::new(
                word::DOWN,
                format!("ProPresenter is connected but \"{timer}\" was not found there."),
            );
        }
        _ => {}
    }
    if !configured {
        let words = text(entry, "reason")
            .map(|r| r.trim_start_matches("Not set up: ").to_string())
            .map(|r| {
                let mut chars = r.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            });
        let extra = match (name, words) {
            (_, Some(w)) => format!(" To set it up: {}", w.trim_end_matches('.')) + ".",
            _ => String::new(),
        };
        let why = if name == "midi" {
            " Playback is not using MIDI for timing."
        } else {
            ""
        };
        return Line::new(
            word::NOT_CONFIGURED,
            format!("Not set up. It is optional, so nothing is wrong.{why}{extra}"),
        );
    }
    match connected {
        Some(true) => Line::new(
            word::CONNECTED,
            format!("{title} is connected{}.", address(entry)),
        ),
        Some(false) => Line::new(
            word::DOWN,
            match error {
                Some(e) => format!("{title} is not connected: {}", e.trim_end_matches('.')) + ".",
                None => format!("{title} is not connected{}.", address(entry)),
            },
        ),
        None => Line::new(
            word::UNKNOWN,
            format!("StagePilot could not read the status of {title}."),
        ),
    }
}

/// The same four fields for a diagnosis, from its health word (`ok`, `degraded`, `down`, `not_set_up`) and its problem text.
pub(crate) fn from_health(name: &str, state: &str, problem: Option<&str>) -> Line {
    let title = title_of(name);
    match state {
        "ok" => Line::new(word::CONNECTED, format!("{title} is working.")),
        "degraded" => Line::new(
            word::DEGRADED,
            problem.map_or_else(|| format!("{title} works badly."), str::to_string),
        ),
        "down" => Line::new(
            word::DOWN,
            problem.map_or_else(|| format!("{title} is not working."), str::to_string),
        ),
        _ => Line::new(
            word::NOT_CONFIGURED,
            if name == "propresenter_link" {
                "Not set up. It is only needed when ProPresenter runs on a different computer, so nothing is wrong.".to_string()
            } else {
                format!("Not set up. {title} is optional, so nothing is wrong.")
            },
        ),
    }
}

/// One answer for the whole list: is anything wrong, and what.
pub(crate) fn overall(entries: &[Value]) -> Value {
    let wrong: Vec<&Value> = entries
        .iter()
        .filter(|e| e["ok"].as_bool() == Some(false))
        .collect();
    let names: Vec<&str> = wrong.iter().filter_map(|e| e["name"].as_str()).collect();
    let summary = if wrong.is_empty() {
        "Everything that is set up is working. Connections marked not_configured or off are optional and are fine to leave that way.".to_string()
    } else {
        let list: Vec<String> = wrong
            .iter()
            .map(|e| {
                format!(
                    "{} ({})",
                    title_of(e["name"].as_str().unwrap_or("")),
                    e["status"].as_str().unwrap_or("")
                )
            })
            .collect();
        format!(
            "{} need{} attention: {}. Everything else that is set up is working.",
            wrong.len(),
            if wrong.len() == 1 { "s" } else { "" },
            list.join(", ")
        )
    };
    json!({"ok": wrong.is_empty(), "needs_attention": names, "summary": summary})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(v: Value) -> Value {
        v
    }

    #[test]
    fn a_connection_that_was_never_set_up_is_fine_and_says_so() {
        let midi = entry(
            json!({"name": "midi", "configured": false, "connected": false,
            "reason": "Not set up: choose a MIDI input in Playback / MIDI."}),
        );
        let line = judge(&midi, None);
        assert_eq!(line.status, "not_configured");
        assert!(line.ok());
        assert_eq!(line.mark(), "✓");
        assert!(line.summary.contains("optional"), "{}", line.summary);
    }

    #[test]
    fn a_built_in_connection_is_ready_not_unknown() {
        let vv = entry(json!({"name": "versevision", "configured": true, "connected": null}));
        for template in [None, Some(true)] {
            let line = judge(&vv, template);
            assert_eq!(line.status, "ready");
            assert!(line.ok());
        }
        let line = judge(&vv, Some(false));
        assert_eq!(line.status, "not_configured");
        assert!(line.ok(), "a missing template is setup, not a fault");
        assert!(line.summary.contains("presentation template"));
    }

    #[test]
    fn a_set_up_connection_that_does_not_answer_is_down_with_the_reason() {
        let key = entry(
            json!({"name": "lightkey", "configured": true, "connected": false,
            "last_error": "Lightkey API did not answer.", "host": "10.30.0.211", "port": 8770}),
        );
        let line = judge(&key, None);
        assert_eq!(line.status, "down");
        assert!(!line.ok());
        assert_eq!(line.mark(), "✗");
        assert!(line.summary.contains("did not answer"));
        let up = entry(
            json!({"name": "playback", "configured": true, "connected": true,
            "host": "10.20.0.102", "port": 8080}),
        );
        let line = judge(&up, None);
        assert_eq!(line.status, "connected");
        assert!(line.summary.contains("10.20.0.102:8080"));
    }

    #[test]
    fn auto_presenter_off_and_waiting_are_fine() {
        let off = entry(
            json!({"name": "auto_presenter", "configured": false, "connected": false,
            "settings_on": {"enabled": false, "state": "off"}}),
        );
        assert_eq!(judge(&off, None).status, "off");
        let idle = entry(
            json!({"name": "auto_presenter", "configured": true, "connected": false,
            "settings_on": {"enabled": true, "state": "idle"}}),
        );
        let line = judge(&idle, None);
        assert_eq!(line.status, "idle");
        assert!(line.ok());
        let paused = entry(
            json!({"name": "auto_presenter", "configured": true, "connected": false,
            "settings_on": {"enabled": true, "state": "paused"}}),
        );
        assert!(!judge(&paused, None).ok());
    }

    #[test]
    fn the_timer_is_simulated_found_or_missing() {
        let sim = entry(
            json!({"name": "timer", "configured": true, "connected": true,
            "settings_on": {"output": "simulated"}}),
        );
        assert!(judge(&sim, None).summary.contains("simulated"));
        let missing = entry(
            json!({"name": "timer", "configured": true, "connected": false,
            "settings_on": {"output": "propresenter", "propresenter_timer": "Song Countdown"}}),
        );
        let line = judge(&missing, None);
        assert_eq!(line.status, "down");
        assert!(line.summary.contains("Song Countdown"));
        let none = entry(
            json!({"name": "timer", "configured": true, "connected": false,
            "reason": "Not set up: connect ProPresenter in Presentation.", "settings_on": {"output": "propresenter"}}),
        );
        assert_eq!(judge(&none, None).status, "not_configured");
    }

    #[test]
    fn an_unreadable_status_is_unknown_never_disconnected() {
        let remote = entry(json!({"name": "remote_access", "configured": true, "connected": null}));
        let line = judge(&remote, None);
        assert_eq!(line.status, "unknown");
        assert!(!line.ok());
        assert_eq!(line.mark(), "?");
    }

    #[test]
    fn the_overall_answer_names_only_what_is_wrong() {
        let mut fine = json!({"name": "midi", "configured": false});
        judge(&fine.clone(), None).put(&mut fine);
        let mut bad = json!({"name": "lightkey", "configured": true, "connected": false});
        judge(&bad.clone(), None).put(&mut bad);
        let all = overall(&[fine.clone(), bad]);
        assert_eq!(all["ok"], false);
        assert_eq!(all["needs_attention"], json!(["lightkey"]));
        assert!(all["summary"].as_str().unwrap().contains("Lightkey"));
        assert_eq!(overall(&[fine])["ok"], true);
    }

    #[test]
    fn a_diagnosis_gets_the_same_words() {
        assert_eq!(
            from_health("midi", "not_set_up", None).status,
            "not_configured"
        );
        assert!(from_health("propresenter_link", "not_set_up", None).ok());
        let down = from_health("lightkey", "down", Some("Lightkey API did not answer."));
        assert_eq!((down.status, down.ok()), ("down", false));
        assert_eq!(from_health("playback_api", "ok", None).mark(), "✓");
    }
}
