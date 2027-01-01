//! Connections for the AI: it may change the SAVED SETTINGS of a connection (an address, a port, a switch, a name, a
//! range) and may never touch a credential, never test, scan, discover, install or fire anything, and never change
//! anything that is live.
//!
//! One setup step (used inside `propose_setup`, so it is checked, previewed, digested and re-checked before it runs, like
//! every other setup step): `update_connection_settings {connection, version, values}`, and
//! `restore_connection_settings {proposal_id}`, which puts back the copy the earlier request kept of the values it
//! replaced. The one read is `get_connection_details` (AG-10), which now also says, for each connection, which values an
//! AI may change, their current value and what is allowed, plus the `version` code to send back.
//!
//! What keeps this safe:
//! * `KEYS` is a per-connection allow-list. A key that is not on it is refused, never ignored. Nothing on it is a
//!   credential, a password, a PIN, a key or a token, and a saved copy is built from it only, so none can be in a copy.
//! * An address (the only thing that could make StagePilot send a stored credential somewhere new) may be a private
//!   network IP literal (10.x, 172.16-31.x, 192.168.x, 169.254.x, 127.x, `::1`, `fe80::`, `fc00::/7`) or a name that
//!   ends in `.local`. A public IP, any other name, a web address, a name with a user name or password in it, a port in
//!   the host field: refused in plain words (`address`).
//! * It saves through the same code a person's save runs (`apply_settings`, the Planning Center settings save), minus the
//!   parts that act: no Look is applied, no connection test, no scan, no helper, no output is opened. The Lighting
//!   connection is NOT in the allow-list, because saving it reconnects and releases lights (see `LIGHTS_WHY`).
//! * Nothing changes while the timer runs, while Lighting is playing or recording, while Playback plays or scans, or when
//!   the saved values changed after the request was checked.
//!
//! `ROUTES` classifies every route that configures a connection; a test fails when a route exists that is not listed, and
//! another proves an AI's bearer is refused on every one of them.

use crate::{agent_habits::Source, agent_lights, app::apply_settings, pco_routes, Runtime};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    connection_snapshots::ConnKind,
    engine::{Planned, StepError, StepOutcome},
    lights_snapshots::Saved,
    proposals::{canonical, clean_text, sha, Preview},
    store::now,
};
use stagepilot_core::{
    config::{clean_playback_library_address, Detail},
    settings::{valid_timezone, PersistentSettings},
};
use std::{net::IpAddr, str::FromStr, sync::Arc};

pub(crate) const UPDATE: &str = "update_connection_settings";
pub(crate) const RESTORE: &str = "restore_connection_settings";
pub(crate) const STEPS: [&str; 2] = [UPDATE, RESTORE];

pub(crate) const CHANGED: &str = "The saved connection settings changed since this was checked. Read them again with get_connection_details and ask the AI to propose again.";
const PLAYBACK_BUSY: &str =
    "Playback is playing or scanning songs right now. Wait until it has finished, then ask again.";
const SAVES_ONLY: &str = "This saves settings only. StagePilot does not test, scan, install, send or fire anything for it. StagePilot's normal status check will reach a saved address, as when a person saves it.";
const ADDRESS_RULE: &str = "An AI may only use a private network address (for example 192.168.1.20, 10.0.0.5 or this computer's 127.0.0.1) or a name that ends in .local. The saved connection may hold a password or key that StagePilot sends to that address, so any other address has to be set by a person in StagePilot.";
const LIGHTS_WHY: &str = "Saving the Lighting connection (on or off, the method, the output, the OSC address and port, the Lightkey link) makes StagePilot end a running replay, release held lights, close and reopen the output and reconnect to Lightkey, so an AI may not do it. update_lights_settings saves the MIDI channel and note length, and the cue map and pads have their own steps. A person changes the connection in StagePilot.";
const PRESENTATION_WHY: &str = "Presentation has no setting an AI may change here: the ProPresenter address, port, timer name and switch are under connection propresenter; the Auto-Presenter switch and timing offset are the step set_auto_presenter; the ProPresenter Link's folder, permission and helper, and VerseVision's Bible access, are set up by a person in StagePilot.";
const MAX_VALUES: usize = 12;

fn err<T>(text: impl Into<String>) -> Result<T, StepError> {
    Err(StepError(text.into()))
}

// ---- what every route that configures a connection is, and why an AI can reach only some ---------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Reads and changes nothing.
    Read,
    /// Changes a saved value only.
    Setting,
    /// A credential, password, key, PIN or token. No AI path, ever.
    Secret,
    /// Connects, sends, tests, scans, installs or fires. No AI path, ever.
    Action,
    /// Remote access, Agent Access, app updates, helper install and update. No AI path, ever.
    Admin,
    /// Restarts a helper link that is already installed, or updates it with the signed copy StagePilot carries (AG-23). An AI reaches it
    /// only through the checked steps `restart_link` and `update_link`, which take the link's name and nothing else.
    Helper,
}

/// The paths a connection is configured under. A route under one of them that is not in `ROUTES` fails a test.
#[cfg(test)]
pub(crate) const PREFIXES: &[&str] = &[
    "/api/v1/planning-center",
    "/api/v1/propresenter",
    "/api/v1/playback-api",
    "/api/v1/playback-library",
    "/api/v1/lights",
    "/api/v1/midi",
    "/api/v1/settings",
    "/api/v1/remote-access",
    "/api/v1/remote-auth",
    "/api/v1/dashboard-auth",
    "/api/v1/diagnostics",
    "/lightkey-helper",
    "/playback-helper",
    "/propresenter-helper",
];

#[cfg(test)]
const NO_PATH: &str = "no AI path";

