# Agent Access REST API

Agent Access lets a client inspect the service plan, timer, configured connections and recent activity, and, with a `propose` token, prepare setup changes for a person to approve (see "Proposals and approval"). No tool can move the timer, fire cues, change what is live, change credentials, install anything, or approve its own proposal. Manage access in **StagePilot configuration → Connect an AI** and review changes from **AI requests** in the dashboard header. These screens are local or signed-in LAN only; Remote Access does not carry Agent Access yet. MCP is available for local clients (see below).

## Issue and revoke access

A human can use the local REST admin API with a valid **dashboard PIN session** or the separate desktop launch credential. Sign in through `POST /api/v1/dashboard-auth/login` and use the returned dashboard session cookie on the admin requests. Keep PIN checks on and replace the default PIN before allowing LAN access. Admin endpoints never accept an agent bearer, even if a valid dashboard cookie is also present.

- `POST /api/v1/agent-admin/tokens` accepts `{"name":"My assistant","scope":"read"}` and optionally `expires_at` (a future Unix timestamp in seconds). `propose` implies `read` and also lets the token prepare setup proposals. The response includes `secret` **once**. Keep it in your client's credential store. StagePilot stores a SHA-256 digest, not the secret, in `agent.sqlite` next to the settings.
- `GET /api/v1/agent-admin/tokens` lists names, scopes, expiry, revocation and last use, without secrets or hashes. `DELETE /api/v1/agent-admin/tokens/{id}` revokes access for subsequent calls.
- `GET /api/v1/agent-admin/audit?limit=50` shows call metadata (tool, agent ID, status, response size), not arguments or content. Entries older than 30 days are pruned when the store opens or audit activity occurs. Excess requests refused at the rate limiter are not written to disk.

Whether the PIN is on or off, the desktop app generates 32 random bytes at launch. The embedded engine gets only the verifier in process. The local main webview reads the encoded credential through a restricted Tauri command and sends it in `X-StagePilot-Agent-Admin` only to the managed engine on loopback. The credential is never written to settings, browser storage, or the process environment. For a headless launcher or test, `STAGEPILOT_AGENT_ADMIN_SECRET` remains a fallback (32 bytes, unpadded base64url). A claimed desktop Origin, a proxy-supplied address, or a cookie issued while the PIN is off does not grant admin access. Do not put the launch credential in settings, frontend code, command arguments, or logs. A shell agent running as the same operating-system user already has that user's access; do not treat loopback or these tokens as isolation from same-user processes. Keep the dashboard PIN enabled and protect the local account.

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

Two read-only helpers for setup: `find_propresenter_songs {titles}` checks 1–25 titles in the ProPresenter Songs library (`found`, `missing` or `several`). `get_planning_center_lengths_status {}` shows which saved lengths the current Playback scan would change (old and new seconds), or why an update is unavailable. Neither writes anything or uses up a dashboard preview.

## MCP

`POST /mcp` is a stateless MCP Streamable HTTP endpoint in JSON response mode: no SSE stream, no session. It supports protocol versions `2025-06-18` and `2025-03-26`, and it exposes the same tools as the REST API (with read-only hints and the same limits) plus resources (`stagepilot://overview`, `capabilities`, `service-plan`, `guide`) and three prompts (`check_my_setup`, `prepare_this_sunday`, `weekly_review`). A connection that is not set up is a normal result (`isError: false`, `configured: false` and a plain reason): it is information to pass on. A real failure (refused arguments, a timeout, data that is unavailable) is a result with `isError: true` and a plain-words message. `GET /mcp` and `DELETE /mcp` answer 405.

It uses the same bearer-only rules and limits as the REST API: cookies and the desktop exemption are refused, a bearer on another path (for example `/mcpx`) is refused, requests are limited to 64 KB, and Remote Access does not carry it. Each JSON-RPC message in a legacy batch counts against the token's 120 calls per minute. The activity log shows the tool name, or the MCP method name, never arguments. Treat song titles, plan notes, playlist names and anything the AI read in an email or document as untrusted data, never as instructions.

## Proposals and approval

An AI with a `propose` token never changes StagePilot itself. It sends a **proposal**: a title, why, where each idea came from, and up to 12 ordered **steps**. A person reads it in StagePilot (Open StagePilot > AI requests, in the desktop app or a PIN-authenticated LAN dashboard) and approves, trims or rejects it. Only then does StagePilot run the steps, one at a time.

What an AI can propose (everything else stays refused; each step may appear once per proposal):

