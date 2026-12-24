// MindSpace UI V1.1 real Electron acceptance:
// real Electron + real Runtime (debug build) + isolated HOME/Vault/workspace +
// deterministic test-only SSE provider. Focuses on the three V1.1 changes
// (Inspector related-entity deduplication, sticky long-Diff review actions and
// lossless frontmatter editing) while exercising theme/responsive layouts,
// review state safety, Obsidian-style external edits/CAS and Space isolation.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { parseFrontmatter } from '../src/mindspace/frontmatter.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
assert.ok(process.env.LEVELER_BINARY || await exists(binary), `Runtime binary missing at ${binary}`);
const fixtures = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_UI_V11_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1-1/evidence/real-electron');
await mkdir(outDir, { recursive: true });

async function exists(file) { try { await stat(file); return true; } catch { return false; } }
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const sha256 = value => createHash('sha256').update(value).digest('hex');
const evidence = {
  scope: 'real Electron + bridge + Runtime + isolated HOME/Vault/workspace + test-only SSE provider',
  binary, binary_version: null, binary_sha256: null, runtime_head: null,
  passed: false, checks: [], screenshots: [], errors: [],
};
const checks = evidence.checks;
const mark = label => console.error(`[ui-v1.1] ${label}`);
function record(name, passed, detail = null) {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
}

// ------------------------------------------------------------ long content
const makeLines = (count, tag) => Array.from({ length: count }, (_, index) => (
  `${String(index + 1).padStart(4, '0')} ${tag} ${index + 1 === count ? 'LAST' : 'line'} ${'内容'.repeat(4)}`
)).join('\n');
const LONG_50 = makeLines(50, 'ALPHA_LONG_DIFF_50');
const LONG_300 = makeLines(300, 'ALPHA_LONG_DIFF_300');
const LONG_1000 = makeLines(1000, 'ALPHA_LONG_DIFF_1000');

// ------------------------------------------------------------ fixture provider
let organizerPlan = null;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* keep empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const reply = message => {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'ui-v11-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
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
    const items = typeof organizerPlan === 'function' ? organizerPlan(observation.observation_id) : organizerPlan;
    assert.ok(Array.isArray(items) && items.length, 'organizer plan missing');
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_organizer', type: 'function', function: { name: 'record_mindspace_proposals', arguments: JSON.stringify({ items }) } }] });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_visual', type: 'function', function: { name: 'record_visual_analysis', arguments: JSON.stringify({ visible_text: 'OCR_V11', has_readable_text: true, text_regions: ['OCR_V11'], visual_description: 'fixture', elements: [], interpretations: [], unknowns: [], unreadable_regions: [] }) } }] });
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'ui-v11-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'V11_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'ui-v11-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const serverPort = server.address().port;