/// Method, path, class, and how an AI reaches it (`Setting`) or why it does not. For `Secret`, `Action` and `Admin` the
/// text starts with `no AI path`: a test checks that, and that an AI's bearer is refused on the route.
#[rustfmt::skip]
pub(crate) const ROUTES: &[(&str, &str, Class, &str)] = &[
    // Planning Center
    ("GET", "/api/v1/planning-center/status", Class::Read, "get_connection_details"),
    ("POST", "/api/v1/planning-center/oauth/start", Class::Secret, "no AI path: starts the sign-in"),
    ("POST", "/api/v1/planning-center/oauth/callback", Class::Secret, "no AI path: finishes the sign-in and stores the token"),
    ("GET", "/api/v1/planning-center/oauth/status", Class::Read, "get_connection_details"),
    ("POST", "/api/v1/planning-center/oauth/disconnect", Class::Secret, "no AI path: removes the stored sign-in"),
    ("POST", "/api/v1/planning-center/settings", Class::Secret, "no AI path through this route: it carries the App ID and the key. update_connection_settings (planning_center) saves the public settings only and has no field for either"),
    ("POST", "/api/v1/planning-center/test", Class::Action, "no AI path: tests the credentials against Planning Center"),
    ("GET", "/api/v1/planning-center/service-types", Class::Read, "list_planning_center_service_types_and_plans"),
    ("GET", "/api/v1/planning-center/plans/pending-selection", Class::Read, "get_connection_details"),
    ("POST", "/api/v1/planning-center/plan-selection", Class::Setting, "select_planning_center_plan (AG-3a)"),
    ("POST", "/api/v1/planning-center/plans/select", Class::Setting, "select_planning_center_plan (AG-3a)"),
    ("GET", "/api/v1/planning-center/plans/upcoming", Class::Read, "list_planning_center_service_types_and_plans"),
    ("POST", "/api/v1/planning-center/plans/pin", Class::Setting, "select_planning_center_plan (AG-3a): the same change"),
    ("DELETE", "/api/v1/planning-center/plans/pin", Class::Setting, "unpin_planning_center_plan (AG-17)"),
    ("POST", "/api/v1/planning-center/plan/reload", Class::Action, "no AI path through this route; the checked step reload_service_plan (AG-3a) reads the plan again"),
    // ProPresenter
    ("GET", "/api/v1/propresenter", Class::Read, "get_propresenter_status"),
    ("POST", "/api/v1/propresenter/settings", Class::Action, "no AI path through this route: it applies a Look, which changes the screen. update_connection_settings (propresenter) saves the same address, port, timer name and timeout without a Look"),
    ("GET", "/api/v1/propresenter/countdown", Class::Read, "get_connection_details (propresenter: settings_on.countdown_goes_on_after_song)"),
    ("PUT", "/api/v1/propresenter/countdown", Class::Setting, "none: a person chooses what the countdown does after a song"),
    ("GET", "/api/v1/propresenter/gliding-lyrics", Class::Read, "no AI path: a person manages the local stage layout"),
    ("PUT", "/api/v1/propresenter/gliding-lyrics", Class::Action, "no AI path: a person switches the live stage layout"),
    ("POST", "/api/v1/propresenter/gliding-lyrics/setup", Class::Action, "no AI path: a person confirms the ProPresenter restart and stage layout edit"),
    ("POST", "/api/v1/propresenter/test", Class::Action, "no AI path: tests the connection"),
    ("POST", "/api/v1/propresenter/timers/refresh", Class::Action, "no AI path: asks ProPresenter for its timers and Looks"),
    ("GET", "/api/v1/propresenter/scan", Class::Action, "no AI path: reads a network scan"),
    ("POST", "/api/v1/propresenter/scan", Class::Action, "no AI path: scans the network"),
    ("POST", "/api/v1/propresenter/scan/cancel", Class::Action, "no AI path: ends a network scan"),
    ("GET", "/api/v1/propresenter-follow/status", Class::Read, "get_auto_presenter_status (per_song)"),
    ("POST", "/api/v1/propresenter-follow/try-again", Class::Action, "no AI path: starts following Playback"),
    ("POST", "/api/v1/propresenter-follow/reimport", Class::Action, "no AI path: a person's press, because it imports a song on ProPresenter's screen"),
    ("POST", "/api/v1/propresenter-follow/check-lyrics", Class::Action, "no AI path: can change Playback’s screen"),
    ("POST", "/api/v1/propresenter-link/add-songs/apply", Class::Action, "no AI path through this route; the checked step add_songs_to_propresenter_playlist (AG-3b) writes the playlist"),
    ("GET", "/api/v1/propresenter-link/add-songs/jobs/{id}", Class::Read, "get_proposal"),
    ("POST", "/api/v1/propresenter-link/add-songs/preview", Class::Action, "no AI path through this route; preview_add_songs_to_propresenter reads the same plan and propose_setup previews every step"),
    ("GET", "/api/v1/propresenter-link/add-songs/songs", Class::Read, "list_propresenter_library_songs"),
    ("POST", "/api/v1/propresenter-link/add-songs/titles", Class::Action, "no AI path through this route; find_propresenter_songs reads the Songs library"),
    ("POST", "/api/v1/propresenter-link/companion", Class::Admin, "no AI path: pairs the Companion helper"),
    ("DELETE", "/api/v1/propresenter-link/companion", Class::Admin, "no AI path: forgets the Companion helper"),
    ("PUT", "/api/v1/propresenter-link/folder", Class::Admin, "no AI path: chooses the folder StagePilot reads and writes files in"),
    ("POST", "/api/v1/propresenter-link/helper/restart", Class::Helper, "restart_link (AG-23)"),
    ("POST", "/api/v1/propresenter-link/helper/update", Class::Helper, "update_link (AG-23)"),
    ("POST", "/api/v1/propresenter-link/helper-install", Class::Admin, "no AI path: installs the helper"),
    ("DELETE", "/api/v1/propresenter-link/helper-install", Class::Admin, "no AI path: ends the helper setup"),
    ("POST", "/api/v1/propresenter-link/permission", Class::Action, "no AI path: asks macOS for a permission"),
    ("GET", "/api/v1/propresenter-link/playlists", Class::Read, "list_propresenter_playlists, get_propresenter_playlist_items"),
    ("GET", "/api/v1/propresenter-link/status", Class::Read, "get_connection_details"),
    // Playback
    ("PUT", "/api/v1/playback-api/arrangement", Class::Setting, "set_song_skips (AG-13)"),
    ("GET", "/api/v1/playback-api/connection", Class::Read, "get_playback_status"),
    ("POST", "/api/v1/playback-api/discover-song-order", Class::Action, "no AI path: steps through Playback's songs"),
    ("POST", "/api/v1/playback-api/discover-song-order/cancel", Class::Action, "no AI path: ends that scan"),
    ("GET", "/api/v1/playback-api/events", Class::Read, "get_playback_status"),
    ("POST", "/api/v1/playback-api/find", Class::Action, "no AI path: scans the network for Playback"),
    ("POST", "/api/v1/playback-api/find/cancel", Class::Action, "no AI path: ends that scan"),
    ("GET", "/api/v1/playback-api/live-mode", Class::Read, "get_connection_details (playback: settings_on.live_mode)"),
    ("PUT", "/api/v1/playback-api/live-mode", Class::Setting, "no AI path: a person's switch, because Live mode then changes ProPresenter and Planning Center without asking"),
    ("GET", "/api/v1/playback-api/planning-center-lengths/categories", Class::Read, "get_planning_center_lengths_status"),
    ("PUT", "/api/v1/playback-api/planning-center-lengths/category", Class::Setting, "none: the AI names the category in update_planning_center_song_lengths"),
    ("POST", "/api/v1/playback-api/planning-center-lengths/confirm", Class::Action, "no AI path through this route; the checked step update_planning_center_song_lengths (AG-3b) does it"),
    ("POST", "/api/v1/playback-api/planning-center-lengths/preview", Class::Action, "no AI path through this route; propose_setup previews every step"),
    ("POST", "/api/v1/playback-api/planning-center-lengths/restore", Class::Action, "no AI path through this route; the checked step restore_planning_center_song_lengths (AG-17) does it"),
    ("PUT", "/api/v1/playback-api/settings", Class::Setting, "update_connection_settings (playback: enabled, host, port, fast_transport, learn_order). auto_scan is refused: it lets StagePilot scan the network"),
    ("POST", "/api/v1/playback-api/song-order/refresh-from-library", Class::Setting, "scan_playback_library_order (AG-13)"),
    ("GET", "/api/v1/playback-api/status", Class::Read, "get_playback_status"),
    ("POST", "/api/v1/playback-library/helper/restart", Class::Helper, "restart_link (AG-23)"),
    ("POST", "/api/v1/playback-library/helper/update", Class::Helper, "update_link (AG-23)"),
    ("POST", "/api/v1/playback-library/helper-install", Class::Admin, "no AI path: installs the Library Link"),
    ("DELETE", "/api/v1/playback-library/helper-install", Class::Admin, "no AI path: ends the Library Link setup"),
    ("PUT", "/api/v1/playback-library/pairs", Class::Setting, "set_song_pair (AG-13)"),
    ("DELETE", "/api/v1/playback-library/pairs", Class::Setting, "clear_song_pair (AG-13)"),
    ("POST", "/api/v1/playback-library/permission", Class::Action, "no AI path: asks macOS for a permission"),
    ("GET", "/api/v1/playback-library/plan", Class::Read, "get_playback_library_plan"),
    ("PUT", "/api/v1/playback-library/setlist", Class::Setting, "choose_playback_setlist (AG-3a)"),
    ("PUT", "/api/v1/playback-library/settings", Class::Setting, "update_connection_settings (playback: library_address)"),
    ("GET", "/api/v1/playback-library/songs/{setlist_song_id}/artwork", Class::Read, "get_playback_library_song"),
    ("GET", "/api/v1/playback-library/songs/{setlist_song_id}/waveform", Class::Read, "get_playback_library_song"),
    ("GET", "/api/v1/playback-library/status", Class::Read, "get_connection_details"),
    // MIDI
    ("POST", "/api/v1/midi/cue-simulation", Class::Action, "no AI path: runs a MIDI action as if Playback sent it"),
    ("POST", "/api/v1/midi/input-selection", Class::Setting, "update_connection_settings (midi: input_name), saved through the settings path, which opens a read-only input and never an output"),
    ("GET", "/api/v1/midi/inputs", Class::Read, "get_midi_status"),
    ("POST", "/api/v1/midi/inputs", Class::Action, "no AI path: rescans the MIDI ports"),
    ("POST", "/api/v1/midi/inputs/refresh", Class::Action, "no AI path: rescans the MIDI ports"),
    ("GET", "/api/v1/midi/messages", Class::Read, "get_midi_status"),
    // The general settings page
    ("GET", "/api/v1/settings", Class::Read, "get_settings_summary"),
    ("PUT", "/api/v1/settings", Class::Setting, "update_connection_settings (propresenter, playback, midi and general: only the allow-listed keys; the page also holds the PIN, LAN access, the server port, the integration modes and the log level, which an AI cannot reach)"),
    // Remote access, dashboard access, diagnostics
    ("GET", "/api/v1/remote-access", Class::Read, "get_connection_details"),
    ("POST", "/api/v1/remote-access/bootstrap", Class::Admin, "no AI path: first set-up of remote access"),
    ("POST", "/api/v1/remote-access/disable", Class::Admin, "no AI path: remote access"),
    ("POST", "/api/v1/remote-access/enable", Class::Admin, "no AI path: remote access"),
    ("POST", "/api/v1/remote-access/regenerate", Class::Admin, "no AI path: remote access"),
    ("POST", "/api/v1/remote-access/reset", Class::Admin, "no AI path: remote access"),
    ("POST", "/api/v1/remote-auth/login", Class::Secret, "no AI path: signs a remote user in"),
    ("POST", "/api/v1/remote-auth/logout", Class::Admin, "no AI path: remote access"),
    ("POST", "/api/v1/remote-auth/revoke-sessions", Class::Admin, "no AI path: remote access"),
    ("GET", "/api/v1/remote-auth/session", Class::Read, "none"),
    ("GET", "/api/v1/remote-auth/users", Class::Admin, "no AI path: remote users"),
    ("POST", "/api/v1/remote-auth/users", Class::Admin, "no AI path: remote users"),
    ("DELETE", "/api/v1/remote-auth/users/{user_id}", Class::Admin, "no AI path: remote users"),
    ("PATCH", "/api/v1/remote-auth/users/{user_id}", Class::Admin, "no AI path: remote users"),
    ("POST", "/api/v1/dashboard-auth/login", Class::Secret, "no AI path: the dashboard PIN"),
    ("POST", "/api/v1/dashboard-auth/settings", Class::Secret, "no AI path: the dashboard PIN"),
    ("GET", "/api/v1/dashboard-auth/status", Class::Read, "get_connection_details"),
    ("POST", "/api/v1/diagnostics/send", Class::Action, "no AI path: sends diagnostics"),
    // Lighting (the same routes agent_lights::ROUTES classifies; the four classes here)
    ("GET", "/api/v1/lights", Class::Read, "get_lights_status"),
    ("POST", "/api/v1/lights/outputs/refresh", Class::Action, "no AI path: rescans the MIDI outputs"),
    ("POST", "/api/v1/lights/settings", Class::Action, "no AI path through this route: it reconnects. channel and pulse_ms are saved by update_lights_settings (AG-12); enable, method, output and the OSC address and port are refused by update_connection_settings"),
    ("PUT", "/api/v1/lights/cue-map", Class::Setting, "update_lights_cue_map (AG-12)"),
    ("PUT", "/api/v1/lights/pads", Class::Setting, "update_lights_pads (AG-12)"),
    ("POST", "/api/v1/lights/capture", Class::Action, "no AI path: fires a pad and records it"),
    ("POST", "/api/v1/lights/capture/undo", Class::Setting, "none: edits a recording (a candidate AG-12 did not build)"),
    ("POST", "/api/v1/lights/test", Class::Action, "no AI path: sends a MIDI note"),
    ("POST", "/api/v1/lights/test-osc", Class::Action, "no AI path: sends an OSC message"),
    ("GET", "/api/v1/lights/lightkey", Class::Read, "get_lights_status"),
    ("PUT", "/api/v1/lights/lightkey/settings", Class::Action, "no AI path: reconnects the Lightkey link and changes what replays"),
    ("POST", "/api/v1/lights/lightkey/simplify", Class::Setting, "none: edits a recording (a candidate AG-12 did not build)"),
    ("POST", "/api/v1/lights/lightkey/clean-glitches", Class::Setting, "none: edits a recording (a candidate AG-12 did not build)"),
    ("POST", "/api/v1/lights/lightkey/recording", Class::Action, "no AI path: arms Lightkey recording"),
    ("POST", "/api/v1/lights/lightkey/release", Class::Action, "no AI path: releases held fixtures"),
    ("POST", "/api/v1/lights/lightkey/read-fixtures", Class::Action, "no AI path: asks the Lightkey helper"),
    ("POST", "/api/v1/lights/lightkey/discovery/scan", Class::Action, "no AI path: scans the network"),
    ("POST", "/api/v1/lights/lightkey/discovery/use", Class::Action, "no AI path: switches the Lighting computer"),
    ("POST", "/api/v1/lights/lightkey/discovery/dismiss", Class::Action, "no AI path: changes what the search offers"),
    ("GET", "/api/v1/lights/lightkey/audio", Class::Action, "no AI path: opens the audio input"),
    ("POST", "/api/v1/lights/lightkey/audio/meter", Class::Action, "no AI path: switches the audio meter on"),
    ("POST", "/api/v1/lights/lightkey/helper/restart", Class::Helper, "restart_link (AG-23)"),
    ("POST", "/api/v1/lights/lightkey/helper/update", Class::Helper, "update_link (AG-23)"),
    ("POST", "/api/v1/lights/lightkey/helper-install", Class::Admin, "no AI path: installs the Lightkey helper"),
    ("DELETE", "/api/v1/lights/lightkey/helper-install", Class::Admin, "no AI path: ends the helper setup"),
    ("POST", "/api/v1/lights/loudness/clear", Class::Setting, "none: edits a recording (a candidate AG-12 did not build)"),
    // The files the helper set-up sessions serve (method not narrowed: they answer whatever is asked)
    ("ANY", "/lightkey-helper", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/lightkey-helper/", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/lightkey-helper/{*rest}", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/playback-helper", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/playback-helper/", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/playback-helper/{*rest}", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/propresenter-helper", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/propresenter-helper/", Class::Admin, "no AI path: serves the helper's files during a setup"),
    ("ANY", "/propresenter-helper/{*rest}", Class::Admin, "no AI path: serves the helper's files during a setup"),
];

/// FOR THE TESTS ONLY (no route, tool or setting reaches it): every classified route that an AI's bearer must be refused
/// on, with its class, so a test can prove it.
#[doc(hidden)]
pub fn classified_connection_routes_for_test() -> Vec<(&'static str, &'static str, &'static str)> {
    ROUTES
        .iter()
        .map(|(m, p, c, _)| {
            (
                *m,
                *p,
                match c {
                    Class::Read => "read",
                    Class::Setting => "setting",
                    Class::Secret => "secret",
                    Class::Action => "action",
                    Class::Admin => "admin",
                    Class::Helper => "helper",
                },
            )
        })
        .collect()
}

/// FOR THE TESTS ONLY (no route, tool or setting reaches it): the copies a request kept, as (group, values as saved), so
/// a test can prove what is in them.
#[doc(hidden)]
pub fn connection_copies_for_test(rt: &Runtime, proposal_id: &str) -> Vec<(String, String)> {
    rt.agent
        .store()
        .ok()
        .and_then(|s| s.connection_snapshots(proposal_id, now()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.kind.word().to_string(), c.before))
        .collect()
}

// ---- addresses --------------------------------------------------------------------------------------------------

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return private_ip(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xffc0) == 0xfe80 || (first & 0xfe00) == 0xfc00
        }
    }
}