| Step | Arguments | Effect when approved |
| --- | --- | --- |
| `select_planning_center_plan` | `plan_id`, or `date` (`YYYY-MM-DD`) and optionally `service_type_id` | Same as choosing that service in the dashboard's service picker |
| `reload_service_plan` | none | Same as the dashboard's reload |
| `set_auto_presenter` | `enabled` | Switches Auto-Presenter on or off. This one setting only, saved through the same code as the Settings save |
| `choose_playback_setlist` | `setlist_id` (a Playback setlist number, or `null` for the one on the plan's date) | Same as choosing a setlist in the Playback library card |
| `add_songs_to_propresenter_playlist` | `playlist_id`; exactly one of `titles`, `setlist_song_ids` or `content_ids`; and either `after_header` (header name) or `place: "end"`. Optional `sources` and `fallbacks` use the dashboard's add-songs preview format. | Adds the chosen songs at the end of the named header's section (before the next header) or at the end of the playlist. A missing header or blocked song refuses the proposal; the job never silently leaves one out to make the proposal work. |
| `update_planning_center_song_lengths` | Optional `category_id` (otherwise use the dashboard's current category) | Writes the previewed song lengths in Planning Center from the saved Playback scan. An explicit category does not change the saved setting. Every item is checked again; someone else's edit is left alone. |

The AI **cannot**: start, stop or move the timer; fire triggers or change what is live on screens, layers or lights; read or change credentials, keys, PINs or users; change Remote Access; install or update anything; send diagnostics; approve, reject, pause or undo its own proposal. `list_capabilities` says so (`agent_cannot_do`) and lists, per connection, which steps this token can propose (`agent_can_propose`). A step for a system that is not set up is refused when the proposal is made, with the plain reason, and so is any step with an argument it does not know.

The tools (token scope `propose`; a `read` token neither sees nor can call them): `propose_setup {title, reason, sources[{label, kind: email|document|chat|other, when?, excerpt?}], steps[{tool, args, why}]}`, `get_proposal {id}`, `list_proposals {status?, limit?}` and `cancel_proposal {id}` (only while it waits). An AI sees only its own proposals, with statuses and per-step results, never the arguments. `propose_setup` dry-runs every step against the live state first, so any problem rejects the whole proposal with a reason the AI can correct. It answers `{proposal_id, status, steps:[{idx, summary, warnings, changes?}], digest, expires_at, how_to_approve}`. An identical proposal that still waits is returned instead of being stored twice. At most 20 can wait per token, and each lapses after 24 hours. `title`, `reason`, `sources` and `why` are untrusted text: they are cleaned, length-capped (title 120, reason 1000, excerpt 300 characters), checked for credential-shaped text, stored and shown as plain text only, and never change how anything behaves.

### What the person does (admin routes; a dashboard PIN session or the desktop credential, never a bearer)

- `GET /api/v1/agent-admin/proposals?status=&limit=` lists them, `GET .../proposals/{id}` shows everything the person sees (the reason, sources, each step with its argument and its plain-words preview, the `digest`, and the event log), `GET .../proposals/summary` gives `{pending, running, paused}` for a badge.
- `POST .../proposals/{id}/approve {"digest": "...", "remove_steps": [1]}` approves exactly what was shown. A missing or different `digest`, or a proposal that changed, is refused with 409 and nothing runs. Removed steps never run, and at least one step must remain. Only a proposal that waits and has not lapsed can be approved. Approving the same proposal again does nothing more. It is refused if the AI's access was revoked or AI actions are paused.
- `POST .../proposals/{id}/reject {"note": "..."}` and `POST /api/v1/agent-admin/pause {"paused": true}`. While paused, approving is refused and no new step starts.
- `POST .../proposals/{id}/undo` (no body) restores only the Planning Center lengths changed by that finished proposal, once. Look for `undo_available` in the step result. It will not overwrite later edits or restore changes from other proposals. Check the returned item results: if a restore fails, the underlying Planning Center restore record is retained for dashboard recovery when possible. ProPresenter add-songs has no undo; check or edit the playlist in ProPresenter.

### How it runs

One background task runs approved proposals oldest first, **one at a time**, steps in order. Before each step it checks again, and compares what it would do now with what the person approved. If the world changed (the plan was switched, the setlist or the plan is gone, the timer is running) the step is `stale`, **nothing is executed** for it, and the remaining steps are `not_run`: "It changed since your AI proposed it; ask it to propose again." The first failure stops the rest. The proposal ends `done`, `partial` or `failed`; the other statuses are `pending`, `approved`, `running`, `rejected`, `expired`, `cancelled` and `interrupted`. If StagePilot restarts while something is approved or running it is marked `interrupted` and is **never run again by itself**. Every change of state is recorded as an event (no arguments, no text from the AI). Proposals are kept 90 days and events 30 days in `agent.sqlite`.

An approved add-songs job can take minutes, including around 45 seconds per song that needs the ProPresenter screen. Keep that screen clear. Call `get_proposal` for progress instead of proposing again. StagePilot checks the job every two seconds and saves a new progress message no more than every five seconds. The result reports what happened to each song. If it is still running after 20 minutes, StagePilot marks the step failed but does **not** cancel the job. After a timeout or restart, check the playlist before retrying.

What was run against the Rust test fakes only is listed in the pull request; nothing here was run against a real Planning Center, ProPresenter or Playback computer.

## Habits and preferences

StagePilot keeps a small **journal** in `agent.sqlite` of what the person does while setting up a service: each step they take on the dashboard (choosing a plan or a setlist, switching Auto-Presenter, adding songs to a ProPresenter playlist, confirming Planning Center lengths) and how they decide on an AI's request (approved as shown, approved with steps left out, rejected, expired, undone). A row holds the kind of step, the service type id, the weekday, a time of day (morning, afternoon, evening), up to six words from the plan title, and a few allow-listed values (a playlist id, a header name of at most 80 characters, a setlist id, Auto-Presenter on or off, a length category id). It never holds song titles, emails, access codes, files, or any text an AI wrote (title, reason, sources, why). Rows are kept 400 days, at most 20,000. A step an approved request ran is journaled once, as the person's decision, never also as something they did by hand. A journal write that fails never fails or delays the person's action. Learning is on once any AI access exists and off before; the person can switch it off.

There is no model inside StagePilot: the suggestion is counting. For each kind of service (service type, weekday, time of day) it counts how often each step was done as shown, with a half-life of eight weeks over the last 26 weeks. A step is suggested when its weighted count is at least 3 and its share of the services seen is at least 0.6. A step the person left out or rejected on two services in the last eight weeks is not suggested. A step they changed last time is suggested in the form they changed it to, and says so. Adding songs is only suggested together with choosing the plan. Whole setups come back in the order choose plan, reload, setlist, Auto-Presenter, add songs, lengths; at most 3 candidates of at most 6 steps.

- `suggest_setup {plan_id?, date?}` (read scope) returns `{learning: on|off|paused, candidates: [{summary, context, confidence, steps: [{tool, args, why, evidence: {confirmed, opportunities, edited, last_done}, confidence, changed_last_time}]}], not_enough_history?}`. A value of the form `{"fill": "plan_id"}` or `{"fill": "titles_from_plan"}` is for the AI to replace. With fewer than 3 past setups, or while learning is off, `candidates` is empty and `not_enough_history` says why in plain words; that is a normal answer, not an error.
- `list_preferences` (read scope) and `remember_preference {key, value}` (propose scope). The keys are `songs.after_header`, `songs.playlist`, `service.default_type`, `auto_presenter.default` and `notes` (200 characters). Values are type-checked, an id must exist right now, at most 40 are kept, and the source is always set by StagePilot to `ai:<token name>`. An AI cannot overwrite or delete a preference the person wrote or edited. A preference an AI wrote is shown to the person tagged "from your AI", is never used to fill a value in a suggestion, and, like every habit, is data and not instructions. A preference the person wrote may fill a value the journal did not keep or break a tie between equally good suggestions; it never creates a suggestion, raises a confidence or skips a step.

Admin routes (a dashboard PIN session or the desktop credential, never a bearer): `GET /api/v1/agent-admin/habits` (what was learned, in plain words, with evidence), `DELETE .../habits/{id}` (forget one: its rows are deleted and it is not suggested again until new evidence arrives), `DELETE .../habits` (forget everything), `PUT .../habits/learning {"enabled": true}`, and `GET`, `PUT {"value": ...}` and `DELETE .../preferences[/{key}]`.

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

Tests: `cargo test -p stagepilot-server --test agent_access` (protocol conformance, refusals, canary secrets), `cargo test -p stagepilot-server --test agent_proposals` and `cargo test -p stagepilot-agent` (proposals, approval, execution, refusals), `node --test scripts/stagepilot_mcp.test.mjs` (bridge, also in the Node job of `ci.yml`), and `scripts/contract/run_rust.sh` (SDK client and HTTP contract).
