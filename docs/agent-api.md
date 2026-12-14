# Agent Access REST API

Agent Access lets a client inspect the service plan, timer, configured connections and recent activity. This stage is read-only: no tool can move the timer, fire cues, change settings, install anything, or create or approve a proposal. There is no MCP endpoint, dashboard management screen, or Remote Access support yet.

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
