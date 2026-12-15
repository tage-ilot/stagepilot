#!/usr/bin/env node
// The official MCP SDK's OAuth client (`auth()` / `OAuthClientProvider` / `StreamableHTTPClientTransport`) against
// the REMOTE listener of a headless contract instance, loopback only, no tunnel and no internet. The page the
// person would open is played by this script: it signs in as the remote Operator and decides with the CSRF token.
// Usage: node scripts/contract/mcp_oauth_client.mjs http://127.0.0.1:LAN_PORT http://127.0.0.1:INGRESS_PORT
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const lan = new URL(process.argv[2] ?? '');
const ingress = new URL(process.argv[3] ?? '');
assert.equal(lan.hostname, '127.0.0.1', 'loopback only');
assert.equal(ingress.hostname, '127.0.0.1', 'loopback only');
const ORIGIN = 'https://remote.contract.test'; // the configured public origin of the contract ingress
const MCP = `${ORIGIN}/mcp`;
const REDIRECT = 'http://127.0.0.1:8123/callback'; // an RFC 8252 loopback address (Claude Code's kind)
const require = createRequire(new URL('../../tools/multitracks-cues/package.json', import.meta.url));
const sdkRoot = fileURLToPath(new URL('../../tools/multitracks-cues/node_modules/@modelcontextprotocol/sdk/', import.meta.url));
const { Client } = await import(require.resolve('@modelcontextprotocol/sdk/client/index.js'));
const { StreamableHTTPClientTransport } = await import(require.resolve('@modelcontextprotocol/sdk/client/streamableHttp.js'));
const { UnauthorizedError } = await import(require.resolve('@modelcontextprotocol/sdk/client/auth.js'));
assert.equal(require(`${sdkRoot}package.json`).version, '1.30.0');

let checks = 0;
const ok = (value, message) => { assert.ok(value, message); checks += 1; };
const eq = (a, b, message) => { assert.deepEqual(a, b, message); checks += 1; };

// The app only knows the public address; this carries its requests to the local ingress port.
const toIngress = (input) => {
  const url = new URL(input instanceof Request ? input.url : input);
  return url.origin === ORIGIN ? new URL(url.pathname + url.search, ingress) : url;
};
const viaTunnel = (input, init) => fetch(toIngress(input), { ...init, redirect: 'manual' });

// ---- the person's side: LAN switch, remote Operator sign-in ----------------------------------------------------
const json = { 'content-type': 'application/json' };
const remoteHeader = { 'x-stagepilot-remote': '1' };
async function lanCall(method, path, body, headers = {}) {
  const response = await fetch(new URL(path, lan), { method, headers: { ...json, ...headers, ...(cookieLan ? { cookie: cookieLan } : {}) }, body: body === undefined ? undefined : JSON.stringify(body) });
  return { status: response.status, body: await response.json().catch(() => null) };
}
let cookieLan = '';
const pin = await fetch(new URL('/api/v1/dashboard-auth/login', lan), { method: 'POST', headers: json, body: JSON.stringify({ pin: '1234' }) });
eq(pin.status, 200);
cookieLan = pin.headers.get('set-cookie').split(';', 1)[0];
const EMAIL = 'operator@example.test';
const PASSWORD = 'a-long-operator-password';
eq((await lanCall('POST', '/api/v1/remote-access/bootstrap', { email: EMAIL, password: PASSWORD }, remoteHeader)).status, 201);
eq((await lanCall('POST', '/api/v1/remote-access/enable', undefined, remoteHeader)).status, 200);

// Off by default: the doors do not exist yet.
const closed = await fetch(toIngress(`${ORIGIN}/mcp`), { method: 'POST', headers: { ...json, origin: ORIGIN }, body: '{}' });
eq(closed.status, 404);
eq((await fetch(toIngress(`${ORIGIN}/oauth/register`), { method: 'POST', headers: { ...json, origin: ORIGIN }, body: '{}' })).status, 401);
eq((await lanCall('PUT', '/api/v1/agent-admin/oauth/switch', { enabled: true })).status, 200);

const login = await fetch(toIngress(`${ORIGIN}/api/v1/remote-auth/login`), {
  method: 'POST', headers: { ...json, origin: ORIGIN, 'x-stagepilot-remote': '1' }, body: JSON.stringify({ email: EMAIL, password: PASSWORD }),
});
eq(login.status, 200);
const operatorCookie = login.headers.get('set-cookie').split(';', 1)[0];
const access = await (await fetch(toIngress(`${ORIGIN}/api/v1/access`), { headers: { cookie: operatorCookie } })).json();
ok(access.authenticated && access.csrf_token, 'the Operator is signed in');
const operator = (method, path, body) => fetch(toIngress(`${ORIGIN}${path}`), {
  method, headers: { ...json, origin: ORIGIN, cookie: operatorCookie, 'x-csrf-token': access.csrf_token }, body: body === undefined ? undefined : JSON.stringify(body),
});

