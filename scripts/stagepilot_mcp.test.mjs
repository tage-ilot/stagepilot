import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const fixtureToken = `spa_${'A'.repeat(43)}`;
const file = fileURLToPath(new URL('../bin/stagepilot-mcp.mjs', import.meta.url));
const request = (id, method = 'ping') => ({ jsonrpc: '2.0', id, method });
const notification = { jsonrpc: '2.0', method: 'notifications/initialized' };
const reply = (id, result = {}) => ({ jsonrpc: '2.0', id, result });
const version = '2025-06-18';

async function run(url, lines, token = fixtureToken) {
  const child = spawn(process.execPath, [file], {
    env: { ...process.env, STAGEPILOT_URL: url, STAGEPILOT_TOKEN: token, STAGEPILOT_ALLOW_INSECURE: '0' },
    timeout: 4000,
  });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', (chunk) => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', (chunk) => { stderr += chunk; });
  // Supply the final frame without a newline; closing stdin must still drain it.
  child.stdin.end(lines.map((line) => typeof line === 'string' ? line : JSON.stringify(line)).join('\n'));
  const [code, signal] = await once(child, 'close');
  assert.equal(signal, null);
  assert.ok(!stdout.includes(fixtureToken) && !stderr.includes(fixtureToken), 'bridge printed the fixture token');
  return { code, stderr, messages: stdout.trim().split('\n').filter(Boolean).map(JSON.parse) };
}

async function mock(t, replyTo) {
  const messages = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString());
    messages.push({ body, path: req.url, method: req.method,
      authorized: req.headers.authorization === `Bearer ${fixtureToken}`,
      protocol: req.headers['mcp-protocol-version'], accept: req.headers.accept });
    await replyTo(body, res);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = `http://127.0.0.1:${server.address().port}`;
  const close = () => new Promise((resolve, reject) => {
    server.close((error) => !error || error.code === 'ERR_SERVER_NOT_RUNNING' ? resolve() : reject(error));
    server.closeAllConnections();
  });
  t.after(close);
  return { url, messages, close };
}

function json(res, value) {
  res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
}

test('forwards JSON-RPC with bearer, sends negotiated header, suppresses 202, drains EOF', async (t) => {
  const { url, messages } = await mock(t, (body, res) => {
    if (body.method === 'initialize') return json(res, reply(body.id, { protocolVersion: version }));
    if (body.id === undefined) return res.writeHead(202).end();
    json(res, reply(body.id));
  });
  const { code, messages: responses, stderr } = await run(url, [request(1, 'initialize'), notification, request('last')]);
  assert.equal(code, 0);
  assert.equal(stderr, '');
  assert.deepEqual(responses, [reply(1, { protocolVersion: version }), reply('last')]);
  assert.ok(messages.every((m) => m.authorized && m.path === '/mcp' && m.method === 'POST' && m.accept === 'application/json, text/event-stream'));
  assert.deepEqual(messages.map((m) => m.protocol), [undefined, version, version]);
});

test('401, 429, 503 are safe request errors; failures of notifications produce no stdout', async (t) => {
  const { url } = await mock(t, (body, res) => res.writeHead(body.id ?? 503).end(`Sensitive upstream details ${fixtureToken}`));
  const { code, messages, stderr } = await run(url, [request(401), request(429), request(503), notification]);
  assert.equal(code, 0);
  assert.deepEqual(messages.map((m) => m.id), [401, 429, 503]);
  assert.ok(messages.every((m) => m.error.code === -32000));
  assert.match(stderr, /refused the token .*401/);
  assert.match(stderr, /rate limiting .*429/);
  assert.match(stderr, /temporarily unavailable .*503/);
  assert.ok(!stderr.includes('Sensitive upstream details'));
});

test('down server produces a correlated error and does not hang', async (t) => {
  const { url, close } = await mock(t, () => assert.fail('must not connect'));
  await close();
  const { code, messages, stderr } = await run(url, [request('down')]);
  assert.equal(code, 0);
  assert.equal(messages[0].id, 'down');
  assert.equal(messages[0].error.code, -32000);
  assert.equal(stderr, `StagePilot is not reachable at ${url}, is the app running?\n`);
});

test('refuses non-private plaintext and never prints credentials from the URL', async () => {
  const unsafe = await run('http://example.test', []);
  assert.equal(unsafe.code, 1);
  assert.match(unsafe.stderr, /refuses plain HTTP/);
  assert.deepEqual(unsafe.messages, []);
  const credentials = await run(`http://user:${fixtureToken}@127.0.0.1`, []);
  assert.equal(credentials.code, 1);
  assert.match(credentials.stderr, /without credentials/);
});

test('does not follow redirects or forward a reply echoing the token', async (t) => {
  const target = await mock(t, (body, res) => json(res, reply(body.id)));
  const { url } = await mock(t, (body, res) => {
    if (body.id === 'redirect') return res.writeHead(307, { Location: target.url }).end();
    json(res, reply(body.id, { detail: fixtureToken }));
  });
  const { messages, stderr } = await run(url, [request('redirect'), request('echo'), request(fixtureToken)]);
  assert.deepEqual(target.messages, []);
  assert.deepEqual(messages.map((m) => m.id), ['redirect', 'echo', null]);
  assert.ok(messages.every((m) => m.error.code === -32000));
  assert.match(stderr, /unsafe MCP response/);
});

test('malformed and oversized input do not pollute subsequent frames; legacy batches pass through', async (t) => {
  const { url, messages: seen } = await mock(t, (body, res) => json(res, body.filter((item) => item.id).map((item) => reply(item.id))));
  const { messages } = await run(url, ['{', 'x'.repeat(128 * 1024), [request(9), notification]]);
  assert.equal(messages[0].error.code, -32700);
  assert.equal(messages[1].error.code, -32600);
  assert.deepEqual(messages[2], [reply(9)]);
  assert.equal(seen.length, 1);
});
