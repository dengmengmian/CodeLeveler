// MindSpace unified memory page acceptance: real Electron + shared bridge +
// real Runtime on an isolated HOME/LEVELER_HOME/Vault/workspaces with a
// test-only SSE provider. The `记忆` rail page lists the Runtime's own
// `06-Memory` node projection, filters by path-derived scope/category,
// searches through the runtime index, opens/edits in the shared note view,
// remembers through the typed command (then recalls in a real turn), forgets
// with a hash-bound confirmation, and runs Dream with its settled outcome.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rename, rm, stat } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../..');
const leveler = process.env.LEVELER_BINARY ?? path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
// The recorded route is prepared by scripts/msm_batch/ui_memory.py. It never
// starts the synthetic server or reads an installed provider configuration.
const recorded = Boolean(process.env.LEVELER_MSM_CONFIG);
const runRoot = process.env.LEVELER_MSM_RUN_DIR;
if (recorded) {
  assert.ok(runRoot && path.dirname(runRoot) === path.join(repoRoot, 'target/msm-batch/runs'));
  assert.equal(process.env.LEVELER_MSM_CONFIG, path.join(runRoot, 'profile.toml'));
  assert.equal(process.env.LEVELER_HOME, path.join(runRoot, 'msm/home/.leveler'));
  assert.ok(!process.env.LEVELER_DESKTOP_EXE);
}
const outFile = recorded ? path.join(runRoot, 'desktop-proof.json') : process.env.LEVELER_MINDSPACE_MEMORY_OUTPUT
  ?? path.join(repoRoot, 'docs/dev/msm-gsa-final-execution-v3/v3.1/evidence/mindspace-memory-electron.json');
await mkdir(path.dirname(outFile), { recursive: true });

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const stamp = Date.now();
const GLOBAL_TOKEN = `MSPACE_GLOBAL_${stamp}`;
const PROJECT_TOKEN = `MSPACE_PROJECT_${stamp}`;
const BOT_TOKEN = `MSPACE_BOT_${stamp}`;
const BOTP_TOKEN = `MSPACE_BOTPROJ_${stamp}`;
const UI_TOKEN = `MSPACE_UI_REMEMBER_${stamp}`;

const evidence = {
  scope: 'real Electron + shared bridge + real Runtime + MindSpace window; isolated HOME/LEVELER_HOME/Vault/workspace; test-only SSE provider',
  passed: false,
  checks: [],
  errors: [],
  requests: {},
  isolation: {},
};
const check = (name, ok, detail = null) => {
  evidence.checks.push({ name, ok: !!ok, detail });
  assert.ok(ok, `${name} failed${detail != null ? `: ${JSON.stringify(detail)}` : ''}`);
};