/// A host an AI may save: a private network IP literal or a `.local` name, nothing else. The reason (never the value)
/// is in plain words.
pub(crate) fn host_rule(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("An address cannot be empty.".into());
    }
    if t.len() > 253 {
        return Err("That address is too long.".into());
    }
    if t.contains("://") {
        return Err("Give the address only (for example 192.168.1.20), not a web address.".into());
    }
    if t.contains('@') {
        return Err("An address with a user name or password in it is refused.".into());
    }
    if !t
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
    {
        return Err(
            "An address may only hold letters, digits, dots, dashes and colons (no path, no spaces)."
                .into(),
        );
    }
    let inner = match (t.strip_prefix('['), t.ends_with(']')) {
        (Some(rest), true) => &rest[..rest.len() - 1],
        (None, false) => t,
        _ => return Err("That is not a valid address.".into()),
    };
    if inner.contains('[') || inner.contains(']') {
        return Err("That is not a valid address.".into());
    }
    if let Ok(ip) = IpAddr::from_str(inner) {
        return if private_ip(ip) {
            Ok(t.to_ascii_lowercase())
        } else {
            Err(ADDRESS_RULE.into())
        };
    }
    if inner.contains(':') {
        return Err(
            "That is not a valid address. Put a port in the port setting, not in the address."
                .into(),
        );
    }
    let lower = inner.to_ascii_lowercase();
    let Some(front) = lower.strip_suffix(".local") else {
        return Err(ADDRESS_RULE.into());
    };
    let labels_ok = !front.is_empty()
        && front.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    if labels_ok {
        Ok(lower)
    } else {
        Err("That is not a valid .local name.".into())
    }
}

/// The Library Link's address: empty (use the Playback address), `host` or `host:port`, with an optional `http://` in
/// front (the form it is saved in). The host follows `host_rule`. Returns `host[:port]` with an IPv6 literal in brackets.
pub(crate) fn library_rule(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    let t = t
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map_or(t, |_| &t[7..])
        .trim_end_matches('/');
    let (host, port) = if let Some(rest) = t.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err("That is not a valid address.".into());
        };
        let port = match after {
            "" => None,
            _ => Some(
                after
                    .strip_prefix(':')
                    .ok_or("That is not a valid address.")?,
            ),
        };
        (format!("[{inside}]"), port)
    } else if t.matches(':').count() == 1 {
        let (host, port) = t.split_once(':').unwrap_or((t, ""));
        (host.to_string(), Some(port))
    } else {
        (t.to_string(), None)
    };
    let host = host_rule(&host)?;
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    let out = match port {
        None => host,
        Some(port) => {
            let n: u16 = port
                .parse()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or("The port must be a whole number from 1 to 65535.")?;
            format!("{host}:{n}")
        }
    };
    clean_playback_library_address(&out).map_err(|m| m.to_string())?;
    Ok(out)
}

