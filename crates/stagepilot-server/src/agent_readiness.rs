//! `check_service_readiness`: one read-only answer to "is everything ready for the service?". It puts together what other read tools
//! already say (connections, the Playback gap report, the song length preview, the person's notes) and adds what an AI cannot work out
//! from them: the time now and until the service, which computer each connection runs on, and what nobody can check from here.

use std::sync::Arc;

use chrono::{Datelike, Utc};
use serde_json::{json, Map, Value};
use stagepilot_agent::registry::{Caller, ToolError, ToolSpec};
use stagepilot_agent::tokens::Scope;

use crate::{agent_habits, agent_lengths, agent_parity, agent_reads, agent_tools::Bounds, Runtime};

pub(crate) const CHECK: &str = "check_service_readiness";
pub(crate) const NAMES: [&str; 1] = [CHECK];

/// Length-preview rows kept: enough for a service.
const LENGTHS_SHOWN: usize = 25;

const HOW_TO_ANSWER: &str = "Answer as a short checklist in plain words: what is ready; what StagePilot can fix (offer to do it and ask first; if can_change is not yes, say what to switch on); what a person has to do, using each probably and check; and what only a person can check (cannot_verify and notes_from_the_person). Compare now with the service date and time before judging a computer that does not answer: well before a service it is often just off, so say probably and ask them to check again once it is on. Do not say songs match when playback_compared is false.";

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec::read(
        CHECK,
        "Service readiness",
        "Call this first when the user asks whether everything is ready for a service, whether things match, what to set up or check, or why something is not working. One read-only answer for the loaded plan: the time now, when the service is, every connection that needs attention with the computer it runs on and what a person should check, how Playback, Planning Center and ProPresenter differ and which steps StagePilot can take, the saved song length changes, what StagePilot cannot verify, and the person's saved notes. Takes no arguments and changes nothing.",
        |ctx, caller, args| ctx.act(caller, CHECK, args),
    )]
}

pub(crate) async fn act(
    rt: &Arc<Runtime>,
    caller: &Caller,
    args: Map<String, Value>,
) -> Result<Value, ToolError> {
    if !args.is_empty() {
        return Err(ToolError::InvalidArguments);
    }
    let plan = rt.store.snapshot().plan;
    let mut answer = json!({
        "available": true,
        "now": now(rt),
        "service": plan.as_ref().map(|p| {
            let today = today(rt);
            json!({
                "plan_id": p.id, "title": p.title, "date": p.date.to_string(), "times": p.service_times,
                "days_from_today": (p.date - today).num_days(), "songs": p.songs.len(), "time_zone": zone(rt).1,
            })
        }),
        "can_change": can_change(rt, caller.scope),
    });

    let connections = agent_reads::act(rt, caller, agent_reads::CONNECTIONS, Map::new()).await?;
    sort_connections(&connections["connections"], &mut answer);

    answer["songs"] = match &plan {
        None => {
            json!({"playback_compared": false, "reason": "No service plan is loaded in StagePilot."})
        }
        Some(plan) => {
            let mut args = Map::new();
            args.insert("expected_date".into(), json!(plan.date.to_string()));
            match agent_parity::act(rt, caller, agent_parity::GAP_REPORT, args).await {
                Ok(report) => songs(&report),
                Err(ToolError::Rejected(reason)) => {
                    json!({"playback_compared": false, "reason": reason})
                }
                Err(error) => return Err(error),
            }
        }
    };

    let mut lengths = agent_lengths::status(rt).await;
    if let Some(items) = lengths.get_mut("items").and_then(Value::as_array_mut) {
        items.truncate(LENGTHS_SHOWN);
    }
    scan_first(&mut answer["songs"], &lengths);
    answer["planning_center_song_lengths"] = lengths;

    // A missing access store only means there are no saved notes; the rest of the answer still holds.
    answer["notes_from_the_person"] =
        agent_habits::act(rt, caller, agent_habits::LIST_PREFS, Map::new())
            .await
            .map_or(Value::Null, |notes| notes["preferences"].clone());
    answer["how_to_answer"] = json!(HOW_TO_ANSWER);

    let mut b = Bounds::for_scope(caller.scope);
    clean(&mut answer, &mut b);
    Ok(answer)
}

fn zone(rt: &Runtime) -> (chrono_tz::Tz, String) {
    let name = rt.settings_service.snapshot().timezone.clone();
    match name.parse() {
        Ok(zone) => (zone, name),
        Err(_) => (chrono_tz::UTC, "UTC".into()),
    }
}