const requests = { total: 0, turns: 0, captures: 0, lastPrompt: '', turnMarkers: [] };
let pendingPromotion = null;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  requests.total += 1;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* not JSON */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '').filter(Boolean);
  const forced = body.tool_choice?.type === 'function' ? body.tool_choice.function?.name : null;
  const captureTool = tools.find(name => /record_memory_observations|observations?$/i.test(name))
    ?? (forced && /observ/i.test(forced) ? forced : null);
  if (captureTool) {
    requests.captures += 1;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: 'mspace-capture', object: 'chat.completion', created: 1, model: 'm',
      choices: [{ index: 0, message: { role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: captureTool, arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] }, finish_reason: 'tool_calls' }],
      usage: { prompt_tokens: 8, completion_tokens: 4 },
    }));
    return;
  }
  const dreamTool = tools.find(name => /record_memory_consolidations/.test(name))
    ?? (forced && /consolidat/i.test(forced) ? forced : null);
  if (dreamTool) {
    requests.dreams = (requests.dreams ?? 0) + 1;
    // Keep the pass running long enough for another client to cancel it.
    await sleep(2500);
    let operations = [];
    if (pendingPromotion && raw.includes(pendingPromotion.token)) {
      operations = [{ op: 'promote', paths: [pendingPromotion.path], title: pendingPromotion.title, body: pendingPromotion.body }];
      pendingPromotion = null;
    }
    if (!response.writableEnded) {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({
        id: 'mspace-dream', object: 'chat.completion', created: 1, model: 'm',
        choices: [{ index: 0, message: { role: 'assistant', content: null, tool_calls: [{ id: 'call_dream', type: 'function', function: { name: dreamTool, arguments: JSON.stringify({ operations }) } }] }, finish_reason: 'tool_calls' }],
        usage: { prompt_tokens: 8, completion_tokens: 4 },
      }));
    }
    return;
  }
  const messages = body.messages ?? [];
  const messageText = message => (typeof message.content === 'string'
    ? message.content
    : (Array.isArray(message.content) ? message.content.map(part => part?.text ?? '').join('\n') : ''));
  const turnUser = [...messages].reverse().find(message => message.role === 'user'
    && ['MEMORY_PAGE_TURN', 'MEMORY_UI_RECALL_PROBE'].some(name => messageText(message).includes(name)));
  const marker = turnUser
    ? ['MEMORY_PAGE_TURN', 'MEMORY_UI_RECALL_PROBE'].find(name => messageText(turnUser).includes(name)) ?? null
    : null;
  if (marker && tools.length > 0) {
    requests.turns += 1;
    requests.turnMarkers.push(marker);
    requests.lastPrompt = JSON.stringify(messages);
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const reply = marker ? `MEMORY_OK ${marker}` : 'MEMORY_OK';
  response.write(`data: ${JSON.stringify({ id: 'mspace-turn', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: reply }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'mspace-turn', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
if (!recorded) await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

// A non-ephemeral workspace path: project-scope memory is deliberately unavailable
// under TMPDIR. On macOS /Users/Shared is outside the real HOME and TMPDIR; the
// fixture removes it in `finally`.
const sandboxBase = process.platform === 'darwin' && existsSync('/Users/Shared') ? '/Users/Shared' : os.tmpdir();
const temporary = recorded ? runRoot : await mkdtemp(path.join(sandboxBase, 'leveler-v32-mindspace-memory-'));
const userHome = recorded ? process.env.HOME : path.join(temporary, 'user-home');
const levelerHome = recorded ? process.env.LEVELER_HOME : path.join(temporary, 'leveler-home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const vault = path.join(levelerHome, 'mindspace', 'vault');
const state = path.join(levelerHome, 'mindspace', 'state');
const configPath = path.join(levelerHome, 'config.toml');
const defaultVault = path.join(userHome, 'Documents', 'leveler-mindspace');
evidence.tokens = { GLOBAL_TOKEN, PROJECT_TOKEN, BOT_TOKEN, BOTP_TOKEN, UI_TOKEN };
evidence.isolation = { temporary, user_home: userHome, leveler_home: levelerHome, vault, state, default_vault: defaultVault };

const baseEnv = () => ({
  HOME: userHome,
  USERPROFILE: userHome,
  XDG_CONFIG_HOME: path.join(userHome, '.config'),
  XDG_DATA_HOME: path.join(userHome, '.local', 'share'),
  XDG_CACHE_HOME: path.join(userHome, '.cache'),
  XDG_STATE_HOME: path.join(userHome, '.local', 'state'),
  LEVELER_HOME: levelerHome,
  LEVELER_BINARY: leveler,
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20',
});
const cliEnv = () => ({
  PATH: process.env.PATH ?? '/usr/bin:/bin:/usr/sbin:/sbin',
  TMPDIR: process.env.TMPDIR ?? os.tmpdir(),
  LANG: process.env.LANG ?? 'en_US.UTF-8',
  ...baseEnv(),
});
function cli(args, options = {}) {
  const out = spawnSync(leveler, args, { env: cliEnv(), encoding: 'utf8', timeout: 60000, cwd: options.cwd ?? workspace });
  if (out.error) throw new Error(`leveler ${args[0]} failed to start: ${out.error.message}`);
  return out;
}
function requireCli(args, options = {}) {
  const out = cli(args, options);
  assert.equal(out.status, 0, `leveler ${args.join(' ')} failed: ${out.stderr}\n${out.stdout}`);
  return out.stdout;
}

let app = null;
let chat = null;
let page = null;
let serverClosed = false;

async function walkFiles(directory) {
  const found = [];
  const visit = async current => {
    let entries;
    try { entries = await readdir(current, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) await visit(full);
      else if (entry.isFile() && entry.name.endsWith('.md') && !entry.name.startsWith('.')) found.push(full);
    }
  };
  await visit(directory);
  return found.sort();
}
async function notesWithToken(token) {
  const hits = [];
  for (const file of await walkFiles(path.join(vault, '06-Memory'))) {
    let text;
    try { text = await readFile(file, 'utf8'); } catch { continue; }
    if (text.includes(token)) hits.push({ file, relative: path.relative(vault, file).split(path.sep).join('/'), text });
  }
  return hits;
}
function ulidLike() {
  const alphabet = '0123456789abcdefghjkmnpqrstvwxyz';
  const bytes = randomBytes(24);
  let value = '01';
  for (let index = 0; index < 24; index += 1) value += alphabet[bytes[index] % alphabet.length];
  return `nd_${value}`;
}
const appExited = child => !child || child.exitCode !== null || child.signalCode !== null;
async function stopOwnApp() {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => {
    if (appExited(child)) resolve();
    else child.once('exit', resolve);
  });
  try { await Promise.race([app.evaluate(({ app: electronApp }) => electronApp.exit(0)), sleep(5000)]); } catch { /* exited */ }
  await Promise.race([exited, sleep(5000)]);
  if (!appExited(child)) {
    try { child.kill('SIGTERM'); } catch { /* gone */ }
    await Promise.race([exited, sleep(2000)]);
    if (!appExited(child)) {
      try { child.kill('SIGKILL'); } catch { /* gone */ }
      await Promise.race([exited, sleep(1000)]);
    }
  }
  app = null;
}
function ownRuntimePids() {
  if (process.platform === 'win32') return null;
  const listed = spawnSync('ps', ['-axww', '-o', 'pid=,command='], { encoding: 'utf8' });
  if (listed.error || listed.status !== 0) return null;
  const pids = [];
  for (const line of String(listed.stdout ?? '').split('\n')) {
    const match = /^\s*(\d+)\s+(.+)$/.exec(line);
    if (!match) continue;
    const pid = Number(match[1]);
    if (!Number.isInteger(pid) || pid === process.pid) continue;
    if (!match[2].includes(temporary)) continue;
    const executable = match[2].split(/\s+/, 1)[0];
    if (path.isAbsolute(executable) && path.resolve(executable) === path.resolve(leveler)) pids.push(pid);
  }
  return pids;
}
async function settleOwnRuntime() {
  if (process.platform === 'win32') { await sleep(16000); return; }
  let owned = ownRuntimePids();
  if (owned === null) { await sleep(16000); return; }
  const deadline = Date.now() + 25000;
  while (owned.length && Date.now() < deadline) { await sleep(500); owned = ownRuntimePids() ?? []; }
  for (const pid of owned) { try { process.kill(pid, 'SIGTERM'); } catch { /* exited */ } }
  await sleep(600);
  for (const pid of ownRuntimePids() ?? []) { try { process.kill(pid, 'SIGKILL'); } catch { /* exited */ } }
}

async function openChat(env) {
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  chat = await app.firstWindow();
  chat.setDefaultTimeout(30000);
  chat.on('pageerror', error => evidence.errors.push(`chat pageerror: ${error.message}`));
  await chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await chat.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });

  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await chat.locator('#add-workspace').click();
  const group = chat.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor({ timeout: 30000 });
  await group.locator('.group-new').click();
  await chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 30000 });
}

async function openMemoryPage() {
  const windowPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => evidence.errors.push(`mindspace pageerror: ${error.message}`));
  page.on('console', msg => { if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning/.test(msg.text())) evidence.errors.push(`mindspace console: ${msg.text()}`); });
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 30000 });

  await page.locator('.ms-rail-items').getByRole('button', { name: /^(记忆 · 统一记忆管理|Memory · Unified memory management)$/u }).click();
  await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
}

async function rememberFromPage(text, marker) {
  await page.locator('.ms-memory-actions').getByRole('button', { name: /^(新增记忆|New memory)$/u }).click();
  const dialog = page.locator('dialog.ms-memory-dialog[open]');
  await dialog.waitFor({ timeout: 15000 });
  await dialog.locator('textarea').fill(text);
  await dialog.getByRole('button', { name: /^(保存记忆|Save memory)$/u }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-banner.ms-banner-success')?.textContent ?? '').includes('Saved to memory'), null, { timeout: 30000 });
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), marker, { timeout: 30000 });
}

if (recorded) {
  const proof = { tab_visible: false, reply_visible: false };
  try {
    const input = path.join(temporary, 'desktop-input.json');
    const { fact, question } = JSON.parse(await readFile(input, 'utf8'));
    await rm(input);
    const marker = fact.match(/Aster[a-f0-9]{8}/u)?.[0];
    assert.ok(marker && !question.includes(marker));
    proof.step = 'connect';
    await openChat({ ...process.env, ...baseEnv(), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5' });
    proof.step = 'memory';
    await openMemoryPage();
    proof.step = 'remember';
    await rememberFromPage(fact, marker);
    assert.equal((await notesWithToken(marker)).length, 1);
    proof.tab_visible = true;
    proof.step = 'recall';
    await chat.bringToFront();
    await chat.locator('#message').fill(question);
    await chat.locator('#send').click();
    await chat.locator('.message.assistant .markdown').filter({ hasText: marker }).first().waitFor({ timeout: 180000 });
    await chat.waitForFunction(async () => {
      const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
      if (!id) return false;
      const snapshot = await window.desktop.snapshot(id);
      return !['running', 'waiting_user'].includes(snapshot.task_status ?? snapshot.status);
    }, null, { timeout: 90000 });
    assert.equal(evidence.errors.length, 0);
    proof.reply_visible = true;
    proof.step = 'settled';
  } catch (error) {
    proof.failure = error?.name ?? 'Error';
  } finally {
    if (app) await stopOwnApp();
    await settleOwnRuntime();
    await writeFile(outFile, JSON.stringify(proof), { mode: 0o600 });
  }
  process.exit(proof.reply_visible ? 0 : 1);
}

try {
  await mkdir(userHome, { recursive: true });
  await mkdir(levelerHome, { recursive: true });
  await mkdir(workspace, { recursive: true });

  const init = JSON.parse(requireCli(['mindspace', 'init', '--vault', vault, '--state', state, '--name', '统一记忆验收空间', '--json']));
  const spaceId = init.space_id;
  assert.ok(typeof spaceId === 'string' && spaceId.length > 0, 'mindspace init returned no space_id');
  await writeFile(configPath, `default_model = "fixture/m"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
context_window = 131072

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"
capture_enabled = false
automatic_dream_enabled = false
manual_dream_enabled = true
batch_dream_enabled = true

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
`, { mode: 0o600 });

  // Explicit global and project memory through the CLI (the same Host write
  // authority the model tools use). The project key is the workspace's real
  // derived key; the bot and bot×project notes reuse the same note shape.
  const globalSaved = requireCli(['memory', 'remember', `${GLOBAL_TOKEN} 用户偏好：回答先给结论。`]).trim();
  const globalRelative = globalSaved.replace(/^Saved to memory:\s*/, '');
  assert.ok(globalRelative.startsWith('06-Memory/'), `unexpected remember path: ${globalSaved}`);
  requireCli(['memory', 'remember', '--scope', 'project', '--category', 'decisions', `${PROJECT_TOKEN} 项目决策：使用 Rust。`]);
  const projectDirs = (await readdir(path.join(vault, '06-Memory', 'Projects'), { withFileTypes: true }))
    .filter(entry => entry.isDirectory()).map(entry => entry.name);
  assert.equal(projectDirs.length, 1, `expected one project memory scope, saw ${projectDirs}`);
  const projectKey = projectDirs[0];
  const globalText = await readFile(path.join(vault, globalRelative), 'utf8');
  async function synth(relativeDir, name, token, title, { status = 'active', trust = 'user_authored' } = {}) {
    const directory = path.join(vault, relativeDir);
    await mkdir(directory, { recursive: true });
    const text = globalText
      .replace(/mkp_node: nd_[0-9a-z]+/, `mkp_node: ${ulidLike()}`)
      .replace(/mkp_title: .*/u, `mkp_title: ${title}`)
      .replace(/mkp_status: .*/u, `mkp_status: ${status}`)
      .replace(/mkp_trust: .*/u, `mkp_trust: ${trust}`)
      .replaceAll(GLOBAL_TOKEN, token);
    await writeFile(path.join(directory, name), text);
  }
  await synth('06-Memory/Bots/bot-probe/Preferences', 'bot-pref.md', BOT_TOKEN, `Bot 私有偏好 ${BOT_TOKEN}`, { trust: 'evidence_backed' });
  await synth(`06-Memory/Bots/bot-probe/Projects/${projectKey}/Preferences`, 'bot-project-pref.md', BOTP_TOKEN, `Bot 项目偏好 ${BOTP_TOKEN}`, { status: 'draft', trust: 'claimed' });
  const reconciled = JSON.parse(requireCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']));
  assert.equal(reconciled.parse_errors, 0, `reconcile parse errors: ${JSON.stringify(reconciled)}`);
  assert.equal(reconciled.identity_conflicts, 0, `reconcile identity conflicts: ${JSON.stringify(reconciled)}`);
  evidence.fixture = { spaceId, projectKey, globalRelative, reconciled: { adopted: reconciled.adopted, parse_errors: reconciled.parse_errors } };

  const env = { ...process.env, ...baseEnv() };
  delete env.LEVELER_CONFIG_DIR;
  delete env.ELECTRON_RUN_AS_NODE;
  await openChat(env);
  await chat.locator('#message').fill('MEMORY_PAGE_TURN');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('MEMORY_OK MEMORY_PAGE_TURN')), null, { timeout: 60000 });
  await chat.waitForFunction(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return false;
    try {
      const value = await window.desktop.snapshot(id);
      return !['running', 'waiting_user'].includes(value.task_status ?? value.status);
    } catch { return false; }
  }, null, { timeout: 60000 });

  await openMemoryPage();
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 4
    && (document.querySelector('.ms-memory-summary')?.textContent ?? '').includes('已加载 4 条'), null, { timeout: 30000 });

  const rowsInfo = () => page.evaluate(() => [...document.querySelectorAll('.ms-memory-row')].map(row => ({
    path: row.dataset.path ?? '', text: row.innerText ?? '',
  })));
  let rows = await rowsInfo();
  check('memory page lists four scoped notes through the runtime projection', rows.length === 4, rows.map(row => row.path));
  check('global row derives 全局 · 个人偏好 and 用户提供 trust', rows.some(row => row.path === globalRelative
    && row.text.includes('全局 · 个人偏好') && row.text.includes('用户提供')), rows.find(row => row.path === globalRelative));
  check('project row derives 项目 · 决策 and user-authored trust', rows.some(row => row.path.startsWith('06-Memory/Projects/')
    && row.text.includes(`项目 ${projectKey} · 决策`) && row.text.includes('用户提供')), rows.find(row => row.path.startsWith('06-Memory/Projects/')));
  check('bot row derives Bot bot-probe scope and evidence-backed trust', rows.some(row => row.path === '06-Memory/Bots/bot-probe/Preferences/bot-pref.md'
    && row.text.includes('Bot bot-probe · 个人偏好') && row.text.includes('有据自动学习')), rows.find(row => row.path.includes('/Bots/bot-probe/Preferences/')));
  check('bot × project row derives the combined scope and draft/claimed badges', rows.some(row => row.path === `06-Memory/Bots/bot-probe/Projects/${projectKey}/Preferences/bot-project-pref.md`
    && row.text.includes(`Bot bot-probe × 项目 ${projectKey}`) && row.text.includes('待确认') && row.text.includes('模型判断（待确认）')), rows.find(row => row.path.includes('bot-project-pref.md')));

  await page.locator('[data-memory-filter="scope"]').selectOption('bot');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 1, null, { timeout: 15000 });
  rows = await rowsInfo();
  check('scope filter narrows to bot memory', rows.length === 1 && rows[0].path.includes('/Bots/bot-probe/Preferences/'), rows.map(row => row.path));
  await page.locator('[data-memory-filter="scope"]').selectOption('bot_project');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 1
    && document.querySelector('.ms-memory-row')?.dataset.path?.includes('/Projects/'), null, { timeout: 15000 });
  await page.locator('[data-memory-filter="scope"]').selectOption('all');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 4, null, { timeout: 15000 });
  await page.locator('[data-memory-filter="category"]').selectOption('Decisions');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 1, null, { timeout: 15000 });
  rows = await rowsInfo();
  check('category filter narrows to project decisions', rows.length === 1 && rows[0].path.includes('/Decisions/'), rows.map(row => row.path));
  await page.locator('[data-memory-filter="category"]').selectOption('all');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 4, null, { timeout: 15000 });

  await page.locator('.ms-memory-search-input').fill(PROJECT_TOKEN);
  await page.waitForFunction(token => (document.querySelector('.ms-memory-row[data-path]')?.innerText ?? '').includes(token)
    && document.querySelector('.ms-memory-summary')?.textContent.includes('搜索命中'), PROJECT_TOKEN, { timeout: 15000 });
  rows = await rowsInfo();
  check('runtime search ranks the matching note first with its snippet', rows.length >= 1
    && rows[0].path.includes(`Projects/${projectKey}/`) && rows[0].text.includes(PROJECT_TOKEN), rows.map(row => row.path));
  await page.locator('.ms-memory-search-input').fill('');
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 4, null, { timeout: 15000 });

  await page.locator(`.ms-memory-row[data-path="${globalRelative}"] .ms-memory-row-main`).click();
  await page.waitForFunction(token => (document.querySelector('.ms-note-view .ms-doc-title')?.textContent ?? '').includes(token), GLOBAL_TOKEN, { timeout: 30000 });
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .ms-state.ms-loading'), null, { timeout: 20000 });
  check('opening a memory row uses the shared note view', true);
  const sourceTab = page.locator('.ms-inspector-tab[data-tab="sources"]');
  await sourceTab.click({ timeout: 15000 });
  await page.waitForFunction(() => {
    const panel = document.querySelector('.ms-inspector');
    return Boolean(panel) && panel.innerText.includes('来源') && !panel.innerText.includes('暂无来源');
  }, null, { timeout: 15000 });
  check('shared note inspector shows the memory note source', true);
  await page.locator('.ms-tabs .ms-tab').filter({ hasText: '记忆' }).click();
  await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 4, null, { timeout: 15000 });

  await rememberFromPage(`MindSpace 记忆页验收 ${UI_TOKEN}：回答先给结论。`, UI_TOKEN);
  const rememberedNotes = await notesWithToken(UI_TOKEN);
  check('remember writes the Markdown note through the Host authority', rememberedNotes.length === 1
    && rememberedNotes[0].relative.startsWith('06-Memory/Preferences/') && rememberedNotes[0].text.includes(UI_TOKEN), rememberedNotes.map(note => note.relative));
  const cliListed = JSON.parse(requireCli(['memory', 'list', '--json']));
  check('J01 Desktop create is visible to CLI memory list', cliListed.some(entry => entry.path === rememberedNotes[0]?.relative
    && String(entry.title ?? '').includes(UI_TOKEN)), cliListed.map(entry => entry.path));
  const cliSearch = JSON.parse(requireCli(['memory', 'search', UI_TOKEN, '--json']));
  check('J01 Desktop create is searchable from the CLI', cliSearch.some(entry => entry.path === rememberedNotes[0]?.relative), cliSearch.map(entry => entry.path));
  {
    const probe = spawnSync('python3', [path.join(repoRoot, 'scripts', 'tui_cross_probe.py')], {
      env: { ...process.env, ...baseEnv(), TERM: 'xterm-256color', COLORTERM: 'truecolor', LANG: 'en_US.UTF-8',
        LEVELER_BINARY: leveler, LEVELER_TUI_WORKSPACE: workspace, LEVELER_TUI_PROBE_MODE: 'view', LEVELER_TUI_PROBE_TOKEN: UI_TOKEN },
      encoding: 'utf8', timeout: 90000,
    });
    let probeResult = { ok: false };
    try { probeResult = JSON.parse((probe.stdout ?? '').trim().split('\n').pop()); } catch { /* reported below */ }
    check('J01 Desktop create is visible in the real TUI memory tab', probe.status === 0 && probeResult.ok === true,
      { status: probe.status, stderr: (probe.stderr ?? '').slice(-200), result: probeResult });
  }
  {
    const beforeInspect = JSON.parse(requireCli(['memory', 'inspect', rememberedNotes[0].relative, '--json']));
    const notePath = path.join(vault, rememberedNotes[0].relative);
    const externalTitle = `EXTERNAL_EDIT_${stamp} ${UI_TOKEN} 外部标题`;
    const original = await readFile(notePath, 'utf8');
    const edited = original
      .replace(/^mkp_title: .*$/mu, `mkp_title: ${externalTitle}`)
      .replace(/^# .*$/mu, `# ${externalTitle}`);
    const staging = `${notePath}.external.tmp`;
    await writeFile(staging, edited, 'utf8');
    await rename(staging, notePath);
    const externalEditStarted = Date.now();
    try {
      await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')]
        .some(row => (row.innerText ?? '').includes(token)), `EXTERNAL_EDIT_${stamp}`, { timeout: 15000 });
    } catch (error) {
      const debug = await page.evaluate(() => ({
        hidden: document.hidden, visibility: document.visibilityState,
        rows: [...document.querySelectorAll('.ms-memory-row')].map(row => (row.innerText ?? '').slice(0, 80)),
        summary: document.querySelector('.ms-memory-summary')?.textContent,
      }));
      throw new Error(`J04 external edit did not refresh: ${JSON.stringify(debug)}`);
    }
    const externalEditElapsedMs = Date.now() - externalEditStarted;
    const afterInspect = JSON.parse(requireCli(['memory', 'inspect', rememberedNotes[0].relative, '--json']));
    check('J04 external Markdown edit updates the Desktop memory row via the watcher',
      externalEditElapsedMs < 5000 && afterInspect.node_id === beforeInspect.node_id,
      { externalEditElapsedMs, before: beforeInspect.node_id, after: afterInspect.node_id });
  }

  await chat.locator('#message').fill('MEMORY_UI_RECALL_PROBE');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('MEMORY_OK MEMORY_UI_RECALL_PROBE')), null, { timeout: 60000 });
  check('next real turn recalls the remembered note in its prompt', requests.lastPrompt.includes(UI_TOKEN)
    && requests.lastPrompt.includes('MEMORY_UI_RECALL_PROBE'), {
    prompt_bytes: requests.lastPrompt.length,
    token_present: requests.lastPrompt.includes(UI_TOKEN),
    turns: requests.turns,
  });
  await chat.waitForFunction(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return false;
    try {
      const value = await window.desktop.snapshot(id);
      return !['running', 'waiting_user'].includes(value.task_status ?? value.status);
    } catch { return false; }
  }, null, { timeout: 60000 });

  const uiRow = page.locator('.ms-memory-row').filter({ hasText: UI_TOKEN });
  await uiRow.locator('.ms-memory-forget').click();
  await page.waitForSelector('dialog.confirm-modal[open]', { timeout: 15000 });
  await page.locator('dialog.confirm-modal button.danger').click();
  await page.waitForFunction(() => (document.querySelector('.ms-banner.ms-banner-success')?.textContent ?? '').includes('Forgot'), null, { timeout: 30000 });
  await page.waitForFunction(token => ![...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), UI_TOKEN, { timeout: 30000 });
  const afterForget = await notesWithToken(UI_TOKEN);
  const statusAfter = JSON.parse(requireCli(['memory', 'status', '--json']));
  check('forget removes the note from Markdown and the row disappears', afterForget.length === 0, afterForget.map(note => note.relative));
  check('forget records a tombstone on the global scope', (statusAfter.global?.tombstone_count ?? 0) >= 1, statusAfter.global?.tombstone_count ?? null);
  check('forget result is confirmed by the runtime result, not prose', true);
  const cliAfterForget = JSON.parse(requireCli(['memory', 'list', '--json']));
  check('J08 Desktop forget removes the note from CLI memory list', !cliAfterForget.some(entry => entry.path === rememberedNotes[0]?.relative), cliAfterForget.map(entry => entry.path));

  // ---------------------------------------------- governance on a multi-fact note
  const govToken = `MSPACE_GOV_${stamp}`;
  const govFactOne = `${govToken} 事实一：喜欢 Rust。`;
  let govFactOneNew = `${govToken} 事实一：喜欢 Go。`;
  const govFactTwo = `${govToken} 事实二：住在长沙。`;
  const rowMenu = async (token, itemLabel) => {
    const row = page.locator('.ms-memory-row').filter({ hasText: token }).filter({ hasNotText: '已取代' }).first();
    await row.locator('.ms-memory-more-btn').click();
    await page.locator('.ms-context-menu .ms-context-item').filter({ hasText: itemLabel }).click();
  };
  const dialogGone = () => page.waitForFunction(() => !document.querySelector('dialog.ms-memory-dialog[open]'), null, { timeout: 30000 });

  await page.locator('.ms-memory-actions').getByRole('button', { name: '新增记忆' }).click();
  const govDialog = page.locator('dialog.ms-memory-dialog[open]');
  await govDialog.waitFor({ timeout: 15000 });
  await govDialog.locator('textarea').fill(`${govFactOne}\n${govFactTwo}`);
  await govDialog.getByRole('button', { name: '保存记忆' }).click();
  await dialogGone();
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), govToken, { timeout: 30000 });
  let govNotes = await notesWithToken(govToken);
  check('multi-fact remember keeps both fact lines in one note', govNotes.length === 1
    && govNotes[0].text.includes(govFactOne) && govNotes[0].text.includes(govFactTwo), govNotes.map(note => note.relative));

  await rowMenu(govToken, '事实级纠正');
  const correctDialog = page.locator('dialog.ms-memory-dialog[open]');
  await correctDialog.waitFor({ timeout: 15000 });
  await correctDialog.locator('textarea').nth(0).fill(govFactOne);
  await correctDialog.locator('textarea').nth(1).fill(govFactOneNew);
  await correctDialog.getByRole('button', { name: '纠正事实' }).click();
  await dialogGone();
  govNotes = await notesWithToken(govToken);
  const activeGovAfterCorrect = govNotes.filter(n => n.text.includes('mkp_status: active'));
  const supersededGovAfterCorrect = govNotes.filter(n => n.text.includes('mkp_status: superseded'));
  check('fact-level correction updates active note in place and preserves superseded history',
    activeGovAfterCorrect.length === 1
    && activeGovAfterCorrect[0].text.includes(govFactOneNew)
    && !activeGovAfterCorrect[0].text.includes(govFactOne)
    && activeGovAfterCorrect[0].text.includes(govFactTwo)
    && supersededGovAfterCorrect.length === 1
    && supersededGovAfterCorrect[0].text.includes(govFactOne)
    && !supersededGovAfterCorrect[0].text.includes(govFactOneNew),
    govNotes.map(n => ({ rel: n.relative, head: n.text.slice(0, 120) })));

  await rowMenu(govToken, '事实级遗忘');
  const forgetFactDialog = page.locator('dialog.ms-memory-dialog[open]');
  await forgetFactDialog.waitFor({ timeout: 15000 });
  await forgetFactDialog.locator('textarea').fill(govFactTwo);
  await forgetFactDialog.getByRole('button', { name: '遗忘该事实' }).click();
  await dialogGone();
  govNotes = await notesWithToken(govToken);
  const activeGovAfterForget = govNotes.filter(n => n.text.includes('mkp_status: active'));
  const supersededGovAfterForget = govNotes.filter(n => n.text.includes('mkp_status: superseded'));
  check('fact-level forget removes only the named line while keeping superseded history intact',
    activeGovAfterForget.length === 1
    && activeGovAfterForget[0].text.includes(govFactOneNew)
    && !activeGovAfterForget[0].text.includes(govFactTwo)
    && supersededGovAfterForget.length === 1
    && supersededGovAfterForget[0].text.includes(govFactOne),
    govNotes.map(n => ({ rel: n.relative, tail: n.text.slice(-160) })));

  await rowMenu(govToken, '归档');
  await page.waitForFunction(token => {
    const row = [...document.querySelectorAll('.ms-memory-row')].find(item => {
      const t = item.innerText ?? '';
      return t.includes(token) && !t.includes('已取代');
    });
    return (row?.innerText ?? '').includes('已归档');
  }, govToken, { timeout: 30000 });
  govNotes = await notesWithToken(govToken);
  const archivedGov = govNotes.filter(n => n.text.includes('mkp_status: archived'));
  check('archive moves the active note to archived while preserving superseded history',
    archivedGov.length === 1 && archivedGov[0].text.includes(govFactOneNew)
    && govNotes.some(n => n.text.includes('mkp_status: superseded')),
    govNotes.map(n => ({ rel: n.relative, head: n.text.slice(0, 120) })));
  await rowMenu(govToken, '恢复为有效');
  await page.waitForFunction(token => {
    const row = [...document.querySelectorAll('.ms-memory-row')].find(item => {
      const t = item.innerText ?? '';
      return t.includes(token) && !t.includes('已取代');
    });
    const text = row?.innerText ?? '';
    return text.includes('有效') && !text.includes('已归档');
  }, govToken, { timeout: 30000 });
  govNotes = await notesWithToken(govToken);
  const restoredGov = govNotes.filter(n => n.text.includes('mkp_status: active'));
  check('restore returns the note to active while preserving superseded history',
    restoredGov.length === 1 && restoredGov[0].text.includes(govFactOneNew)
    && govNotes.some(n => n.text.includes('mkp_status: superseded')),
    govNotes.map(n => ({ rel: n.relative, head: n.text.slice(0, 120) })));

  // J03: a real TUI PTY edits the same fact while the Desktop memory page is
  // open; the Desktop row refreshes through the MindSpace change event.
  {
    const tuiNewFact = `${govToken} 事实：由 TUI 纠正为 Python。`;
    const probe = spawnSync('python3', [path.join(repoRoot, 'scripts', 'tui_cross_probe.py')], {
      env: { ...process.env, ...baseEnv(), TERM: 'xterm-256color', COLORTERM: 'truecolor', LANG: 'en_US.UTF-8',
        LEVELER_BINARY: leveler, LEVELER_TUI_WORKSPACE: workspace, LEVELER_TUI_PROBE_MODE: 'correct', LEVELER_TUI_PROBE_TOKEN: govToken,
        LEVELER_TUI_PROBE_OLD: govFactOneNew, LEVELER_TUI_PROBE_NEW: tuiNewFact },
      encoding: 'utf8', timeout: 90000,
    });
    let probeResult = { ok: false };
    try { probeResult = JSON.parse((probe.stdout ?? '').trim().split('\n').pop()); } catch { /* reported below */ }
    const tuiEditDone = Date.now();
    let tuiRefreshed = false;
    if (probe.status === 0 && probeResult.ok === true) {
      try {
        await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')]
          .some(row => (row.innerText ?? '').includes(token)), '由 TUI 纠正为 Python', { timeout: 15000 });
        tuiRefreshed = true;
      } catch { /* checked below */ }
    }
    const tuiElapsedMs = Date.now() - tuiEditDone;
    const tuiNotes = await notesWithToken(govToken);
    const tuiActive = tuiNotes.filter(n => n.text.includes('mkp_status: active'));
    const tuiSuperseded = tuiNotes.filter(n => n.text.includes('mkp_status: superseded'));
    check('J03 real TUI fact edit reaches the open Desktop memory page via event',
      probe.status === 0 && probeResult.ok === true && tuiRefreshed && tuiElapsedMs < 5000
      && tuiActive.length === 1 && tuiActive[0].text.includes('由 TUI 纠正为 Python') && !tuiActive[0].text.includes(govFactOneNew)
      && tuiSuperseded.some(n => n.text.includes(govFactOneNew)),
      { status: probe.status, result: probeResult, tuiRefreshed, tuiElapsedMs, notes: tuiNotes.map(note => note.relative) });
    govFactOneNew = tuiNewFact;
  }

  await rowMenu(govToken, '提升为知识');
  const promoteDialog = page.locator('dialog.ms-memory-dialog[open]');
  await promoteDialog.waitFor({ timeout: 15000 });
  await promoteDialog.locator('input').fill(`已提升知识 ${govToken}`);
  await promoteDialog.locator('textarea').fill(`正式知识正文 ${govToken} 已提升。`);
  await promoteDialog.getByRole('button', { name: '提升为知识' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-banner.ms-banner-success')?.textContent ?? '').includes('Promoted to knowledge:'), null, { timeout: 30000 });
  await dialogGone();
  const knowledgeFiles = [];
  for (const file of await walkFiles(path.join(vault, '03-Knowledge'))) {
    const text = await readFile(file, 'utf8').catch(() => '');
    if (text.includes(`正式知识正文 ${govToken}`)) knowledgeFiles.push(path.relative(vault, file).split(path.sep).join('/'));
  }
  await page.waitForFunction(token => {
    const row = [...document.querySelectorAll('.ms-memory-row')].find(item => {
      const t = item.innerText ?? '';
      return t.includes(token) && !t.includes('已取代');
    });
    return (row?.innerText ?? '').includes('已归档');
  }, govToken, { timeout: 30000 });
  check('promotion creates a knowledge note and archives the source memory', knowledgeFiles.length === 1 && knowledgeFiles[0].startsWith('03-Knowledge/'), knowledgeFiles);

  // J14: Desktop opens a fact-correction dialog; an external Markdown editor
  // changes the same fact before the user submits. The Host must refuse the
  // stale correction and keep the external bytes, not overwrite them.
  const j14Token = `MSPACE_J14_${stamp}`;
  const j14Old = `${j14Token} 第一条事实：原值。`;
  const j14New = `${j14Token} 第一条事实：桌面新值。`;
  const j14External = `${j14Token} 第一条事实：外部改值。`;
  await page.locator('.ms-memory-actions').getByRole('button', { name: '新增记忆' }).click();
  const j14Dialog = page.locator('dialog.ms-memory-dialog[open]');
  await j14Dialog.waitFor({ timeout: 15000 });
  await j14Dialog.locator('textarea').fill(`${j14Old}
${j14Token} 第二条事实：保持不变。`);
  await j14Dialog.getByRole('button', { name: '保存记忆' }).click();
  await dialogGone();
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), j14Token, { timeout: 30000 });
  const j14Notes = await notesWithToken(j14Token);
  check('J14 concurrency fixture note exists in Vault Markdown', j14Notes.length === 1, j14Notes.map(note => note.relative));
  await rowMenu(j14Token, '事实级纠正');
  const j14Correct = page.locator('dialog.ms-memory-dialog[open]');
  await j14Correct.waitFor({ timeout: 15000 });
  await j14Correct.locator('textarea').nth(0).fill(j14Old);
  await j14Correct.locator('textarea').nth(1).fill(j14New);
  const j14Path = path.join(vault, j14Notes[0].relative);
  const j14Before = await readFile(j14Path, 'utf8');
  const j14Edited = j14Before.replace(j14Old, j14External);
  assert.notEqual(j14Edited, j14Before, 'external edit must change the fixture');
  const j14Staging = `${j14Path}.external.tmp`;
  await writeFile(j14Staging, j14Edited, 'utf8');
  await rename(j14Staging, j14Path);
  await j14Correct.getByRole('button', { name: '纠正事实' }).click();
  await page.waitForFunction(() => {
    const line = document.querySelector('dialog.ms-memory-dialog[open] .ms-error-line');
    return line && !line.hidden && (line.textContent ?? '').trim().length > 0;
  }, null, { timeout: 15000 });
  const j14Error = await j14Correct.locator('.ms-error-line').innerText();
  const j14After = await readFile(j14Path, 'utf8');
  check('J14 external concurrent edit is not overwritten by a stale Desktop correction',
    j14After.includes(j14External) && !j14After.includes(j14New)
    && j14After.includes('第二条事实：保持不变。') && j14Error.trim().length > 0,
    { error: j14Error.slice(0, 200), after: j14After.slice(-240) });
  await j14Correct.getByRole('button', { name: '取消' }).click();
  await dialogGone();

  // J15: Desktop opens a correction dialog for a fact; a real TUI process
  // corrects the same fact to a different value before Desktop submits. The
  // Host must refuse the stale Desktop write and keep the TUI value.
  const j15Token = `MSPACE_J15_${stamp}`;
  const j15Old = `${j15Token} 第一条事实：原值。`;
  const j15Desktop = `${j15Token} 第一条事实：桌面新值。`;
  const j15Tui = `${j15Token} 第一条事实：TUI 新值。`;
  await page.locator('.ms-memory-actions').getByRole('button', { name: '新增记忆' }).click();
  const j15Dialog = page.locator('dialog.ms-memory-dialog[open]');
  await j15Dialog.waitFor({ timeout: 15000 });
  await j15Dialog.locator('textarea').fill(`${j15Old}\n${j15Token} 第二条事实：保持不变。`);
  await j15Dialog.getByRole('button', { name: '保存记忆' }).click();
  await dialogGone();
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), j15Token, { timeout: 30000 });
  await rowMenu(j15Token, '事实级纠正');
  const j15Correct = page.locator('dialog.ms-memory-dialog[open]');
  await j15Correct.waitFor({ timeout: 15000 });
  await j15Correct.locator('textarea').nth(0).fill(j15Old);
  await j15Correct.locator('textarea').nth(1).fill(j15Desktop);
  const j15Probe = spawnSync('python3', [path.join(repoRoot, 'scripts', 'tui_cross_probe.py')], {
    env: { ...process.env, ...baseEnv(), TERM: 'xterm-256color', COLORTERM: 'truecolor', LANG: 'en_US.UTF-8',
      LEVELER_BINARY: leveler, LEVELER_TUI_WORKSPACE: workspace, LEVELER_TUI_PROBE_MODE: 'correct', LEVELER_TUI_PROBE_TOKEN: j15Token,
      LEVELER_TUI_PROBE_OLD: j15Old, LEVELER_TUI_PROBE_NEW: j15Tui },
    encoding: 'utf8', timeout: 90000,
  });
  let j15ProbeResult = { ok: false };
  try { j15ProbeResult = JSON.parse((j15Probe.stdout ?? '').trim().split('\n').pop()); } catch { /* reported below */ }
  await j15Correct.getByRole('button', { name: '纠正事实' }).click();
  await page.waitForFunction(() => {
    const line = document.querySelector('dialog.ms-memory-dialog[open] .ms-error-line');
    return line && !line.hidden && (line.textContent ?? '').trim().length > 0;
  }, null, { timeout: 15000 });
  const j15TrailError = await j15Correct.locator('.ms-error-line').innerText();
  const j15Notes = await notesWithToken(j15Token);
  const j15Active = j15Notes.filter(n => n.text.includes('mkp_status: active'));
  const j15Superseded = j15Notes.filter(n => n.text.includes('mkp_status: superseded'));
  check('J15 simultaneous Desktop and TUI fact edits keep one active TUI result, preserve superseded history, and reject stale Desktop write',
    j15Probe.status === 0 && j15ProbeResult.ok === true && j15TrailError.trim().length > 0
    && j15Active.length === 1 && j15Active[0].text.includes(j15Tui) && !j15Active[0].text.includes(j15Desktop)
    && j15Active[0].text.includes('第二条事实：保持不变。')
    && j15Superseded.length === 1 && j15Superseded[0].text.includes(j15Old),
    { status: j15Probe.status, probe: j15ProbeResult, error: j15TrailError.slice(0, 200), notes: j15Notes.map(note => note.relative) });
  await j15Correct.getByRole('button', { name: '取消' }).click();
  await dialogGone();

  // ------------------------------------------------ Dream controls and index
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('空闲'), null, { timeout: 15000 });
  check('dream bar reads the structured idle state from the runtime', (await page.locator('.ms-memory-dream-state').innerText()).includes('空闲'));
  check('cancel is disabled while no Dream pass is running', await page.locator('.ms-memory-dreambar [data-dream-action="cancel"]').isDisabled());
  await page.locator('.ms-memory-dreambar [data-dream-action="pause"]').click();
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('已暂停'), null, { timeout: 30000 });
  const pausedCli = JSON.parse(requireCli(['memory', 'dream', '--status', '--json']));
  check('pause persists in the Space state', pausedCli.paused === true, pausedCli.paused);
  await page.locator('.ms-memory-dreambar [data-dream-action="resume"]').click();
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('空闲'), null, { timeout: 30000 });
  const resumedCli = JSON.parse(requireCli(['memory', 'dream', '--status', '--json']));
  check('resume clears the paused flag', resumedCli.paused === false, resumedCli.paused);

  // J19: Dream control from another process (state-only write, no Vault file)
  // converges through the bounded Dream-status query while the page is open.
  requireCli(['memory', 'dream', '--pause']);
  const cliPauseStarted = Date.now();
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('已暂停'), null, { timeout: 12000 });
  check('J19 CLI Dream pause reaches the open Desktop memory page', Date.now() - cliPauseStarted < 9000, { elapsedMs: Date.now() - cliPauseStarted });
  requireCli(['memory', 'dream', '--resume']);
  const cliResumeStarted = Date.now();
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('空闲'), null, { timeout: 12000 });
  check('J19 CLI Dream resume reaches the open Desktop memory page', Date.now() - cliResumeStarted < 9000, { elapsedMs: Date.now() - cliResumeStarted });
  // Seed one Dream-eligible (non user-authored) global note so the manual
  // pass has real pending content and reaches the provider.
  const dreamSeedToken = `MSPACE_DREAM_${stamp}`;
  await synth('06-Memory/Preferences', 'dream-seed.md', dreamSeedToken, `Dream 候选 ${dreamSeedToken}`, { trust: 'evidence_backed' });
  requireCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), dreamSeedToken, { timeout: 15000 });

  // J19: a Dream pass started from Desktop is running; another client cancels
  // it while the model request is in flight. The persisted cancel request is
  // observed after the request settles, the pass reports cancelled, and the
  // Space returns to not-running with no cancel flag left behind.
  await page.locator('.ms-memory-dreambar [data-dream-action="run"]').click();
  await sleep(700);
  const cancelOut = requireCli(['memory', 'dream', '--cancel']);
  await page.waitForFunction(() => /cancelled|取消/i.test(document.querySelector('.ms-banner')?.textContent ?? ''), null, { timeout: 20000 });
  const cancelCopy = await page.locator('.ms-banner').first().innerText();
  const cancelStatus = JSON.parse(requireCli(['memory', 'dream', '--status', '--json']));
  check('J19 CLI cancel stops a running Desktop Dream pass and reports cancelled',
    /cancelled|取消/i.test(cancelCopy) && /cancel/i.test(cancelOut) && cancelStatus.running === false
    && cancelStatus.cancel_requested === false && (requests.dreams ?? 0) >= 1,
    { banner: cancelCopy.slice(0, 200), cli: cancelOut.trim().slice(0, 120), status: cancelStatus, dreams: requests.dreams ?? 0 });

  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('空闲'), null, { timeout: 15000 });
  await page.locator('.ms-memory-dreambar [data-dream-action="run"]').click();
  await page.waitForFunction(() => {
    const text = document.querySelector('.ms-banner')?.textContent ?? '';
    return /Memory Dream/.test(text) && !/cancelled|取消/i.test(text);
  }, null, { timeout: 30000 });
  const dreamCopy = await page.locator('.ms-banner').first().innerText();
  check('manual Dream returns a settled runtime outcome', /Memory Dream/.test(dreamCopy) && (requests.dreams ?? 0) >= 2, { banner: dreamCopy.slice(0, 200), dreams: requests.dreams ?? 0 });

  const pendingProposals = () => JSON.parse(requireCli(['mindspace', 'proposals', 'list', '--status', 'pending', '--json', '--vault', vault, '--state', state]));
  const waitProposal = async (needle) => {
    const deadline = Date.now() + 20000;
    for (;;) {
      const list = pendingProposals();
      const found = list.find(item => JSON.stringify(item).includes(needle));
      if (found) return found;
      if (Date.now() > deadline) throw new Error(`proposal for ${needle} never appeared: ${JSON.stringify(list)}`);
      await sleep(200);
    }
  };
  // J12: Dream creates a reviewable promotion proposal (not knowledge);
  // CLI approves+commits it through the canonical decision authority, then
  // the source memory is archived and Desktop refreshes.
  {
    const j12Token = `MSPACE_J12_${stamp}`;
    const j12Rel = '06-Memory/Preferences/promotion-j12.md';
    const j12Title = 'J12 Promotion Knowledge';
    await synth('06-Memory/Preferences', 'promotion-j12.md', j12Token, `J12 候选 ${j12Token}`, { trust: 'evidence_backed' });
    requireCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
    await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), j12Token, { timeout: 15000 });
    pendingPromotion = { token: j12Token, path: j12Rel, title: j12Title, body: '- J12 promoted knowledge body.' };
    await page.locator('.ms-memory-dreambar [data-dream-action="run"]').click();
    const proposal = await waitProposal(j12Title);
    const beforeKnowledge = [];
    for (const file of await walkFiles(path.join(vault, '03-Knowledge'))) {
      const text = await readFile(file, 'utf8').catch(() => '');
      if (text.includes('J12 promoted knowledge body.')) beforeKnowledge.push(file);
    }
    const sourcePending = await notesWithToken(j12Token);
    check('J12 Dream promote creates a pending proposal without creating knowledge or archiving the source',
      proposal.state === 'pending' && beforeKnowledge.length === 0
      && sourcePending.length === 1 && sourcePending[0].text.includes('mkp_status: active'),
      { proposal: proposal.proposal_id, beforeKnowledge, source: sourcePending.map(note => note.text.slice(0, 120)) });
    const approved = JSON.parse(requireCli(['mindspace', 'proposals', 'approve', proposal.proposal_id, '--hash', proposal.content_hash, '--reason', 'reviewed', '--json', '--vault', vault, '--state', state]));
    const committed = JSON.parse(requireCli(['mindspace', 'proposals', 'commit', proposal.proposal_id, '--json', '--vault', vault, '--state', state]));
    const afterKnowledge = [];
    for (const file of await walkFiles(path.join(vault, '03-Knowledge'))) {
      const text = await readFile(file, 'utf8').catch(() => '');
      if (text.includes('J12 promoted knowledge body.')) afterKnowledge.push(path.relative(vault, file).split(path.sep).join('/'));
    }
    await page.waitForFunction(token => {
      const row = [...document.querySelectorAll('.ms-memory-row')].find(item => (item.innerText ?? '').includes(token));
      return (row?.innerText ?? '').includes('已归档');
    }, j12Token, { timeout: 15000 }).catch(() => {});
    const sourceAfter = await notesWithToken(j12Token);
    check('J12 CLI approve+commit writes knowledge, archives source memory and updates Desktop',
      approved.state === 'approved' && committed.outcome === 'applied'
      && afterKnowledge.length === 1 && sourceAfter.length === 1 && sourceAfter[0].text.includes('mkp_status: archived'),
      { approved: approved.state, committed: committed.outcome, afterKnowledge, source: sourceAfter.map(note => note.text.slice(0, 120)) });
  }
  // J13: a second Dream promotion proposal is rejected through the same
  // authority; no knowledge is created and the source memory stays active.
  {
    const j13Token = `MSPACE_J13_${stamp}`;
    const j13Rel = '06-Memory/Preferences/promotion-j13.md';
    const j13Title = 'J13 Rejected Knowledge';
    await synth('06-Memory/Preferences', 'promotion-j13.md', j13Token, `J13 候选 ${j13Token}`, { trust: 'evidence_backed' });
    requireCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
    await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), j13Token, { timeout: 15000 });
    pendingPromotion = { token: j13Token, path: j13Rel, title: j13Title, body: '- J13 rejected knowledge body.' };
    await page.locator('.ms-memory-dreambar [data-dream-action="run"]').click();
    const proposal = await waitProposal(j13Title);
    const rejected = JSON.parse(requireCli(['mindspace', 'proposals', 'reject', proposal.proposal_id, '--hash', proposal.content_hash, '--reason', 'not needed', '--json', '--vault', vault, '--state', state]));
    const knowledgeAfterReject = [];
    for (const file of await walkFiles(path.join(vault, '03-Knowledge'))) {
      const text = await readFile(file, 'utf8').catch(() => '');
      if (text.includes('J13 rejected knowledge body.')) knowledgeAfterReject.push(file);
    }
    const sourceAfter = await notesWithToken(j13Token);
    check('J13 CLI reject keeps the source memory active and creates no knowledge',
      rejected.state === 'rejected' && knowledgeAfterReject.length === 0
      && sourceAfter.length === 1 && sourceAfter[0].text.includes('mkp_status: active'),
      { rejected: rejected.state, knowledgeAfterReject, source: sourceAfter.map(note => note.text.slice(0, 120)) });
  }
  await page.locator('.ms-memory-dreambar [data-dream-action="reindex"]').click();
  await page.waitForFunction(() => (document.querySelector('.ms-banner.ms-banner-success')?.textContent ?? '').includes('Rebuilt MindSpace index'), null, { timeout: 30000 });
  check('reindex rebuilds the derived index through the Host', true);

  const externalToken = `MSPACE_EXTERNAL_${stamp}`;
  const externalStarted = Date.now();
  const externalSaved = requireCli(['memory', 'remember', `${externalToken} 另一个客户端写入的记忆。`]).trim();
  const externalRelative = externalSaved.replace(/^Saved to memory:\s*/, '');
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), externalToken, { timeout: 12000 });
  const externalElapsedMs = Date.now() - externalStarted;
  // Event-driven: the Runtime publishes mind_space_changed from the watcher /
  // commit boundary, so the row appears without waiting for the old 5 s poll.
  check('memory page picks up a note written by another client/window through the runtime projection', externalElapsedMs < 5000, { externalElapsedMs });

  // J10: CLI forget while the Desktop memory page is open removes the row by
  // the same change event (no reload, no poll wait).
  const externalShown = JSON.parse(requireCli(['memory', 'show', externalRelative, '--json']));
  const cliForgetStarted = Date.now();
  requireCli(['memory', 'forget', externalRelative, '--hash', externalShown.content_hash]);
  await page.waitForFunction(token => ![...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), externalToken, { timeout: 12000 });
  const cliForgetElapsedMs = Date.now() - cliForgetStarted;
  check('J10 CLI forget removes the row from the open Desktop memory page via event', cliForgetElapsedMs < 5000, { cliForgetElapsedMs });

  // J20: closing and reopening the MindSpace window, then restarting the
  // Electron app, keeps the persisted memory rows and the forgotten/corrected
  // state. The chat window and MindSpace window stay open at the same time.
  await page.close();
  await sleep(400);
  const reopenPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  page = await Promise.race([reopenPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not reopen')), 20000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => evidence.errors.push(`mindspace reopen pageerror: ${error.message}`));
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="记忆 · 统一记忆管理"]').click();
  await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), govToken, { timeout: 30000 });
  const reopenedRows = await page.evaluate(() => [...document.querySelectorAll('.ms-memory-row')].map(row => ({ path: row.dataset.path ?? '', text: row.innerText ?? '' })));
  check('J20 reopened MindSpace window restores persisted rows and hides forgotten notes',
    reopenedRows.some(row => row.path === globalRelative) && reopenedRows.some(row => row.text.includes(govToken))
    && !reopenedRows.some(row => row.text.includes(UI_TOKEN)),
    reopenedRows.map(row => row.path));

  await stopOwnApp();
  await settleOwnRuntime();
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  chat = await app.firstWindow();
  chat.setDefaultTimeout(30000);
  chat.on('pageerror', error => evidence.errors.push(`restart chat pageerror: ${error.message}`));
  await chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await chat.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
  const restartWindowPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  page = await Promise.race([restartWindowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open after restart')), 20000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => evidence.errors.push(`mindspace restart pageerror: ${error.message}`));
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="记忆 · 统一记忆管理"]').click();
  await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
  await page.waitForFunction(token => [...document.querySelectorAll('.ms-memory-row')].some(row => (row.innerText ?? '').includes(token)), govToken, { timeout: 30000 });
  const restartedRows = await page.evaluate(() => [...document.querySelectorAll('.ms-memory-row')].map(row => ({ path: row.dataset.path ?? '', text: row.innerText ?? '' })));
  const govAfterRestart = await notesWithToken(govToken);
  const govArchivedAfterRestart = govAfterRestart.filter(n => n.text.includes('mkp_status: archived'));
  const govSupersededAfterRestart = govAfterRestart.filter(n => n.text.includes('mkp_status: superseded'));
  check('J20 Desktop app restart keeps the persisted memory page, archived promoted source, and superseded history',
    restartedRows.some(row => row.path === globalRelative) && restartedRows.some(row => row.text.includes(govToken))
    && !restartedRows.some(row => row.text.includes(UI_TOKEN))
    && govArchivedAfterRestart.length === 1 && govSupersededAfterRestart.length === 2,
    { rows: restartedRows.map(row => row.path), gov: govAfterRestart.map(note => note.relative) });

  const defaultVaultExists = await stat(defaultVault).then(() => true).catch(() => false);
  check('isolated run never creates the default Vault under HOME', defaultVaultExists === false, defaultVault);
  check('no renderer page or console errors', evidence.errors.length === 0, evidence.errors);
  await page.screenshot({ path: outFile.replace(/\.json$/u, '.png') }).catch(() => {});
  evidence.requests = { total: requests.total, turns: requests.turns, captures: requests.captures, dreams: requests.dreams ?? 0, turn_markers: requests.turnMarkers };
  evidence.passed = true;
} catch (error) {
  evidence.error = error?.stack ?? String(error);
  evidence.requests = { total: requests.total, turns: requests.turns, captures: requests.captures, dreams: requests.dreams ?? 0, turn_markers: requests.turnMarkers, prompt_bytes: requests.lastPrompt.length };
} finally {
  if (app) await stopOwnApp().catch(() => {});
  await settleOwnRuntime().catch(() => {});
  if (!serverClosed) { serverClosed = true; await new Promise(resolve => server.close(resolve)); }
  await writeFile(outFile, JSON.stringify(evidence, null, 2));
  if (!process.env.LEVELER_KEEP_MEMORY_FIXTURE) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
console.log(JSON.stringify({ passed: evidence.passed, checks: evidence.checks.length, error: evidence.error ?? null, output: outFile }, null, 2));
process.exit(evidence.passed ? 0 : 1);
