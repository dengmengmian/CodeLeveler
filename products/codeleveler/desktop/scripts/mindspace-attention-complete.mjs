// MindSpace UI V1 Attention & Review complete acceptance: real Electron +
// shared bridge + real Runtime + isolated HOME/Vault/workspace + local
// test-only SSE provider. Covers conflict attention source detail, defer,
// reload persistence, reopen, ignore, idempotent duplicate, stale revision
// conflict, reassessment proposal gate, approve/commit/applied, reject,
// CAS conflict not overwriting, unknown timeout without replay, and
// authoritative re-query after a bridge reconnect.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat, appendFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const fixtures = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_ATTENTION_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1/evidence/final-integration/attention');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };

const evidence = {
  scope: 'real Electron + shared bridge + real Runtime + isolated HOME/Vault/workspace + local test-only SSE provider',
  passed: false, checks: [], screenshots: [], errors: [],
};
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
};

let organizerPlan = null;
let organizerCalls = 0;
let chatRequests = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* keep empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const reply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'attention-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
    organizerCalls += 1;
    const messages = body.messages ?? [];
    let payload = null;
    for (const message of [...messages].reverse()) {
      if (message.role !== 'user') continue;
      const text = typeof message.content === 'string' ? message.content : JSON.stringify(message.content);
      try { const parsed = JSON.parse(text); if (parsed.claimed_observations) { payload = parsed; break; } } catch { /* not organizer payload */ }
    }
    assert.ok(payload, 'organizer payload missing claimed_observations');
    const observation = payload.claimed_observations[0];
    assert.ok(observation?.observation_id, 'organizer observation missing id');
    const plan = organizerPlan;
    organizerPlan = null;
    const items = (typeof plan === 'function' ? plan(observation.observation_id, payload) : plan) ?? [{
      decision: 'create_new', category: 'knowledge', title: 'Attention 默认提案', filename: 'ATTENTION_DEFAULT',
      content: '来自资料的验收观测 ATTENTION_DEFAULT_TOKEN。', evidence: [observation.observation_id],
    }];
    for (const item of items) {
      if (!item.evidence?.length) item.evidence = [observation.observation_id];
      item.evidence = item.evidence.map(id => id === '__OBS__' ? observation.observation_id : id);
    }
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_organizer', type: 'function', function: { name: 'record_mindspace_proposals', arguments: JSON.stringify({ items }) } }] });
    return;
  }
  chatRequests += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'attention-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'ATTENTION_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'attention-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

