#!/usr/bin/env node
// Dependency-free Node 18+ bridge: newline JSON-RPC over stdin/stdout, HTTP to StagePilot.
import { isIP } from 'node:net';
import process from 'node:process';

const MAX_LINE = 64 * 1024;
const MAX_REPLY = 16 * 1024 * 1024;
const LEGACY = '2025-03-26';
const CURRENT = '2025-06-18';
const token = process.env.STAGEPILOT_TOKEN;
let protocol;

function privateHost(host) {
  if (host === 'localhost' || host === '[::1]') return true;
  if (host.startsWith('[')) return /^\[f[cd][0-9a-f]{2}:/i.test(host); // IPv6 unique local
  if (isIP(host) !== 4) return false;
  const [a, b] = host.split('.').map(Number);
  return a === 127 || a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
}

function endpoint() {
  let url;
  try {
    url = new URL(process.env.STAGEPILOT_URL ?? 'http://127.0.0.1:8765');
  } catch {
    throw new Error('STAGEPILOT_URL must be a valid StagePilot base URL.');
  }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password ||
      url.search || url.hash || url.pathname !== '/' || url.origin.includes(token)) {
    throw new Error('STAGEPILOT_URL must be an HTTP(S) base URL without credentials, path, query, or fragment.');
  }
  if (url.protocol === 'http:' && !privateHost(url.hostname) && process.env.STAGEPILOT_ALLOW_INSECURE !== '1') {
    throw new Error('StagePilot bridge refuses plain HTTP outside loopback or a private IP. Use HTTPS.');
  }
  return new URL('/mcp', url);
}

function write(value) {
  const line = JSON.stringify(value);
  if (line.includes(token)) return false;
  process.stdout.write(`${line}\n`);
  return true;
}

function error(id, code, message) {
  return { jsonrpc: '2.0', id, error: { code, message } };
}

function requestId(value) {
  const id = value?.id;
  if (typeof id === 'string' && id.length <= 128 && !id.includes(token)) return id;
  return Number.isInteger(id) ? id : null;
}

function failure(message, rpc, code = -32000) {
  process.stderr.write(`${message}\n`);
  const hasId = (item) => item && Object.hasOwn(item, 'id');
  if (Array.isArray(rpc)) {
    const replies = rpc.filter(hasId).map((item) => error(requestId(item), code, message));
    if (replies.length) write(replies);
  } else if (rpc === undefined || hasId(rpc)) {
    write(error(requestId(rpc), code, message));
  }
}

function httpError(status) {
  if (status === 401) return 'StagePilot refused the token (HTTP 401). Check or replace it in the app.';
  if (status === 429) return 'StagePilot is rate limiting this client (HTTP 429). Wait and retry.';
  if (status >= 500) return `StagePilot is temporarily unavailable (HTTP ${status}).`;
  return `StagePilot refused the MCP request (HTTP ${status}).`;
}

async function responseJson(response) {
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body ?? []) {
    size += chunk.length;
    if (size > MAX_REPLY) throw new Error('oversized reply');
    chunks.push(chunk);
  }
  return JSON.parse(Buffer.concat(chunks, size).toString('utf8'));
}

async function forward(line, url) {
  let rpc;
  try {
    rpc = JSON.parse(line.toString('utf8'));
  } catch {
    return failure('Invalid JSON from the MCP client.', undefined, -32700);
  }
  const headers = {
    authorization: `Bearer ${token}`,
    'content-type': 'application/json',
    accept: 'application/json, text/event-stream',
    ...(protocol ? { 'mcp-protocol-version': protocol } : {}),
  };
  let response;
  try {
    response = await fetch(url, { method: 'POST', headers, body: line, redirect: 'error', signal: AbortSignal.timeout(12_000) });
  } catch {
    return failure(`StagePilot is not reachable at ${url.origin}, is the app running?`, rpc);
  }
  if (response.status === 202) return;
  if (!response.ok) {
    await response.body?.cancel().catch(() => {});
    return failure(httpError(response.status), rpc);
  }
  try {
    const reply = await responseJson(response);
    if (rpc?.method === 'initialize' && reply?.id === rpc.id &&
        [LEGACY, CURRENT].includes(reply?.result?.protocolVersion)) {
      protocol = reply.result.protocolVersion;
    }
    if (!write(reply)) return failure('StagePilot returned an unsafe MCP response.', rpc);
  } catch {
    return failure('StagePilot returned an invalid MCP response.', rpc);
  }
}

// Bound memory even when a subprocess sends a large line without a newline. Process messages
// in order, so initialized notifications cannot overtake initialize. EOF drains the last line.
async function run(url) {
  let parts = [];
  let used = 0;
  let discard = false;
  async function finish() {
    if (discard) failure('MCP message exceeds the 64 KB limit.', undefined, -32600);
    else if (used) {
      const line = Buffer.concat(parts, used);
      if (line.toString('utf8').trim()) await forward(line, url);
    }
    parts = [];
    used = 0;
    discard = false;
  }
  for await (const chunk of process.stdin) {
    for (let start = 0; start < chunk.length;) {
      const newline = chunk.indexOf(10, start);
      const end = newline < 0 ? chunk.length : newline;
      used += end - start;
      if (!discard && used > MAX_LINE) {
        discard = true;
        parts = [];
      }
      if (!discard && end > start) parts.push(chunk.subarray(start, end));
      if (newline >= 0) await finish();
      start = end + 1;
    }
  }
  await finish();
}

if (!/^spa_[A-Za-z0-9_-]{43}$/.test(token ?? '')) {
  process.stderr.write('Set STAGEPILOT_TOKEN to an Agent Access token from the StagePilot app.\n');
  process.exitCode = 1;
} else {
  let url;
  try {
    url = endpoint();
  } catch (error) {
    process.stderr.write(`${error.message}\n`); // endpoint() exposes only constant messages
    process.exitCode = 1;
  }
  if (url) await run(url).catch(() => {
    process.stderr.write('StagePilot bridge could not read MCP input.\n');
    process.exitCode = 1;
  });
}
