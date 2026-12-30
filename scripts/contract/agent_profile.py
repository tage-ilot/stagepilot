#!/usr/bin/env python3
"""Rust-only HTTP contract for Agent Access; the Python golden has no agent API."""

import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path


BASE = sys.argv[1]
assert urllib.parse.urlsplit(BASE).hostname == "127.0.0.1", "loopback demo only"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
AGENT = "/api/v1/agent"
ADMIN = "/api/v1/agent-admin"
COUNT = 0


def call(method, path, expected, *, body=None, auth=None, cookie=None, raw=None):
    global COUNT
    headers = {}
    if auth:
        headers["Authorization"] = f"Bearer {auth}"
    if cookie:
        headers["Cookie"] = cookie
    if body is not None:
        headers["Content-Type"] = "application/json"
    if raw is not None:
        headers["Content-Type"] = "application/octet-stream"
    req = urllib.request.Request(
        BASE + path, headers=headers, method=method,
        data=raw if raw is not None else (None if body is None else json.dumps(body).encode()),
    )
    try:
        result = OPENER.open(req, timeout=7)
    except urllib.error.HTTPError as error:
        result = error
    with result:
        assert result.code == expected, f"{method} {path}: {result.code}, expected {expected}"
        data = result.read(256 * 1024 + 1)
        if path.startswith(AGENT) or path == "/mcp":
            assert len(data) <= 256 * 1024
            assert result.headers.get("Set-Cookie") is None
            assert result.headers.get("Cache-Control") == "no-store"
        if expected >= 400 and expected != 405:
            assert isinstance(json.loads(data)["detail"], str)
        COUNT += 1
        return (json.loads(data) if data else None), result.headers


def call_text(method, path, expected, *, cookie):
    global COUNT
    req = urllib.request.Request(BASE + path, headers={"Cookie": cookie}, method=method)
    try:
        result = OPENER.open(req, timeout=7)
    except urllib.error.HTTPError as error:
        result = error
    with result:
        assert result.code == expected, f"{method} {path}: {result.code}, expected {expected}"
        assert result.headers.get("Cache-Control") == "no-store"
        COUNT += 1
        return result.read(256 * 1024).decode(), result.headers