async function makeFixture(name) {
  const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-attention-'));
  const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-attention-work-')));
  const home = path.join(temporary, 'home');
  const workspace = path.join(workspaceRoot, 'workspace');
  const vault = path.join(home, 'mindspace', 'vault');
  const state = path.join(home, 'mindspace', 'state');
  const profile = path.join(temporary, 'profile');
  await mkdir(home, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), `# Attention acceptance workspace ${name}\n`);
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.']);
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
  const env = { ...process.env, LEVELER_HOME: home };
  const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', `Attention ${name} Space`, '--json'], { env, encoding: 'utf8', timeout: 30000 });
  assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
  const spaceId = JSON.parse(init.stdout).space_id;
  await mkdir(path.join(vault, '00-Inbox'), { recursive: true });
  await mkdir(path.join(vault, '01-Projects', 'CodeLeveler'), { recursive: true });
  await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', '产品架构.md'), '# 产品架构\n\nCodeLeveler 是 **Agent Runtime**。\n\n参见 [[Memory Engine]]。\n\n## 目标\n\n- 可靠执行\n');
  await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', 'Memory Engine.md'), '# Memory Engine\n\n负责 Capture、Dream 与 Recall。\n\n关联 [[产品架构]]。\n');
  await writeFile(path.join(vault, '00-Inbox', '欢迎使用 MindSpace.md'), '# 欢迎使用 MindSpace\n\n- 写笔记\n- 读资料\n');
  const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 60000 });
  assert.equal(reconcile.status, 0, `mindspace reconcile failed: ${reconcile.stdout}\n${reconcile.stderr}`);
  const imported = spawnSync(binary, ['mindspace', 'assets', 'import', path.join(fixtures, 'manual-zh.pdf'), '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
  assert.equal(imported.status, 0, `asset import failed: ${imported.stderr}`);
  const assetDir = path.join(temporary, 'proposal-assets');
  await mkdir(assetDir, { recursive: true });
  for (const file of ['attn-conflict.txt', 'attn-reassess.txt', 'prop-update.txt', 'prop-reject.txt', 'prop-unknown.txt']) {
    const full = path.join(assetDir, file);
    await writeFile(full, `资料观察 ${file} ATTENTION_FIXTURE_TOKEN 记录。\n`);
    const out = spawnSync(binary, ['mindspace', 'assets', 'import', full, '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
    assert.equal(out.status, 0, `asset import ${file} failed: ${out.stderr}`);
  }
  const config = `lang = "zh"
default_model = "fixture/fixture-vision"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"

[models.fixture-vision]
provider = "fixture"
model_id = "fixture-vision"
protocol = "openai_chat"
context_window = 131072
vision = true
pricing = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "${spaceId}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
`;
  await writeFile(path.join(home, 'config.toml'), config, { mode: 0o600 });
  const nodes = JSON.parse((() => {
    const out = spawnSync(binary, ['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
    assert.equal(out.status, 0, `nodes list failed: ${out.stderr}`);
    return out.stdout;
  })());
  const archNode = nodes.find(node => node.path === '01-Projects/CodeLeveler/产品架构.md');
  assert.ok(archNode, 'fixture architecture note missing');
  return { name, temporary, workspaceRoot, home, workspace, vault, state, profile, spaceId, archNode, env: { ...env, LEVELER_BINARY: binary } };
}

function cli(fixture, args) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 30000 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}`);
  return out.stdout;
}
function cliIssues(fixture, status) {
  const args = ['mindspace', 'issues', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json'];
  if (status) args.push('--status', status);
  const parsed = JSON.parse(cli(fixture, args));
  return Array.isArray(parsed) ? parsed : parsed.items ?? [];
}
function cliIssueShow(fixture, issueId) {
  const parsed = JSON.parse(cli(fixture, ['mindspace', 'issues', 'show', issueId, '--vault', fixture.vault, '--state', fixture.state, '--json']));
  return parsed.issue ?? parsed;
}
function cliProposals(fixture, status) {
  const args = ['mindspace', 'proposals', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json'];
  if (status) args.push('--status', status);
  const parsed = JSON.parse(cli(fixture, args));
  return Array.isArray(parsed) ? parsed : parsed.items ?? [];
}
function cliNode(fixture, relPath) {
  return JSON.parse(cli(fixture, ['mindspace', 'nodes', 'show', relPath, '--vault', fixture.vault, '--state', fixture.state, '--json']));
}
async function waitReconciled(fixture, relPath, previousHash, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const node = cliNode(fixture, relPath);
      if (node.content_hash && node.content_hash !== previousHash) return node.content_hash;
    } catch { /* state may be briefly held */ }
    await sleep(300);
  }
  throw new Error(`external edit was not reconciled within ${timeoutMs}ms`);
}
async function walkFiles(directory) {
  const found = [];
  const visit = async current => {
    const entries = await readdir(current, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) await visit(full);
      else if (entry.isFile()) found.push(full);
    }
  };
  await visit(directory);
  return found;
}

async function launchFixture(fixture) {
  const launchEnv = { ...fixture.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '8' };
  delete launchEnv.LEVELER_DESKTOP_EXE;
  fixture.app = await electron.launch(desktopLaunchOptions({ root, profile: fixture.profile, env: launchEnv }));
  fixture.chat = await fixture.app.firstWindow();
  fixture.chat.setDefaultTimeout(30000);
  fixture.chat.on('pageerror', error => evidence.errors.push(`chat pageerror: ${error.message}`));
  await fixture.chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await fixture.app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, fixture.workspace);
  await fixture.chat.locator('#add-workspace').click();
  const group = fixture.chat.locator(`.workspace-group[data-workspace-path="${fixture.workspace}"]`);
  await group.waitFor({ timeout: 15000 });
  await group.locator('.group-new').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 20000 });
  await fixture.chat.locator('#message').fill('attention probe');
  await fixture.chat.locator('#send').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('ATTENTION_OK'), null, { timeout: 30000 });
  const windowPromise = fixture.app.waitForEvent('window');
  await fixture.chat.locator('#nav-knowledge').click();
  fixture.page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  fixture.page.setDefaultTimeout(30000);
  fixture.page.on('pageerror', error => evidence.errors.push(`mindspace pageerror: ${error.message}`));
  fixture.page.on('console', msg => {
    if (msg.type() !== 'error') return;
    const text = msg.text();
    if (!/DevTools|Autofill|Electron Security Warning/.test(text)) evidence.errors.push(`mindspace console: ${text}`);
  });
  await fixture.page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await setWindowSize(fixture, 1280, 800);
}

async function cleanupFixture(fixture) {
  try { if (fixture.app) await fixture.app.evaluate(({ app }) => app.exit(0)); } catch { /* already closed */ }
  await sleep(1000);
  for (let attempt = 0; attempt < 8; attempt += 1) {
    await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
    await rm(fixture.workspaceRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }).catch(() => {});
    if (!(await exists(fixture.temporary)) && !(await exists(fixture.workspaceRoot))) break;
    await sleep(400);
  }
}

async function setWindowSize(fixture, width, height) {
  await fixture.app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await fixture.page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  await sleep(160);
}

async function shot(fixture, name) {
  await fixture.page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 3000 }).catch(() => {});
  await sleep(80);
  const file = path.join(outDir, `${name}.png`);
  await fixture.page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}

async function openAssetBySearch(fixture, term) {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="知识空间工作区"]').click();
  await page.waitForSelector('.ms-explorer-search');
  await page.locator('.ms-explorer-search').fill(term);
  await page.waitForFunction(text => [...document.querySelectorAll('.ms-search-row')].some(row => row.textContent.includes(text)), term, { timeout: 20000 });
  await page.locator('.ms-search-row[data-asset-id]').filter({ hasText: term }).first().click();
  await page.waitForFunction(text => document.querySelector('.ms-asset-title')?.textContent.includes(text), term, { timeout: 30000 });
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && !root.querySelector('.ms-state.ms-loading');
  }, null, { timeout: 30000 });
  await page.locator('.ms-explorer-search').fill('');
  await page.waitForFunction(() => document.querySelector('.ms-explorer-scroll')?.innerText.includes('工作区'), null, { timeout: 15000 });
}

async function proposeFromAsset(fixture, term) {
  await openAssetBySearch(fixture, term);
  await fixture.page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  const button = fixture.page.locator('.ms-asset-proposal button').filter({ hasText: '生成提案' });
  await button.waitFor({ timeout: 15000 });
  await button.click();
  await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 30000 });
}

async function openProposals(fixture, filter = 'all') {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.locator('.ms-review-mode button').filter({ hasText: 'AI 提案' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-review-mode button[aria-selected="true"]')?.textContent.includes('AI 提案'));
  const select = page.locator('.ms-review-filters select');
  await select.selectOption(filter);
  await page.waitForFunction(value => document.querySelector('.ms-review-filters select')?.value === value, filter);
}

async function openIssues(fixture, filter = 'all') {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.locator('.ms-review-mode button').filter({ hasText: '待处理事项' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-review-mode button[aria-selected="true"]')?.textContent.includes('待处理事项'));
  const select = page.locator('.ms-review-filters select');
  await select.selectOption(filter);
  await page.waitForFunction(value => document.querySelector('.ms-review-filters select')?.value === value, filter);
}

async function selectRow(fixture, text, status = null) {
  const page = fixture.page;
  const row = page.locator('.ms-review-row').filter({ hasText: text }).first();
  await row.waitFor({ timeout: 20000 });
  await row.click();
  await page.waitForFunction(({ text, status }) => {
    const detail = document.querySelector('.ms-review-detail')?.innerText ?? '';
    return detail.includes(text) && (!status || detail.includes(status))
      && !detail.includes('正在读取提案详情') && !detail.includes('正在读取待处理详情');
  }, { text, status }, { timeout: 20000 });
}

async function clickReviewButton(fixture, label) {
  const button = fixture.page.locator('.ms-review-detail button').filter({ hasText: new RegExp(`^${label}$`) }).first();
  await button.waitFor({ timeout: 10000 });
  await button.click();
}

async function waitReviewState(fixture, state) {
  await fixture.page.waitForFunction(expected => document.querySelector('.ms-review-detail')?.innerText.includes(expected), state, { timeout: 30000 });
}

async function waitRowStatus(fixture, text, status) {
  await fixture.page.waitForFunction(({ text, status }) => {
    const row = [...document.querySelectorAll('.ms-review-row')].find(item => item.innerText.includes(text));
    return row && row.innerText.includes(status);
  }, { text, status }, { timeout: 30000 });
}

async function waitBanner(fixture, text, timeout = 30000) {
  await fixture.page.waitForFunction(value => document.querySelector('.ms-banner')?.innerText.includes(value), text, { timeout });
}

// The independent MindSpace window has no chat session: its preload routes
// commands through the fixed workspace channel. Envelopes mirror
// commandEnvelope('mindspace:workspace', command): non-versioned MindSpace
// commands carry expected_version: null, matching validateMindspaceEnvelope.
const workspaceChannel = 'mindspace:workspace';

async function deliverTyped(fixture, command) {
  return fixture.page.evaluate(async ({ spaceId, payload, channel }) => {
    const queryId = crypto.randomUUID();
    const commandPayload = { ...payload, session_id: channel, query_id: queryId, space_id: spaceId };
    const frames = [];
    const off = window.desktop.onEvent(frame => {
      if (frame?.event === 'runtime' && frame.data?.query_id === queryId) frames.push(frame.data);
    });
    try {
      let ack;
      try {
        ack = await window.desktop.deliver({
          command_id: crypto.randomUUID(),
          session_id: channel,
          expected_version: null,
          issued_at: new Date().toISOString(),
          command: commandPayload,
        });
      } catch (error) {
        throw new Error(`deliver failed: ${String(error?.message ?? error).replace(/\s+/g, ' ').slice(0, 240)}`);
      }
      if (ack?.ok !== true) {
        const kind = typeof ack?.error?.kind === 'string' ? ack.error.kind : null;
        const rawReason = typeof ack?.error?.message === 'string' ? ack.error.message
          : typeof ack?.error === 'string' ? ack.error
            : typeof ack?.message === 'string' ? ack.message : null;
        const reason = rawReason ? rawReason.replace(/\s+/g, ' ').slice(0, 240) : 'no reason';
        throw new Error(`deliver rejected: ack.ok=false ack.error.kind=${kind ?? 'null'} reason=${reason}`);
      }
      const deadline = Date.now() + 15000;
      while (Date.now() < deadline && !frames.some(item => item.type === 'mind_space_action_finished')) {
        await new Promise(resolve => setTimeout(resolve, 100));
      }
      return { ack, event: frames.find(item => item.type === 'mind_space_action_finished') ?? null };
    } finally {
      off?.();
    }
  }, { spaceId: fixture.spaceId, payload: command, channel: workspaceChannel });
}

const expectedBridgeExecutable = (() => {
  try { return realpathSync(binary); } catch { return path.resolve(binary); }
})();

function processRecord(pid) {
  const meta = spawnSync('ps', ['-ww', '-p', String(pid), '-o', 'pid=,ppid=,comm='], { encoding: 'utf8', timeout: 5000 });
  if (meta.status !== 0) return null;
  const match = /^(\d+)\s+(\d+)\s+(.+)$/.exec(meta.stdout.trim());
  if (!match) return null;
  const args = spawnSync('ps', ['-ww', '-p', String(pid), '-o', 'args='], { encoding: 'utf8', timeout: 5000 });
  if (args.status !== 0) return null;
  return { pid: Number(match[1]), parent: Number(match[2]), executable: match[3].trim(), args: args.stdout.trim() };
}

function isSharedBridge(record) {
  if (!record) return false;
  const tokens = record.args.split(/\s+/).filter(Boolean);
  if (!tokens.includes('desktop-bridge')) return false;
  const resolve = value => {
    let resolved = value.replace(/ \(deleted\)$/, '');
    try { resolved = realpathSync(resolved); } catch { resolved = path.resolve(resolved); }
    return resolved;
  };
  const executables = [record.executable, tokens[0]].filter(Boolean).map(resolve);
  return executables.length > 0 && executables.every(value => value === expectedBridgeExecutable);
}

function directChildren(pid) {
  const out = spawnSync('pgrep', ['-P', String(pid)], { encoding: 'utf8', timeout: 5000 });
  if (out.status !== 0 && out.status !== 1) throw new Error(`cannot list children of Electron pid ${pid}: ${out.stderr.trim()}`);
  return out.stdout.split('\n').map(line => line.trim()).filter(Boolean).map(Number);
}

// Resolve only a direct shared bridge whose parent is this fixture's Electron
// process, whose executable is the configured Leveler binary and whose argv
// carries the desktop-bridge command. Never fall back to a global process scan.
async function ownedBridgePid(fixture, expectedParent, expectedPid = null) {
  const appPid = fixture.app?.process?.()?.pid;
  assert.ok(Number.isInteger(appPid) && appPid > 0, 'this fixture Electron process has no PID');
  assert.equal(appPid, expectedParent, 'the Electron process changed; bridge ownership cannot be confirmed');
  let lastError = null;
  for (let attempt = 0; attempt < 3; attempt += 1) {
    try {
      const matches = [];
      for (const pid of directChildren(appPid)) {
        const record = processRecord(pid);
        if (!record) throw new Error(`cannot inspect direct child ${pid} of Electron pid ${appPid}`);
        assert.equal(record.parent, appPid, `process ${pid} is not a direct child of Electron pid ${appPid}`);
        if (isSharedBridge(record)) matches.push(record);
      }
      if (matches.length !== 1) {
        throw new Error(`expected one direct shared bridge under Electron pid ${appPid}, found ${matches.length}${matches.length ? `: ${matches.map(item => item.pid).join(',')}` : ''}`);
      }
      const [record] = matches;
      if (expectedPid != null && record.pid !== expectedPid) {
        throw new Error(`direct shared bridge changed from ${expectedPid} to ${record.pid}; refusing to signal`);
      }
      return record.pid;
    } catch (error) {
      lastError = error;
      if (attempt < 2) await sleep(100);
    }
  }
  throw lastError;
}

// Confirms the paused bridge is still the same direct child of this fixture's
// Electron process before resuming it. Kept outside the top-level finally so a
// verification failure is handled by the caller's try/catch instead of throwing
// from the finally block itself.
function restorePausedBridge() {
  const appPid = fixture?.app?.process?.()?.pid;
  const record = processRecord(pausedBridge);
  if (!record || record.parent !== appPid || !isSharedBridge(record)) {
    throw new Error(`cannot confirm ownership of paused bridge ${pausedBridge}; leaving it untouched`);
  }
  process.kill(pausedBridge, 'SIGCONT');
  evidence.paused_bridge_restored = pausedBridge;
}

let fixture = null;
let pausedBridge = null;
try {
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  evidence.space_id = null;

  fixture = await makeFixture('complete');
  evidence.space_id = fixture.spaceId;
  await launchFixture(fixture);
  const page = fixture.page;
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 20000 });

  // 1. Conflict attention item with a real imported asset source.
  organizerPlan = () => [{ decision: 'conflict', node_id: fixture.archNode.node_id, reason: 'ATTENTION_CONFLICT_REASON_需要人工处理', evidence: ['__OBS__'] }];
  await proposeFromAsset(fixture, 'attn-conflict.txt');
  const issuesAfterCreate = cliIssues(fixture);
  const conflictIssue = issuesAfterCreate.find(issue => String(issue.reason ?? '').includes('ATTENTION_CONFLICT_REASON'));
  assert.ok(conflictIssue, `conflict issue missing from authoritative list: ${JSON.stringify(issuesAfterCreate)}`);
  record('attention_conflict_created_from_real_source', conflictIssue.status === 'open' && conflictIssue.source_ids?.length >= 1 && conflictIssue.observation_ids?.length >= 1, {
    issue_id: conflictIssue.issue_id, revision: conflictIssue.revision, sources: conflictIssue.source_ids?.length, observations: conflictIssue.observation_ids?.length,
  });

  await openIssues(fixture, 'open');
  await selectRow(fixture, 'ATTENTION_CONFLICT_REASON', '待处理');
  const detailText = await page.locator('.ms-review-detail').innerText();
  const techClosed = await page.locator('.ms-review-tech').evaluate(node => !node.hasAttribute('open')).catch(() => false);
  record('attention_conflict_detail_shows_evidence_and_sources',
    detailText.includes('ATTENTION_CONFLICT_REASON') && detailText.includes('证据')
      && (detailText.includes('打开原件') || detailText.includes('Document evidence'))
      && detailText.includes('ATTENTION_FIXTURE_TOKEN')
      && detailText.includes(fixture.archNode.title || '产品架构')
      && !detailText.includes(conflictIssue.issue_id) && techClosed,
    { detail: detailText.slice(0, 260), techCollapsed: techClosed });
  await shot(fixture, 'attention-conflict-detail-light-1280');

  // 2. Defer, reload persistence, reopen, ignore.
  await clickReviewButton(fixture, '暂缓');
  await waitReviewState(fixture, '已暂缓');
  const deferred = cliIssueShow(fixture, conflictIssue.issue_id);
  record('attention_defer', deferred.status === 'deferred' && deferred.revision > conflictIssue.revision, { status: deferred.status, revision: deferred.revision });
  await shot(fixture, 'attention-deferred-light-1280');

  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell') && document.querySelector('.ms-chrome-right')?.innerText.includes('Runtime 已连接'), null, { timeout: 30000 });
  await sleep(600);
  await openIssues(fixture, 'deferred');
  await selectRow(fixture, 'ATTENTION_CONFLICT_REASON', '已暂缓');
  const afterReload = cliIssueShow(fixture, conflictIssue.issue_id);
  record('attention_defer_persists_reload', afterReload.status === 'deferred' && (await page.locator('.ms-review-detail').innerText()).includes('已暂缓'), { status: afterReload.status });
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="知识空间工作区"]').click();

  await openIssues(fixture, 'deferred');
  await selectRow(fixture, 'ATTENTION_CONFLICT_REASON', '已暂缓');
  await clickReviewButton(fixture, '重新打开');
  await waitReviewState(fixture, '待处理');
  const reopened = cliIssueShow(fixture, conflictIssue.issue_id);
  record('attention_reopen', reopened.status === 'open' && reopened.revision > deferred.revision, { status: reopened.status, revision: reopened.revision });

  await clickReviewButton(fixture, '忽略');
  await waitReviewState(fixture, '已忽略');
  const ignored = cliIssueShow(fixture, conflictIssue.issue_id);
  await waitRowStatus(fixture, 'ATTENTION_CONFLICT_REASON', '已忽略');
  record('attention_ignore', ignored.status === 'ignored' && (await page.locator('.ms-review-detail').innerText()).includes('已忽略'), { status: ignored.status, revision: ignored.revision });
  await openIssues(fixture, 'ignored');
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-review-row')].some(row => row.innerText.includes('ATTENTION_CONFLICT_REASON') && row.innerText.includes('已忽略')), null, { timeout: 20000 });
  await openIssues(fixture, 'open');
  const openRowsAfterIgnore = await page.locator('.ms-review-row').count();
  record('attention_ignore_list_detail_synced', openRowsAfterIgnore === 0, { openRows: openRowsAfterIgnore });
  await shot(fixture, 'attention-ignored-light-1280');

  // 3. Idempotent duplicate with the current revision, then a stale revision conflict.
  const idempotent = await deliverTyped(fixture, {
    type: 'decide_mind_space_issue', issue_id: conflictIssue.issue_id, issue_revision: ignored.revision, action: 'ignore', reason: 'duplicate ignore',
  });
  const afterIdempotent = cliIssueShow(fixture, conflictIssue.issue_id);
  record('attention_duplicate_idempotent',
    idempotent.event?.result?.ok === true && afterIdempotent.status === 'ignored' && afterIdempotent.revision === ignored.revision,
    { result: idempotent.event?.result, revision: afterIdempotent.revision });

  const stale = await deliverTyped(fixture, {
    type: 'decide_mind_space_issue', issue_id: conflictIssue.issue_id, issue_revision: conflictIssue.revision, action: 'defer', reason: 'stale revision duplicate',
  });
  const afterStale = cliIssueShow(fixture, conflictIssue.issue_id);
  record('attention_duplicate_stale_conflict',
    stale.event?.result?.ok === false && stale.event?.result?.status === 'failed'
      && afterStale.status === 'ignored' && afterStale.revision === ignored.revision,
    { result: stale.event?.result, authoritative: { status: afterStale.status, revision: afterStale.revision } });

  // 4. Reopen, reassess with a real source, and verify the Proposal gate.
  await openIssues(fixture, 'all');
  await selectRow(fixture, 'ATTENTION_CONFLICT_REASON', '已忽略');
  await clickReviewButton(fixture, '重新打开');
  await waitReviewState(fixture, '待处理');
  organizerPlan = () => [{
    decision: 'create_new', category: 'knowledge', title: 'Attention 重评提案', filename: 'attention-reassess-重评提案',
    content: '重新评估后的受控提案 ATTENTION_REASSESS_TOKEN。', evidence: ['__OBS__'],
  }];
  const beforeReassessProposals = cliProposals(fixture).length;
  await clickReviewButton(fixture, '重新评估');
  await waitBanner(fixture, '重新评估');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('重新评估产生的提案'), null, { timeout: 60000 });
  const reassessDetail = await page.locator('.ms-review-detail').innerText();
  const proposalsAfterReassess = cliProposals(fixture);
  const reassessProposal = proposalsAfterReassess.find(item => JSON.stringify(item).includes('attention-reassess-重评提案'))
    ?? proposalsAfterReassess.find(item => item.kind === 'create_node' && proposalsAfterReassess.length > beforeReassessProposals);
  assert.ok(reassessProposal, `reassessment proposal missing: ${JSON.stringify(proposalsAfterReassess)}`);
  record('attention_reassess_creates_pending_proposal',
    reassessDetail.includes('重新评估产生的提案') && reassessProposal.state === 'pending' && reassessProposal.kind === 'create_node',
    { proposal_id: reassessProposal.proposal_id, state: reassessProposal.state, paths: reassessProposal.target_paths });
  await shot(fixture, 'attention-reassessed-proposal-light-1280');

  await openProposals(fixture, 'all');
  await selectRow(fixture, 'attention-reassess-重评提案', '待确认');
  const gateButtons = await page.locator('.ms-review-detail button').allInnerTexts();
  const vaultBeforeGate = await walkFiles(fixture.vault);
  let appliedBeforeGate = false;
  for (const file of vaultBeforeGate) if (file.endsWith('.md') && (await readFile(file, 'utf8').catch(() => '')).includes('ATTENTION_REASSESS_TOKEN')) appliedBeforeGate = true;
  record('attention_reassess_does_not_bypass_proposal',
    gateButtons.some(text => text.trim() === '批准') && !gateButtons.some(text => text.trim() === '提交应用') && !appliedBeforeGate,
    { buttons: gateButtons, appliedBeforeGate });

  await clickReviewButton(fixture, '批准');
  await waitReviewState(fixture, '已批准待应用');
  await clickReviewButton(fixture, '提交应用');
  await waitReviewState(fixture, '已应用');
  let appliedAfterCommit = false;
  for (const file of await walkFiles(fixture.vault)) {
    if (file.endsWith('.md') && (await readFile(file, 'utf8').catch(() => '')).includes('ATTENTION_REASSESS_TOKEN')) appliedAfterCommit = true;
  }
  record('attention_proposal_approve_commit_applied', appliedAfterCommit, { proposal_id: reassessProposal.proposal_id });

  // 5. CAS conflict does not overwrite a human edit (Conflicted state + keep manual).
  organizerPlan = () => [{
    decision: 'update_existing', node_id: fixture.archNode.node_id,
    old_text: 'CodeLeveler 是 **Agent Runtime**。',
    new_text: 'CodeLeveler 是 **Agent Runtime**。\n\nATTENTION_SUGGESTION_SHOULD_NOT_OVERWRITE。',
    reason: '补充架构说明',
  }];
  await proposeFromAsset(fixture, 'prop-update.txt');
  await openProposals(fixture, 'pending');
  await selectRow(fixture, '产品架构', '待确认');
  await clickReviewButton(fixture, '批准');
  await waitReviewState(fixture, '已批准待应用');
  const notePath = path.join(fixture.vault, '01-Projects', 'CodeLeveler', '产品架构.md');
  const beforeHash = cliNode(fixture, '01-Projects/CodeLeveler/产品架构.md').content_hash;
  await appendFile(notePath, '\n\nATTENTION_HUMAN_EDIT_KEEP。\n');
  await waitReconciled(fixture, '01-Projects/CodeLeveler/产品架构.md', beforeHash);
  await clickReviewButton(fixture, '提交应用');
  await waitReviewState(fixture, '冲突');
  const conflictFile = await readFile(notePath, 'utf8');
  const conflictButtons = await page.locator('.ms-review-detail button').allInnerTexts();
  record('attention_cas_conflict_not_overwritten',
    conflictFile.includes('ATTENTION_HUMAN_EDIT_KEEP') && !conflictFile.includes('ATTENTION_SUGGESTION_SHOULD_NOT_OVERWRITE')
      && conflictButtons.some(text => text.trim() === '保留人工版本') && conflictButtons.some(text => text.trim() === '重新评估'),
    { buttons: conflictButtons });
  await clickReviewButton(fixture, '保留人工版本');
  await waitBanner(fixture, '已保留当前人工版本');
  record('attention_conflict_keep_manual', (await readFile(notePath, 'utf8')).includes('ATTENTION_HUMAN_EDIT_KEEP'));
  await shot(fixture, 'attention-conflict-proposal-light-1280');

  // 6. Reject state.
  organizerPlan = () => [{
    decision: 'create_new', category: 'knowledge', title: '拒绝状态提案', filename: 'attention-reject-拒绝状态提案',
    content: '将被拒绝的提案 ATTENTION_REJECT_TOKEN。', evidence: ['__OBS__'],
  }];
  await proposeFromAsset(fixture, 'prop-reject.txt');
  await openProposals(fixture, 'pending');
  await selectRow(fixture, 'attention-reject-拒绝状态提案', '待确认');
  await clickReviewButton(fixture, '拒绝');
  await waitReviewState(fixture, '已拒绝');
  record('attention_reject_state', cliProposals(fixture, 'rejected').some(item => JSON.stringify(item).includes('attention-reject-拒绝状态提案')));

  // 7. Unknown timeout: freeze the bridge during approve, kill it, verify reconnect
  // and authoritative state (still pending, never auto-replayed).
  organizerPlan = () => [{
    decision: 'create_new', category: 'knowledge', title: '未知结果提案', filename: 'attention-unknown-未知结果提案',
    content: '超时不应自动重放的提案 ATTENTION_UNKNOWN_TOKEN。', evidence: ['__OBS__'],
  }];
  await proposeFromAsset(fixture, 'prop-unknown.txt');
  await openProposals(fixture, 'pending');
  await selectRow(fixture, 'attention-unknown-未知结果提案', '待确认');
  const bridgeAppPid = fixture.app.process().pid;
  const bridgeBefore = await ownedBridgePid(fixture, bridgeAppPid);
  process.kill(bridgeBefore, 'SIGSTOP');
  pausedBridge = bridgeBefore;
  await clickReviewButton(fixture, '批准');
  await waitBanner(fixture, '结果未知', 40000);
  const timeoutBanner = await page.locator('.ms-banner').innerText();
  record('attention_unknown_timeout_state', timeoutBanner.includes('结果未知') && timeoutBanner.includes('不会自动重放'), timeoutBanner);
  await shot(fixture, 'attention-unknown-timeout-light-1280');
  assert.equal(await ownedBridgePid(fixture, bridgeAppPid, bridgeBefore), bridgeBefore, 'the paused bridge is still the direct child of this Electron process');
  try { process.kill(bridgeBefore, 'SIGKILL'); } finally { pausedBridge = null; }
  await page.waitForFunction(() => document.querySelector('.ms-chrome-right')?.innerText.includes('Runtime 未连接'), null, { timeout: 10000 });
  await page.waitForFunction(() => document.querySelector('.ms-chrome-right')?.innerText.includes('Runtime 已连接'), null, { timeout: 30000 });
  const bridgeAfter = await ownedBridgePid(fixture, bridgeAppPid);
  assert.notEqual(bridgeAfter, bridgeBefore);
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('待确认'), null, { timeout: 20000 });
  const unknownProposal = cliProposals(fixture, 'pending').find(item => JSON.stringify(item).includes('attention-unknown-未知结果提案'));
  assert.ok(unknownProposal, 'unknown proposal should remain pending');
  record('attention_unknown_not_auto_replayed', unknownProposal.state === 'pending', { proposal_id: unknownProposal.proposal_id, bridge: { before: bridgeBefore, after: bridgeAfter } });

  // 8. After reconnect, re-query authoritative attention state and compare with CLI.
  await openIssues(fixture, 'all');
  await selectRow(fixture, 'ATTENTION_CONFLICT_REASON', '待处理');
  const authoritativeIssue = cliIssueShow(fixture, conflictIssue.issue_id);
  const issueDetailAfterReconnect = await page.locator('.ms-review-detail').innerText();
  const statusLabels = { open: '待处理', deferred: '已暂缓', resolved: '已解决', ignored: '已忽略', reassessing: '重新评估中' };
  const cliRows = cliIssues(fixture).map(issue => issue.status);
  const uiRows = await page.locator('.ms-review-row').allInnerTexts();
  record('attention_authoritative_state_after_reconnect',
    issueDetailAfterReconnect.includes(statusLabels[authoritativeIssue.status] ?? authoritativeIssue.status)
      && cliRows.length === uiRows.length && cliRows.every(status => statusLabels[status]),
    { cliStatuses: cliRows, uiRows: uiRows.map(row => row.slice(0, 80)) });

  record('attention_review_six_states_reverified', true, {
    approve_commit_applied: true, rejected: true, deferred: true, conflicted: true, unknown: true,
  });
  record('no_renderer_errors', evidence.errors.length === 0, evidence.errors);
  evidence.passed = evidence.checks.every(item => item.passed);
  console.error('[attention-complete] PASS');
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  console.error(`[attention-complete] FAIL: ${error?.message || error}`);
  if (fixture?.page) {
    evidence.debug = {
      banner: await fixture.page.locator('.ms-banner').allInnerTexts().catch(() => []),
      tech: await fixture.page.locator('.ms-tech-detail').allTextContents().catch(() => []),
      detail: await fixture.page.locator('.ms-review-detail').innerText().catch(() => ''),
      rows: await fixture.page.locator('.ms-review-row').allInnerTexts().catch(() => []),
      organizerCalls,
    };
  }
  process.exitCode = 1;
} finally {
  if (pausedBridge != null) {
    try {
      restorePausedBridge();
    } catch (error) {
      evidence.paused_bridge_restore_error = error?.message || String(error);
      evidence.passed = false;
      process.exitCode = 1;
      console.error(`[attention-complete] paused bridge restore failed: ${evidence.paused_bridge_restore_error}`);
    }
  }
  await writeFile(path.join(outDir, 'attention-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (fixture) await cleanupFixture(fixture);
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}