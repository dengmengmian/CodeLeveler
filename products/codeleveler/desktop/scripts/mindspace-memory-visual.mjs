// MindSpace unified memory page visual matrix: real Electron + shared bridge
// + real Runtime on an isolated HOME/LEVELER_HOME/Vault/workspace with a
// test-only SSE provider. Captures the `记忆` page at 1024x768, 1280x800,
// 1440x900 and 1920x1080 in light and dark themes, plus search, dialog, row
// menu and paused-Dream states at 1280x800, and records layout metrics.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../..');
const leveler = process.env.LEVELER_BINARY ?? path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const outDir = process.env.LEVELER_MEMORY_VISUAL_OUTPUT
  ?? path.join(repoRoot, 'docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/memory-page-visual');
const evidenceFile = process.env.LEVELER_MEMORY_VISUAL_EVIDENCE
  ?? path.join(repoRoot, 'docs/dev/msm-gsa-final-execution-v3/v3.2/evidence/memory-page-visual.json');
await mkdir(outDir, { recursive: true });
await mkdir(path.dirname(evidenceFile), { recursive: true });

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const evidence = { scope: 'real Electron + MindSpace window; isolated HOME/LEVELER_HOME/Vault/workspace; test-only SSE provider', passed: false, checks: [], screenshots: [], errors: [], layout: [] };
const check = (name, ok, detail = null) => {
  evidence.checks.push({ name, ok: !!ok, detail });
  assert.ok(ok, `${name} failed${detail != null ? `: ${JSON.stringify(detail)}` : ''}`);
};

const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* not JSON */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '').filter(Boolean);
  const forced = body.tool_choice?.type === 'function' ? body.tool_choice.function?.name : null;
  const captureTool = tools.find(name => /record_memory_observations|observations?$/i.test(name))
    ?? (forced && /observ/i.test(forced) ? forced : null);
  if (captureTool) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: 'viz-capture', object: 'chat.completion', created: 1, model: 'm',
      choices: [{ index: 0, message: { role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: captureTool, arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] }, finish_reason: 'tool_calls' }],
      usage: { prompt_tokens: 8, completion_tokens: 4 },
    }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'viz-turn', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'VIZ_OK MEMORY_VISUAL_TURN' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'viz-turn', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