// ---- the app's side: the SDK -----------------------------------------------------------------------------------
class Provider {
  constructor(label) { this.label = label; this._tokens = undefined; this._client = undefined; this._verifier = undefined; this.authUrl = undefined; this.stateValue = `state-${label}-${Math.random().toString(16).slice(2)}`; }
  get redirectUrl() { return REDIRECT; }
  get clientMetadata() {
    return { client_name: `MCP SDK OAuth contract ${this.label}`, redirect_uris: [REDIRECT], grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'], token_endpoint_auth_method: 'none' };
  }
  state() { return this.stateValue; }
  clientInformation() { return this._client; }
  saveClientInformation(info) { this._client = info; }
  tokens() { return this._tokens; }
  saveTokens(tokens) { this._tokens = tokens; }
  redirectToAuthorization(url) { this.authUrl = url; }
  saveCodeVerifier(verifier) { this._verifier = verifier; }
  codeVerifier() { return this._verifier; }
}

const connectOptions = (provider) => ({ authProvider: provider, fetch: viaTunnel });
async function open(provider) {
  const client = new Client({ name: 'stagepilot-oauth-contract', version: '1' });
  const transport = new StreamableHTTPClientTransport(new URL(MCP), connectOptions(provider));
  await client.connect(transport);
  return { client, transport };
}

/** One whole connection: 401, discovery, registration, authorize, the person says yes, token. */
async function connectApp(label, scope) {
  const provider = new Provider(label);
  const first = new Client({ name: 'stagepilot-oauth-contract', version: '1' });
  const transport = new StreamableHTTPClientTransport(new URL(MCP), connectOptions(provider));
  await assert.rejects(() => first.connect(transport), UnauthorizedError);
  checks += 1;
  const url = provider.authUrl;
  ok(url, 'the SDK found the authorization server and asked to open the browser');
  eq(url.origin, ORIGIN);
  eq(url.pathname, '/oauth/authorize');
  eq(url.searchParams.get('code_challenge_method'), 'S256');
  eq(url.searchParams.get('resource'), MCP);
  eq(url.searchParams.get('redirect_uri'), REDIRECT);
  eq(url.searchParams.get('state'), provider.stateValue);
  eq(url.searchParams.get('client_id'), provider.clientInformation().client_id);
  ok(!('client_secret' in provider.clientInformation()), 'no client secret is ever issued');
  // The browser follows the authorization address and lands on the consent address.
  const landed = await viaTunnel(url.toString());
  eq(landed.status, 302);
  const connect = landed.headers.get('location');
  ok(/^\/\?connect=[0-9a-f]{32}$/.test(connect), connect);
  const id = connect.slice('/?connect='.length);
  const view = await (await operator('GET', `/api/v1/agent-admin/oauth/requests/${id}`)).json();
  eq([view.client_name, view.redirect_host, view.known_app, view.unfamiliar], [`MCP SDK OAuth contract ${label}`, '127.0.0.1', null, true]);
  const decided = await operator('POST', `/api/v1/agent-admin/oauth/requests/${id}/decision`, { allow: true, scope });
  eq(decided.status, 200);
  const back = new URL((await decided.json()).redirect);
  eq(`${back.origin}${back.pathname}`, REDIRECT);
  eq(back.searchParams.get('state'), provider.stateValue);
  eq(back.searchParams.get('iss'), ORIGIN);
  await transport.finishAuth(back.searchParams.get('code'));
  const tokens = provider.tokens();
  ok(tokens.access_token.startsWith('spa_') && tokens.refresh_token && tokens.expires_in === 3600, 'tokens saved');
  const session = await open(provider);
  return { provider, ...session };
}

try {
  // The unauthenticated call is a real 401 with the pointer to the metadata (a header on a 200 would be ignored).
  const challenge = await fetch(toIngress(MCP), { method: 'POST', headers: { ...json, accept: 'application/json, text/event-stream' }, body: '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' });
  eq(challenge.status, 401);
  eq(challenge.headers.get('www-authenticate'), `Bearer resource_metadata="${ORIGIN}/.well-known/oauth-protected-resource"`);

  // First connection: the full flow, tools, a read tool, refresh, rotation, then cut off from the phone.
  const one = await connectApp('one', 'propose');
  eq(one.client.getServerVersion().name, 'stagepilot');
  const { tools } = await one.client.listTools();
  ok(tools.some((tool) => tool.name === 'propose_setup') && tools.some((tool) => tool.name === 'get_overview'), 'propose scope lists both kinds');
  const overview = await one.client.callTool({ name: 'get_overview', arguments: {} });
  eq(overview.isError, false);
  const before = one.provider.tokens();
  // Force the access token to be useless (as when it expires): the SDK refreshes on the 401.
  one.provider.saveTokens({ ...before, access_token: `spa_${'A'.repeat(43)}` });
  const plan = await one.client.callTool({ name: 'get_service_plan', arguments: {} });
  eq(plan.isError, false);
  const after = one.provider.tokens();
  ok(after.refresh_token && after.refresh_token !== before.refresh_token, 'the refresh token was rotated');
  ok(after.access_token !== before.access_token && after.access_token.startsWith('spa_'), 'a new access token');
  // The person cuts the app off from the phone: the next call is a 401.
  const listed = await (await operator('GET', '/api/v1/agent-admin/tokens')).json();
  const mine = listed.find((row) => row.source === 'oauth' && row.client_name === 'MCP SDK OAuth contract one');
  ok(mine && mine.remote_ok === true && mine.revoked_at === null);
  eq((await operator('DELETE', `/api/v1/agent-admin/tokens/${mine.id}`)).status, 204);
  const dead = await fetch(toIngress(MCP), { method: 'POST', headers: { ...json, authorization: `Bearer ${after.access_token}` }, body: '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' });
  eq(dead.status, 401);
  eq(dead.headers.get('www-authenticate'), `Bearer error="invalid_token", resource_metadata="${ORIGIN}/.well-known/oauth-protected-resource"`);
  const form = (fields) => ({ method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams(fields).toString() });
  const refreshed = await fetch(toIngress(`${ORIGIN}/oauth/token`), form({ grant_type: 'refresh_token', client_id: one.provider.clientInformation().client_id, refresh_token: after.refresh_token }));
  eq(refreshed.status, 400);
  eq((await refreshed.json()).error, 'invalid_grant');

  // Second connection, read only. An old refresh token coming back: right after a lost answer (within 10 seconds, the new
  // one not used yet) it is refused but the connection stays; once the new one was used it ends the whole family.
  const two = await connectApp('two', 'read');
  const names = (await two.client.listTools()).tools.map((tool) => tool.name);
  ok(!names.includes('propose_setup') && names.includes('get_overview'), 'a read connection never lists a propose tool');
  const firstTokens = two.provider.tokens();
  two.provider.saveTokens({ ...firstTokens, access_token: `spa_${'B'.repeat(43)}` });
  eq((await two.client.callTool({ name: 'get_overview', arguments: {} })).isError, false);
  const rotated = two.provider.tokens();
  const clientId = two.provider.clientInformation().client_id;
  const listTools = (access, id) => fetch(toIngress(MCP), { method: 'POST', headers: { ...json, authorization: `Bearer ${access}` }, body: `{"jsonrpc":"2.0","id":${id},"method":"tools/list"}` });
  const retry = await fetch(toIngress(`${ORIGIN}/oauth/token`), form({ grant_type: 'refresh_token', client_id: clientId, refresh_token: firstTokens.refresh_token }));
  eq(retry.status, 400);
  eq((await retry.json()).error, 'invalid_grant');
  eq((await listTools(rotated.access_token, 3)).status, 200);
  const next = await fetch(toIngress(`${ORIGIN}/oauth/token`), form({ grant_type: 'refresh_token', client_id: clientId, refresh_token: rotated.refresh_token }));
  eq(next.status, 200);
  const newest = await next.json();
  const replay = await fetch(toIngress(`${ORIGIN}/oauth/token`), form({ grant_type: 'refresh_token', client_id: clientId, refresh_token: firstTokens.refresh_token }));
  eq(replay.status, 400);
  eq((await replay.json()).error, 'invalid_grant');
  eq((await listTools(newest.access_token, 4)).status, 401);
  eq((await (await fetch(toIngress(`${ORIGIN}/oauth/token`), form({ grant_type: 'refresh_token', client_id: clientId, refresh_token: newest.refresh_token }))).json()).error, 'invalid_grant');
  console.log(`mcp oauth: ${checks} checks passed (official SDK 1.30.0 against the remote listener)`);
} finally {
  await lanCall('PUT', '/api/v1/agent-admin/oauth/switch', { enabled: false }).catch(() => undefined);
}
