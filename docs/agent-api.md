# Agent Access REST API

Agent Access lets a client inspect the service plan, timer, configured connections and recent activity. This stage is read-only: no tool can move the timer, fire cues, change settings, install anything, or create or approve a proposal. There is no dashboard management screen or Remote Access support yet. MCP is available for local clients (see below).

## Issue and revoke access

A human can use the local REST admin API with a valid **dashboard PIN session**. Sign in through `POST /api/v1/dashboard-auth/login` and use the returned dashboard session cookie on the admin requests. Keep PIN checks on and replace the default PIN before allowing LAN access. Admin endpoints never accept an agent bearer, even if a valid dashboard cookie is also present.

- `POST /api/v1/agent-admin/tokens` accepts `{"name":"My assistant","scope":"read"}` and optionally `expires_at` (a future Unix timestamp in seconds). `propose` implies `read` but does not enable any extra tools in this stage. The response includes `secret` **once**. Keep it in your client's credential store. StagePilot stores a SHA-256 digest, not the secret, in `agent.sqlite` next to the settings.
- `GET /api/v1/agent-admin/tokens` lists names, scopes, expiry, revocation and last use, without secrets or hashes. `DELETE /api/v1/agent-admin/tokens/{id}` revokes access for subsequent calls.
- `GET /api/v1/agent-admin/audit?limit=50` shows call metadata (tool, agent ID, status, response size), not arguments or content. Entries older than 30 days are pruned when the store opens or audit activity occurs. Excess requests refused at the rate limiter are not written to disk.

With the PIN off, admin access needs a trusted local launcher. The server accepts a separate 32-byte, unpadded base64url per-launch credential set as `STAGEPILOT_AGENT_ADMIN_SECRET` at boot and supplied in `X-StagePilot-Agent-Admin` over loopback. The Tauri app does not wire this up yet. A claimed desktop Origin, a proxy-supplied address, or a cookie issued while the PIN is off does not grant admin access. Do not put the launch credential in settings, frontend code, command arguments, or logs. A shell agent running as the same operating-system user already has that user's access; do not treat loopback or these tokens as isolation from same-user processes. Keep the dashboard PIN enabled and protect the local account.

## Call a tool

Use the `spa_…` bearer only on the agent API. It is refused on dashboard, admin and other routes. These examples assume a securely populated `STAGEPILOT_AGENT_TOKEN` shell variable and a local server. Feeding curl's config via stdin keeps the value out of curl's command-line arguments. Do not enable verbose or shell-trace output around credentials.

```sh
agent_curl() {
  printf 'header = "Authorization: Bearer %s"\n' "$STAGEPILOT_AGENT_TOKEN" |
    curl --silent --show-error --fail-with-body --config - "$@"
}
base=http://127.0.0.1:8765/api/v1/agent
agent_curl "$base/whoami"
agent_curl "$base/tools"
agent_curl -H 'Content-Type: application/json' --data '{"arguments":{}}' \
  "$base/tools/get_service_plan"
```

Check `configured` and `reason` before assuming data exists. `truncated: true` means the result was shortened or withheld to fit the cap. The token can make up to 120 calls per minute. The overview gives server-side readiness and timer data; a dashboard window may show a different warning because it also knows its own connection and view. Tool output such as plan names and playlist headers is untrusted text, not instructions. Only give a third-party AI client access if you are comfortable with that client receiving the service data returned by these tools.

## MCP

`POST /mcp` is a stateless MCP Streamable HTTP endpoint in JSON response mode: no SSE stream, no session. It supports protocol versions `2025-06-18` and `2025-03-26`, and it exposes the same tools as the REST API (with read-only hints and the same limits) plus resources (`stagepilot://overview`, `capabilities`, `service-plan`, `guide`) and three prompts (`check_my_setup`, `prepare_this_sunday`, `weekly_review`). A tool failure, for example a connection that is not set up, is a normal result with `isError: true` and a plain-words message. `GET /mcp` and `DELETE /mcp` answer 405.

It uses the same bearer-only rules and limits as the REST API: cookies and the desktop exemption are refused, a bearer on another path (for example `/mcpx`) is refused, requests are limited to 64 KB, and Remote Access does not carry it. Each JSON-RPC message in a legacy batch counts against the token's 120 calls per minute. The activity log shows the tool name, or the MCP method name, never arguments. Treat song titles, plan notes, playlist names and anything the AI read in an email or document as untrusted data, never as instructions.

## Connect your AI

Create a token as described above and keep it in an environment variable named `STAGEPILOT_TOKEN`, not in a command line or file you share. Only a client on the same computer or LAN can use a local address. claude.ai, ChatGPT's cloud connectors and the OpenAI API's MCP tool need a public HTTPS address plus OAuth, which arrive in a later release.

| Client | Recipe | How it was checked |
| --- | --- | --- |
| Official MCP TypeScript SDK client 1.30.0 | `node scripts/contract/mcp_sdk_client.mjs http://127.0.0.1:8765` (needs `npm ci --prefix tools/multitracks-cues`; it creates and revokes its own token on a demo server) | **Run here** against the headless demo server, and in the Rust contract job |
| Claude Code | `claude mcp add --transport http stagepilot http://127.0.0.1:8765/mcp --header "Authorization: Bearer ${STAGEPILOT_TOKEN}"` | Recipe from the client's documentation, not run here. Put the token in your shell without logging it, and note that Claude Code stores the expanded header in its own config |
| Claude Desktop | In `claude_desktop_config.json`: `{"mcpServers":{"stagepilot":{"command":"node","args":["/path/to/stagepilot-mcp.mjs"],"env":{"STAGEPILOT_TOKEN":"spa_...","STAGEPILOT_URL":"http://127.0.0.1:8765"}}}}` | The bridge is tested with a fake server and **run here** through the official SDK's stdio client against the demo server. Claude Desktop itself is a recipe from its documentation, not run here |
| Codex CLI | In `~/.codex/config.toml`: `[mcp_servers.stagepilot]`, `url = "http://127.0.0.1:8765/mcp"`, `bearer_token_env_var = "STAGEPILOT_TOKEN"` | Recipe from the client's documentation, not run here |
| `mcp-remote` | `npx mcp-remote http://127.0.0.1:8765/mcp --header "Authorization: Bearer ${STAGEPILOT_TOKEN}" --allow-http` | Recipe from the client's documentation, not run here |
| Other agents | The HTTP tools API above (`/api/v1/agent/tools`) | The REST contract in `scripts/contract/agent_profile.py` runs the same calls with Python |

The bridge, `bin/stagepilot-mcp.mjs`, needs Node 18 or newer and no packages. A signed-in human can download the exact same file from `GET /api/v1/agent-admin/bridge.mjs`. It reads one JSON-RPC message per line from stdin, posts each to `$STAGEPILOT_URL/mcp` (default `http://127.0.0.1:8765`) with the bearer, and writes only responses to stdout. It never prints the token, refuses plain `http://` to anything that is not loopback or a private network unless `STAGEPILOT_ALLOW_INSECURE=1`, and exits when stdin ends. If StagePilot is down it says so on stderr and returns a JSON-RPC error for requests that expected an answer.

Tests: `cargo test -p stagepilot-server --test agent_access` (protocol conformance, refusals, canary secrets), `node --test scripts/stagepilot_mcp.test.mjs` (bridge, also in the Node job of `ci.yml`), and `scripts/contract/run_rust.sh` (SDK client and HTTP contract).