// ---- what an AI may change ---------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Int(i64, i64),
    /// From the first to the second, both included.
    Float(f64, f64),
    /// More than the first, up to and including the second.
    FloatAbove(f64, f64),
    Text {
        max: usize,
        nullable: bool,
    },
    Time,
    Zone,
    Host,
    Library,
    Velocities,
}

struct Key {
    name: &'static str,
    kind: Kind,
    label: &'static str,
    allowed: &'static str,
}

const fn key(name: &'static str, kind: Kind, label: &'static str, allowed: &'static str) -> Key {
    Key {
        name,
        kind,
        label,
        allowed,
    }
}

const PLANNING_CENTER: &[Key] = &[
    key("service_type_id", Kind::Text { max: 128, nullable: true }, "Planning Center service type", "the id of a service type from list_planning_center_service_types_and_plans, or null for none"),
    key("plan_title_preference", Kind::Text { max: 255, nullable: true }, "preferred plan title", "text up to 255 characters, or null"),
    key("preferred_service_time", Kind::Time, "preferred service time", "a time like 10:30 (24-hour), or null"),
    key("upcoming_lookahead_days", Kind::Int(0, 365), "days to look ahead for upcoming plans", "a whole number from 0 to 365"),
    key("request_timeout_seconds", Kind::Float(1.0, 60.0), "Planning Center request timeout (seconds)", "a number from 1 to 60"),
];
const PROPRESENTER: &[Key] = &[
    key("enabled", Kind::Bool, "ProPresenter", "true or false"),
    key(
        "host",
        Kind::Host,
        "ProPresenter address",
        "a private network IP address (like 192.168.1.20) or a name ending in .local",
    ),
    key(
        "port",
        Kind::Int(1, 65535),
        "ProPresenter port",
        "a whole number from 1 to 65535",
    ),
    key(
        "timer_name",
        Kind::Text {
            max: 255,
            nullable: false,
        },
        "ProPresenter timer name",
        "text, 1 to 255 characters",
    ),
    key(
        "request_timeout_seconds",
        Kind::FloatAbove(0.0, 60.0),
        "ProPresenter request timeout (seconds)",
        "a number above 0 up to 60",
    ),
];
const PLAYBACK: &[Key] = &[
    key("enabled", Kind::Bool, "Playback connection", "true or false"),
    key("host", Kind::Host, "Playback address", "a private network IP address (like 192.168.1.20) or a name ending in .local"),
    key("port", Kind::Int(1, 65535), "Playback port", "a whole number from 1 to 65535"),
    key("fast_transport", Kind::Bool, "fast transport", "true or false"),
    key("learn_order", Kind::Bool, "learn the song order while songs play", "true or false"),
    key("library_address", Kind::Library, "Library Link address", "empty (use the Playback address), or host or host:port with a private network IP address or a name ending in .local"),
];
const MIDI: &[Key] = &[
    key("input_name", Kind::Text { max: 512, nullable: true }, "MIDI input", "the name of a MIDI input (see get_midi_status), or null for none"),
    key("channel", Kind::Int(1, 16), "MIDI channel", "a whole number from 1 to 16"),
    key("note", Kind::Int(0, 127), "MIDI note", "a whole number from 0 to 127"),
    key("debounce_ms", Kind::Int(0, 2000), "MIDI debounce (ms)", "a whole number from 0 to 2000"),
    key("velocity_map", Kind::Velocities, "MIDI velocity map", "an object with any of start_next, restart_current, previous, next, reload_plan, stop_timer, each a whole number 100 to 127 or null; the numbers in use must differ"),
];
const GENERAL: &[Key] = &[key(
    "timezone",
    Kind::Zone,
    "time zone",
    "an IANA time zone name such as America/Los_Angeles",
)];

const VELOCITY_KEYS: [&str; 6] = [
    "start_next",
    "restart_current",
    "previous",
    "next",
    "reload_plan",
    "stop_timer",
];

fn keys(kind: ConnKind) -> &'static [Key] {
    match kind {
        ConnKind::PlanningCenter => PLANNING_CENTER,
        ConnKind::ProPresenter => PROPRESENTER,
        ConnKind::Playback => PLAYBACK,
        ConnKind::Midi => MIDI,
        ConnKind::General => GENERAL,
    }
}

fn title(kind: ConnKind) -> &'static str {
    match kind {
        ConnKind::PlanningCenter => "Planning Center",
        ConnKind::ProPresenter => "ProPresenter",
        ConnKind::Playback => "Playback",
        ConnKind::Midi => "MIDI input",
        ConnKind::General => "general",
    }
}

/// What the AI names a connection as: the five that may change, and two that are refused with their reason.
pub(crate) enum Named {
    Changeable(ConnKind),
    Lights,
    Presentation,
}

pub(crate) fn named(word: &str) -> Option<Named> {
    match word {
        "lights" => Some(Named::Lights),
        "presentation" => Some(Named::Presentation),
        other => ConnKind::parse(other).map(Named::Changeable),
    }
}

// ---- arguments ---------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    connection: String,
    version: String,
    values: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    proposal_id: String,
}

fn clip(text: &str) -> String {
    clean_text(text, 160, false)
}

fn strict<T: serde::de::DeserializeOwned>(args: Map<String, Value>) -> Result<T, StepError> {
    serde_json::from_value(Value::Object(args)).map_err(|e| {
        // Serde's own words name a field or a missing key and never echo what the AI sent.
        let text = e.to_string();
        let first = text.split(" at line").next().unwrap_or("");
        StepError(clip(&format!(
            "Those arguments are not accepted by this step: {first}."
        )))
    })
}

fn version_ok(version: &str) -> Result<(), StepError> {
    if version.len() == 16
        && version
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(())
    } else {
        err("version is the 16-character code get_connection_details gave for this connection.")
    }
}

fn is_proposal_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn allowed_names(kind: ConnKind) -> String {
    keys(kind)
        .iter()
        .map(|k| k.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn whole(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| {
        v.as_f64()
            .filter(|f| f.fract() == 0.0 && f.abs() < 1e12)
            .map(|f| f as i64)
    })
}

fn check_one(kind: ConnKind, spec: &Key, v: &Value) -> Result<Value, StepError> {
    let bad =
        |what: &str| -> Result<Value, StepError> { err(format!("{} must be {what}.", spec.name)) };
    match spec.kind {
        Kind::Bool => v
            .as_bool()
            .map(Value::Bool)
            .map_or_else(|| bad("true or false"), Ok),
        Kind::Int(lo, hi) => match whole(v).filter(|n| (lo..=hi).contains(n)) {
            Some(n) => Ok(json!(n)),
            None => bad(&format!("a whole number from {lo} to {hi}")),
        },
        Kind::Float(lo, hi) => match v.as_f64().filter(|f| f.is_finite() && *f >= lo && *f <= hi) {
            Some(f) => Ok(json!(f)),
            None => bad(&format!("a number from {lo} to {hi}")),
        },
        Kind::FloatAbove(lo, hi) => {
            match v.as_f64().filter(|f| f.is_finite() && *f > lo && *f <= hi) {
                Some(f) => Ok(json!(f)),
                None => bad(&format!("a number above {lo} up to {hi}")),
            }
        }
        Kind::Text { max, nullable } => match v {
            Value::Null if nullable => Ok(Value::Null),
            Value::String(text) => {
                let cleaned = clean_text(text, max + 1, false);
                if cleaned.chars().count() > max {
                    return err(format!("{} may be at most {max} characters.", spec.name));
                }
                if cleaned.is_empty() {
                    return if nullable {
                        Ok(Value::Null)
                    } else {
                        err(format!("{} cannot be empty.", spec.name))
                    };
                }
                Ok(json!(cleaned))
            }
            _ => bad("text"),
        },
        Kind::Time => match v {
            Value::Null => Ok(Value::Null),
            Value::String(text) => {
                let b = text.as_bytes();
                let ok = b.len() == 5
                    && b[2] == b':'
                    && b[..2].iter().all(u8::is_ascii_digit)
                    && b[3..].iter().all(u8::is_ascii_digit)
                    && matches!((b[0], b[1]), (b'0' | b'1', _) | (b'2', b'0'..=b'3'))
                    && b[3] <= b'5';
                if ok {
                    Ok(json!(text))
                } else {
                    bad("a time like 10:30, or null")
                }
            }
            _ => bad("a time like 10:30, or null"),
        },
        Kind::Zone => match v.as_str() {
            Some(name) if name.len() <= 64 && valid_timezone(name) => Ok(json!(name)),
            _ => bad("an IANA time zone name such as America/Los_Angeles"),
        },
        Kind::Host => match v.as_str() {
            Some(text) => host_rule(text).map(|h| json!(h)).map_err(StepError),
            None => bad("text"),
        },
        Kind::Library => match v.as_str() {
            Some(text) => library_rule(text).map(|h| json!(h)).map_err(StepError),
            None => bad("text"),
        },
        Kind::Velocities => {
            let Some(map) = v.as_object() else {
                return bad("an object");
            };
            if map.is_empty() {
                return bad("an object with at least one of the six actions");
            }
            let mut out = Map::new();
            for (name, value) in map {
                if !VELOCITY_KEYS.contains(&name.as_str()) {
                    return err(format!(
                        "velocity_map may only hold {}.",
                        VELOCITY_KEYS.join(", ")
                    ));
                }
                let _ = kind;
                match value {
                    Value::Null => out.insert(name.clone(), Value::Null),
                    other => match whole(other).filter(|n| (100..=127).contains(n)) {
                        Some(n) => out.insert(name.clone(), json!(n)),
                        None => {
                            return err(format!(
                                "{name} must be a whole number from 100 to 127, or null."
                            ))
                        }
                    },
                };
            }
            Ok(Value::Object(out))
        }
    }
}

/// Every key on the allow-list, checked: an unknown key is refused (never ignored), a wrong type or range is refused.
fn parse_values(
    kind: ConnKind,
    values: &Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    if values.is_empty() {
        return err(format!(
            "Send at least one value to change. For {} you may change: {}.",
            title(kind),
            allowed_names(kind)
        ));
    }
    if values.len() > MAX_VALUES {
        return err("That is too many values for one connection.");
    }
    let mut out = Map::new();
    for (name, value) in values {
        let Some(spec) = keys(kind).iter().find(|k| k.name == name) else {
            // The name is the AI's own text: it is repeated only when it looks like a setting's name.
            let shown =
                if name.len() <= 40 && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                    name.as_str()
                } else {
                    "that key"
                };
            return err(format!(
                "{shown} is not a setting an AI may change for {}. It may change: {}.",
                title(kind),
                allowed_names(kind)
            ));
        };
        out.insert(name.clone(), check_one(kind, spec, value)?);
    }
    Ok(out)
}