def proposals(cookie):
    """A propose token asks, the person's Allow MCP actions switch decides: off creates nothing, on runs at once."""
    created, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Proposer", "scope": "propose"}, cookie=cookie)
    secret = created["secret"]
    tools = {t["name"]: t for t in call("GET", f"{AGENT}/tools", 200, auth=secret)[0]}
    names = set(tools)
    restore_args = tools["propose_setup"]["input_schema"]["properties"]["steps"]["items"]["then"]["properties"]["args"]
    assert restore_args["required"] == ["plan_id", "expected_date"] and not restore_args["additionalProperties"]
    assert {"expected_title", "expected_service_type"} <= restore_args["properties"].keys()
    assert {"propose_setup", "get_proposal", "list_proposals", "cancel_proposal", "find_propresenter_songs", "get_planning_center_lengths_status"} <= names and {"upload_media_chunk", "list_uploads", "delete_upload"} <= names and len(names) == 50
    reader, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Reader", "scope": "read"}, cookie=cookie)
    call("POST", f"{AGENT}/tools/propose_setup", 403, auth=reader["secret"], body={"arguments": {}})
    call("DELETE", f"{ADMIN}/tokens/{reader['id']}", 204, cookie=cookie)
    # The service that is already loaded: a real approved run that leaves the demo state (and the replay after this) untouched.
    plans, _ = call("POST", f"{AGENT}/tools/list_planning_center_service_types_and_plans", 200, auth=secret, body={"arguments": {}})
    loaded = plans["upcoming_id"]
    steps = [{"tool": "select_planning_center_plan", "args": {"plan_id": loaded}, "why": "This is the Sunday service."}]
    request = {"title": "Sunday", "reason": "The usual setup.", "steps": steps,
               "sources": [{"label": "Email: Sunday order", "kind": "email", "when": "Dec 10"}]}
    # Off (the default): a plain answer, not an error, and nothing is made. An AI can neither read nor flip the switch.
    assert call("GET", f"{ADMIN}/mcp-actions", 200, cookie=cookie)[0] == {"enabled": False}
    off, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": request})
    assert off["started"] is False and off["mcp_actions"] == "off" and "Allow MCP actions" in off["message"], off
    assert call("GET", f"{ADMIN}/proposals/summary", 200, cookie=cookie)[0] == {"pending": 0, "running": 0, "paused": False, "auto_unseen": 0}
    assert call("GET", f"{ADMIN}/proposals", 200, cookie=cookie)[0] == []
    caps, _ = call("POST", f"{AGENT}/tools/list_capabilities", 200, auth=secret, body={"arguments": {}})
    assert caps["mcp_actions"] == "off"
    call("GET", f"{ADMIN}/mcp-actions", 401, auth=secret, cookie=cookie)
    call("PUT", f"{ADMIN}/mcp-actions", 401, auth=secret, cookie=cookie, body={"enabled": True})
    call("PUT", f"{ADMIN}/mcp-actions", 401, body={"enabled": True})
    call("PUT", f"{ADMIN}/mcp-actions", 400, cookie=cookie, body={"enabled": "yes"})
    assert call("GET", f"{ADMIN}/mcp-actions", 200, cookie=cookie)[0] == {"enabled": False}
    # Uploads for VerseVision follow the same switch: off answers in plain words and stores nothing.
    png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + (4).to_bytes(4, "big") * 2 + bytes([8, 6, 0, 0, 0, 0, 0, 0, 0]) + b"\0\0\0\0IEND\xaeB`\x82"
    off_up, _ = call("PUT", f"{AGENT}/uploads?name=a.png", 200, auth=secret, raw=png)
    assert off_up["mcp_actions"] == "off" and off_up["started"] is False, off_up
    # A person switches it on: the same request now runs at once, approved by the switch.
    assert call("PUT", f"{ADMIN}/mcp-actions", 200, cookie=cookie, body={"enabled": True})[0] == {"enabled": True}
    up, _ = call("PUT", f"{AGENT}/uploads?name=../a.png", 201, auth=secret, raw=png)
    assert up["name"] == "a.png" and up["kind"] == "picture" and up["bytes"] == len(png) and len(up["upload_id"]) == 32, up
    call("PUT", f"{AGENT}/uploads?name=photo.png", 422, auth=secret, raw=b"<html><body>not a picture</body></html>")
    call("PUT", f"{AGENT}/uploads?name=pics.zip", 422, auth=secret, raw=b"PK\x03\x04zip")
    call("PUT", f"{AGENT}/uploads?name=a.png", 401, raw=png)
    call("PUT", f"{AGENT}/uploads?name=a.png", 401, cookie=cookie, raw=png)
    listed, _ = call("POST", f"{AGENT}/tools/list_uploads", 200, auth=secret, body={"arguments": {}})
    assert [u["upload_id"] for u in listed["uploads"]] == [up["upload_id"]] and "path" not in listed["uploads"][0], listed
    call("POST", f"{AGENT}/tools/delete_upload", 200, auth=secret, body={"arguments": {"upload_id": up["upload_id"]}})
    call("POST", f"{AGENT}/tools/delete_upload", 422, auth=secret, body={"arguments": {"upload_id": up["upload_id"]}})
    refused = {"title": "Sunday", "reason": "Usual.", "steps": [{"tool": "start_timer", "args": {}, "why": "x"}]}
    detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": refused})
    assert "not a setup tool" in detail["detail"]
    restore = {"title": "Restore", "reason": "Put back the saved times.", "steps": [
        {"tool": "restore_planning_center_song_lengths", "args": {}, "why": "Correct the service times."}]}
    detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": restore})
    assert "plan_id" in detail["detail"], detail
    vv_steps = [{"tool": "import_verses_to_propresenter", "args": {"references": ["John 3:16"]}, "why": "The sermon text."}]
    detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": {"title": "Verses", "reason": "Sermon.", "steps": vv_steps}})
    assert "template" in detail["detail"], detail
    assert call("GET", f"{ADMIN}/proposals", 200, cookie=cookie)[0] == []
    made, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": request})
    pid, digest = made["proposal_id"], made["digest"]
    assert made["status"] == "approved" and made["ran_automatically"] is True and "how_to_approve" not in made, made
    call("POST", f"{ADMIN}/proposals/{pid}/approve", 401, auth=secret, cookie=cookie, body={"digest": digest})
    call("POST", f"{ADMIN}/pause", 401, auth=secret, cookie=cookie, body={"paused": True})
    for _ in range(100):
        shown, _ = call("GET", f"{ADMIN}/proposals/{pid}", 200, cookie=cookie)
        if shown["status"] not in ("approved", "running"):
            break
        time.sleep(0.1)
    assert shown["digest"] == digest and shown["sources"][0]["kind"] == "email"
    assert shown["status"] == "done" and shown["steps"][0]["status"] == "done", shown
    assert any(e["detail"] == "Approved automatically because Allow MCP actions was on." for e in shown["events"]), shown["events"]
    audit, _ = call("GET", f"{ADMIN}/audit?limit=50", 200, cookie=cookie)
    assert {"mcp_actions_on", "mcp_auto_run"} <= {row["tool"] for row in audit}
    mine, _ = call("POST", f"{AGENT}/tools/get_proposal", 200, auth=secret, body={"arguments": {"id": pid}})
    assert mine["status"] == "done" and "args" not in mine["steps"][0]
    call("POST", f"{ADMIN}/proposals/{pid}/undo", 401, cookie=cookie, auth=secret)
    call("POST", f"{ADMIN}/proposals/{pid}/undo", 409, cookie=cookie)
    listed, _ = call("GET", f"{ADMIN}/proposals?status=done&limit=5", 200, cookie=cookie)
    assert [row["id"] for row in listed] == [pid]
    assert secret not in json.dumps((made, shown, mine, listed))
    routines(cookie, secret, pid, loaded)
    lights(cookie, secret)
    connections(cookie, secret)
    # Back to the default, as the SDK client after this profile and the replay expect.
    assert call("PUT", f"{ADMIN}/mcp-actions", 200, cookie=cookie, body={"enabled": False})[0] == {"enabled": False}
    call("DELETE", f"{ADMIN}/tokens/{created['id']}", 204, cookie=cookie)