const sandboxBase = process.platform === 'darwin' && existsSync('/Users/Shared') ? '/Users/Shared' : os.tmpdir();
const temporary = await mkdtemp(path.join(sandboxBase, 'leveler-v32-memory-visual-'));
const userHome = path.join(temporary, 'user-home');
const levelerHome = path.join(temporary, 'leveler-home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const vault = path.join(levelerHome, 'mindspace', 'vault');
const state = path.join(levelerHome, 'mindspace', 'state');
const configPath = path.join(levelerHome, 'config.toml');
const defaultVault = path.join(userHome, 'Documents', 'leveler-mindspace');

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
function ulidLike() {
  const alphabet = '0123456789abcdefghjkmnpqrstvwxyz';
  const bytes = randomBytes(24);
  let value = '01';
  for (let index = 0; index < 24; index += 1) value += alphabet[bytes[index] % alphabet.length];
  return value;
}
let app = null;
let chat = null;
let page = null;
const appExited = child => !child || child.exitCode !== null || child.signalCode !== null;
async function stopOwnApp() {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => { if (appExited(child)) resolve(); else child.once('exit', resolve); });
  try { await Promise.race([app.evaluate(({ app: electronApp }) => electronApp.exit(0)), sleep(5000)]); } catch { /* exited */ }
  await Promise.race([exited, sleep(5000)]);
  if (!appExited(child)) {
    try { child.kill('SIGTERM'); } catch { /* gone */ }
    await Promise.race([exited, sleep(2000)]);
    if (!appExited(child)) { try { child.kill('SIGKILL'); } catch { /* gone */ } await Promise.race([exited, sleep(1000)]); }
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

const GRID = [
  { width: 1024, height: 768 },
  { width: 1280, height: 800 },
  { width: 1440, height: 900 },
  { width: 1920, height: 1080 },
];
const STATES = [
  { width: 1280, height: 800, theme: 'light' },
  { width: 1280, height: 800, theme: 'dark' },
];

async function setWindowSize(width, height) {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  await sleep(140);
}
async function setTheme(mode) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="' + label + '"]').click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(140);
}
async function shot(name) {
  await page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 3000 }).catch(() => {});
  await sleep(70);
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}
async function measure(name) {
  const sample = await page.evaluate(() => {
    const rect = selector => {
      const node = document.querySelector(selector);
      if (!node) return null;
      const box = node.getBoundingClientRect();
      return { x: Math.round(box.x), y: Math.round(box.y), width: Math.round(box.width), height: Math.round(box.height) };
    };
    const content = document.querySelector('.ms-content');
    return {
      viewport: { width: innerWidth, height: innerHeight, scrollWidth: document.documentElement.scrollWidth },
      content: content ? { scrollWidth: content.scrollWidth, clientWidth: content.clientWidth, scrollHeight: content.scrollHeight, clientHeight: content.clientHeight } : null,
      view: rect('.ms-memory-view'),
      head: rect('.ms-memory-head'),
      toolbar: rect('.ms-memory-toolbar'),
      dreambar: rect('.ms-memory-dreambar'),
      rows: document.querySelectorAll('.ms-memory-row').length,
      summary: document.querySelector('.ms-memory-summary')?.textContent ?? '',
      dream: document.querySelector('.ms-memory-dream-state')?.textContent ?? '',
      theme: document.documentElement.dataset.theme,
      activeTab: document.querySelector('.ms-tab.active .ms-tab-name')?.textContent ?? '',
    };
  });
  sample.name = name;
  evidence.layout.push(sample);
  return sample;
}
function overflowSafe(sample) {
  return sample.viewport.scrollWidth <= sample.viewport.width + 1
    && (!sample.content || sample.content.scrollWidth <= sample.content.clientWidth + 1);
}

const COPY = {
  zh: {
    title: '记忆', rail: '记忆 · 统一记忆管理', searchHit: '搜索命中', empty: '没有符合筛选条件的记忆',
    clear: '清除筛选', newMemory: '新增记忆', cancel: '取消', paused: '已暂停', idle: '空闲',
    correctMenu: '事实级纠正…', correctTitle: '纠正事实', factLabelOld: '要替换的旧事实（原样一行）', factLabelNew: '新事实（单行）',
  },
  en: {
    title: 'Memory', rail: 'Memory · Unified memory management', searchHit: 'Search hits', empty: 'No memory matches these filters',
    clear: 'Clear filters', newMemory: 'New memory', cancel: 'Cancel', paused: 'Paused', idle: 'Idle',
    correctMenu: 'Correct fact…', correctTitle: 'Correct fact', factLabelOld: 'Old fact to replace (one exact line)', factLabelNew: 'New fact (single line)',
  },
};

async function setLanguage(lang) {
  const copy = COPY[lang];
  let text = await readFile(configPath, 'utf8');
  text = /^lang = ".*"$/m.test(text)
    ? text.replace(/^lang = ".*"$/m, `lang = "${lang}"`)
    : `lang = "${lang}"\n${text}`;
  await writeFile(configPath, text, { mode: 0o600 });
  await page.waitForFunction(([title, rail]) => {
    const button = [...document.querySelectorAll('.ms-rail-items .ms-rail-btn')].find(node => node.getAttribute('aria-label') === rail);
    return document.querySelector('.ms-memory-title')?.textContent === title && Boolean(button);
  }, [copy.title, copy.rail], { timeout: 30000 });
  await sleep(180);
}