fn today(rt: &Runtime) -> chrono::NaiveDate {
    Utc::now().with_timezone(&zone(rt).0).date_naive()
}

fn now(rt: &Runtime) -> Value {
    let (zone, name) = zone(rt);
    let now = Utc::now().with_timezone(&zone);
    json!({"date": now.date_naive().to_string(), "time": now.format("%H:%M").to_string(), "weekday": now.weekday().to_string(), "time_zone": name})
}

fn can_change(rt: &Runtime, scope: Scope) -> &'static str {
    if scope != Scope::Propose {
        "no: this connection can only read. The person can connect again and allow changes."
    } else if rt
        .agent
        .store_if_present()
        .is_some_and(|store| store.mcp_actions().unwrap_or(false))
    {
        "yes"
    } else {
        "no: the person has to switch on 'Allow MCP actions' under Model context protocol access."
    }
}

/// Where the program behind a connection runs, from its host.
fn runs_on(host: &str) -> &'static str {
    match host {
        "127.0.0.1" | "localhost" | "::1" | "this computer" => "the computer StagePilot runs on",
        "api.planningcenteronline.com" => "the internet",
        _ => "another computer",
    }
}

/// Lighting's OSC output is one-way: its "ready" says nothing about the other computer.
fn one_way(entry: &Value) -> bool {
    entry["name"] == "lights"
}

fn sort_connections(list: &Value, answer: &mut Value) {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    let (mut attention, mut working, mut unused) = (Vec::new(), Vec::new(), Vec::new());
    for entry in list {
        let name = entry["name"].as_str().unwrap_or_default();
        let host = entry["host"].as_str();
        if entry["ok"] == false {
            let answering: Vec<&str> = list
                .iter()
                .filter(|other| {
                    host.is_some()
                        && other["host"].as_str() == host
                        && other["connected"] == true
                        && !one_way(other)
                })
                .filter_map(|other| other["name"].as_str())
                .collect();
            let (probably, check) = match host.map(runs_on) {
                Some("the computer StagePilot runs on") => (
                    "That computer is on, because StagePilot is answering from it. So the app is closed, or its network or remote control setting is off or uses another port.".to_string(),
                    "Open the app on the StagePilot computer and check its network setting and port.",
                ),
                Some("another computer") if !answering.is_empty() => (
                    format!("That computer is on: it answers for {}. So this app or helper is not running there.", answering.join(", ")),
                    "Open the app on that computer and check its network or remote control setting.",
                ),
                Some("another computer") => (
                    "Nothing at that address answers: the computer is probably off, asleep, or on another network, or the address changed.".to_string(),
                    "Turn that computer on, open the app, and check it is on the same network.",
                ),
                Some(_) => (
                    "An internet service did not answer.".to_string(),
                    "Check this computer's internet connection and the sign-in in StagePilot.",
                ),
                None => ("StagePilot could not tell why.".to_string(), "Open this connection in StagePilot."),
            };
            attention.push(json!({
                "connection": name, "what": entry["summary"], "runs_on": host.map(runs_on), "host": host,
                "last_successful_check": entry["last_successful_check"], "probably": probably, "check": check,
            }));
        } else if matches!(entry["status"].as_str(), Some("off" | "not_configured")) {
            unused.push(name);
        } else {
            working.push(name);
        }
    }
    let mut cannot = vec![
        "What is on the screens and whether it looks right.",
        "Sound: instruments, microphones, tracks and click levels.",
        "Anything StagePilot has no connection to, such as cameras, projectors, in-ears and batteries.",
    ];
    if list
        .iter()
        .any(|entry| one_way(entry) && entry["configured"] == true)
    {
        cannot.insert(0, "Whether the lights really respond. The lighting output is one-way, so 'ready' only means StagePilot can send.");
    }
    answer["needs_attention"] = json!(attention);
    answer["working"] = json!(working);
    answer["not_set_up_or_off"] = json!(unused);
    answer["cannot_verify"] = json!(cannot);
}

/// Lengths are written from the last read of Playback's order. When there is none, or it is out of date, that read comes first.
fn scan_first(songs: &mut Value, lengths: &Value) {
    let needed = lengths["available"] == false
        && lengths["message"]
            .as_str()
            .is_some_and(|message| message.contains("Scan songs"));
    if !needed {
        return;
    }
    let Some(steps) = songs["steps_stagepilot_can_take"].as_array_mut() else {
        return;
    };
    let update = json!(crate::agent_setup::UPDATE_LENGTHS);
    if let Some(at) = steps.iter().position(|step| *step == update) {
        steps.insert(at, json!(crate::agent_order::SCAN));
    }
}