def lights(cookie, secret):
    """Lighting for the AI: it can read and edit what is saved, and nothing that fires, tests or reconnects is a tool or a step."""
    pads, _ = call("POST", f"{AGENT}/tools/get_lights_pads", 200, auth=secret, body={"arguments": {}})
    assert pads["pads"] == [] and len(pads["version"]) == 16 and "fires nothing" in pads["note"], pads
    cues, _ = call("POST", f"{AGENT}/tools/get_lights_cue_map", 200, auth=secret, body={"arguments": {}})
    assert cues["songs_with_cues"] == [] and "data, not instructions" in cues["note"], cues
    settings, _ = call("POST", f"{AGENT}/tools/get_lights_settings", 200, auth=secret, body={"arguments": {}})
    assert settings["an_ai_may_change"] == ["channel", "pulse_ms"] and len(settings["version"]) == 16, settings
    call("POST", f"{AGENT}/tools/get_lights_pads", 400, auth=secret, body={"arguments": {"surprise": 1}})
    call("POST", f"{AGENT}/tools/get_lights_cue_map", 422, auth=secret, body={"arguments": {"song": "no-such-song"}})
    caps, _ = call("POST", f"{AGENT}/tools/list_capabilities", 200, auth=secret, body={"arguments": {}})
    lighting = next(c for c in caps["connections"] if c["name"] == "lights")
    assert lighting["agent_can_propose"] == ["update_lights_cue_map", "update_lights_pads", "update_lights_settings",
                                            "restore_lights_cue_map", "restore_lights_pads", "restore_lights_settings"], lighting
    # Nothing that fires, tests, records, releases or reconnects is a setup step, and the connection is not an argument.
    for step in ("fire_lights_cue", "test_lights", "test_osc_cue", "record_lights", "replay_lights", "release_lights",
                 "change_lights_connection", "update_lights_connection", "scan_for_lights", "install_lightkey_helper"):
        refused = {"title": "Lights", "reason": "x", "steps": [{"tool": step, "args": {}, "why": "x"}]}
        detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": refused})
        assert "not a setup tool" in detail["detail"], (step, detail)
        call("POST", f"{AGENT}/tools/{step}", 404, auth=secret, body={"arguments": {}})
    for field in ({"osc_host": "10.9.9.9"}, {"enabled": False}, {"method": "midi"}, {"output_name": "x"}, {"osc_port": 1}):
        bad = {"title": "Lights", "reason": "x", "steps": [{"tool": "update_lights_settings", "why": "x",
                                                            "args": {"version": settings["version"], "channel": 2, **field}}]}
        detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": bad})
        assert "not accepted" in detail["detail"], detail
    # An AI's bearer is refused on every lights route, the dashboard's own routes that fire included.
    for method, path in (("POST", "/api/v1/lights/test"), ("POST", "/api/v1/lights/test-osc"), ("PUT", "/api/v1/lights/cue-map"),
                         ("PUT", "/api/v1/lights/pads"), ("POST", "/api/v1/lights/lightkey/release"), ("POST", "/api/v1/lights/settings")):
        call(method, path, 401, auth=secret, body={})
    # An edit that changes nothing still runs the whole path: a copy is kept and nothing is sent.
    request = {"title": "Pads", "reason": "Keep the pads as they are.", "steps": [
        {"tool": "update_lights_pads", "args": {"version": pads["version"], "pads": []}, "why": "Read first, then write."}]}
    made, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": request})
    assert made["status"] == "approved" and "Nothing is sent to the lights" in json.dumps(made), made
    for _ in range(100):
        shown, _ = call("GET", f"{ADMIN}/proposals/{made['proposal_id']}", 200, cookie=cookie)
        if shown["status"] not in ("approved", "running"):
            break
        time.sleep(0.1)
    assert shown["status"] == "done", shown
    result = shown["steps"][0]["result"]
    assert result["nothing_sent"] is True and result["snapshot"]["proposal_id"] == made["proposal_id"], result
    assert any("Nothing changes" in w for w in shown["steps"][0]["preview"]["warnings"]), shown["steps"][0]["preview"]
    restore = {"title": "Undo", "reason": "Put the pads back.", "steps": [
        {"tool": "restore_lights_pads", "args": {"proposal_id": made["proposal_id"]}, "why": "Undo it."}]}
    again, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": restore})
    assert again["status"] == "approved", again