pub(crate) fn prepare(
    tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    match tool {
        UPDATE => {
            let a: UpdateArgs = strict(args)?;
            version_ok(&a.version)?;
            let kind = match named(&a.connection) {
                Some(Named::Changeable(kind)) => kind,
                Some(Named::Lights) => return err(LIGHTS_WHY),
                Some(Named::Presentation) => return err(PRESENTATION_WHY),
                None => {
                    return err("connection is one of planning_center, propresenter, playback, midi or general. lights and presentation are named in get_connection_details but an AI may not change them.")
                }
            };
            let values = parse_values(kind, &a.values)?;
            Ok(Map::from_iter([
                ("connection".to_string(), json!(kind.word())),
                ("version".to_string(), json!(a.version)),
                ("values".to_string(), Value::Object(values)),
            ]))
        }
        RESTORE => {
            let a: RestoreArgs = strict(args)?;
            if !is_proposal_id(&a.proposal_id) {
                return err("proposal_id is the id propose_setup gave for the request to undo (32 characters).");
            }
            Ok(Map::from_iter([(
                "proposal_id".to_string(),
                json!(a.proposal_id),
            )]))
        }
        _ => err("That is not a connection step."),
    }
}

// ---- the saved values, read and written the way a person's saves do ------------------------------------------------

fn pco_values(settings: &PersistentSettings) -> Map<String, Value> {
    let p = &settings.planning_center;
    Map::from_iter([
        ("service_type_id".into(), json!(p.service_type_id)),
        (
            "plan_title_preference".into(),
            json!(p.plan_title_preference),
        ),
        (
            "preferred_service_time".into(),
            json!(p.preferred_service_time),
        ),
        (
            "upcoming_lookahead_days".into(),
            json!(p.upcoming_lookahead_days),
        ),
        (
            "request_timeout_seconds".into(),
            json!(p.request_timeout_seconds),
        ),
    ])
}

/// The saved library address as an AI reads and sends it: no `http://`.
fn library_shown(address: &str) -> String {
    address
        .strip_prefix("http://")
        .unwrap_or(address)
        .to_string()
}

/// The values an AI may change, as saved now. Built from the allow-list only.
pub(crate) fn values(rt: &Runtime, kind: ConnKind) -> Map<String, Value> {
    let s = rt.settings_service.snapshot();
    match kind {
        ConnKind::PlanningCenter => pco_values(&s),
        ConnKind::ProPresenter => {
            let p = &s.propresenter;
            Map::from_iter([
                ("enabled".into(), json!(p.enabled)),
                ("host".into(), json!(p.host)),
                ("port".into(), json!(p.port)),
                ("timer_name".into(), json!(p.timer_name)),
                (
                    "request_timeout_seconds".into(),
                    json!(p.request_timeout_seconds),
                ),
            ])
        }
        ConnKind::Playback => {
            let p = &s.playback_api;
            Map::from_iter([
                ("enabled".into(), json!(p.enabled)),
                ("host".into(), json!(p.host)),
                ("port".into(), json!(p.port)),
                ("fast_transport".into(), json!(p.fast_transport)),
                ("learn_order".into(), json!(p.learn_order)),
                (
                    "library_address".into(),
                    json!(library_shown(&s.playback_library.address)),
                ),
            ])
        }
        ConnKind::Midi => {
            let m = &s.midi;
            let v = &m.mappings;
            Map::from_iter([
                ("input_name".into(), json!(m.input_name)),
                ("channel".into(), json!(m.channel)),
                ("note".into(), json!(m.note)),
                ("debounce_ms".into(), json!(m.debounce_ms)),
                (
                    "velocity_map".into(),
                    json!({"start_next": v.start_next, "restart_current": v.restart_current, "previous": v.previous,
                           "next": v.next, "reload_plan": v.reload_plan, "stop_timer": v.stop_timer}),
                ),
            ])
        }
        ConnKind::General => Map::from_iter([("timezone".into(), json!(s.timezone))]),
    }
}

fn version_of(map: &Map<String, Value>) -> String {
    sha(&canonical(&Value::Object(map.clone())))[..16].to_string()
}

/// `values` with `change` laid over it (a velocity map merges action by action).
fn merged(mut current: Map<String, Value>, change: &Map<String, Value>) -> Map<String, Value> {
    for (name, value) in change {
        if name == "velocity_map" {
            let mut map = current
                .get("velocity_map")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(new) = value.as_object() {
                map.extend(new.clone());
            }
            current.insert(name.clone(), Value::Object(map));
        } else {
            current.insert(name.clone(), value.clone());
        }
    }
    current
}

fn reasons(errors: &[Detail]) -> String {
    let first = errors.first().map_or("", |e| e.msg.as_str());
    let text = first.strip_prefix("Value error, ").unwrap_or(first);
    if text.is_empty() {
        "StagePilot did not accept those values.".into()
    } else {
        clip(text)
    }
}

fn opt_text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// Lay `new` (every key already checked) over the saved settings. Nothing outside the allow-list is touched.
fn lay(requested: &mut PersistentSettings, kind: ConnKind, new: &Map<String, Value>) {
    for (name, v) in new {
        match (kind, name.as_str()) {
            (ConnKind::ProPresenter, "enabled") => {
                requested.propresenter.enabled = v.as_bool().unwrap_or(false)
            }
            (ConnKind::ProPresenter, "host") => {
                requested.propresenter.host = opt_text(v).unwrap_or_default()
            }
            (ConnKind::ProPresenter, "port") => {
                requested.propresenter.port = v.as_u64().unwrap_or(1025) as u16
            }
            (ConnKind::ProPresenter, "timer_name") => {
                requested.propresenter.timer_name = opt_text(v).unwrap_or_default()
            }
            (ConnKind::ProPresenter, "request_timeout_seconds") => {
                requested.propresenter.request_timeout_seconds = v.as_f64().unwrap_or(3.0)
            }
            (ConnKind::Playback, "enabled") => {
                requested.playback_api.enabled = v.as_bool().unwrap_or(true)
            }
            (ConnKind::Playback, "host") => requested.playback_api.host = opt_text(v),
            (ConnKind::Playback, "port") => {
                requested.playback_api.port = v.as_u64().unwrap_or(8080) as u16
            }
            (ConnKind::Playback, "fast_transport") => {
                requested.playback_api.fast_transport = v.as_bool().unwrap_or(true)
            }
            (ConnKind::Playback, "learn_order") => {
                requested.playback_api.learn_order = v.as_bool().unwrap_or(true)
            }
            (ConnKind::Midi, "input_name") => requested.midi.input_name = opt_text(v),
            (ConnKind::Midi, "channel") => requested.midi.channel = v.as_u64().unwrap_or(1) as u8,
            (ConnKind::Midi, "note") => requested.midi.note = v.as_u64().unwrap_or(112) as u8,
            (ConnKind::Midi, "debounce_ms") => {
                requested.midi.debounce_ms = v.as_u64().unwrap_or(250) as u16
            }
            (ConnKind::Midi, "velocity_map") => {
                let m = &mut requested.midi.mappings;
                for (action, value) in v.as_object().into_iter().flatten() {
                    let n = value.as_u64().map(|n| n as u8);
                    match action.as_str() {
                        "start_next" => m.start_next = n,
                        "restart_current" => m.restart_current = n,
                        "previous" => m.previous = n,
                        "next" => m.next = n,
                        "reload_plan" => m.reload_plan = n,
                        "stop_timer" => m.stop_timer = n,
                        _ => {}
                    }
                }
            }
            (ConnKind::General, "timezone") => requested.timezone = opt_text(v).unwrap_or_default(),
            _ => {}
        }
    }
}

