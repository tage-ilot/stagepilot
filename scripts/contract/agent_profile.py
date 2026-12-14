#!/usr/bin/env python3
"""Rust-only HTTP contract for Agent Access; the Python golden has no agent API."""

import json
import sys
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


def call(method, path, expected, *, body=None, auth=None, cookie=None):
    global COUNT
    headers = {}
    if auth:
        headers["Authorization"] = f"Bearer {auth}"
    if cookie:
        headers["Cookie"] = cookie
    if body is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(
        BASE + path, headers=headers, method=method,
        data=None if body is None else json.dumps(body).encode(),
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


def main():
    spec = json.loads((Path(__file__).resolve().parents[2] / "contract/openapi.json").read_text())
    documented = {path: set(methods) for path, methods in spec["paths"].items() if path.startswith(AGENT)}
    assert documented == {
        f"{AGENT}/tools": {"get"}, f"{AGENT}/tools/{{name}}": {"post"}, f"{AGENT}/whoami": {"get"},
        f"{ADMIN}/tokens": {"get", "post"}, f"{ADMIN}/tokens/{{id}}": {"delete"}, f"{ADMIN}/audit": {"get"},
        f"{ADMIN}/bridge.mjs": {"get"},
    }
    assert set(spec["paths"]["/mcp"]) == {"post", "get", "delete"}
    call("GET", f"{AGENT}/tools", 401)
    _, headers = call("POST", "/api/v1/dashboard-auth/login", 200, body={"pin": "1234"})
    cookie = headers["Set-Cookie"].split(";", 1)[0]
    created, _ = call("POST", f"{ADMIN}/tokens", 201, body={"name": "Contract", "scope": "read"}, cookie=cookie)
    secret = created["secret"]
    assert secret.startswith("spa_") and len(secret) == 47
    tools, _ = call("GET", f"{AGENT}/tools", 200, auth=secret)
    assert len(tools) == 13 and len({t["name"] for t in tools}) == len(tools)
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
    print(f"agent: {COUNT} HTTP checks passed")


if __name__ == "__main__":
    main()
