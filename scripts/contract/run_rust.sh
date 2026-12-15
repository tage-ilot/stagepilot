#!/usr/bin/env bash
# Rust server: build it, start it in demo mode on a loopback port, replay the golden transcripts, stop it.
# Then the same for the "pco" profile (Planning Center and the control plane are a local mock).
# And the same for the "outputs" profile (fake MIDI, mock ProPresenter, dead-end OSC).
# And the same for the "remote" and "static" profiles (the trusted remote ingress is a second
# listener) and the "diagnostics" profile (uploads go to a mock control plane).
# And the OAuth client of the official MCP SDK against the remote listener (web AI apps).
# And the same for the "lightkey" profile (fake lightkey-api, dead-end OSC).
# Usage (repo root): scripts/contract/run_rust.sh [PORT]
# Keep the base port and everything derived from it below 32768 (Linux ephemeral range).
set -euo pipefail
cd "$(dirname "$0")/../.."
PORT="${1:-27313}"
PCO_PORT=$((PORT + 100))
OUT_PORT=$((PORT + 300))
OMOCK_PORT=$((PORT + 400))
REM_PORT=$((PORT + 500))
ING_PORT=$((PORT + 600))
DIAG_PORT=$((PORT + 700))
CTRL_PORT=$((PORT + 800))
LK_PORT=$((PORT + 900))
LKMOCK_PORT=$((PORT + 1000))
OAUTH_PORT=$((PORT + 1100))
OAUTH_ING_PORT=$((PORT + 1200))
MOCK_PORT=$((PORT + 200))
cargo build -p stagepilot-server
LOG="$(mktemp)"
PIDS=()
SCRATCH="$(mktemp -d)"
cleanup() { for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done; rm -rf "$LOG" "$SCRATCH"; }
trap cleanup EXIT

wait_for() {
  for _ in $(seq 1 60); do
    curl -sf "$1" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  echo "server did not become ready: $1" >&2
  cat "$LOG" >&2 || true
  return 1
}

./target/debug/stagepilot-server --demo --host 127.0.0.1 --port "$PORT" >"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$PORT/api/v1/health/live"
python3 scripts/contract/agent_profile.py "http://127.0.0.1:$PORT"
# The official MCP SDK client (pinned in tools/multitracks-cues; run `npm ci --prefix tools/multitracks-cues` first).
node scripts/contract/mcp_sdk_client.mjs "http://127.0.0.1:$PORT"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$PORT"

python3 scripts/contract/mock_pco.py "$MOCK_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$MOCK_PORT/__log"
./target/debug/stagepilot-server --contract-pco --pco-port "$MOCK_PORT" \
  --host 127.0.0.1 --port "$PCO_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$PCO_PORT/api/v1/health/live"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$PCO_PORT" \
  --profile pco --mock-url "http://127.0.0.1:$MOCK_PORT"

python3 scripts/contract/mock_propresenter.py "$OMOCK_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$OMOCK_PORT/__log"
./target/debug/stagepilot-server --contract-outputs --propresenter-port "$OMOCK_PORT" \
  --host 127.0.0.1 --port "$OUT_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$OUT_PORT/api/v1/health/live"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$OUT_PORT" \
  --profile outputs --mock-url "http://127.0.0.1:$OMOCK_PORT"

mkdir -p "$SCRATCH/remote" "$SCRATCH/diagnostics"
WEB="$PWD/scripts/contract/web"
./target/debug/stagepilot-server --contract-remote --remote-dir "$SCRATCH/remote" --web-root "$WEB" \
  --ingress-port "$ING_PORT" --host 127.0.0.1 --port "$REM_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$REM_PORT/api/v1/health/live"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$REM_PORT" \
  --profile remote --ingress-url "http://127.0.0.1:$ING_PORT"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$REM_PORT" --profile static

# Web AI apps over Remote Access: the official MCP SDK's OAuth client against the remote listener of a fresh
# instance (its own identity store). Loopback only; the switch is turned on by the script, as a person would.
mkdir -p "$SCRATCH/oauth"
./target/debug/stagepilot-server --contract-remote --remote-dir "$SCRATCH/oauth" --web-root "$WEB" \
  --ingress-port "$OAUTH_ING_PORT" --host 127.0.0.1 --port "$OAUTH_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$OAUTH_PORT/api/v1/health/live"
node scripts/contract/mcp_oauth_client.mjs "http://127.0.0.1:$OAUTH_PORT" "http://127.0.0.1:$OAUTH_ING_PORT"

python3 scripts/contract/mock_control.py "$CTRL_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$CTRL_PORT/__log"
./target/debug/stagepilot-server --contract-diagnostics --control-port "$CTRL_PORT" \
  --remote-dir "$SCRATCH/diagnostics" --host 127.0.0.1 --port "$DIAG_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$DIAG_PORT/api/v1/health/live"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$DIAG_PORT" \
  --profile diagnostics --mock-url "http://127.0.0.1:$CTRL_PORT"

python3 scripts/contract/mock_lightkey.py "$LKMOCK_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$LKMOCK_PORT/time"
./target/debug/stagepilot-server --contract-lightkey --lightkey-port "$LKMOCK_PORT" \
  --host 127.0.0.1 --port "$LK_PORT" >>"$LOG" 2>&1 &
PIDS+=($!)
wait_for "http://127.0.0.1:$LK_PORT/api/v1/health/live"
python3 scripts/contract/contract.py replay "http://127.0.0.1:$LK_PORT" \
  --profile lightkey --mock-url "http://127.0.0.1:$LKMOCK_PORT"