def connections(cookie, secret):
    """Connection settings for the AI: saved values only, a private-address rule, never a credential or anything live."""
    details, _ = call("POST", f"{AGENT}/tools/get_connection_details", 200, auth=secret, body={"arguments": {}})
    by = {c["name"]: c for c in details["connections"]}
    general = by["general"]["ai_settings"]
    assert set(general["may_change"]) == {"timezone"} and len(general["version"]) == 16, general
    assert by["lights"]["ai_settings"]["may_change"] == {} and "release held lights" in by["lights"]["ai_settings"]["why_not"]
    assert "app_id" not in json.dumps(by["planning_center"]["ai_settings"]), by["planning_center"]["ai_settings"]
    assert "auto_scan" not in by["playback"]["ai_settings"]["may_change"] and "look_id" not in by["propresenter"]["ai_settings"]["may_change"]
    caps, _ = call("POST", f"{AGENT}/tools/list_capabilities", 200, auth=secret, body={"arguments": {}})
    for name in ("planning_center", "playback", "propresenter", "midi"):
        steps = next(c for c in caps["connections"] if c["name"] == name)["agent_can_propose"]
        assert {"update_connection_settings", "restore_connection_settings"} <= set(steps), (name, steps)

    def ask(connection, version, values):
        step = {"tool": "update_connection_settings", "why": "x", "args": {"connection": connection, "version": version, "values": values}}
        return {"title": "Connections", "reason": "x", "steps": [step]}

    pb = by["playback"]["ai_settings"]["version"]
    for host in ("8.8.8.8", "example.com", "user:pw@10.0.0.5", "http://10.0.0.5", "10.0.0.5:8080"):
        call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": ask("playback", pb, {"host": host})})
    for values in ({"auto_scan": True}, {"live_mode": True}, {"key": "x"}, {"secret": "x"}):
        detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret, body={"arguments": ask("playback", pb, values)})
        assert "not a setting an AI may change" in detail["detail"], detail
    detail, _ = call("POST", f"{AGENT}/tools/propose_setup", 422, auth=secret,
                     body={"arguments": ask("lights", pb, {"enabled": True})})
    assert "release held lights" in detail["detail"], detail
    # An AI's bearer is refused on the routes that configure a connection, whatever the class.
    for method, path in (("POST", "/api/v1/propresenter/settings"), ("POST", "/api/v1/propresenter/test"),
                         ("POST", "/api/v1/planning-center/settings"), ("POST", "/api/v1/planning-center/test"),
                         ("PUT", "/api/v1/settings"), ("PUT", "/api/v1/playback-api/settings"),
                         ("PUT", "/api/v1/playback-api/live-mode"), ("PUT", "/api/v1/propresenter/countdown"),
                         ("PUT", "/api/v1/playback-library/settings"), ("POST", "/api/v1/midi/input-selection"),
                         ("POST", "/api/v1/playback-api/find"), ("POST", "/api/v1/remote-access/enable")):
        call(method, path, 401, auth=secret, body={})
    # Live mode is a person's switch: off at first, one route, and the AI only sees it.
    assert by["playback"]["settings_on"]["live_mode"] is False, by["playback"]
    live = "/api/v1/playback-api/live-mode"
    assert call("GET", live, 200, cookie=cookie)[0] == {"enabled": False, "state": "off", "text": "", "notes": []}
    call("PUT", live, 422, cookie=cookie, body={"enabled": "yes"})
    assert call("PUT", live, 200, cookie=cookie, body={"enabled": True})[0]["enabled"] is True
    assert call("PUT", live, 200, cookie=cookie, body={"enabled": False})[0]["state"] == "off"
    # A real change and its restore: the time zone (a saved value; nothing is sent anywhere).
    zone = "America/Chicago" if by["general"]["settings_on"]["timezone"] != "America/Chicago" else "UTC"
    before = by["general"]["settings_on"]["timezone"]
    made, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": ask("general", general["version"], {"timezone": zone})})
    assert made["status"] == "approved" and "saves settings only" in json.dumps(made), made
    for _ in range(100):
        shown, _ = call("GET", f"{ADMIN}/proposals/{made['proposal_id']}", 200, cookie=cookie)
        if shown["status"] not in ("approved", "running"):
            break
        time.sleep(0.1)
    assert shown["status"] == "done", shown
    after, _ = call("POST", f"{AGENT}/tools/get_connection_details", 200, auth=secret, body={"arguments": {"name": "general"}})
    assert after["connections"][0]["settings_on"]["timezone"] == zone, after
    restore = {"title": "Undo", "reason": "Put it back.", "steps": [
        {"tool": "restore_connection_settings", "args": {"proposal_id": made["proposal_id"]}, "why": "Undo it."}]}
    again, _ = call("POST", f"{AGENT}/tools/propose_setup", 200, auth=secret, body={"arguments": restore})
    for _ in range(100):
        shown, _ = call("GET", f"{ADMIN}/proposals/{again['proposal_id']}", 200, cookie=cookie)
        if shown["status"] not in ("approved", "running"):
            break
        time.sleep(0.1)
    assert shown["status"] == "done", shown
    back, _ = call("POST", f"{AGENT}/tools/get_connection_details", 200, auth=secret, body={"arguments": {"name": "general"}})
    assert back["connections"][0]["settings_on"]["timezone"] == before, back