/// Check the whole result with the rules the settings page uses, so nothing is saved that a person's save would refuse.
fn checked(requested: &mut PersistentSettings) -> Result<(), StepError> {
    requested.normalise();
    let mut errors = Vec::new();
    requested.validate(&mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        err(reasons(&errors))
    }
}

/// Is what this would save accepted by the rules a person's save uses? (Run when the request is checked, so a bad value
/// is refused then, not when it runs.)
fn rehearse(rt: &Runtime, kind: ConnKind, new: &Map<String, Value>) -> Result<(), StepError> {
    let mut requested = rt.settings_service.snapshot();
    match kind {
        ConnKind::PlanningCenter => {
            let mut pc = requested.planning_center.clone();
            lay_pco(&mut pc, new);
            pc.normalise();
            let mut errors = Vec::new();
            pc.validate(&[], &mut errors);
            if errors.is_empty() {
                Ok(())
            } else {
                err(reasons(&errors))
            }
        }
        _ => {
            lay(&mut requested, kind, new);
            checked(&mut requested)
        }
    }
}

fn lay_pco(
    pc: &mut stagepilot_core::settings::PersistentPlanningCenterSettings,
    new: &Map<String, Value>,
) {
    for (name, v) in new {
        match name.as_str() {
            "service_type_id" => pc.service_type_id = opt_text(v),
            "plan_title_preference" => pc.plan_title_preference = opt_text(v),
            "preferred_service_time" => pc.preferred_service_time = opt_text(v),
            "upcoming_lookahead_days" => {
                pc.upcoming_lookahead_days = v.as_u64().unwrap_or(30) as u16
            }
            "request_timeout_seconds" => pc.request_timeout_seconds = v.as_f64().unwrap_or(10.0),
            _ => {}
        }
    }
}

/// Save one group's values the way a person's save does, and answer with any warning in words.
async fn write(
    rt: &Arc<Runtime>,
    kind: ConnKind,
    new: &Map<String, Value>,
) -> Result<Option<String>, StepError> {
    match kind {
        ConnKind::PlanningCenter => {
            let mut pc = rt.settings_service.snapshot().planning_center;
            lay_pco(&mut pc, new);
            pc.normalise();
            let mut errors = Vec::new();
            pc.validate(&[], &mut errors);
            if !errors.is_empty() {
                return err(reasons(&errors));
            }
            pco_routes::apply_public_settings(rt, pc)
                .await
                .map_err(|m| StepError(clip(&m)))
        }
        _ => {
            let base = rt.settings_service.general_snapshot();
            let mut requested = base.clone();
            lay(&mut requested, kind, new);
            checked(&mut requested)?;
            let answer =
                apply_settings(rt, base, requested, true, true, Source::AgentProposal).await;
            if !answer.0.is_success() {
                return err(match &answer.1["detail"] {
                    Value::String(text) => clip(text),
                    _ => "StagePilot did not accept that change.".to_string(),
                });
            }
            if kind == ConnKind::Playback {
                if let Some(address) = new.get("library_address").and_then(Value::as_str) {
                    let clean = clean_playback_library_address(address).unwrap_or_default();
                    let saved = rt
                        .settings_service
                        .change(|s| s.playback_library.address = clean);
                    if saved.is_err() {
                        return err("StagePilot could not save the Library Link address.");
                    }
                    // Another address is another helper: nothing held for the old one stands.
                    rt.playback_library.reset().await;
                }
            }
            Ok(answer.1["warning"]
                .as_str()
                .filter(|w| !w.is_empty())
                .map(clip))
        }
    }
}

// ---- one planned change -------------------------------------------------------------------------------------------

struct Change {
    kind: ConnKind,
    /// The group's allow-listed values as they are now and as they will be, as the text a restore compares.
    before: String,
    after: String,
    /// What is written (the keys that change, or every key for a restore).
    new: Map<String, Value>,
}

struct Plan {
    preview: Preview,
    changes: Vec<Change>,
}

fn show(v: &Value) -> String {
    match v {
        Value::Null => "not set".into(),
        Value::Bool(true) => "on".into(),
        Value::Bool(false) => "off".into(),
        Value::String(s) if s.is_empty() => "not set".into(),
        Value::String(s) => format!("\"{}\"", clip(s)),
        other => other.to_string(),
    }
}

fn lines(kind: ConnKind, before: &Map<String, Value>, after: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    for spec in keys(kind) {
        let (b, a) = (before.get(spec.name), after.get(spec.name));
        if b == a {
            continue;
        }
        if spec.name == "velocity_map" {
            let (b, a) = (
                b.and_then(Value::as_object).cloned().unwrap_or_default(),
                a.and_then(Value::as_object).cloned().unwrap_or_default(),
            );
            for action in VELOCITY_KEYS {
                if b.get(action) != a.get(action) {
                    out.push(format!(
                        "MIDI velocity for {action}: {} to {}.",
                        show(b.get(action).unwrap_or(&Value::Null)),
                        show(a.get(action).unwrap_or(&Value::Null))
                    ));
                }
            }
            continue;
        }
        out.push(format!(
            "{}: {} to {}.",
            spec.label,
            show(b.unwrap_or(&Value::Null)),
            show(a.unwrap_or(&Value::Null))
        ));
    }
    out
}

fn warnings_for(kinds: &[ConnKind], any_change: bool) -> Vec<String> {
    let mut w = vec![SAVES_ONLY.to_string()];
    for kind in kinds {
        match kind {
            ConnKind::ProPresenter => w.push("ProPresenter is only driven while the timer output is set to ProPresenter, which only a person changes. No Look is applied.".into()),
            ConnKind::Playback => w.push("Playback decides the show's timing only while the MIDI source is Playback API, which only a person changes. Network scanning stays off.".into()),
            ConnKind::Midi => w.push("A chosen MIDI input is opened read-only; no MIDI output is opened.".into()),
            ConnKind::PlanningCenter => w.push("Planning Center is read again with the new settings; nothing is written to it.".into()),
            ConnKind::General => {}
        }
    }
    if !any_change {
        w.push("Nothing changes: the settings are already these values.".into());
    }
    w
}

async fn ensure_calm(rt: &Runtime) -> Result<(), StepError> {
    agent_lights::ensure_quiet(rt).await?;
    if rt.playback.discovery_snapshot().state.as_str() == "running"
        || rt.playback.status().heartbeat.is_some_and(|h| h.playing)
    {
        return err(PLAYBACK_BUSY);
    }
    Ok(())
}

fn digest(changes: &[Change]) -> String {
    let mut text = String::new();
    for c in changes {
        text.push_str(&format!("{}\n{}\n{}\n", c.kind.word(), c.before, c.after));
    }
    sha(&text)
}

async fn plan(rt: &Arc<Runtime>, tool: &str, args: &Map<String, Value>) -> Result<Plan, StepError> {
    ensure_calm(rt).await?;
    if tool == UPDATE {
        return plan_update(rt, args);
    }
    plan_restore(rt, args)
}

fn plan_update(rt: &Runtime, args: &Map<String, Value>) -> Result<Plan, StepError> {
    let a: UpdateArgs = strict(args.clone())?;
    let Some(kind) = ConnKind::parse(&a.connection) else {
        return err("That is not a connection an AI may change.");
    };
    let current = values(rt, kind);
    if a.version != version_of(&current) {
        return err(format!(
            "The {} settings changed since they were read. Read them again with get_connection_details and send the change again.",
            title(kind)
        ));
    }
    let after = merged(current.clone(), &a.values);
    rehearse(rt, kind, &a.values)?;
    let lines = lines(kind, &current, &after);
    let mut summary_parts: Vec<String> = Vec::new();
    for spec in keys(kind) {
        if current.get(spec.name) != after.get(spec.name) {
            summary_parts.push(spec.label.to_string());
        }
    }
    let changed = !lines.is_empty();
    let change = Change {
        kind,
        before: canonical(&Value::Object(current)),
        after: canonical(&Value::Object(after)),
        new: a.values.clone(),
    };
    let changes = vec![change];
    Ok(Plan {
        preview: Preview {
            summary: if changed {
                format!(
                    "Change the saved {} settings: {}.",
                    title(kind),
                    summary_parts.join(", ")
                )
            } else {
                format!("Keep the saved {} settings as they are.", title(kind))
            },
            changes: lines,
            warnings: warnings_for(&[kind], changed),
            writes_external: false,
            content_digest: Some(digest(&changes)),
        },
        changes,
    })
}

