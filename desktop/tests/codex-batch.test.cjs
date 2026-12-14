const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { spawnSync } = require('node:child_process');

const root = path.resolve(__dirname, '../..');
const engine = path.join(root, 'desktop/src-tauri/engine/CodexConversationManager.exe');
const artifacts = path.join(root, 'artifacts');
const windows = process.platform === 'win32';
let work, server;
before(() => {
  if (!windows) return;
  fs.mkdirSync(artifacts, { recursive: true });
  work = fs.mkdtempSync(path.join(artifacts, 'codex-batch-'));
  server = path.join(work, 'fixture.exe');
  const csc = path.join(process.env.WINDIR, 'Microsoft.NET/Framework64/v4.0.30319/csc.exe');
  const build = spawnSync(csc, ['/nologo', '/target:exe', '/r:System.Web.Extensions.dll', '/out:' + server,
    path.join(__dirname, 'fixtures/codex-test-server.cs')], { encoding: 'utf8', windowsHide: true });
  assert.ifError(build.error);
  assert.equal(build.status, 0, build.stdout + build.stderr);
});
after(() => {
  if (!work) return;
  assert.equal(path.dirname(work), artifacts);
  assert.ok(path.basename(work).startsWith('codex-batch-'));
  fs.rmSync(work, { recursive: true, force: true });
});

function run(scenario, permanent = false) {
  const home = fs.mkdtempSync(path.join(work, 'home-'));
  const local = fs.mkdtempSync(path.join(work, 'cache-'));
  assert.equal(path.dirname(home), work);
  const sessions = path.join(home, 'sessions');
  fs.mkdirSync(sessions);
  const project = path.join(home, 'project');
  fs.mkdirSync(project);
  const ids = Array.from({ length: 3 }, () => randomUUID());
  const files = ['first', 'second', 'third'].map(name => path.join(sessions, name + '.jsonl'));
  const originals = ids.map((id, index) => {
    const timestamp = '2026-01-01T00:00:00Z';
    const contents = JSON.stringify({ type: 'session_meta', timestamp, payload: {
      id, source: 'cli', cwd: project, timestamp, history_mode: 'legacy', originator: 'codex-cli'
    } }) + '\n';
    fs.writeFileSync(files[index], contents);
    return contents;
  });
  function request(action, token) {
    const result = spawnSync(engine, ['--desktop-operation'], {
      input: JSON.stringify({ action, token, provider: 'codex', ids, home, permanent, projectMode: 'none', language: 'en' }),
      env: { ...process.env, CODEX_HOME: home, CODEX_MIGRATOR_CODEX_PATH: server, LOCALAPPDATA: local,
        BATCH_TEST_CASE: scenario, FIXTURE_SECOND: ids[1] },
      windowsHide: true, timeout: scenario === 'timeout' ? 75000 : 20000, encoding: 'utf8'
    });
    assert.ifError(result.error);
    const response = JSON.parse(result.stdout);
    assert.equal(result.status, response.ok ? 0 : 1);
    return response;
  }
  const log = path.join(home, 'calls.log');
  const plan = request('planDelete');
  assert.equal(plan.ok, true, plan.error);
  assert.equal(plan.result.fileCount, 3);
  assert.ok(fs.existsSync(path.join(local, 'PrismDeck', 'codex-session-index-v1.sqlite')));
  assert.equal(fs.existsSync(log), false);
  if (scenario === 'changed-before') fs.appendFileSync(files[1], ' ');
  const reply = request('delete', plan.result.token);
  const success = scenario === 'ok';
  assert.equal(reply.ok, success, reply.error);
  if (scenario === 'timeout') assert.match(reply.error, /超时|timed out/i);
  if (success) assert.deepEqual(reply.result.affectedIds.sort(), [...ids].sort());
  if (scenario === 'changed-before') {
    assert.equal(fs.existsSync(log), false);
    assert.ok(files.every(file => fs.existsSync(file)));
    return;
  }
  const lines = fs.readFileSync(log, 'utf8').trim().split(/\r?\n/);
  assert.deepEqual(lines.slice(0, 2), ['start', 'initialize']);
  const calls = lines.slice(2).map(line => line.split(' '));
  const expected = success ? 3 : scenario.endsWith('-home') ? 0 : scenario.startsWith('changed-') ? 1 : 2;
  assert.deepEqual(calls.map(call => call[1]), ids.slice(0, expected));
  assert.equal(new Set(calls.map(call => call[0])).size, expected);
  const completed = success ? 3 : scenario === 'changed-current' || scenario.endsWith('-home') ? 0 : 1;
  for (const [index, file] of files.entries()) {
    if (index < completed) assert.equal(fs.existsSync(file), false);
    else {
      const modified = scenario === 'changed-current' && index === 0 || scenario === 'changed-next' && index === 1;
      assert.equal(fs.readFileSync(file, 'utf8'), originals[index] + (modified ? ' ' : ''));
    }
  }
  const trash = path.join(home, 'conversation-migrator-trash');
  const backups = fs.existsSync(trash) ? fs.readdirSync(trash, { recursive: true })
    .filter(file => file.endsWith('.jsonl')).map(file => fs.readFileSync(path.join(trash, file), 'utf8')) : [];
  // Even if a new descendant appears, the staged root is retained but never sent.
  if (scenario === 'changed-tree') {
    assert.ok(fs.existsSync(path.join(sessions, 'new-child.jsonl')));
    assert.deepEqual(backups.sort(), originals.slice(0, 2).sort());
  } else assert.deepEqual(backups.sort(), permanent ? [] : originals.slice(0, expected).sort());
}

for (const mode of ['trash', 'permanent']) {
  test('Codex ' + mode + ' uses one server and three distinct confirmations', { skip: !windows },
    () => run('ok', mode === 'permanent'));
}
for (const scenario of ['wrong-home', 'missing-home', 'stale', 'error', 'exit', 'missing', 'invalid',
  'changed-before', 'changed-next', 'changed-current', 'changed-tree']) {
  test('Codex batch stops without retry or unconfirmed cleanup on ' + scenario, { skip: !windows }, () => run(scenario));
}
test('Codex permanent batch also stops on stale acknowledgment', { skip: !windows }, () => run('stale', true));
// Exercise the real 45-second deadline without changing it for production or unit tests.
if (process.env.PRISMDECK_TEST_RPC_TIMEOUT === '1') {
  test('Codex real RPC timeout preserves staging and stops the batch', { skip: !windows }, () => run('timeout'));
}