try {
  await mkdir(userHome, { recursive: true });
  await mkdir(levelerHome, { recursive: true });
  await mkdir(workspace, { recursive: true });
  const init = JSON.parse(requireCli(['mindspace', 'init', '--vault', vault, '--state', state, '--name', '记忆视觉空间', '--json']));
  const spaceId = init.space_id;
  await writeFile(configPath, `lang = "zh"
default_model = "fixture/m"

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
`, { mode: 0o600 });

  const saved = requireCli(['memory', 'remember', '视觉验收基准记忆：回答先给结论以节省时间。']).trim();
  const templateRelative = saved.replace(/^Saved to memory:\s*/, '');
  const templateText = await readFile(path.join(vault, templateRelative), 'utf8');
  const longTitle = '超长标题验收：这是一条用来验证长标题换行与截断不会撑破布局且保持可读性的记忆条目';
  async function synth(relative, title, body, { status = 'active', trust = 'user_authored' } = {}) {
    const full = path.join(vault, relative);
    await mkdir(path.dirname(full), { recursive: true });
    const text = templateText
      .replace(/mkp_node: nd_[0-9a-z]+/u, `mkp_node: nd_${ulidLike()}`)
      .replace(/mkp_title: .*/u, `mkp_title: ${title}`)
      .replace(/mkp_status: .*/u, `mkp_status: ${status}`)
      .replace(/mkp_trust: .*/u, `mkp_trust: ${trust}`)
      .replace(/src_[0-9a-z]{26}/u, `src_${ulidLike()}`)
      .replace(/# [^\n]*\n\n[\s\S]*$/u, `# ${title}\n\n${body}\n`);
    await writeFile(full, text);
  }
  for (let index = 0; index < 120; index += 1) {
    const title = index === 0 ? longTitle : `验收记忆 ${String(index).padStart(3, '0')}：关于项目节奏与沟通偏好的长期记录`;
    const body = index === 0
      ? `这是一段很长的记忆正文，用来验证长文本在列表中按两行截断、在详情中完整展示。${'细节记录。'.repeat(24)}`
      : `第 ${index} 条记忆的正文：保持简洁，遇到不确定先说明。`;
    const status = index % 17 === 0 ? 'archived' : index % 13 === 0 ? 'draft' : 'active';
    const trust = index % 13 === 0 ? 'claimed' : index % 11 === 0 ? 'evidence_backed' : 'user_authored';
    await synth(`06-Memory/Preferences/验收记忆-${String(index).padStart(3, '0')}.md`, title, body, { status, trust });
  }
  for (let index = 0; index < 8; index += 1) {
    await synth(`06-Memory/Projects/workspace-visual/Decisions/项目决策-${index}.md`, `项目决策 ${index}：选择 Rust 与 MindSpace`, `项目决策正文 ${index}：使用 Rust 与 MindSpace。`);
  }
  for (let index = 0; index < 6; index += 1) {
    await synth(`06-Memory/Bots/bot-visual/Preferences/Bot偏好-${index}.md`, `Bot 偏好 ${index}：称呼与语气`, `Bot 偏好正文 ${index}：使用简洁语气。`, { trust: 'evidence_backed' });
  }
  for (let index = 0; index < 4; index += 1) {
    await synth(`06-Memory/Bots/bot-visual/Projects/workspace-visual/Decisions/Bot项目决策-${index}.md`, `Bot 项目决策 ${index}：发布节奏`, `Bot 项目决策正文 ${index}：每两周发布。`, { status: index === 0 ? 'draft' : 'active', trust: 'claimed' });
  }
  const reconciled = JSON.parse(requireCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']));
  assert.equal(reconciled.parse_errors, 0, JSON.stringify(reconciled));
  assert.equal(reconciled.identity_conflicts, 0, JSON.stringify(reconciled));
  evidence.fixture = { total_notes: 139, space_id: spaceId, adopted: reconciled.adopted, parsed: reconciled.scanned_files };

  const env = { ...process.env, ...baseEnv() };
  delete env.LEVELER_CONFIG_DIR;
  delete env.ELECTRON_RUN_AS_NODE;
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
  await chat.locator('#message').fill('MEMORY_VISUAL_TURN');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('VIZ_OK MEMORY_VISUAL_TURN')), null, { timeout: 60000 });
  const windowPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => evidence.errors.push(`mindspace pageerror: ${error.message}`));
  page.on('console', msg => { if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning/.test(msg.text())) evidence.errors.push(`mindspace console: ${msg.text()}`); });
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 30000 });
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="记忆 · 统一记忆管理"]').click();
  await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 139, null, { timeout: 30000 });
  await page.waitForFunction(() => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes('空闲'), null, { timeout: 15000 });

  for (const lang of ['zh', 'en']) {
    const copy = COPY[lang];
    if (lang === 'en') await setLanguage('en');
    for (const cell of GRID) {
      for (const theme of ['light', 'dark']) {
        await setTheme(theme);
        await setWindowSize(cell.width, cell.height);
        await page.evaluate(() => { const content = document.querySelector('.ms-content'); if (content) content.scrollTop = 0; });
        const name = `memory-${lang}-${theme}-${cell.width}x${cell.height}`;
        await shot(name);
        const sample = await measure(name);
        check(`memory page layout at ${lang} ${theme} ${cell.width}x${cell.height}`, overflowSafe(sample)
          && sample.rows === 139 && sample.view && sample.view.width <= sample.viewport.width
          && sample.activeTab === copy.title, sample);
      }
    }

    for (const theme of ['light', 'dark']) {
      await setTheme(theme);
      await setWindowSize(1280, 800);
      await page.locator('.ms-memory-search-input').fill('项目决策 3');
      await page.waitForFunction((hit) => document.querySelector('.ms-memory-summary')?.textContent.includes(hit)
        && document.querySelectorAll('.ms-memory-row').length >= 1, copy.searchHit, { timeout: 15000 });
      await shot(`memory-${lang}-${theme}-search`);
      const searchSample = await measure(`memory-${lang}-${theme}-search`);
      check(`search state fits at ${lang} ${theme} 1280x800`, overflowSafe(searchSample) && searchSample.summary.includes(copy.searchHit), searchSample);
      await page.locator('.ms-memory-search-input').fill('');
      await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 139, null, { timeout: 15000 });

      await page.locator('[data-memory-filter="scope"]').selectOption('bot');
      await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 6, null, { timeout: 15000 });
      await shot(`memory-${lang}-${theme}-filter-bot`);
      await page.locator('[data-memory-filter="scope"]').selectOption('all');
      await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 139, null, { timeout: 15000 });

      await page.locator('.ms-memory-actions').getByRole('button', { name: copy.newMemory }).click();
      const dialog = page.locator('dialog.ms-memory-dialog[open]');
      await dialog.waitFor({ timeout: 15000 });
      await dialog.locator('textarea').fill('visual acceptance: multiline memory content.\nSecond fact line.');
      await shot(`memory-${lang}-${theme}-remember-dialog`);
      const dialogBox = await dialog.boundingBox();
      check(`remember dialog fits at ${lang} ${theme} 1280x800`, dialogBox && dialogBox.x >= 0 && dialogBox.y >= 0
        && dialogBox.x + dialogBox.width <= 1280 && dialogBox.y + dialogBox.height <= 800, dialogBox);
      await dialog.getByRole('button', { name: copy.cancel }).click();
      await page.waitForFunction(() => !document.querySelector('dialog.ms-memory-dialog[open]'), null, { timeout: 10000 });

      await page.locator('.ms-memory-row').first().locator('.ms-memory-more-btn').click();
      await page.waitForSelector('.ms-context-menu [role="menuitem"]', { timeout: 10000 });
      await shot(`memory-${lang}-${theme}-row-menu`);
      await page.getByRole('menuitem', { name: copy.correctMenu }).click();
      const correctDialog = page.locator('dialog.ms-memory-dialog[open]');
      await correctDialog.waitFor({ timeout: 15000 });
      const textareas = correctDialog.locator('textarea');
      await textareas.nth(0).fill('视觉验收不存在的旧事实 ZZZ');
      await textareas.nth(1).fill('视觉验收纠正后的新事实。');
      await correctDialog.getByRole('button', { name: copy.correctTitle }).click();
      await page.waitForFunction(() => {
        const line = document.querySelector('dialog.ms-memory-dialog[open] .ms-error-line');
        return line && !line.hidden && (line.textContent ?? '').trim().length > 0;
      }, null, { timeout: 15000 });
      await shot(`memory-${lang}-${theme}-correct-error`);
      const errorSample = await measure(`memory-${lang}-${theme}-correct-error`);
      const errorBox = await correctDialog.boundingBox();
      check(`correction conflict error state fits at ${lang} ${theme} 1280x800`, overflowSafe(errorSample)
        && errorBox && errorBox.x >= 0 && errorBox.y >= 0 && errorBox.x + errorBox.width <= 1280 && errorBox.y + errorBox.height <= 800, errorBox);
      await correctDialog.getByRole('button', { name: copy.cancel }).click();
      await page.waitForFunction(() => !document.querySelector('dialog.ms-memory-dialog[open]'), null, { timeout: 10000 });

      await page.locator('.ms-memory-dreambar [data-dream-action="pause"]').click();
      await page.waitForFunction((paused) => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes(paused), copy.paused, { timeout: 30000 });
      await shot(`memory-${lang}-${theme}-dream-paused`);
      await page.locator('.ms-memory-dreambar [data-dream-action="resume"]').click();
      await page.waitForFunction((idle) => (document.querySelector('.ms-memory-dream-state')?.textContent ?? '').includes(idle), copy.idle, { timeout: 30000 });
    }

    await setTheme('light');
    await setWindowSize(1280, 800);
    await page.locator('.ms-memory-search-input').fill('不存在的记忆关键词ZZZ');
    await page.waitForFunction((empty) => document.querySelector('.ms-memory-empty')?.textContent.includes(empty), copy.empty, { timeout: 15000 });
    await shot(`memory-${lang}-light-empty-search`);
    const emptySample = await measure(`memory-${lang}-light-empty-search`);
    check(`empty search state at ${lang} renders a reset action without overflow`, overflowSafe(emptySample)
      && (await page.locator('.ms-memory-empty button').innerText()).includes(copy.clear), emptySample);
    await page.locator('.ms-memory-empty button').click();
    await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 139, null, { timeout: 15000 });

    // Source inspector opened from a memory row keeps its localized tab label.
    await page.locator('.ms-memory-row .ms-memory-row-main').first().click();
    await page.waitForSelector('.ms-inspector-tab[data-tab="sources"]', { timeout: 20000 });
    await page.locator('.ms-inspector-tab[data-tab="sources"]').click();
    await sleep(250);
    await shot(`memory-${lang}-light-source-inspector`);
    const sourceTab = (await page.locator('.ms-inspector-tab[data-tab="sources"]').innerText()).trim();
    check(`source inspector tab localized for ${lang}`, sourceTab === (lang === 'en' ? 'Sources' : '来源'), sourceTab);
    await page.locator(`.ms-rail-items .ms-rail-btn[aria-label="${copy.rail}"]`).click();
    await page.waitForSelector('.ms-memory-view', { timeout: 20000 });
    await page.waitForFunction(() => document.querySelectorAll('.ms-memory-row').length === 139, null, { timeout: 30000 });
  }

  const defaultVaultExists = await stat(defaultVault).then(() => true).catch(() => false);
  check('isolated run never creates the default Vault under HOME', defaultVaultExists === false, defaultVault);
  check('no renderer page or console errors', evidence.errors.length === 0, evidence.errors);
  evidence.passed = true;
} catch (error) {
  evidence.error = error?.stack ?? String(error);
} finally {
  if (app) await stopOwnApp().catch(() => {});
  await settleOwnRuntime().catch(() => {});
  await new Promise(resolve => server.close(resolve));
  await writeFile(evidenceFile, JSON.stringify(evidence, null, 2));
  if (!process.env.LEVELER_KEEP_MEMORY_FIXTURE) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
console.log(JSON.stringify({ passed: evidence.passed, checks: evidence.checks.length, screenshots: evidence.screenshots.length, error: evidence.error ?? null, evidence: evidenceFile }, null, 2));
process.exit(evidence.passed ? 0 : 1);