fn plan_restore(rt: &Arc<Runtime>, args: &Map<String, Value>) -> Result<Plan, StepError> {
    let a: RestoreArgs = strict(args.clone())?;
    let store = rt
        .agent
        .store()
        .map_err(|_| StepError("The agent database is not available.".into()))?;
    let copies = store
        .connection_snapshots(&a.proposal_id, now())
        .map_err(|_| StepError("The saved copy could not be read.".into()))?;
    if copies.is_empty() {
        return err("StagePilot has no saved copy of connection settings for that request. It may be older than 30 days, or that request did not change any.");
    }
    let short = &a.proposal_id[..8];
    let mut changes = Vec::new();
    let mut all_lines = Vec::new();
    let mut warnings = Vec::new();
    let mut kinds = Vec::new();
    for copy in copies {
        let Some(old) = serde_json::from_str::<Value>(&copy.before)
            .ok()
            .and_then(|v| v.as_object().cloned())
        else {
            return err("The saved copy cannot be read.");
        };
        // Only the keys on the allow-list are ever put back, whatever a copy holds.
        let known: Map<String, Value> = old
            .into_iter()
            .filter(|(name, _)| keys(copy.kind).iter().any(|k| k.name == name))
            .collect();
        if known.is_empty() {
            return err("The saved copy cannot be read.");
        }
        let current = values(rt, copy.kind);
        let after = merged(current.clone(), &known);
        // The old values are checked with the rules a person's save uses (an address a person chose before is put back
        // as it was; the address rule is for what an AI newly chooses).
        rehearse(rt, copy.kind, &known)?;
        if sha(&canonical(&Value::Object(current.clone()))) != copy.written_sha {
            warnings.push(format!(
                "The {} settings were changed again after that request; restoring replaces them.",
                title(copy.kind)
            ));
        }
        for line in lines(copy.kind, &current, &after) {
            all_lines.push(format!("{}: {line}", title(copy.kind)));
        }
        kinds.push(copy.kind);
        changes.push(Change {
            kind: copy.kind,
            before: canonical(&Value::Object(current)),
            after: canonical(&Value::Object(after)),
            new: known,
        });
    }
    let changed = !all_lines.is_empty();
    let mut w = warnings_for(&kinds, changed);
    w.extend(warnings);
    Ok(Plan {
        preview: Preview {
            summary: format!(
                "Put back the connection settings ({}) from before request {short}.",
                kinds
                    .iter()
                    .map(|k| title(*k))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            changes: all_lines,
            warnings: w,
            writes_external: false,
            content_digest: Some(digest(&changes)),
        },
        changes,
    })
}

// ---- the steps ---------------------------------------------------------------------------------------------------

fn kind_of_step(tool: &str, args: &Map<String, Value>) -> Option<Option<ConnKind>> {
    match tool {
        UPDATE => Some(
            args.get("connection")
                .and_then(Value::as_str)
                .and_then(ConnKind::parse),
        ),
        RESTORE => Some(None),
        _ => None,
    }
}

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    earlier: &[Planned],
) -> Result<Preview, StepError> {
    let mine = kind_of_step(tool, args).flatten();
    for p in earlier {
        let Some(theirs) = kind_of_step(&p.tool, &p.args) else {
            continue;
        };
        // A restore touches whatever the earlier request changed, so it is a request of its own; an update may share a
        // request with an update of another connection, never of the same one.
        if tool == RESTORE || p.tool == RESTORE || (mine.is_some() && mine == theirs) {
            return err("One request can change one connection's settings once, and a restore stands alone. Put the second change in a new request.");
        }
    }
    Ok(plan(rt, tool, args).await?.preview)
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    preview: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    // The same lock every settings save takes, so this never interleaves with a person's save.
    let _serialised = rt.reconcile.lock().await;
    let plan = plan(rt, tool, args).await?;
    // The world after the dry run, read again under the lock: if it is not what was shown, nothing is written.
    if plan.preview.content_digest != preview.content_digest {
        return err(CHANGED);
    }
    let store = rt
        .agent
        .store()
        .map_err(|_| StepError("The agent database is not available.".into()))?;
    // Every copy of an old value comes first: if one cannot be kept, nothing is changed.
    for c in &plan.changes {
        match store.save_connection_snapshot(run, c.kind, &c.before, &sha(&c.after), now()) {
            Ok(Saved::Kept) => {}
            Ok(Saved::TooLarge) => {
                return err(
                    "A copy of the old settings is too large to keep, so nothing was changed.",
                )
            }
            Err(_) => {
                return err("A copy of the old settings could not be kept, so nothing was changed.")
            }
        }
    }
    let mut done = Vec::new();
    let mut warnings = Vec::new();
    for c in &plan.changes {
        if c.before == c.after {
            continue;
        }
        match write(rt, c.kind, &c.new).await {
            Ok(warning) => {
                done.push(c.kind.word());
                warnings.extend(warning);
            }
            Err(e) => {
                return err(if done.is_empty() {
                    e.0
                } else {
                    format!(
                        "{} Already saved: {}. Put those back with {RESTORE}.",
                        e.0,
                        done.join(", ")
                    )
                })
            }
        }
    }
    Ok(StepOutcome::Done(json!({
        "message": if done.is_empty() { "The settings were already these values." } else { "Saved the connection settings. Nothing was tested, scanned, sent or fired." },
        "saved": done,
        "warnings": warnings,
        "snapshot": {
            "proposal_id": run,
            "kept": "the values as they were before this step",
            "restore_with": RESTORE,
            "keeps_for_days": 30,
        },
    })))
}

// ---- the read ----------------------------------------------------------------------------------------------------