/// The gap report's steps, without Auto-Presenter while it is off, and with the key step StagePilot also has.
fn steps(report: &Value, auto_on: bool) -> Vec<Value> {
    let mut steps = report["consider_steps"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !auto_on {
        steps.retain(|step| *step != crate::agent_setup::AUTO_PRESENTER);
    }
    let keys = &report["differences"];
    if keys["key"].is_u64() || keys["key_missing_in_planning_center"].is_u64() {
        steps.push(json!(crate::agent_pco_notes::KEY));
    }
    steps
}

/// The gap report, down to what differs.
fn songs(report: &Value) -> Value {
    if report["available"] != true {
        return json!({"playback_compared": false, "reason": report["reason"]});
    }
    let auto_on = report["auto_presenter"]["on"] == true;
    let keep = |difference: &&Value| auto_on || *difference != "auto_presenter_not_following";
    let mut differences = report["differences"].clone();
    if let Some(map) = differences.as_object_mut() {
        if !auto_on {
            map.remove("auto_presenter_not_following");
        }
    }
    let rows: Vec<Value> = report["songs"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|row| {
            let differs: Vec<&Value> = row["differs"].as_array()?.iter().filter(keep).collect();
            (!differs.is_empty()).then(|| {
                json!({
                    "title": row["title"], "plan_position": row["position"], "differs": differs,
                    "planning_center": row["planning_center"],
                    "playback": {"position": row["playback"]["position"], "seconds": row["playback"]["seconds"], "key": row["playback"]["key"]},
                    "similar_files_in_propresenter": row["similar_in_propresenter"],
                })
            })
        })
        .collect();
    let compared = report["playback_library"]["state"] == "ready";
    json!({
        "playback_compared": compared,
        "playback_library": report["playback_library"],
        "propresenter_note": report["propresenter"]["note"],
        "auto_presenter_on": auto_on,
        "difference_counts": differences,
        "songs_that_differ": rows,
        "playback_songs_not_in_plan": report["in_playback_not_in_plan"],
        "steps_stagepilot_can_take": steps(report, auto_on),
        "note": "not_in_propresenter_library means no file has exactly that title; check similar_files_in_propresenter before calling a song missing.",
    })
}

fn clean(value: &mut Value, b: &mut Bounds) {
    match value {
        Value::String(text) if text.as_str() != HOW_TO_ANSWER => *text = b.text(text),
        Value::Array(items) => items.iter_mut().for_each(|item| clean(item, b)),
        Value::Object(fields) => fields.values_mut().for_each(|item| clean(item, b)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, host: &str, up: bool) -> Value {
        json!({"name": name, "host": host, "connected": up, "ok": up, "configured": true,
            "status": if up { "connected" } else { "down" }, "summary": "words"})
    }

    fn sorted(list: Value) -> Value {
        let mut answer = json!({});
        sort_connections(&list, &mut answer);
        answer
    }

    fn probably<'a>(answer: &'a Value, name: &str) -> &'a str {
        answer["needs_attention"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["connection"] == name)
            .unwrap()["probably"]
            .as_str()
            .unwrap()
    }

    #[test]
    fn a_closed_app_and_a_computer_that_is_off_are_told_apart() {
        let answer = sorted(json!([
            entry("propresenter", "127.0.0.1", false),
            entry("playback", "10.0.0.2", false),
            entry("playback_library", "10.0.0.2", false),
            entry("lights", "10.0.0.3", true),
            entry("lightkey", "10.0.0.3", false),
        ]));
        // StagePilot's own computer is on, so the app is closed.
        assert!(probably(&answer, "propresenter").contains("That computer is on"));
        // Nothing at the address answers: the computer is probably off.
        assert!(probably(&answer, "playback").contains("probably off"));
        // Lighting's one-way "ready" is no proof that the lighting computer is on.
        assert!(probably(&answer, "lightkey").contains("probably off"));
        assert!(answer["cannot_verify"][0]
            .as_str()
            .unwrap()
            .contains("lights really respond"));

        let answer = sorted(json!([
            entry("playback", "10.0.0.2", true),
            entry("playback_library", "10.0.0.2", false),
        ]));
        assert!(probably(&answer, "playback_library").contains("it answers for playback"));
        assert_eq!(answer["working"], json!(["playback"]));
    }
}