// ------------------------------------------------------------------ fixture
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-ui-v11-'));
const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ui-v11-work-')));
const home = path.join(temporary, 'home');
const workspace = path.join(workspaceRoot, 'workspace');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const profile = path.join(temporary, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# MindSpace UI V1.1 acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
const homeEnv = { ...process.env, LEVELER_HOME: home };
const version = spawnSync(binary, ['--version'], { env: homeEnv, encoding: 'utf8' });
evidence.binary_version = version.stdout.trim();
evidence.binary_sha256 = sha256(await readFile(binary));
evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
const initResult = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'UI V1.1 Acceptance Space', '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
assert.equal(initResult.status, 0, `mindspace init failed: ${initResult.stdout}\n${initResult.stderr}`);
const spaceId = JSON.parse(initResult.stdout).space_id;
assert.ok(spaceId?.startsWith('sp_'), `missing space id: ${initResult.stdout}`);

function runCli(args, { parse = true, allowFailure = false } = {}) {
  const out = spawnSync(binary, args, { env: homeEnv, encoding: 'utf8', timeout: 60000 });
  if (out.status !== 0 && !allowFailure) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}\n${out.stdout}`);
  if (!parse) return out;
  try { return JSON.parse(out.stdout); } catch { throw new Error(`non-JSON output from ${args.join(' ')}: ${out.stdout}`); }
}
function createNote(title, directory, content, space = spaceId, targetVault = vault) {
  const args = ['mindspace', 'notes', 'create', title, '--vault', targetVault, '--state', state, '--directory', directory, '--content', content, '--json'];
  if (space) args.push('--space', space);
  return runCli(args).outcome.content;
}
function createdAt() { return new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'); }
function richFrontmatter({ nodeId, title, relations = '', comment = '# 用户注释：保留这个顺序与引号', eol = '\n' }) {
  const now = createdAt();
  const lines = [
    '---',
    comment,
    'mkp_version: 1',
    `mkp_space: ${spaceId}`,
    `mkp_node: ${nodeId}`,
    'mkp_type: note',
    `mkp_title: "${title}"`,
    'mkp_status: active',
    `mkp_created: ${now}`,
    `mkp_updated: ${now}`,
    ...(relations ? relations.trimEnd().split('\n') : []),
    'author: "张三"',
    'tags: [architecture, "中文标签"]',
    'summary: |',
    '  多行摘要第一行',
    '  多行摘要第二行',
    "custom-quote: 'single quoted value'",
    'unknown_flag: true',
    '---',
  ];
  return `${lines.join(eol)}${eol}`;
}
function simpleFrontmatter({ nodeId, title, relations = '', eol = '\n' }) {
  const now = createdAt();
  const lines = [
    '---',
    'mkp_version: 1',
    `mkp_space: ${spaceId}`,
    `mkp_node: ${nodeId}`,
    'mkp_type: note',
    `mkp_title: ${title}`,
    'mkp_status: active',
    `mkp_created: ${now}`,
    `mkp_updated: ${now}`,
    ...(relations ? relations.trimEnd().split('\n') : []),
    '---',
  ];
  return `${lines.join(eol)}${eol}`;
}

const nArch = runCli(['mindspace', 'notes', 'create', '产品架构', '--vault', vault, '--state', state, '--directory', '01-Projects/CodeLeveler', '--content', '# 产品架构\n\nCodeLeveler 是 **Agent Runtime**。参见 [[Memory Engine]] 与 [[不存在的笔记]]。\n', '--json']).outcome;
const nMem = runCli(['mindspace', 'notes', 'create', 'Memory Engine', '--vault', vault, '--state', state, '--directory', '01-Projects/CodeLeveler', '--content', '# Memory Engine\n\n负责 Capture、Dream 与 Recall。关联 [[产品架构]]。\n', '--json']).outcome;
const nDesign = runCli(['mindspace', 'notes', 'create', '架构设计', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# 架构设计\n\n这里是真正的笔记正文，用于 Frontmatter 编辑体验验收。\n\n## 设计原则\n\n- 保持正文编辑清爽\n- 元数据无损保留\n', '--json']).outcome;
const nEdit = runCli(['mindspace', 'notes', 'create', '编辑验收笔记', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# 编辑验收笔记\n\n正文首段用于无损保存与外部编辑验收。\n', '--json']).outcome;
const nCrlf = runCli(['mindspace', 'notes', 'create', 'CRLF笔记', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# CRLF笔记\n\n换行格式保留验收。\n', '--json']).outcome;
const nRestart = runCli(['mindspace', 'notes', 'create', '重启草稿笔记', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# 重启草稿笔记\n\n重启后恢复草稿并保存。\n', '--json']).outcome;
const nInvalid = runCli(['mindspace', 'notes', 'create', '无效YAML笔记', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# 无效YAML笔记\n\n格式不合法时必须保留完整源码。\n', '--json']).outcome;
const nDesignExtra = runCli(['mindspace', 'notes', 'create', '设计原则', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--content', '# 设计原则\n\n编辑器为中心，证据始终可见。关联 [[产品架构]]。\n', '--json']).outcome;

const REL_SUPPORTS = 'rel_0123456789abcdefghjkmnpqrs';
const REL_DANGLING = 'rel_0123456789abcdefghjkmnpqrt';
const REL_DEPENDS = 'rel_0123456789abcdefghjkmnpqrv';
const REL_SRC = 'src_0123456789abcdefghjkmnpqrs';
const DANGLING_TARGET = 'nd_0123456789abcdefghjkmnpqrs';

const archBody = '# 产品架构\n\nCodeLeveler 是 **Agent Runtime**。参见 [[Memory Engine]] 与 [[不存在的笔记]]。\n\n## 目标\n\n- 可靠执行\n- 简单清晰\n';
const memBody = '# Memory Engine\n\n负责 Capture、Dream 与 Recall。关联 [[产品架构]]。\n';
const archRelations = [
  'mkp_relations:',
  `  - id: ${REL_SUPPORTS}`,
  '    type: supports',
  `    target: ${nMem.node_id}`,
  '    status: active',
  '    sources:',
  `      - ${REL_SRC}`,
  `  - id: ${REL_DANGLING}`,
  '    type: related_to',
  `    target: ${DANGLING_TARGET}`,
  '    status: active',
].join('\n');
const memRelations = [
  'mkp_relations:',
  `  - id: ${REL_DEPENDS}`,
  '    type: depends_on',
  `    target: ${nArch.node_id}`,
  '    status: active',
].join('\n');
await writeFile(path.join(vault, nArch.path), `${richFrontmatter({ nodeId: nArch.node_id, title: '产品架构', relations: archRelations })}${archBody}`);
await writeFile(path.join(vault, nMem.path), `${simpleFrontmatter({ nodeId: nMem.node_id, title: 'Memory Engine', relations: memRelations })}${memBody}`);
await writeFile(path.join(vault, nDesign.path), `${richFrontmatter({ nodeId: nDesign.node_id, title: '架构设计' })}# 架构设计\n\n这里是真正的笔记正文，用于 Frontmatter 编辑体验验收。\n\n## 设计原则\n\n- 保持正文编辑清爽\n- 元数据无损保留\n`);
const editBodyOriginal = '# 编辑验收笔记\n\n正文首段用于无损保存与外部编辑验收。\n';
const editOriginalBytes = `${richFrontmatter({ nodeId: nEdit.node_id, title: '编辑验收笔记' })}${editBodyOriginal}`;
await writeFile(path.join(vault, nEdit.path), editOriginalBytes);
const crlfFrontmatter = richFrontmatter({ nodeId: nCrlf.node_id, title: 'CRLF笔记', eol: '\r\n' });
const crlfOriginalBytes = `${crlfFrontmatter}# CRLF笔记\r\n\r\n换行格式保留验收。\r\n`;
await writeFile(path.join(vault, nCrlf.path), crlfOriginalBytes);
await writeFile(path.join(vault, nRestart.path), `${richFrontmatter({ nodeId: nRestart.node_id, title: '重启草稿笔记' })}# 重启草稿笔记\n\n重启后恢复草稿并保存。\n`);
const invalidOriginalBytes = `---\nmkp_version: 1\nmkp_space: ${spaceId}\nmkp_node: ${nInvalid.node_id}\nmkp_type: note\nmkp_title: 无效YAML笔记\nmkp_status: active\nmkp_created: ${createdAt()}\nmkp_updated: ${createdAt()}\ntitle: "unterminated\n---\n# 无效YAML笔记\n\n格式不合法时必须保留完整源码。\n`;
await writeFile(path.join(vault, nInvalid.path), invalidOriginalBytes);
await writeFile(path.join(vault, '03-Knowledge', '纯Markdown.md'), '# 纯Markdown\n\n没有 Frontmatter 的普通正文。\n');

let reconcile = runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
record('fixture_reconciled_with_expected_parse_error', reconcile.parse_errors === 1 && reconcile.identity_conflicts === 0, reconcile);
const nodeList = runCli(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']);
for (const node of [nArch, nMem, nDesign, nEdit, nCrlf, nRestart]) {
  assert.ok(nodeList.some(item => item.node_id === node.node_id), `fixture node missing: ${node.path}`);
}

// Second Space in the same state database for cross-Space isolation checks.
const vault2 = path.join(home, 'mindspace', 'vault2');
const space2 = runCli(['mindspace', 'init', '--vault', vault2, '--state', state, '--name', 'UI V1.1 Other Space', '--json']).space_id;
const nOther = runCli(['mindspace', 'notes', 'create', 'Memory Engine', '--vault', vault2, '--state', state, '--space', space2, '--content', '# Memory Engine\n\n这是另一个 Space 中的同名笔记 OTHER_SPACE_MEMORY。\n', '--json']).outcome;
runCli(['mindspace', 'reconcile', '--vault', vault2, '--state', state, '--space', space2, '--json']);
const otherWorld = { id: 'sp_v11_main', space: spaceId, vault: vault2, space2, other: nOther, first: nMem };

await writeFile(path.join(home, 'config.toml'), `lang = "zh"
default_model = "fixture/fixture-vision"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${serverPort}"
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
`, { mode: 0o600 });

// -------------------------------------------------------------- app helpers
let app = null;
let page = null;
let chatPage = null;
const errors = evidence.errors;
function attachPage(win, label) {
  win.setDefaultTimeout(30000);
  win.on('pageerror', error => errors.push(`${label}: ${error.message}`));
  win.on('console', msg => {
    if (msg.type() === 'error') {
      const text = msg.text();
      if (!/DevTools|Autofill|Electron Security Warning/.test(text)) errors.push(`${label} console: ${text}`);
    }
  });
  return win;
}
async function launchApp() {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120', LEVELER_BINARY: binary };
  delete env.LEVELER_DESKTOP_EXE;
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  const win = await app.firstWindow();
  chatPage = attachPage(win, 'chat');
  await chatPage.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  return chatPage;
}
async function waitNewWindow(trigger, label) {
  const promise = app.waitForEvent('window');
  await trigger();
  const win = await Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`no new window for ${label}`)), 20000))]);
  return attachPage(win, label);
}
async function msWindowSummary() {
  return app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().map(win => ({
    id: win.id, url: win.webContents.getURL(), focused: win.isFocused(), bounds: win.getBounds(),
  })));
}
async function resize(width, height) {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(expected => innerWidth === expected.width && innerHeight === expected.height, { width, height });
  await sleep(220);
}
async function setTheme(mode) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await page.getByRole('button', { name: label }).click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(160);
}
async function shot(name) {
  await page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 3000 }).catch(() => {});
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
  return file;
}
async function waitWorkspaceStatus() {
  await page.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return tree && [...tree.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('01-Projects'));
  }, null, { timeout: 25000 });
}
async function ensureDirExpanded(name) {
  const row = page.locator('.ms-tree-row.ms-dir-row').filter({ hasText: name }).first();
  await row.waitFor();
  if ((await row.getAttribute('aria-expanded')) !== 'true') await row.click();
  await sleep(120);
}
async function openNoteFromExplorer(directory, title) {
  await ensureDirExpanded(directory);
  const row = page.locator('.ms-tree-row').filter({ hasText: title }).first();
  await row.waitFor({ timeout: 15000 });
  await row.click();
  await page.waitForFunction(expected => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes(expected), title, { timeout: 20000 });
  await page.waitForFunction(() => {
    const article = document.querySelector('.ms-note-view');
    return article && !article.querySelector('.ms-state.ms-loading') && (article.querySelector('.ms-doc-body') || article.querySelector('.cm-editor') || article.querySelector('.ms-state.ms-error'));
  }, null, { timeout: 20000 });
  await sleep(160);
}
async function clickTab(titlePart) {
  const tab = page.locator('.ms-tab').filter({ hasText: titlePart }).first();
  await tab.click();
  await sleep(200);
}
async function activeTabTitle() {
  return (await page.locator('.ms-tab.active .ms-tab-name').innerText()).replace(/●/g, '').trim();
}
async function cliNode(relPath) {
  return runCli(['mindspace', 'nodes', 'show', relPath, '--vault', vault, '--state', state, '--json']);
}
async function waitExternalReconciled(relPath, previousHash, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const node = await cliNode(relPath);
      if (node.content_hash && node.content_hash !== previousHash) return node.content_hash;
    } catch { /* runtime may hold state briefly */ }
    await sleep(300);
  }
  throw new Error(`external edit was not reconciled by the Runtime watcher within ${timeoutMs}ms`);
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
async function clickAppMenuItem(labelPart) {
  return app.evaluate(({ Menu }, part) => {
    const walk = items => {
      for (const item of items ?? []) {
        if (item.label && item.label.includes(part)) return item;
        if (item.submenu) { const hit = walk(item.submenu.items); if (hit) return hit; }
      }
      return null;
    };
    const item = walk(Menu.getApplicationMenu()?.items ?? []);
    if (!item) return { ok: false, reason: 'item missing' };
    if (typeof item.click !== 'function') return { ok: false, reason: 'item click not callable' };
    item.click();
    return { ok: true, label: item.label };
  }, labelPart);
}
async function reviewRow(matchText, selector = '.ms-review-row') {
  const row = page.locator(selector).filter({ hasText: matchText }).first();
  await row.waitFor({ timeout: 20000 });
  return row;
}
async function selectProposal(matchText, expectedText) {
  const row = await reviewRow(matchText);
  await row.click();
  await page.waitForFunction(expected => {
    const detail = document.querySelector('.ms-review-detail');
    return detail && !detail.querySelector('.ms-state.ms-loading') && detail.innerText.includes(expected);
  }, expectedText, { timeout: 25000 });
  await sleep(120);
}
async function reviewActionLabels() {
  return page.locator('.ms-review-actions button').evaluateAll(buttons => buttons.map(button => button.textContent.trim()));
}
async function clickReviewAction(label) {
  const button = page.locator('.ms-review-actions button').filter({ hasText: new RegExp(`^${label}$`) }).first();
  await button.waitFor({ state: 'visible', timeout: 10000 });
  await button.click();
}
async function waitReviewState(text) {
  await page.waitForFunction(expected => {
    const detail = document.querySelector('.ms-review-detail');
    if (!detail || detail.innerText.includes(expected) === false) return false;
    const loading = document.querySelector('.ms-review-actions button:disabled');
    return Boolean(detail) && !detail.innerText.includes('正在读取提案详情');
  }, text, { timeout: 30000 });
  await sleep(180);
}
async function assertReviewActionsVisible(label) {
  const info = await page.evaluate(() => {
    const footer = document.querySelector('.ms-review-actions');
    const main = document.querySelector('.ms-review-main');
    const buttons = [...document.querySelectorAll('.ms-review-actions button')].map(button => {
      const rect = button.getBoundingClientRect();
      return { text: button.textContent.trim(), top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right, visible: rect.width > 0 && rect.height > 0 };
    });
    const rect = footer?.getBoundingClientRect();
    const mainRect = main?.getBoundingClientRect();
    return {
      buttons,
      footer: rect ? { top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right } : null,
      main: mainRect ? { top: mainRect.top, bottom: mainRect.bottom, left: mainRect.left, right: mainRect.right } : null,
      innerWidth, innerHeight,
      scrollWidth: document.documentElement.scrollWidth,
      bodyScrollWidth: document.body.scrollWidth,
    };
  });
  const onScreen = Boolean(info.footer) && info.footer.top >= 0 && info.footer.bottom <= info.innerHeight + 1
    && info.footer.left >= 0 && info.footer.right <= info.innerWidth + 1
    && info.buttons.every(button => button.visible && button.top >= 0 && button.bottom <= info.innerHeight + 1 && button.left >= 0 && button.right <= info.innerWidth + 1)
    && info.scrollWidth <= info.innerWidth + 1 && info.bodyScrollWidth <= info.innerWidth + 1;
  record(label, onScreen, info);
  return info;
}