/// What `get_connection_details` adds for a connection: the values an AI may change with their current value and what
/// is allowed, and the `version` code to send back. `lights` and `presentation` name why nothing may be changed.
pub(crate) fn describe(rt: &Runtime, which: &Named) -> Value {
    match which {
        Named::Lights => {
            json!({"connection": "lights", "may_change": {}, "version": null, "why_not": LIGHTS_WHY})
        }
        Named::Presentation => {
            json!({"connection": "presentation", "may_change": {}, "version": null, "why_not": PRESENTATION_WHY})
        }
        Named::Changeable(kind) => {
            let current = values(rt, *kind);
            let may: Map<String, Value> = keys(*kind)
                .iter()
                .map(|k| {
                    (
                        k.name.to_string(),
                        json!({"value": current.get(k.name), "allowed": k.allowed}),
                    )
                })
                .collect();
            json!({
                "connection": kind.word(),
                "version": version_of(&current),
                "may_change": may,
                "use": "update_connection_settings inside propose_setup: {connection, version, values}",
                "never": "credentials, passwords, keys, PINs, tokens; testing, scanning, installing; anything live",
                "address_rule": "private network IP (192.168.x.x, 10.x.x.x, 172.16-31.x.x, 169.254.x.x, 127.x.x.x) or a name ending in .local",
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn private_addresses_and_dot_local_names_pass_and_everything_else_is_refused_in_plain_words() {
        for ok in [
            "192.168.1.20",
            "10.0.0.5",
            "172.16.0.1",
            "172.31.255.254",
            "169.254.10.10",
            "127.0.0.1",
            "::1",
            "fe80::1",
            "fd12:3456:789a::1",
            "[fe80::1]",
            "stage-mac.local",
            "Stage_Mac.LOCAL",
            "a.b.local",
            "::ffff:10.0.0.1",
        ] {
            assert!(
                host_rule(ok).is_ok(),
                "{ok} should pass: {:?}",
                host_rule(ok)
            );
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "172.15.0.1",
            "192.169.0.1",
            "100.64.0.1",
            "0.0.0.0",
            "1.1.1.1",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "2606:4700::1111",
            "example.com",
            "localhost",
            "stage.local.evil.com",
            "evil.com.local.com",
            "local",
            ".local",
            "http://192.168.1.5",
            "https://stage.local",
            "user:pass@192.168.1.5",
            "admin@stage.local",
            "192.168.1.5/path",
            "192.168.1.5:8080",
            "stage.local:80",
            "192.168.1.5?x=1",
            "192.168.1.5#x",
            "192.168.1.5 ",
            "192.168.1.5\n8.8.8.8",
            "192.168.1.5\\x",
            "2130706433",
            "0x7f.0.0.1",
            "127.1",
            "010.0.0.1",
            "ｓｔａｇｅ.local",
            "stage.local.",
            "-a.local",
            "a..local",
            "",
            "   ",
            "[8.8.8.8]",
            "[fe80::1",
            "fe80::1]",
            "fe80::1%en0",
        ] {
            let r = host_rule(bad);
            // A trailing space or newline is trimmed, so those two are judged on what is left.
            if bad.trim() == "192.168.1.5" {
                continue;
            }
            assert!(r.is_err(), "{bad:?} should be refused, got {r:?}");
            let words = r.unwrap_err();
            assert!(
                !words.contains("8.8.8.8") && !words.contains("pass@"),
                "the refusal must not echo the value: {words}"
            );
        }
        assert!(host_rule("192.168.1.5\n8.8.8.8").is_err());
    }

    #[test]
    fn the_library_address_follows_the_same_rule_and_keeps_its_port() {
        assert_eq!(library_rule("").unwrap(), "");
        assert_eq!(library_rule("192.168.1.9").unwrap(), "192.168.1.9");
        assert_eq!(
            library_rule("http://192.168.1.9:8780/").unwrap(),
            "192.168.1.9:8780"
        );
        assert_eq!(
            library_rule("stage.local:9000").unwrap(),
            "stage.local:9000"
        );
        assert_eq!(library_rule("[fe80::2]:8780").unwrap(), "[fe80::2]:8780");
        assert_eq!(library_rule("fe80::2").unwrap(), "[fe80::2]");
        for bad in [
            "8.8.8.8",
            "8.8.8.8:8780",
            "https://192.168.1.9",
            "user:pw@192.168.1.9",
            "example.com:8780",
            "192.168.1.9:0",
            "192.168.1.9:99999",
            "192.168.1.9:x",
            "192.168.1.9/x",
            "[2001:db8::1]:80",
            "http://evil.com",
            "192.168.1.9:8780:1",
        ] {
            assert!(library_rule(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn a_key_that_is_not_on_the_list_is_refused_by_name_and_never_ignored() {
        let one = |k: &str, v: Value| Map::from_iter([(k.to_string(), v)]);
        for (kind, key, value) in [
            (ConnKind::PlanningCenter, "app_id", json!("x")),
            (ConnKind::PlanningCenter, "secret", json!("x")),
            (ConnKind::PlanningCenter, "access_token", json!("x")),
            (
                ConnKind::PlanningCenter,
                "connection_method",
                json!("oauth"),
            ),
            (ConnKind::ProPresenter, "look_id", json!("x")),
            (ConnKind::ProPresenter, "link", json!({})),
            (ConnKind::ProPresenter, "reconnect_max_seconds", json!(5)),
            (ConnKind::Playback, "auto_scan", json!(true)),
            (ConnKind::Playback, "song_order", json!([1])),
            (ConnKind::Playback, "key", json!("x")),
            (ConnKind::Midi, "enabled", json!(true)),
            (ConnKind::Midi, "transport", json!("network")),
            (ConnKind::General, "log_level", json!("debug")),
            (ConnKind::General, "server_port", json!(1)),
            (ConnKind::General, "web_dashboard_pin_hash", json!("x")),
            (ConnKind::General, "lan_access", json!(true)),
        ] {
            let r = parse_values(kind, &one(key, value));
            let words = r.expect_err(key).0;
            assert!(
                words.contains("not a setting an AI may change"),
                "{key}: {words}"
            );
        }
        // A good key beside a bad one: the bad one still refuses the lot.
        let mut mixed = one("timezone", json!("UTC"));
        mixed.insert("log_level".into(), json!("debug"));
        assert!(parse_values(ConnKind::General, &mixed).is_err());
    }

    #[test]
    fn no_allow_listed_key_is_named_like_a_credential() {
        for kind in ConnKind::ALL {
            for k in keys(kind) {
                for word in [
                    "secret",
                    "token",
                    "password",
                    "pin",
                    "key",
                    "credential",
                    "app_id",
                    "bearer",
                ] {
                    let hit = k.name == "key" || k.name.split('_').any(|part| part == word);
                    assert!(!hit, "{} names a credential: {}", k.name, word);
                }
            }
        }
    }

    /// Every `.route(` the server's own source names under a connection path, with the verbs of each call.
    fn routes_in_source() -> BTreeSet<(String, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = BTreeSet::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let text = text.split("\n#[cfg(test)]").next().unwrap();
            for call in text.split(".route(").skip(1) {
                let call = call.trim_start();
                let Some(rest) = call.strip_prefix('"') else {
                    continue;
                };
                let Some((route, after)) = rest.split_once('"') else {
                    continue;
                };
                if !PREFIXES.iter().any(|p| route.starts_with(p)) {
                    continue;
                }
                let body = after.split("\n        .route(").next().unwrap_or(after);
                let body = body.split("\n}").next().unwrap_or(body);
                let mut any = false;
                for verb in ["get", "post", "put", "delete", "patch"] {
                    if body.contains(&format!("{verb}(")) || body.contains(&format!(".{verb}(")) {
                        found.insert((verb.to_uppercase(), route.to_string()));
                        any = true;
                    }
                }
                if !any {
                    found.insert(("ANY".to_string(), route.to_string()));
                }
            }
        }
        found
    }

    #[test]
    fn every_route_that_configures_a_connection_is_classified_and_nothing_listed_is_gone() {
        let found = routes_in_source();
        assert!(
            found.len() >= 90,
            "the route scan found only {}: {found:?}",
            found.len()
        );
        let listed: BTreeSet<(String, String)> = ROUTES
            .iter()
            .map(|(m, p, _, _)| ((*m).to_string(), (*p).to_string()))
            .collect();
        let unclassified: Vec<_> = found.difference(&listed).collect();
        assert!(
            unclassified.is_empty(),
            "a route that configures a connection is not classified in agent_connections::ROUTES: {unclassified:?}"
        );
        let gone: Vec<_> = listed.difference(&found).collect();
        assert!(
            gone.is_empty(),
            "ROUTES lists routes that no longer exist: {gone:?}"
        );
        assert_eq!(listed.len(), ROUTES.len(), "a route is listed twice");
    }

    #[test]
    fn the_lights_rows_here_agree_with_the_lights_table() {
        for (method, path, class, _) in ROUTES.iter().filter(|r| r.1.starts_with("/api/v1/lights"))
        {
            let their = agent_lights::ROUTES
                .iter()
                .find(|(m, p, _, _)| m == method && p == path)
                .unwrap_or_else(|| panic!("{method} {path} is not in agent_lights::ROUTES"));
            use agent_lights::Class as L;
            let ok = match their.2 {
                L::ReadOnly => *class == Class::Read,
                L::EditData => *class == Class::Setting,
                L::FiresOrLive => matches!(class, Class::Action | Class::Admin | Class::Read),
                L::Helper => *class == Class::Helper,
                L::Connection => *class == Class::Action,
            };
            assert!(
                ok,
                "{method} {path}: {class:?} here but {:?} in agent_lights",
                their.2
            );
        }
        let here = ROUTES
            .iter()
            .filter(|r| r.1.starts_with("/api/v1/lights"))
            .count();
        assert_eq!(here, agent_lights::ROUTES.len());
    }

    #[test]
    fn only_a_setting_may_have_an_ai_path_and_secrets_actions_and_admin_never_do() {
        for (method, path, class, how) in ROUTES {
            match class {
                Class::Secret | Class::Action | Class::Admin => assert!(
                    how.starts_with(NO_PATH),
                    "{method} {path} is {class:?}, so an AI may have no path to it: {how}"
                ),
                Class::Setting | Class::Read => assert!(!how.is_empty()),
                // A helper route has an AI path, and only the two checked steps: it is named in the row.
                Class::Helper => assert!(
                    how.starts_with("restart_link") || how.starts_with("update_link"),
                    "{method} {path}: {how}"
                ),
            }
        }
        // The only routes an AI reaches (through a checked step) that change a connection's saved values.
        let ours: Vec<_> = ROUTES
            .iter()
            .filter(|r| r.3.starts_with("update_connection_settings"))
            .map(|r| (r.0, r.1))
            .collect();
        assert_eq!(
            ours,
            [
                ("PUT", "/api/v1/playback-api/settings"),
                ("PUT", "/api/v1/playback-library/settings"),
                ("POST", "/api/v1/midi/input-selection"),
                ("PUT", "/api/v1/settings"),
            ]
        );
    }

    #[test]
    fn this_file_never_names_anything_that_acts_or_holds_a_credential() {
        let source = include_str!("agent_connections.rs");
        let code = source.split("\n#[cfg(test)]").next().unwrap();
        // Words in comments and in the route table are fine; calls and imports are not.
        let code: String = code
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("//") && !t.starts_with("(\"")
            })
            .collect::<Vec<_>>()
            .join("\n");
        for forbidden in [
            ".reconfigure(",
            "apply_look",
            "trigger_look",
            "test_connection",
            "refresh_timers",
            "snapshot(true",
            "discover_song_order",
            "find_playback",
            "discovery_scan",
            "scan(",
            "helper_install",
            "oauth",
            ".secret",
            "access_token",
            "app_id",
            "pin_hash",
            "keychain",
            "Keyring",
            "open_output",
            "OscBackend",
            "release_all",
            "test_cue",
            "lightkey_",
            "routes_outputs",
            "persist_lights",
            "persist_propresenter",
            "update_planning_center(",
        ] {
            assert!(
                !code.contains(forbidden),
                "agent_connections.rs must not name `{forbidden}`: it would be a way to act or to reach a credential"
            );
        }
    }
}
