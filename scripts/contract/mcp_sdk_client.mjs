#!/usr/bin/env node
// One run of the official MCP SDK client against a real headless demo server (loopback only).
// Usage: node scripts/contract/mcp_sdk_client.mjs http://127.0.0.1:PORT
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const base = new URL(process.argv[2] ?? '');
assert.equal(base.hostname, '127.0.0.1', 'loopback demo only');
// Reuse the SDK pinned for the MultiTracks tool; this repo adds no dependency for it.
const require = createRequire(new URL('../../tools/multitracks-cues/package.json', import.meta.url));
const sdkRoot = fileURLToPath(new URL('../../tools/multitracks-cues/node_modules/@modelcontextprotocol/sdk/', import.meta.url));
const { Client } = await import(require.resolve('@modelcontextprotocol/sdk/client/index.js'));
const { StreamableHTTPClientTransport } = await import(require.resolve('@modelcontextprotocol/sdk/client/streamableHttp.js'));
const { StdioClientTransport } = await import(require.resolve('@modelcontextprotocol/sdk/client/stdio.js'));
const sdkVersion = require(`${sdkRoot}package.json`).version;
assert.equal(sdkVersion, '1.30.0');

const login = await fetch(new URL('/api/v1/dashboard-auth/login', base), {
  method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ pin: '1234' }),
});
assert.equal(login.status, 200);
const cookie = login.headers.get('set-cookie').split(';', 1)[0];
const created = await fetch(new URL('/api/v1/agent-admin/tokens', base), {
  method: 'POST', headers: { 'content-type': 'application/json', cookie },
  body: JSON.stringify({ name: 'MCP SDK contract', scope: 'read' }),
});
assert.equal(created.status, 201);
const { id, secret } = await created.json();

async function connect(token) {
  const client = new Client({ name: 'stagepilot-sdk-contract', version: '1' });
  const transport = new StreamableHTTPClientTransport(new URL('/mcp', base), {
    requestInit: { headers: { Authorization: `Bearer ${token}` } },
  });
  await client.connect(transport);
  return { client, transport };
}