try {
  mark('launch-and-open');
  await launchApp();
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await chatPage.locator('#add-workspace').click();
  const group = chatPage.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor({ timeout: 15000 });
  await group.locator('.group-new').click();
  await chatPage.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 20000 });
  await chatPage.locator('#message').fill('你好');
  await chatPage.locator('#send').click();
  await chatPage.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('V11_OK'), null, { timeout: 30000 });
  const ms = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace');
  page = ms;
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await waitWorkspaceStatus();
  await resize(1280, 800);
  const windows = await msWindowSummary();
  record('independent_native_mindspace_window', windows.length === 2 && windows.some(win => win.url.includes('/index.html')) && windows.some(win => win.url.includes('/mindspace.html')), windows);
  const pickerOptions = await page.locator('.ms-space-select option').allInnerTexts();
  record('multi_space_picker_available', pickerOptions.length === 2 && pickerOptions.some(text => text.includes('UI V1.1 Acceptance Space')) && pickerOptions.some(text => text.includes('UI V1.1 Other Space')), pickerOptions);
  await shot('v11-workspace-home-light-1280');

  // ---------------------------------------------------------- Inspector dedup
  mark('inspector-related-dedup');
  await ensureDirExpanded('01-Projects');
  const nested = page.locator('.ms-tree-row').filter({ hasText: 'CodeLeveler' }).first();
  await nested.waitFor({ timeout: 10000 });
  await nested.click();
  await openNoteFromExplorer('01-Projects', '产品架构');
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('关联知识'), null, { timeout: 20000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-related-entity').length >= 2, null, { timeout: 20000 });
  const relatedInfo = await page.evaluate(() => {
    const cards = [...document.querySelectorAll('.ms-related-entity')].map(card => ({
      key: card.dataset.entityKey,
      id: card.dataset.entityId,
      type: card.dataset.entityType,
      available: card.dataset.available,
      title: card.querySelector('.ms-item-title')?.textContent ?? '',
      relations: card.dataset.relationCount,
      chips: [...card.querySelectorAll('.ms-related-rel')].map(chip => ({
        text: chip.textContent,
        kind: chip.dataset.relationKind,
        direction: chip.dataset.relationDirection,
        type: chip.dataset.relationType,
      })),
      openButton: Boolean(card.querySelector('button.ms-related-open')),
      disabled: card.querySelector('.ms-related-disabled')?.getAttribute('aria-disabled') ?? null,
      detailRows: [...card.querySelectorAll('.ms-related-detail-row')].map(row => ({
        kind: row.dataset.relationKind, direction: row.dataset.relationDirection,
        type: row.dataset.relationType, id: row.dataset.relationId ?? null,
      })),
      sourceButtons: [...card.querySelectorAll('.ms-related-source-jump')].map(button => button.dataset.sourceId),
    }));
    return { cards, label: document.querySelector('.ms-panel-label')?.textContent ?? '', text: document.querySelector('.ms-inspector-scroll')?.innerText ?? '' };
  });
  const memoryCards = relatedInfo.cards.filter(card => card.title === 'Memory Engine');
  record('inspector_entity_dedup', memoryCards.length === 1 && memoryCards[0].key === `node:${spaceId}:${nMem.node_id}`, memoryCards);
  const memoryCard = memoryCards[0];
  record('inspector_relation_semantics_preserved', memoryCard && memoryCard.relations === '4'
    && memoryCard.chips.some(chip => chip.kind === 'relation' && chip.direction === 'outgoing' && chip.type === 'supports')
    && memoryCard.chips.some(chip => chip.kind === 'relation' && chip.direction === 'incoming' && chip.type === 'depends_on')
    && memoryCard.chips.some(chip => chip.kind === 'wikilink' && chip.direction === 'outgoing')
    && memoryCard.chips.some(chip => chip.kind === 'wikilink' && chip.direction === 'incoming'), memoryCard);
  record('inspector_backlink_preserved', memoryCard?.chips.some(chip => chip.direction === 'incoming' && chip.text.includes('反向引用')) && memoryCard.detailRows.some(row => row.direction === 'incoming' && row.kind === 'wikilink'), memoryCard);
  record('inspector_relation_sources_preserved', Array.isArray(memoryCard?.sourceButtons) && memoryCard.sourceButtons.includes(REL_SRC), memoryCard?.sourceButtons);
  const unavailableCards = relatedInfo.cards.filter(card => card.available === 'false');
  record('inspector_unavailable_targets_not_openable',
    unavailableCards.length >= 2
    && unavailableCards.some(card => card.title.includes('不存在的笔记') || card.type === 'unresolved')
    && unavailableCards.some(card => card.id === DANGLING_TARGET)
    && unavailableCards.every(card => card.openButton === false && card.disabled === 'true'),
    unavailableCards);
  await page.locator('.ms-related-entity').filter({ hasText: 'Memory Engine' }).locator('summary').click();
  await page.waitForFunction(() => document.querySelector('.ms-related-details[open]') !== null);
  await shot('v11-inspector-after-light-1280');
  await setTheme('dark');
  await shot('v11-inspector-after-dark-1280');
  await resize(960, 600);
  if (await page.locator('.ms-inspector').evaluate(node => node.getBoundingClientRect().width) < 1) {
    await page.locator('.ms-toolbar .ms-tool-btn[aria-label="切换关联上下文面板"]').click();
    await page.waitForFunction(() => (document.querySelector('.ms-inspector')?.getBoundingClientRect().width ?? 0) > 0, null, { timeout: 10000 });
    await sleep(160);
  }
  await shot('v11-inspector-after-light-960');
  const inspector960 = await page.evaluate(() => ({
    width: innerWidth, scrollWidth: document.documentElement.scrollWidth,
    inspector: document.querySelector('.ms-inspector')?.getBoundingClientRect().toJSON(),
    relatedWidth: document.querySelector('.ms-related-entity')?.getBoundingClientRect().width ?? 0,
  }));
  record('inspector_responsive_960', inspector960.scrollWidth <= inspector960.width + 1 && inspector960.relatedWidth > 0
    && inspector960.inspector.right <= inspector960.width + 1 && inspector960.inspector.left >= 0, inspector960);
  await resize(1280, 800);
  await setTheme('light');
  // Open the related note, use history back, verify selected item highlight survives.
  await page.locator('.ms-related-entity').filter({ hasText: 'Memory Engine' }).locator('button.ms-related-open').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('Memory Engine'), null, { timeout: 15000 });
  await page.waitForFunction(() => document.querySelector('.ms-doc-body')?.innerText.includes('负责 Capture'), null, { timeout: 15000 });
  record('inspector_related_opens_note', (await activeTabTitle()) === 'Memory Engine');
  await page.locator('.ms-toolbar .ms-tool-btn[aria-label="返回上一个位置"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('产品架构'), null, { timeout: 10000 });
  await page.waitForFunction(() => document.querySelector('.ms-related-entity.active') !== null, null, { timeout: 10000 });
  await sleep(450);
  record('inspector_selected_related_highlight', await page.evaluate(() => {
    const active = document.querySelector('.ms-related-entity.active');
    return active?.dataset.entityId === document.querySelector('.ms-related-entity')?.closest('.ms-inspector')?.querySelector('.ms-related-entity')?.dataset.entityId
      && active?.querySelector('.ms-item-title')?.textContent === 'Memory Engine';
  }));
  // Source jump from relation details switches to Sources tab and highlights the source.
  const detailCard = page.locator('.ms-related-entity').filter({ hasText: 'Memory Engine' }).first();
  await detailCard.locator('summary').click();
  await page.waitForFunction(() => {
    const card = [...document.querySelectorAll('.ms-related-entity')].find(item => item.querySelector('.ms-item-title')?.textContent === 'Memory Engine');
    return card?.querySelector('.ms-related-details')?.open === true;
  }, null, { timeout: 10000 });
  await detailCard.locator('.ms-related-source-jump').first().click();
  await page.waitForFunction(() => document.querySelector('.ms-inspector-tab.active')?.textContent === '来源', null, { timeout: 10000 });
  await page.waitForFunction(expected => document.querySelector('.ms-inspector-source.active')?.dataset.sourceId === expected, REL_SRC, { timeout: 10000 });
  record('inspector_relation_source_jump', true);
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  await sleep(120);

  // ------------------------------------------------------- frontmatter editing
  mark('frontmatter-default-and-source');
  await openNoteFromExplorer('03-Knowledge', '架构设计');
  const readText = await page.locator('.ms-doc-body').innerText();
  record('reading_view_hides_managed_frontmatter', !readText.includes('mkp_version') && !readText.includes('用户注释') && readText.includes('这里是真正的笔记正文'), readText.slice(0, 160));
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForSelector('.ms-note-view .ms-frontmatter-widget');
  await sleep(240);
  const defaultEditor = await page.evaluate(() => {
    const content = document.querySelector('.ms-note-view .cm-content');
    const widget = document.querySelector('.ms-note-view .ms-frontmatter-widget');
    const wrap = document.querySelector('.ms-note-view .ms-editor-wrap');
    const body = document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="body"]');
    const source = document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="source"]');
    const lines = [...document.querySelectorAll('.ms-note-view .cm-line')].map(line => line.textContent);
    return {
      contentText: content?.innerText ?? '',
      lineTexts: lines,
      widgetText: widget?.innerText ?? '',
      widgetChips: [...document.querySelectorAll('.ms-frontmatter-chip')].map(chip => ({ key: chip.dataset.fieldKey, text: chip.textContent })),
      view: wrap?.dataset.frontmatterView, state: wrap?.dataset.frontmatterState,
      bodyPressed: body?.getAttribute('aria-pressed'), sourcePressed: source?.getAttribute('aria-pressed'),
      bodyActive: body?.classList.contains('active'), sourceActive: source?.classList.contains('active'),
      host: document.querySelector('.ms-editor-host')?.dataset.frontmatterState,
    };
  });
  record('frontmatter_default_body_view', defaultEditor.view === 'body' && defaultEditor.state === 'valid'
    && defaultEditor.bodyActive && defaultEditor.bodyPressed === 'true' && !defaultEditor.sourceActive
    && defaultEditor.widgetText.includes('属性摘要')
    && defaultEditor.widgetText.includes('MindSpace 元数据 8')
    && defaultEditor.widgetText.includes('自定义属性 5')
    && defaultEditor.widgetChips.some(chip => chip.key === 'author' && chip.text.includes('张三'))
    && !defaultEditor.contentText.includes('mkp_version')
    && !defaultEditor.contentText.includes('用户注释')
    && defaultEditor.lineTexts.every(line => !line.includes('mkp_version'))
    && defaultEditor.contentText.includes('这里是真正的笔记正文'), defaultEditor);
  await shot('v11-frontmatter-after-light-1280');
  await setTheme('dark');
  await shot('v11-frontmatter-after-dark-1280');
  await resize(960, 600);
  await shot('v11-frontmatter-after-light-960');
  const frontmatter960 = await page.evaluate(() => ({
    width: innerWidth, scrollWidth: document.documentElement.scrollWidth,
    widget: document.querySelector('.ms-frontmatter-widget')?.getBoundingClientRect().toJSON(),
    workspace: document.querySelector('.ms-workspace')?.getBoundingClientRect().toJSON(),
    switchVisible: Boolean(document.querySelector('.ms-editor-view-switch')?.offsetParent),
  }));
  record('frontmatter_responsive_960', frontmatter960.scrollWidth <= frontmatter960.width + 1
    && frontmatter960.widget && frontmatter960.workspace && frontmatter960.widget.right <= frontmatter960.workspace.right + 1
    && frontmatter960.switchVisible, frontmatter960);
  await resize(1280, 800);
  await setTheme('light');
  await page.locator('.ms-frontmatter-toggle').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .cm-content')?.innerText.includes('mkp_version: 1'));
  const expanded = await page.evaluate(() => {
    const text = document.querySelector('.ms-note-view .cm-content')?.innerText ?? '';
    return {
      text,
      toggle: document.querySelector('.ms-frontmatter-toggle')?.textContent,
      view: document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView,
      bodyActive: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="body"]')?.classList.contains('active'),
    };
  });
  record('frontmatter_expand_shows_raw_yaml', expanded.view === 'body' && expanded.bodyActive && expanded.toggle === '收起属性'
    && expanded.text.includes('mkp_version: 1') && expanded.text.includes('# 用户注释')
    && expanded.text.includes('custom-quote:') && expanded.text.includes('unknown_flag: true'), expanded.text.slice(0, 220));
  await shot('v11-frontmatter-expanded-light-1280');
  await page.locator('.ms-frontmatter-toggle').click();
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .cm-content')?.innerText.includes('mkp_version: 1'));
  await page.locator('.ms-editor-view-switch button[data-frontmatter-view="source"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .cm-content')?.innerText.includes('mkp_version: 1'));
  const sourceView = await page.evaluate(() => {
    const text = document.querySelector('.ms-note-view .cm-content')?.innerText ?? '';
    const wrap = document.querySelector('.ms-editor-wrap');
    return {
      text,
      view: wrap?.dataset.frontmatterView,
      sourceActive: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="source"]')?.classList.contains('active'),
      sourcePressed: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="source"]')?.getAttribute('aria-pressed'),
      bodyDisabled: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="body"]')?.disabled,
      widgets: document.querySelectorAll('.ms-frontmatter-widget').length,
      hint: document.querySelector('.ms-format-hint')?.textContent,
    };
  });
  record('frontmatter_source_mode_shows_full_markdown', sourceView.view === 'source' && sourceView.sourceActive && sourceView.sourcePressed === 'true'
    && !sourceView.bodyDisabled && sourceView.widgets === 0
    && sourceView.text.includes('mkp_version: 1') && sourceView.text.includes('# 用户注释')
    && sourceView.text.includes('summary:') && sourceView.text.includes('多行摘要第一行')
    && sourceView.text.includes('这里是真正的笔记正文') && sourceView.hint.includes('完整源码'), sourceView.text.slice(0, 240));
  await shot('v11-frontmatter-source-light-1280');
  await page.locator('.ms-editor-view-switch button[data-frontmatter-view="body"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView === 'body');
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .cm-content')?.innerText.includes('mkp_version: 1'));
  // Moving to document start while folded must land in body, never before `---`.
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await page.keyboard.insertText('FOLD_GUARD_TEST');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .cm-content')?.innerText.includes('FOLD_GUARD_TEST'));
  const guardState = await page.evaluate(() => {
    const text = document.querySelector('.ms-note-view .cm-content')?.innerText ?? '';
    return { text, hidden: !text.includes('mkp_version'), widget: Boolean(document.querySelector('.ms-frontmatter-widget')) };
  });
  record('frontmatter_folded_cursor_guard', guardState.hidden && guardState.widget && guardState.text.includes('FOLD_GUARD_TEST'), guardState.text.slice(0, 180));
  await page.keyboard.press('Meta+Z');
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .cm-content')?.innerText.includes('FOLD_GUARD_TEST'), null, { timeout: 10000 });
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // Lossless body edit on a rich-frontmatter note.
  mark('frontmatter-lossless-body-edit');
  await openNoteFromExplorer('03-Knowledge', '编辑验收笔记');
  const editOriginalInfo = parseFrontmatter(editOriginalBytes);
  const editBeforeNode = await cliNode(nEdit.path);
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForSelector('.ms-note-view .ms-frontmatter-widget');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('正文追加 V11_LOSSLESS_EDIT');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 30000 });
  await sleep(350);
  let savedEdit = await readFile(path.join(vault, nEdit.path), 'utf8');
  const savedInfo = parseFrontmatter(savedEdit);
  record('frontmatter_lossless_body_save', savedEdit.slice(0, savedInfo.bodyStart) === editOriginalBytes.slice(0, editOriginalInfo.bodyStart)
    && savedEdit.includes('V11_LOSSLESS_EDIT')
    && savedInfo.valid && savedInfo.managed.length === 8 && savedInfo.custom.length === 5
    && savedEdit.includes('# 用户注释：保留这个顺序与引号')
    && savedEdit.includes('mkp_title: "编辑验收笔记"')
    && savedEdit.includes("custom-quote: 'single quoted value'")
    && savedEdit.includes('unknown_flag: true')
    && savedEdit.includes('多行摘要第二行'), savedEdit.slice(0, 420));
  const savedNodeAfterBody = await cliNode(nEdit.path);
  record('frontmatter_revision_cas_updated', savedNodeAfterBody.content_hash !== editBeforeNode.content_hash
    && savedNodeAfterBody.current_revision_id !== editBeforeNode.current_revision_id, {
    beforeHash: editBeforeNode.content_hash,
    afterHash: savedNodeAfterBody.content_hash,
    beforeRevision: editBeforeNode.current_revision_id,
    afterRevision: savedNodeAfterBody.current_revision_id,
  });

  // User can edit frontmatter in source mode and keep every other byte.
  await page.locator('.ms-editor-view-switch button[data-frontmatter-view="source"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView === 'source');
  const authorLine = page.locator('.ms-note-view .cm-line').filter({ hasText: 'author: "张三"' }).first();
  await authorLine.click();
  await page.keyboard.press('End');
  await page.keyboard.insertText(' # 手改属性');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 30000 });
  await sleep(350);
  const savedManual = await readFile(path.join(vault, nEdit.path), 'utf8');
  const expectedManual = `${editOriginalBytes.slice(0, editOriginalInfo.bodyStart).replace('author: "张三"', 'author: "张三" # 手改属性')}${savedEdit.slice(savedInfo.bodyStart)}`;
  record('frontmatter_manual_source_edit_saved', savedManual === expectedManual && parseFrontmatter(savedManual).valid, savedManual.slice(0, 400));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // CRLF frontmatter and body line endings survive body editing.
  mark('frontmatter-crlf');
  await openNoteFromExplorer('03-Knowledge', 'CRLF笔记');
  const crlfInfo = parseFrontmatter(crlfOriginalBytes);
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForSelector('.ms-note-view .ms-frontmatter-widget');
  const crlfView = await page.evaluate(() => ({
    hidden: !(document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('mkp_version'),
    summary: document.querySelector('.ms-frontmatter-widget')?.innerText.includes('属性摘要'),
    body: document.querySelector('.ms-note-view .cm-content')?.innerText.includes('换行格式保留验收'),
  }));
  record('frontmatter_crlf_folded', crlfView.hidden && crlfView.summary && crlfView.body, crlfView);
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('CRLF_BODY_EDIT');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 30000 });
  await sleep(350);
  const savedCrlf = await readFile(path.join(vault, nCrlf.path), 'utf8');
  record('frontmatter_crlf_bytes_preserved', savedCrlf.slice(0, crlfInfo.bodyStart) === crlfOriginalBytes.slice(0, crlfInfo.bodyStart)
    && savedCrlf.includes('CRLF_BODY_EDIT')
    && savedCrlf.slice(0, crlfInfo.bodyStart).includes('\r\n')
    && parseFrontmatter(savedCrlf).valid, { fm: savedCrlf.slice(0, crlfInfo.bodyStart).slice(-120), body: savedCrlf.slice(crlfInfo.bodyStart).slice(0, 120) });
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // Invalid YAML remains visible and is never silently repaired or folded.
  mark('frontmatter-invalid');
  await openNoteFromExplorer('03-Knowledge', '无效YAML笔记');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForSelector('.ms-frontmatter-invalid');
  const invalidState = await page.evaluate(() => {
    const warning = document.querySelector('.ms-frontmatter-invalid');
    const wrap = document.querySelector('.ms-editor-wrap');
    return {
      warningText: warning?.innerText ?? '',
      contentText: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
      view: wrap?.dataset.frontmatterView,
      state: wrap?.dataset.frontmatterState,
      bodyDisabled: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="body"]')?.disabled,
      sourceActive: document.querySelector('.ms-editor-view-switch button[data-frontmatter-view="source"]')?.classList.contains('active'),
    };
  });
  const invalidBytesNow = await readFile(path.join(vault, nInvalid.path), 'utf8');
  record('frontmatter_invalid_retains_full_source_and_warns', invalidState.state === 'invalid' && invalidState.view === 'source'
    && invalidState.bodyDisabled === true && invalidState.sourceActive === true
    && invalidState.warningText.includes('Frontmatter 无法解析')
    && invalidState.warningText.includes('已保留完整源码')
    && invalidState.warningText.includes('未修改原始内容')
    && invalidState.contentText.includes('mkp_version: 1')
    && invalidState.contentText.includes('title: "unterminated')
    && invalidState.contentText.includes('# 无效YAML笔记')
    && invalidBytesNow === invalidOriginalBytes, invalidState);
  await shot('v11-frontmatter-invalid-light-1280');
  // Removing frontmatter in source mode (draft only) flips to the no-frontmatter body view.
  await openNoteFromExplorer('03-Knowledge', '纯Markdown');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.ms-editor-view-switch button[data-frontmatter-view="source"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView === 'source');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+A');
  await page.keyboard.insertText('# 草稿无Frontmatter');
  await page.waitForFunction(() => document.querySelector('.ms-editor-wrap')?.dataset.frontmatterState === 'none');
  const plainState = await page.evaluate(() => ({
    widgets: document.querySelectorAll('.ms-frontmatter-widget').length,
    state: document.querySelector('.ms-editor-wrap')?.dataset.frontmatterState,
    view: document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView,
    text: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('frontmatter_no_frontmatter_draft_state', plainState.widgets === 0 && plainState.state === 'none'
    && plainState.text.includes('草稿无Frontmatter'), plainState);
  await page.locator('.ms-tab.active .ms-tab-close').click();
  const discardDialog = page.locator('dialog.confirm-modal');
  await discardDialog.waitFor({ state: 'visible', timeout: 10000 });
  await discardDialog.getByRole('button', { name: '放弃修改并关闭', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-tab.active .ms-tab-name')?.textContent.includes('纯Markdown'), null, { timeout: 10000 });

  // Obsidian-style external edits and CAS conflict keep frontmatter safe.
  mark('obsidian-compatible-external-edit');
  await clickTab('编辑验收笔记');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('编辑验收笔记'), null, { timeout: 15000 });
  if (await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).count()) {
    await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
    await page.waitForSelector('.ms-note-view .ms-doc-body');
  }
  const beforeExternal = await cliNode(nEdit.path);
  const externalContent = savedManual
    .replace('author: "张三" # 手改属性', 'author: "李四" # 外部 Obsidian 修改')
    .replace('作者不是字段', '作者不是字段');
  const finalExternal = `${externalContent.replace(/\n---\n/, '\nobsidian_field: true\n---\n')}\nEXTERNAL_OBSIDIAN_BODY\n`;
  await writeFile(path.join(vault, nEdit.path), finalExternal);
  await waitExternalReconciled(nEdit.path, beforeExternal.content_hash);
  await clickTab('架构设计');
  await clickTab('编辑验收笔记');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-body')?.innerText.includes('EXTERNAL_OBSIDIAN_BODY'), null, { timeout: 15000 });
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForFunction(() => document.querySelector('.ms-frontmatter-widget')?.innerText.includes('obsidian_field') && document.querySelector('.ms-frontmatter-widget')?.innerText.includes('李四'), null, { timeout: 15000 });
  const afterExternalWidget = await page.locator('.ms-frontmatter-widget').innerText();
  record('external_frontmatter_refreshed_in_editor', afterExternalWidget.includes('李四') && afterExternalWidget.includes('obsidian_field'), afterExternalWidget.slice(0, 220));
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('MINDSPACE_AFTER_OBSIDIAN_EDIT');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 30000 });
  await sleep(400);
  const savedAfterObsidian = await readFile(path.join(vault, nEdit.path), 'utf8');
  record('external_frontmatter_preserved_on_body_save', savedAfterObsidian.includes('author: "李四" # 外部 Obsidian 修改')
    && savedAfterObsidian.includes('obsidian_field: true')
    && savedAfterObsidian.includes('MINDSPACE_AFTER_OBSIDIAN_EDIT')
    && parseFrontmatter(savedAfterObsidian).valid, savedAfterObsidian.slice(0, 420));
  // CAS conflict: external frontmatter edit while MindSpace has a dirty body draft.
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('LOCAL_CONFLICT_DRAFT_V11');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  const beforeConflictExternal = await cliNode(nEdit.path);
  const conflictExternal = savedAfterObsidian.replace('author: "李四" # 外部 Obsidian 修改', 'author: "王五" # 第二次外部修改');
  await writeFile(path.join(vault, nEdit.path), conflictExternal);
  await waitExternalReconciled(nEdit.path, beforeConflictExternal.content_hash);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-conflict', { timeout: 30000 });
  const conflictText = await page.locator('.ms-conflict').innerText();
  const vaultDuringConflict = await readFile(path.join(vault, nEdit.path), 'utf8');
  const conflictLocalDraft = await page.locator('.ms-conflict-side').filter({ hasText: '我的本地草稿' }).locator('pre').innerText();
  record('cas_conflict_preserves_external_frontmatter', conflictText.includes('未覆盖任何一方内容')
    && vaultDuringConflict === conflictExternal
    && vaultDuringConflict.includes('author: "王五" # 第二次外部修改')
    && !vaultDuringConflict.includes('LOCAL_CONFLICT_DRAFT_V11')
    && conflictLocalDraft.includes('LOCAL_CONFLICT_DRAFT_V11'), {
    messageOk: conflictText.includes('未覆盖任何一方内容'),
    vaultEqual: vaultDuringConflict === conflictExternal,
    vaultAuthor: vaultDuringConflict.includes('author: "王五" # 第二次外部修改'),
    vaultNoDraft: !vaultDuringConflict.includes('LOCAL_CONFLICT_DRAFT_V11'),
    localDraftHasMarker: conflictLocalDraft.includes('LOCAL_CONFLICT_DRAFT_V11'),
    vaultTail: vaultDuringConflict.slice(-120),
    localTail: conflictLocalDraft.slice(-120),
  });
  await page.locator('.ms-conflict button').filter({ hasText: '重新加载服务器版本' }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .ms-conflict') && document.querySelector('.ms-doc-body'), null, { timeout: 20000 });
  await page.waitForSelector('.ms-note-view .ms-doc-body');
  const reloadedRead = await page.locator('.ms-doc-body').innerText();
  record('cas_conflict_reload_keeps_clean_view', !reloadedRead.includes('mkp_version') && !reloadedRead.includes('author:'), reloadedRead.slice(0, 120));

  // ------------------------------------------------------ review long Diff
  mark('review-long-diff-setup');
  await app.evaluate(({ dialog }, filePath) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [filePath] }); }, path.join(fixtures, 'manual-zh.pdf'));
  await page.locator('.ms-explorer-action').filter({ hasText: '导入资料' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('manual-zh.pdf'), null, { timeout: 60000 });
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && !root.querySelector('.ms-state.ms-loading');
  }, null, { timeout: 60000 });
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-proposal button')?.textContent.includes('生成提案'), null, { timeout: 15000 });
  organizerPlan = obsId => [
    { decision: 'create_new', category: 'knowledge', title: '长Diff提案50', filename: '长Diff提案50', content: LONG_50, evidence: [obsId] },
    { decision: 'create_new', category: 'knowledge', title: '长Diff提案300', filename: '长Diff提案300', content: LONG_300, evidence: [obsId] },
    { decision: 'create_new', category: 'knowledge', title: '长Diff提案1000', filename: '长Diff提案1000', content: LONG_1000, evidence: [obsId] },
    { decision: 'propose_relation', from_node_id: nArch.node_id, to_node_id: nMem.node_id, relation_type: 'applies_to', evidence: [obsId] },
    { decision: 'update_existing', node_id: nEdit.node_id, old_text: '正文首段用于无损保存与外部编辑验收。', new_text: '正文首段用于无损保存与外部编辑验收。\n\n审查补充 REVIEW_CONFLICT_V11。', reason: '补充编辑验收说明', evidence: [obsId] },
  ];
  await page.locator('.ms-asset-proposal button').filter({ hasText: '生成提案' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 60000 });
  const proposalBannerDetail = await page.locator('.ms-banner').evaluate(node => ({ text: node.innerText, detail: node.querySelector('.ms-tech-detail')?.textContent ?? '' }));
  console.error('PROPOSAL_BANNER', JSON.stringify(proposalBannerDetail));
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-review-row')].some(row => row.innerText.includes('长Diff提案50')), null, { timeout: 30000 });
  const rowsText = await page.locator('.ms-review-row').allInnerTexts();
  record('review_long_proposals_created', rowsText.filter(text => text.includes('长Diff提案')).length === 3
    && rowsText.some(text => text.includes('新增关系')) && rowsText.some(text => text.includes('更新笔记')), rowsText);

  // 50-line proposal: defer -> resume -> approve -> commit (long Diff footer visible).
  mark('review-status-flow-50');
  await selectProposal('长Diff提案50', '长Diff提案50');
  await assertReviewActionsVisible('review_sticky_actions_50_top');
  const pendingLabels = await reviewActionLabels();
  record('review_pending_actions_correct', pendingLabels.includes('批准') && pendingLabels.includes('拒绝') && pendingLabels.includes('暂缓')
    && !pendingLabels.includes('提交应用'), pendingLabels);
  await clickReviewAction('暂缓');
  await waitReviewState('已暂缓');
  const deferredLabels = await reviewActionLabels();
  record('review_deferred_actions_correct', deferredLabels.includes('恢复') && deferredLabels.includes('拒绝')
    && !deferredLabels.includes('批准') && !deferredLabels.includes('提交应用'), deferredLabels);
  await clickReviewAction('恢复');
  await waitReviewState('待确认');
  record('review_resume_returns_pending', (await reviewActionLabels()).includes('批准'));
  await clickReviewAction('批准');
  await waitReviewState('已批准待应用');
  const approvedLabels = await reviewActionLabels();
  record('review_approved_actions_correct', approvedLabels.includes('提交应用') && !approvedLabels.includes('批准') && !approvedLabels.includes('暂缓'), approvedLabels);
  await clickReviewAction('提交应用');
  await waitReviewState('已应用');
  await sleep(300);
  const appliedLabels = await reviewActionLabels();
  record('review_applied_actions_no_repeat', !appliedLabels.includes('批准') && !appliedLabels.includes('提交应用') && !appliedLabels.includes('恢复'), appliedLabels);
  const committedFiles = await walkFiles(vault);
  let long50File = null;
  for (const file of committedFiles) {
    if (!file.endsWith('.md')) continue;
    const content = await readFile(file, 'utf8');
    if (content.includes('ALPHA_LONG_DIFF_50')) { long50File = file; break; }
  }
  record('review_approved_commit_applied_via_authority', Boolean(long50File), long50File ? path.relative(vault, long50File) : 'missing');
  await assertReviewActionsVisible('review_sticky_actions_applied');

  // 1000-line proposal: bounded diff is explicit and full candidate stays readable.
  mark('review-long-diff-1000');
  await selectProposal('长Diff提案1000', '长Diff提案1000');
  await page.waitForFunction(() => document.querySelectorAll('.ms-diff-line').length >= 100 && document.querySelectorAll('.ms-diff-truncated').length >= 1, null, { timeout: 20000 });
  const truncatedInfo = await page.evaluate(() => ({
    diffLines: document.querySelectorAll('.ms-diff-line').length,
    truncatedMarkers: [...document.querySelectorAll('.ms-diff-truncated')].map(node => node.textContent),
    banner: document.querySelector('.ms-review-detail')?.innerText.includes('预览或差异已截断') ?? false,
    hasPreview: [...document.querySelectorAll('.ms-preview-box summary')].some(node => node.textContent.includes('提案候选版本')),
  }));
  record('review_long_diff_truncation_explicit', truncatedInfo.diffLines >= 100
    && truncatedInfo.truncatedMarkers.some(text => text.includes('diff too large') || text.includes('diff truncated'))
    && truncatedInfo.banner && truncatedInfo.hasPreview, truncatedInfo);
  const candidateBox = page.locator('.ms-preview-box').filter({ hasText: '提案候选版本' }).first();
  await candidateBox.locator('summary').click();
  await candidateBox.locator('pre').waitFor({ state: 'visible' });
  const candidateFullText = await candidateBox.locator('pre').innerText();
  record('review_long_diff_full_candidate_readable', candidateFullText.includes('ALPHA_LONG_DIFF_1000 LAST') && candidateFullText.includes('0001 ALPHA_LONG_DIFF_1000'), { length: candidateFullText.length });
  await assertReviewActionsVisible('review_sticky_actions_1000');
  await shot('v11-long-diff-1000-truncated-light-1280');
  await clickReviewAction('拒绝');
  await waitReviewState('已拒绝');
  const rejectedLabels = await reviewActionLabels();
  record('review_rejected_actions_correct', !rejectedLabels.includes('批准') && !rejectedLabels.includes('提交应用') && !rejectedLabels.includes('恢复'), rejectedLabels);

  // 300-line proposal: full scroll, footer pinned, poll position preservation, keyboard, responsive/themes.
  mark('review-long-diff-300');
  await selectProposal('长Diff提案300', '长Diff提案300');
  await page.waitForFunction(() => document.querySelectorAll('.ms-diff-line').length >= 300, null, { timeout: 20000 });
  const longInfo = await page.evaluate(() => {
    const diff = document.querySelector('.ms-diff');
    const main = document.querySelector('.ms-review-main');
    return {
      diffLines: document.querySelectorAll('.ms-diff-line').length,
      diffText: diff?.innerText ?? '',
      truncated: document.querySelectorAll('.ms-diff-truncated').length,
      mainScrollHeight: main?.scrollHeight ?? 0,
      mainClientHeight: main?.clientHeight ?? 0,
    };
  });
  record('review_long_diff_complete_scrollable', longInfo.diffLines >= 300 && longInfo.truncated === 0
    && longInfo.diffText.includes('ALPHA_LONG_DIFF_300 LAST') && longInfo.mainScrollHeight > longInfo.mainClientHeight, { ...longInfo, diffText: undefined });
  await assertReviewActionsVisible('review_sticky_actions_300_top');
  const footerTopBefore = await page.locator('.ms-review-actions').evaluate(node => Math.round(node.getBoundingClientRect().top));
  const scrolledGeometry = await page.evaluate(() => {
    const main = document.querySelector('.ms-review-main');
    main.scrollTop = main.scrollHeight;
    const body = document.querySelector('.ms-review-detail-body');
    const footer = document.querySelector('.ms-review-actions');
    const diff = document.querySelector('.ms-diff');
    return {
      scrollTop: main.scrollTop, max: main.scrollHeight - main.clientHeight,
      bodyBottom: body?.getBoundingClientRect().bottom,
      footerTop: footer?.getBoundingClientRect().top,
      footerBottom: footer?.getBoundingClientRect().bottom,
      diffBottom: diff?.getBoundingClientRect().bottom,
      diffText: diff?.innerText ?? '',
    };
  });
  record('review_diff_scrolls_to_bottom_without_overlap', scrolledGeometry.scrollTop > 0
    && scrolledGeometry.bodyBottom <= scrolledGeometry.footerTop + 2
    && scrolledGeometry.footerBottom <= 800 + 1
    && scrolledGeometry.diffText.includes('ALPHA_LONG_DIFF_300 LAST'), scrolledGeometry);
  const footerTopAfterScroll = await page.locator('.ms-review-actions').evaluate(node => Math.round(node.getBoundingClientRect().top));
  record('review_actions_do_not_move_on_scroll', Math.abs(footerTopAfterScroll - footerTopBefore) <= 1, { footerTopBefore, footerTopAfterScroll });
  await shot('v11-long-diff-after-bottom-light-1280');
  await page.evaluate(() => { const main = document.querySelector('.ms-review-main'); main.scrollTop = 480; });
  await sleep(200);
  const pollBefore = await page.evaluate(() => ({ scrollTop: document.querySelector('.ms-review-main')?.scrollTop ?? 0 }));
  await sleep(5400);
  const pollAfter = await page.evaluate(() => ({ scrollTop: document.querySelector('.ms-review-main')?.scrollTop ?? 0, detail: document.querySelector('.ms-review-detail')?.innerText.includes('长Diff提案300') }));
  record('review_poll_preserves_scroll_position', pollBefore.scrollTop > 0 && Math.abs(pollAfter.scrollTop - pollBefore.scrollTop) <= 1 && pollAfter.detail, { pollBefore, pollAfter });
  // Keyboard Tab reaches every enabled action without leaving the viewport.
  const focusSequence = await page.evaluate(() => {
    const buttons = [...document.querySelectorAll('.ms-review-actions button:not(:disabled)')];
    buttons[0]?.focus();
    return buttons.map(button => button.textContent.trim());
  });
  const visited = [];
  for (let index = 0; index < focusSequence.length; index += 1) {
    visited.push(await page.evaluate(() => document.activeElement?.textContent?.trim() ?? ''));
    await page.keyboard.press('Tab');
  }
  record('review_keyboard_reaches_all_actions', JSON.stringify(visited) === JSON.stringify(focusSequence), { focusSequence, visited });

  // Responsive/theme checks on 300-line proposal and screenshots.
  await page.evaluate(() => { const main = document.querySelector('.ms-review-main'); main.scrollTop = 0; });
  await page.locator('.ms-review-row').filter({ hasText: '长Diff提案300' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('长Diff提案300') && !document.querySelector('.ms-review-detail')?.innerText.includes('正在读取提案详情'), null, { timeout: 15000 });
  await sleep(220);
  await assertReviewActionsVisible('review_sticky_actions_1280_light');
  await shot('v11-long-diff-after-light-1280');
  await setTheme('dark');
  await assertReviewActionsVisible('review_sticky_actions_1280_dark');
  await shot('v11-long-diff-after-dark-1280');
  await setTheme('light');
  await resize(1600, 1000);
  await assertReviewActionsVisible('review_sticky_actions_1600_light');
  await shot('v11-long-diff-after-light-1600');
  await setTheme('dark');
  await assertReviewActionsVisible('review_sticky_actions_1600_dark');
  await resize(960, 600);
  await assertReviewActionsVisible('review_sticky_actions_960_dark');
  const review960 = await page.evaluate(() => {
    const footer = document.querySelector('.ms-review-actions');
    const main = document.querySelector('.ms-review-main');
    return {
      innerWidth, innerHeight,
      footer: footer?.getBoundingClientRect().toJSON(),
      main: main?.getBoundingClientRect().toJSON(),
      footerScrollWidth: footer?.scrollWidth, footerClientWidth: footer?.clientWidth,
      mainScrollWidth: main?.scrollWidth, mainClientWidth: main?.clientWidth,
      buttons: [...document.querySelectorAll('.ms-review-actions button')].map(button => button.getBoundingClientRect().toJSON()),
    };
  });
  record('review_responsive_960_no_overflow', review960.footer && review960.main
    && review960.footer.right <= review960.innerWidth + 1
    && review960.footer.bottom <= review960.innerHeight + 1
    && review960.footer.left >= review960.main.left - 1
    && review960.footerScrollWidth <= review960.footerClientWidth + 1
    && review960.mainScrollWidth <= review960.mainClientWidth + 1
    && review960.buttons.every(rect => rect.left >= 0 && rect.right <= review960.innerWidth + 1), review960);
  await shot('v11-long-diff-after-dark-960');
  await setTheme('light');
  await shot('v11-long-diff-after-light-960');
  await resize(1280, 800);

  // Update proposal commit conflict preserves external content.
  mark('review-conflict-and-relation');
  const updateRow = page.locator('.ms-review-row[data-kind="update_node"]').first();
  await updateRow.click();
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('REVIEW_CONFLICT_V11') && !document.querySelector('.ms-review-detail')?.innerText.includes('正在读取提案详情'), null, { timeout: 20000 });
  await assertReviewActionsVisible('review_sticky_actions_update');
  await clickReviewAction('批准');
  await waitReviewState('已批准待应用');
  const beforeTargetExternal = await cliNode(nEdit.path);
  await writeFile(path.join(vault, nEdit.path), `${await readFile(path.join(vault, nEdit.path), 'utf8')}\n\n外部并发修改 EXTERNAL_REVIEW_CONFLICT_V11。\n`);
  await waitExternalReconciled(nEdit.path, beforeTargetExternal.content_hash);
  await clickReviewAction('提交应用');
  await page.waitForFunction(() => {
    const detail = document.querySelector('.ms-review-detail');
    return detail && detail.innerText.includes('冲突') && [...detail.querySelectorAll('button')].some(button => button.textContent.trim() === '重新评估');
  }, null, { timeout: 30000 });
  const conflictReviewText = await page.locator('.ms-review-detail').innerText();
  const targetDuringConflict = await readFile(path.join(vault, nEdit.path), 'utf8');
  record('review_commit_conflict_reported', conflictReviewText.includes('冲突') && conflictReviewText.includes('保留人工版本'), conflictReviewText.slice(0, 220));
  record('review_conflict_does_not_overwrite_vault', targetDuringConflict.includes('EXTERNAL_REVIEW_CONFLICT_V11') && !targetDuringConflict.includes('审查补充 REVIEW_CONFLICT_V11'), targetDuringConflict.slice(-120));
  await assertReviewActionsVisible('review_sticky_actions_conflict');
  await page.locator('.ms-review-actions button').filter({ hasText: '保留人工版本' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('已保留当前人工版本'), null, { timeout: 10000 });
  record('review_conflict_keep_manual', true);

  const relationRow = page.locator('.ms-review-row[data-kind="create_relation"]').first();
  await relationRow.waitFor({ timeout: 15000 });
  await relationRow.click();
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('新增关系') && !document.querySelector('.ms-review-detail')?.innerText.includes('正在读取提案详情'), null, { timeout: 20000 });
  await clickReviewAction('批准');
  await waitReviewState('已批准待应用');
  await clickReviewAction('提交应用');
  await waitReviewState('已应用');
  record('review_relation_proposal_applied', (await reviewActionLabels()).every(label => !['批准', '提交应用'].includes(label)));

  // After the new relation is committed, reopen 产品架构 and check Inspector
  // still has one Memory Engine entity with every semantic relation.
  await openNoteFromExplorer('01-Projects', '产品架构');
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('关联知识'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-related-entity')].some(card => card.querySelector('.ms-item-title')?.textContent === 'Memory Engine' && card.dataset.relationCount === '5'), null, { timeout: 20000 });
  const relatedAfterRelation = await page.evaluate(() => {
    const card = [...document.querySelectorAll('.ms-related-entity')].find(item => item.querySelector('.ms-item-title')?.textContent === 'Memory Engine');
    return {
      count: document.querySelectorAll('.ms-related-entity').length,
      memoryCount: document.querySelectorAll('.ms-related-entity').length,
      relations: card?.dataset.relationCount,
      chips: [...card.querySelectorAll('.ms-related-rel')].map(chip => `${chip.dataset.relationDirection}:${chip.dataset.relationType}`),
    };
  });
  record('inspector_graph_relation_semantics_consistent', relatedAfterRelation.relations === '5'
    && relatedAfterRelation.chips.includes('outgoing:applies_to')
    && relatedAfterRelation.chips.includes('outgoing:supports')
    && relatedAfterRelation.chips.includes('incoming:depends_on'), relatedAfterRelation);

  // ------------------------------------------------- draft restart + frontmatter
  mark('draft-restart-frontmatter');
  await openNoteFromExplorer('03-Knowledge', '重启草稿笔记');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('重启草稿笔记'), null, { timeout: 15000 });
  const restartOriginal = await readFile(path.join(vault, nRestart.path), 'utf8');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForSelector('.ms-note-view .ms-frontmatter-widget');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('DRAFT_RESTART_V11');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await sleep(350);
  await app.evaluate(({ dialog }) => {
    dialog.showMessageBox = async () => ({ response: 0 });
  });
  const closedPromise = app.waitForEvent('close');
  await app.evaluate(({ app: electronApp }) => { electronApp.quit(); });
  await Promise.race([closedPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('app did not quit')), 20000))]);
  await sleep(500);
  await launchApp();
  const restartMenu = await clickAppMenuItem('打开 MindSpace 知识空间');
  const restarted = await waitNewWindow(async () => { if (!restartMenu?.ok) throw new Error(`menu open failed: ${JSON.stringify(restartMenu)}`); }, 'mindspace-restart');
  page = restarted;
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await waitWorkspaceStatus();
  await resize(1280, 800);
  await clickTab('重启草稿笔记');
  await page.waitForSelector('.ms-note-view .cm-editor', { timeout: 25000 });
  await page.waitForSelector('.ms-note-view .ms-frontmatter-widget');
  const restoredFolded = await page.evaluate(() => ({
    hidden: !(document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('mkp_version'),
    summary: document.querySelector('.ms-frontmatter-widget')?.innerText.includes('属性摘要'),
    text: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('draft_restart_restores_frontmatter_folding', restoredFolded.hidden && restoredFolded.summary, restoredFolded);
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .cm-content')?.innerText.includes('DRAFT_RESTART_V11'), null, { timeout: 15000 });
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 30000 });
  const restartedSaved = await readFile(path.join(vault, nRestart.path), 'utf8');
  const restartInfo = parseFrontmatter(restartOriginal);
  record('draft_restart_save_preserves_frontmatter', restartedSaved.slice(0, restartInfo.bodyStart) === restartOriginal.slice(0, restartInfo.bodyStart)
    && restartedSaved.includes('DRAFT_RESTART_V11') && parseFrontmatter(restartedSaved).valid, restartedSaved.slice(0, 340));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // --------------------------------------------------------- Space isolation
  mark('space-isolation');
  const picker = page.locator('.ms-space-select');
  await picker.selectOption(space2);
  await page.waitForFunction(() => document.querySelector('.ms-crumb')?.innerText.includes('UI V1.1 Other Space'), null, { timeout: 25000 });
  await waitWorkspaceStatus();
  await ensureDirExpanded('00-Inbox');
  await openNoteFromExplorer('00-Inbox', 'Memory Engine');
  const otherBody = await page.locator('.ms-doc-body').innerText();
  record('space_isolation_switches_vault', otherBody.includes('OTHER_SPACE_MEMORY') && !otherBody.includes('负责 Capture、Dream 与 Recall'), otherBody.slice(0, 120));
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('关联知识'), null, { timeout: 15000 });
  const otherRelated = await page.evaluate(() => ({
    count: document.querySelectorAll('.ms-related-entity').length,
    titles: [...document.querySelectorAll('.ms-related-entity .ms-item-title')].map(node => node.textContent),
  }));
  record('space_isolation_no_cross_space_merge', otherRelated.count === 0, otherRelated);
  await picker.selectOption(spaceId);
  await page.waitForFunction(() => document.querySelector('.ms-crumb')?.innerText.includes('UI V1.1 Acceptance Space'), null, { timeout: 25000 });
  await waitWorkspaceStatus();
  await ensureDirExpanded('01-Projects');
  const nestedAgain = page.locator('.ms-tree-row').filter({ hasText: 'CodeLeveler' }).first();
  await nestedAgain.waitFor({ timeout: 10000 });
  await nestedAgain.click();
  await openNoteFromExplorer('01-Projects', '产品架构');
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-related-entity .ms-item-title')].some(node => node.textContent === 'Memory Engine'), null, { timeout: 20000 });
  record('space_isolation_main_space_intact', true);

  // Back/front dual-window coexistence remains intact.
  record('chat_window_preserved_alongside_mindspace', (await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().filter(win => win.webContents.getURL()).length)) === 2);
  record('no_renderer_errors', errors.length === 0, errors);
  evidence.passed = true;
  evidence.completed_at = new Date().toISOString();
  await writeFile(path.join(outDir, 'acceptance.json'), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify({ passed: evidence.passed, checks: checks.length, screenshots: evidence.screenshots.length, errors: errors.length }, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error?.stack || String(error);
  evidence.completed_at = new Date().toISOString();
  try { if (app) await shot('v11-failure'); } catch { /* best effort */ }
  await writeFile(path.join(outDir, 'acceptance.json'), JSON.stringify(evidence, null, 2)).catch(() => {});
  throw error;
} finally {
  try { if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)); } catch { /* already closed */ }
  await sleep(900);
  await rm(temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
  await rm(workspaceRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
  server.close();
}