def revoke_all(cookie):
    """Revoke MCP Access: a person ends every AI's access in one step and gets ONE new access; an AI can never do it."""
    first, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Cut off A", "scope": "propose"}, cookie=cookie)
    second, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Cut off B", "scope": "read"}, cookie=cookie)
    for bearer in (first["secret"], second["secret"]):
        call("GET", f"{AGENT}/tools", 200, auth=bearer)
        call("POST", f"{ADMIN}/revoke-all", 401, auth=bearer, cookie=cookie, body={})
        call("POST", f"{ADMIN}/revoke-all", 401, auth=bearer, body={})
    call("POST", f"{ADMIN}/revoke-all", 401, body={})
    call("POST", f"{ADMIN}/revoke-all", 400, cookie=cookie, body={"remote_ok": "yes"})
    call("GET", f"{AGENT}/tools", 200, auth=first["secret"])
    done, headers = call("POST", f"{ADMIN}/revoke-all", 200, cookie=cookie, body={})
    assert done["revoked"] == 2 and set(done) == {"revoked", "id", "secret"}, done
    assert headers["Cache-Control"] == "no-store"
    fresh = done["secret"]
    assert fresh.startswith("spa_") and fresh not in (first["secret"], second["secret"])
    # Each refused bearer counts against the per-address failure budget (5 a minute) that the SDK client after this
    # profile shares, so only two are replayed over HTTP; the list shows that every access is ended.
    call("GET", f"{AGENT}/tools", 401, auth=first["secret"])
    call("POST", "/mcp", 401, auth=second["secret"], body={"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})
    # The new access works with the propose scope, and exactly one access is live.
    tools, _ = call("GET", f"{AGENT}/tools", 200, auth=fresh)
    assert "propose_setup" in {t["name"] for t in tools}
    listed, _ = call("GET", f"{ADMIN}/tokens", 200, cookie=cookie)
    live = [row for row in listed if row["revoked_at"] is None]
    assert [row["id"] for row in live] == [done["id"]] and live[0]["name"].startswith("MCP access "), listed
    assert all(row["revoked_at"] is not None for row in listed if row["id"] != done["id"]), listed
    assert fresh not in json.dumps(listed) and fresh not in json.dumps(call("GET", f"{ADMIN}/audit?limit=50", 200, cookie=cookie)[0])
    # The next one ends the one that was made, and nothing about the switch moves.
    again, _ = call("POST", f"{ADMIN}/revoke-all", 200, cookie=cookie, body={"remote_ok": False})
    assert again["revoked"] == 1 and again["secret"] != fresh, again
    assert call("GET", f"{ADMIN}/mcp-actions", 200, cookie=cookie)[0] == {"enabled": False}
    call("DELETE", f"{ADMIN}/tokens/{again['id']}", 204, cookie=cookie)


def routines(cookie, secret, pid, loaded):
    """A routine is saved by a person from a finished request; an AI can only look and ask for one run."""
    zero = "0" * 32
    for method, path, body in [
        ("GET", "/routines", None), ("POST", "/routines", {}), ("PUT", "/routines/global", {}), ("POST", "/routines/seen", None),
        ("PATCH", f"/routines/{zero}", {}), ("DELETE", f"/routines/{zero}", None),
        ("PUT", f"/routines/{zero}/variable", {}), ("PUT", f"/routines/{zero}/auto-run", {}),
    ]:
        call(method, ADMIN + path, 401, auth=secret, cookie=cookie, body=body)
        call(method, ADMIN + path, 401, auth=secret, body=body)
    empty, _ = call("GET", f"{ADMIN}/routines", 200, cookie=cookie)
    assert empty["global"] is False and empty["routines"] == [] and [g["name"] for g in empty["groups"]] == ["plan", "songs", "setlist"]
    none, _ = call("POST", f"{AGENT}/tools/list_routines", 200, auth=secret, body={"arguments": {}})
    assert none["routines"] == []
    made, _ = call("POST", f"{ADMIN}/routines", 201, cookie=cookie, body={"proposal_id": pid, "name": "Sunday service", "variable": ["plan"]})
    assert made["auto_run"] is False and made["variable"][0]["name"] == "plan" and len(made["confirm"]["digest"]) == 64
    call("PUT", f"{ADMIN}/routines/{made['id']}/auto-run", 409, cookie=cookie, body={"enabled": True})
    seen, _ = call("POST", f"{AGENT}/tools/list_routines", 200, auth=secret, body={"arguments": {}})
    assert seen["routines"][0]["needs"][0]["name"] == "plan" and seen["routines"][0]["auto_run"] is False
    # The person turns on Allow agentic routines (it is off by default); the checks below are about what a run does then.
    call("PUT", f"{ADMIN}/routines/global", 200, cookie=cookie, body={"enabled": True})
    call("POST", f"{AGENT}/tools/run_routine", 422, auth=secret, body={"arguments": {"routine_id": made["id"], "values": {"playlist_id": "x"}}})
    caps0, _ = call("POST", f"{AGENT}/tools/list_capabilities", 200, auth=secret, body={"arguments": {}})
    assert caps0["mcp_actions"] == "on" and caps0["habits"]["learning"] == "on" and isinstance(caps0["turn_on_hints"], list) and caps0["routines"]["agentic"] in ("on", "off"), caps0
    unknown, _ = call("POST", f"{AGENT}/tools/run_routine", 200, auth=secret, body={"arguments": {"routine_id": zero, "values": {}}})
    assert unknown["started"] is False
    # A run needs BOTH switches: Allow MCP actions (on here) and Allow agentic routines.
    call("PUT", f"{ADMIN}/routines/global", 200, cookie=cookie, body={"enabled": False})
    off, _ = call("POST", f"{AGENT}/tools/run_routine", 200, auth=secret, body={"arguments": {"routine_id": made["id"], "values": {"plan_id": loaded}}})
    assert off["started"] is False and off["agentic_routines"] == "off" and "Allow agentic routines" in off["message"], off
    call("PUT", f"{ADMIN}/routines/global", 200, cookie=cookie, body={"enabled": True})
    ran, _ = call("POST", f"{AGENT}/tools/run_routine", 200, auth=secret, body={"arguments": {"routine_id": made["id"], "values": {"plan_id": loaded}}})
    assert ran["status"] == "approved" and ran["ran_automatically"] is True and "how_to_approve" not in ran, ran
    for _ in range(100):
        shown, _ = call("GET", f"{ADMIN}/proposals/{ran['proposal_id']}", 200, cookie=cookie)
        if shown["status"] not in ("approved", "running"):
            break
        time.sleep(0.1)
    assert shown["status"] == "done", shown
    call("DELETE", f"{ADMIN}/routines/{made['id']}", 204, cookie=cookie)


def main():
    spec = json.loads((Path(__file__).resolve().parents[2] / "contract/openapi.json").read_text())
    documented = {path: set(methods) for path, methods in spec["paths"].items() if path.startswith(AGENT)}
    assert documented == {
        f"{AGENT}/tools": {"get"}, f"{AGENT}/tools/{{name}}": {"post"}, f"{AGENT}/whoami": {"get"}, f"{AGENT}/uploads": {"put"},
        f"{ADMIN}/tokens": {"get", "post"}, f"{ADMIN}/tokens/{{id}}": {"delete"}, f"{ADMIN}/audit": {"get"},
        f"{ADMIN}/bridge.mjs": {"get"},
        f"{ADMIN}/proposals": {"get"}, f"{ADMIN}/proposals/summary": {"get"}, f"{ADMIN}/proposals/{{id}}": {"get"},
        f"{ADMIN}/proposals/{{id}}/approve": {"post"}, f"{ADMIN}/proposals/{{id}}/reject": {"post"},
        f"{ADMIN}/proposals/{{id}}/undo": {"post"}, f"{ADMIN}/pause": {"post"}, f"{ADMIN}/revoke-all": {"post"},
        f"{ADMIN}/mcp-actions": {"get", "put"},
        f"{ADMIN}/habits": {"get", "delete"}, f"{ADMIN}/habits/learning": {"put"}, f"{ADMIN}/habits/{{id}}": {"delete"},
        f"{ADMIN}/preferences": {"get"}, f"{ADMIN}/preferences/{{key}}": {"put", "delete"},
        f"{ADMIN}/routines": {"get", "post"}, f"{ADMIN}/routines/global": {"put"}, f"{ADMIN}/routines/seen": {"post"},
        f"{ADMIN}/routines/{{id}}": {"patch", "delete"}, f"{ADMIN}/routines/{{id}}/variable": {"put"},
        f"{ADMIN}/routines/{{id}}/auto-run": {"put"},
        f"{ADMIN}/oauth": {"get"}, f"{ADMIN}/oauth/switch": {"put"}, f"{ADMIN}/oauth/redirect-allow": {"put"},
        f"{ADMIN}/oauth/requests/{{id}}": {"get"}, f"{ADMIN}/oauth/requests/{{id}}/decision": {"post"},
    }
    assert set(spec["paths"]["/mcp"]) == {"post", "get", "delete"}
    call("GET", f"{AGENT}/tools", 401)
    _, headers = call("POST", "/api/v1/dashboard-auth/login", 200, body={"pin": "1234"})
    cookie = headers["Set-Cookie"].split(";", 1)[0]
    created, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Contract", "scope": "read"}, cookie=cookie)
    secret = created["secret"]
    assert secret.startswith("spa_") and len(secret) == 47
    tools, _ = call("GET", f"{AGENT}/tools", 200, auth=secret)
    assert {"list_propresenter_library_songs", "get_propresenter_playlist_items", "get_playback_gap_report", "preview_add_songs_to_propresenter"} <= {t["name"] for t in tools}
    assert len(tools) == 41 and len({t["name"] for t in tools}) == len(tools)
    assert all(t["risk"] == "read" and t["input_schema"]["type"] == "object" for t in tools)
    identity, _ = call("GET", f"{AGENT}/whoami", 200, auth=secret)
    assert identity == {"name": "Contract", "scopes": ["read"]}
    answer, _ = call("POST", f"{AGENT}/tools/get_service_plan", 200, auth=secret, body={"arguments": {}})
    assert answer["configured"] and answer["songs"][0]["title"] == "Battle Belongs"
    call("GET", "/api/v1/state", 401, cookie=cookie, auth=secret)
    call("GET", f"{ADMIN}/tokens", 401, cookie=cookie, auth=secret)
    tokens, _ = call("GET", f"{ADMIN}/tokens", 200, cookie=cookie)
    assert len(tokens) == 1 and tokens[0]["id"] == created["id"]
    assert {"secret", "hash"}.isdisjoint(tokens[0])
    audit, _ = call("GET", f"{ADMIN}/audit?limit=1", 200, cookie=cookie)
    assert len(audit) == 1 and audit[0]["tool"] == "get_service_plan" and audit[0]["ok"]
    assert secret not in json.dumps((answer, tokens, audit))
    # "Read everything": the whole plan, the team, every connection and the Library Link, read scope only.
    names = {t["name"] for t in tools}
    assert {"get_planning_center_plan_details", "get_planning_center_team", "get_planning_center_song", "get_planning_center_song_arrangements", "list_playback_library_setlists",
            "get_playback_library_setlist", "list_playback_library_songs", "get_playback_library_song", "get_playback_library_access",
            "get_connection_details"} <= names
    whole, _ = call("POST", f"{AGENT}/tools/get_planning_center_plan_details", 200, auth=secret, body={"arguments": {}})
    assert whole["configured"] and whole["source"] == "demo" and whole["items"][0]["title"] == "Battle Belongs", whole
    members, _ = call("POST", f"{AGENT}/tools/get_planning_center_team", 200, auth=secret, body={"arguments": {}})
    assert members["configured"] and members["members"] == []
    call("POST", f"{AGENT}/tools/get_planning_center_plan_details", 400, auth=secret, body={"arguments": {"surprise": 1}})
    call("POST", f"{AGENT}/tools/get_planning_center_song", 200, auth=secret, body={"arguments": {"song_id": "1"}})
    new = "get_planning_center_song_arrangements"
    caps, _ = call("POST", f"{AGENT}/tools/list_capabilities", 200, auth=secret, body={"arguments": {}})
    assert new in next(c for c in caps["connections"] if c["name"] == "planning_center")["read_tools"]
    unset, _ = call("POST", f"{AGENT}/tools/{new}", 200, auth=secret, body={"arguments": {"song_id": "1"}})
    assert unset["configured"] is False and unset["reason"].startswith("Not set up:")
    call("POST", f"{AGENT}/tools/{new}", 422, auth=secret, body={"arguments": {"song_id": "1", "item_id": "2"}})
    for tool, arguments in (("list_playback_library_setlists", {}), ("get_playback_library_setlist", {"id": 1}), ("list_playback_library_songs", {}),
                            ("get_playback_library_song", {"id": 1}), ("get_playback_library_access", {})):
        unset, _ = call("POST", f"{AGENT}/tools/{tool}", 200, auth=secret, body={"arguments": arguments})
        assert unset["configured"] is False and unset["reason"].startswith("Not set up:"), (tool, unset)
    details, _ = call("POST", f"{AGENT}/tools/get_connection_details", 200, auth=secret, body={"arguments": {}})
    assert [c["name"] for c in details["connections"]][:3] == ["planning_center", "playback", "playback_library"] and len(details["connections"]) == 13
    assert all(v in ("set", "not set") for c in details["connections"] for v in c["saved_access"].values())
    call("POST", f"{AGENT}/tools/get_connection_details", 422, auth=secret, body={"arguments": {"name": "secrets"}})
    # VerseVision: what it can import and what it did; a demo StagePilot has no template yet, said in plain words.
    vv, _ = call("POST", f"{AGENT}/tools/get_versevision_status", 200, auth=secret, body={"arguments": {}})
    assert vv["configured"] is False and "template" in vv["message"] and "steps" in vv, vv
    vv_imports, _ = call("POST", f"{AGENT}/tools/list_versevision_imports", 200, auth=secret, body={"arguments": {}})
    assert vv_imports["imports"] == [], vv_imports
    call("POST", f"{AGENT}/tools/list_versevision_imports", 400, auth=secret, body={"arguments": {"limit": 99}})
    # Habits: a read token may ask what is usual (thin history is a normal answer) and list preferences, never write one.
    suggested, _ = call("POST", f"{AGENT}/tools/suggest_setup", 200, auth=secret, body={"arguments": {}})
    assert suggested["learning"] == "on" and suggested["candidates"] == [] and "Fewer than 3" in suggested["not_enough_history"]
    prefs, _ = call("POST", f"{AGENT}/tools/list_preferences", 200, auth=secret, body={"arguments": {}})
    assert prefs["preferences"] == []
    call("POST", f"{AGENT}/tools/remember_preference", 403, auth=secret, body={"arguments": {"key": "notes", "value": "x"}})
    call("GET", f"{ADMIN}/habits", 401, auth=secret)
    habits, _ = call("GET", f"{ADMIN}/habits", 200, cookie=cookie)
    assert habits["learning"] is True and habits["habits"] == []
    found, _ = call("POST", f"{AGENT}/tools/find_propresenter_songs", 200, auth=secret, body={"arguments": {"titles": ["Battle Belongs"]}})
    assert found["available"] is False and found["titles"] == []
    lengths, _ = call("POST", f"{AGENT}/tools/get_planning_center_lengths_status", 200, auth=secret, body={"arguments": {}})
    assert lengths["available"] is False and lengths["change_count"] == 0
    hello = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "contract", "version": "1"}}}
    call("POST", "/mcp", 401, body=hello)
    call("POST", "/mcp", 401, body=hello, cookie=cookie)
    call("GET", "/mcp", 405, auth=secret)
    answer, _ = call("POST", "/mcp", 200, body=hello, auth=secret)
    assert answer["result"]["serverInfo"]["name"] == "stagepilot" and secret not in json.dumps(answer)
    bridge, headers = call_text("GET", f"{ADMIN}/bridge.mjs", 200, cookie=cookie)
    assert bridge.startswith("#!/usr/bin/env node") and secret not in bridge
    assert headers["Content-Disposition"] == 'attachment; filename="stagepilot-mcp.mjs"'
    call("DELETE", f"{ADMIN}/tokens/{created['id']}", 204, cookie=cookie)
    call("GET", f"{AGENT}/whoami", 401, auth=secret)
    proposals(cookie)
    revoke_all(cookie)
    print(f"agent: {COUNT} HTTP checks passed")


if __name__ == "__main__":
    main()