let checks = 0;
const seen = [];
try {
  const { client, transport } = await connect(secret);
  assert.equal(client.getServerVersion().name, 'stagepilot');
  assert.match(client.getInstructions(), /untrusted data/);
  assert.match(client.getInstructions(), /get_planning_center_song_arrangements/);
  assert.ok(client.getServerCapabilities().tools && client.getServerCapabilities().resources && client.getServerCapabilities().prompts);
  assert.equal(transport.sessionId, undefined);
  await client.ping();
  const { tools } = await client.listTools();
  assert.equal(tools.length, 42);
  const plan = await client.callTool({ name: 'get_service_plan', arguments: {} });
  for (const tool of tools) {
    assert.equal(tool.annotations.readOnlyHint, true);
    assert.equal(tool.annotations.destructiveHint, false);
    const args = { list_presentation_slides: { presentation: 'Fixture' }, find_propresenter_songs: { titles: ['Battle Belongs'] }, get_playback_library_setlist: { id: 1 },
      get_playback_library_song: { id: 1 }, get_planning_center_song: { song_id: '1' },
      get_planning_center_song_arrangements: { song_id: '1' },
      get_playback_gap_report: { expected_date: plan.structuredContent.plan.date },
      get_propresenter_playlist_items: { playlist_id: 'example' },
      preview_add_songs_to_propresenter: { playlist_id: 'example', titles: ['Battle Belongs'], place: 'end' } }[tool.name] ?? {};
    const result = await client.callTool({ name: tool.name, arguments: args });
    if (tool.name === 'get_planning_center_song_arrangements') {
      assert.equal(result.isError, false);
      assert.equal(result.structuredContent.configured, false);
    }
    if (tool.name === 'find_propresenter_songs') {
      assert.equal(result.isError, false);
      assert.deepEqual(result.structuredContent.titles, []);
    }
    if (tool.name === 'get_playback_gap_report') {
      assert.equal(result.isError, false);
      assert.equal(result.structuredContent.songs[0].title, 'Battle Belongs');
    }
    assert.equal(result.content.length, 1);
    assert.equal(result.content[0].type, 'text');
    assert.deepEqual(JSON.parse(result.content[0].text), result.structuredContent);
    assert.equal(typeof result.isError, 'boolean');
    seen.push(JSON.stringify(result));
    checks += 1;
  }
  assert.equal(plan.isError, false);
  assert.equal(plan.structuredContent.songs[0].title, 'Battle Belongs');
  const bad = await client.callTool({ name: 'get_overview', arguments: { unexpected: 1 } });
  assert.equal(bad.isError, true);
  const resources = (await client.listResources()).resources.map((r) => r.uri).sort();
  assert.deepEqual(resources, ['stagepilot://capabilities', 'stagepilot://guide', 'stagepilot://overview', 'stagepilot://service-plan']);
  for (const uri of resources) {
    const { contents } = await client.readResource({ uri });
    assert.equal(contents[0].uri, uri);
    seen.push(contents[0].text);
    checks += 1;
  }
  const prompts = (await client.listPrompts()).prompts.map((p) => p.name).sort();
  assert.deepEqual(prompts, ['check_my_setup', 'prepare_this_sunday', 'run_sunday_routine', 'weekly_review']);
  for (const name of prompts) {
    const prompt = await client.getPrompt({ name, arguments: { context: 'Sunday service' } });
    assert.equal(prompt.messages[0].role, 'user');
    seen.push(prompt.messages[0].content.text);
    checks += 1;
  }
  assert.ok(!seen.join('\n').includes(secret), 'token reached an MCP response');
  await client.close();
  await assert.rejects(connect(`spa_${'B'.repeat(43)}`));
  checks += 1;
  // The same SDK over stdio, through the shipped bridge (Claude Desktop style).
  const stdio = new Client({ name: 'stagepilot-sdk-stdio-contract', version: '1' });
  await stdio.connect(new StdioClientTransport({
    command: process.execPath,
    args: [fileURLToPath(new URL('../../bin/stagepilot-mcp.mjs', import.meta.url))],
    env: { STAGEPILOT_TOKEN: secret, STAGEPILOT_URL: base.origin },
    stderr: 'pipe',
  }));
  assert.equal((await stdio.listTools()).tools.length, 42);
  const stdioPlan = await stdio.callTool({ name: 'get_service_plan', arguments: {} });
  assert.deepEqual(stdioPlan.structuredContent.songs[0].title, 'Battle Belongs');
  assert.ok(!JSON.stringify(stdioPlan).includes(secret));
  await stdio.close();
  checks += 2;
  // Allow MCP actions: a propose connection gets the plain "off" answer by default and, when a person switches the
  // switch on, the same request runs at once (no approval step). The person is the dashboard session; the AI never is.
  const person = (method, path, body) => fetch(new URL(`/api/v1/agent-admin/${path}`, base), {
    method, headers: { 'content-type': 'application/json', cookie }, body: body === undefined ? undefined : JSON.stringify(body),
  });
  const proposerMade = await person('POST', 'tokens', { name: 'MCP SDK propose', scope: 'propose' });
  assert.equal(proposerMade.status, 201);
  const proposer = await proposerMade.json();
  try {
    const { client: writer } = await connect(proposer.secret);
    assert.match(writer.getInstructions(), /Allow MCP actions/);
    assert.match(writer.getInstructions(), /Lyric lines per slide always waits for a person/);
    assert.doesNotMatch(writer.getInstructions(), /AI requests/);
    const { inputSchema: proposeSchema } = (await writer.listTools()).tools.find((tool) => tool.name === 'propose_setup');
    const restoreStep = proposeSchema.properties.steps.items;
    assert.equal(restoreStep.if.properties.tool.const, 'restore_planning_center_song_lengths');
    assert.deepEqual(restoreStep.then.properties.args.required, ['plan_id', 'expected_date']);
    checks += 1;
    const capabilities = (await writer.callTool({ name: 'list_capabilities', arguments: {} })).structuredContent;
    assert.equal(capabilities.mcp_actions, 'off');
    const plans = (await writer.callTool({ name: 'list_planning_center_service_types_and_plans', arguments: {} })).structuredContent;
    const request = { title: 'Sunday', reason: 'The usual setup.', steps: [
      { tool: 'select_planning_center_plan', args: { plan_id: plans.upcoming_id }, why: 'This is the Sunday service.' }] };
    const before = await (await person('GET', 'proposals')).json();
    const off = await writer.callTool({ name: 'propose_setup', arguments: request });
    assert.equal(off.isError, false);
    assert.equal(off.structuredContent.started, false);
    assert.equal(off.structuredContent.mcp_actions, 'off');
    assert.match(off.structuredContent.message, /Allow MCP actions/);
    assert.deepEqual(await (await person('GET', 'proposals')).json(), before);
    assert.equal((await person('PUT', 'mcp-actions', { enabled: true })).status, 200);
    const missingTarget = await writer.callTool({ name: 'propose_setup', arguments: {
      ...request, steps: [{ tool: 'restore_planning_center_song_lengths', args: {}, why: 'Put back the saved times.' }],
    } });
    assert.equal(missingTarget.isError, true);
    assert.match(JSON.stringify(missingTarget.content), /plan_id/);
    checks += 1;
    const on = await writer.callTool({ name: 'propose_setup', arguments: request });
    assert.equal(on.isError, false);
    assert.equal(on.structuredContent.ran_automatically, true);
    assert.equal(on.structuredContent.status, 'approved');
    let followed;
    for (let i = 0; i < 100; i += 1) {
      followed = (await writer.callTool({ name: 'get_proposal', arguments: { id: on.structuredContent.proposal_id } })).structuredContent;
      if (!['approved', 'running'].includes(followed.status)) break;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    assert.equal(followed.status, 'done');
    // Back to the default, as the replay after this client expects.
    assert.equal((await person('PUT', 'mcp-actions', { enabled: false })).status, 200);
    const again = await writer.callTool({ name: 'propose_setup', arguments: request });
    assert.equal(again.structuredContent.started, false);
    assert.ok(!JSON.stringify([off, on, followed, again]).includes(proposer.secret));
    await writer.close();
    checks += 3;
  } finally {
    assert.equal((await person('DELETE', `tokens/${proposer.id}`)).status, 204);
  }
} finally {
  const revoked = await fetch(new URL(`/api/v1/agent-admin/tokens/${id}`, base), { method: 'DELETE', headers: { cookie } });
  assert.equal(revoked.status, 204);
}
console.log(`mcp sdk ${sdkVersion}: ${checks} client checks passed`);
