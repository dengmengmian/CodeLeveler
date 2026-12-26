// MindSpace UI V1.3 real Electron acceptance:
// source Electron + shared Bridge + real debug Runtime + isolated
// HOME/Vault/State/Electron profile/workspace + deterministic test SSE provider.
// Covers system metadata hiding/protection, user Properties editing, unified
// save-state and error feedback, CAS conflict handling, permission save
// failure recovery, OCR/backup/runtime feedback, persistence and visual modes.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { chmod, mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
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
const fixturesDir = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_UI_V13_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1-3/evidence/real-electron');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };
const sha256 = value => createHash('sha256').update(value).digest('hex');
const evidence = {
  scope: 'real Electron 44.5.1 + Bridge + real Runtime + isolated HOME/Vault/State/profile/workspace + test-only SSE provider',
  platform: process.platform, arch: process.arch,
  binary, binary_version: null, binary_sha256: null, runtime_head: null,
  started_at: new Date().toISOString(), passed: false, checks: [], screenshots: [], errors: [],
};
const checks = evidence.checks;
const mark = label => console.error(`[ui-v1.3] ${label}`);
function record(name, passed, detail = null) {
  checks.push({ name, passed: Boolean(passed), detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
}

// ------------------------------------------------------------ fixture provider
let failVision = false;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const jsonReply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'ui-v13-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    jsonReply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    if (failVision) {
      response.writeHead(500, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: { message: 'fixture vision failure raw provider payload', type: 'server_error' } }));
      return;
    }
    jsonReply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_visual', type: 'function', function: { name: 'record_visual_analysis', arguments: JSON.stringify({ visible_text: 'OCR_V13', has_readable_text: true, text_regions: ['OCR_V13'], visual_description: 'fixture', elements: [], interpretations: [], unknowns: [], unreadable_regions: [] }) } }] });
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'ui-v13-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'V13_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'ui-v13-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

// ------------------------------------------------------------------ fixture
const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ui-v13-')));
const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ui-v13-work-')));
const userHome = path.join(temporary, 'home');
const home = path.join(userHome, '.leveler');
const workspace = path.join(workspaceRoot, 'workspace');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const profile = path.join(temporary, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# MindSpace UI V1.3 acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
const homeEnv = { ...process.env, HOME: userHome, USERPROFILE: userHome, LEVELER_HOME: home };
for (const key of ['LEVELER_CONFIG_DIR', 'LEVELER_DESKTOP_PROFILE', 'DEEPSEEK_API_KEY', 'LEVELER_API_KEY']) delete homeEnv[key];
const versionOut = spawnSync(binary, ['--version'], { env: homeEnv, encoding: 'utf8' });
evidence.binary_version = versionOut.stdout.trim();
evidence.binary_sha256 = sha256(await readFile(binary));
evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
const initOut = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'UI V1.3 Acceptance Space', '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
assert.equal(initOut.status, 0, `mindspace init failed: ${initOut.stderr}\n${initOut.stdout}`);
const spaceId = JSON.parse(initOut.stdout).space_id;
const createdAt = () => new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');
function runCli(args, { allowFailure = false } = {}) {
  const out = spawnSync(binary, args, { env: homeEnv, encoding: 'utf8', timeout: 60000 });
  if (out.status !== 0 && !allowFailure) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}\n${out.stdout}`);
  if (allowFailure) return out;
  try { return JSON.parse(out.stdout); } catch { throw new Error(`non-JSON output from ${args.join(' ')}: ${out.stdout}`); }
}
function cliNote(title, directory, content, args = []) {
  const out = runCli(['mindspace', 'notes', 'create', title, '--vault', vault, '--state', state, '--directory', directory, '--content', content, '--json', ...args]);
  return out.outcome;
}
function fmBlock(nodeId, title, extra = '', eol = '\n') {
  const now = createdAt();
  const lines = [
    '---', 'mkp_version: 1', `mkp_space: ${spaceId}`, `mkp_node: ${nodeId}`, 'mkp_type: note',
    `mkp_title: "${title}"`, 'mkp_status: active', `mkp_created: ${now}`, `mkp_updated: ${now}`,
    ...(extra ? extra.split('\n') : []), '---',
  ];
  return `${lines.join(eol)}${eol}`;
}

const REL_ID = 'rel_0123456789abcdefghjkmnpqrs';
const REL_TARGET = 'nd_0123456789abcdefghjkmnpqrt';
const SRC_ID = 'src_0123456789abcdefghjkmnpqrs';
const relationsExtra = [
  'mkp_relations:', `- id: ${REL_ID}`, '  type: supports', `  target: ${REL_TARGET}`, '  status: active', '  sources:', `  - ${SRC_ID}`,
  'author: "张三"', 'tags: [architecture, "中文标签"]', 'summary: |', '  多行摘要第一行', '  第二行',
  'nested_obj:', '  inner: value', 'unknown_flag: true',
].join('\n');
const nRelations = cliNote('关系笔记', '03-Knowledge', '# 关系笔记\n\n占位。\n');
const relationsBody = '# 关系笔记\n\n这是**正文**，包含 [自身相对](关系笔记.md) 与 [[复杂渲染]]。\n\n正文里合法提到 mkp_title 和 mkp_node 与 mkp_status 字符串。\n\n## 小节\n\n- 列表项\n';
const relationsFile = `${fmBlock(nRelations.node_id, '关系笔记', relationsExtra)}${relationsBody}`;
await writeFile(path.join(vault, nRelations.path), relationsFile);
const relationsInfo = parseFrontmatter(relationsFile);
assert.equal(relationsInfo.valid, true, 'fixture serde_yaml relations must parse');
assert.equal(relationsInfo.fields.find(field => field.key === 'mkp_relations').count, 1);
const nComplex = cliNote('复杂渲染', '03-Knowledge', '# 复杂渲染\n\n占位。\n');
const complexMarkdown = [
  '# 复杂渲染', '',
  '正文 **粗体** *斜体* ~~删除~~ `行内代码`。', '',
  '## 二级标题', '', '### 三级标题', '', '#### 四级标题', '', '##### 五级标题', '', '###### 六级标题', '',
  '- [x] 完成任务', '- [ ] 未完成任务', '', '- 一级', '  - 嵌套一', '  - 嵌套二', '', '1. 第一', '2. 第二', '',
  '> 引用内容', '', '---', '',
  '```js', 'const answer = 42;', 'function add(a, b) { return a + b; }', '```', '',
  '```python', 'def greet(name):', '    return f"hello {name}"', '```', '',
  '| 名称 | 数量 | 说明 |', '| --- | ---: | --- |',
  '| alpha | 1 | 短 |', '| beta | 2 | 这是一段足够长的单元格内容用来验证长表格只在自己的容器内横向滚动而不撑破页面布局 |',
  '| gamma | 3 | 另一段足够长的说明文本用于测试表格容器内部滚动与键盘聚焦能力 |', '',
  '![示意图](diagram.png "图标题")', '',
  '![缺失图片](missing-image.png)', '',
  '[[关系笔记]] [[关系笔记|别名链接]] [[不存在的笔记]] [外链](https://example.com/docs) [危险](javascript:alert(1)) [锚点](#二级标题) [相对](关系笔记.md)', '',
  '<script>window.__v12_xss = true</script>', '',
  '<img src="x" onerror="window.__v12_xss = true">', '',
  '结尾段落用于查找。', '',
  ...Array.from({ length: 36 }, (_, index) => `滚动段落 ${index + 1}：用于验证阅读模式滚动位置恢复与长文档排版。`).flatMap((line, index) => index % 2 === 0 ? [line, ''] : [line]), '',
].join('\n');
await writeFile(path.join(vault, nComplex.path), `${fmBlock(nComplex.node_id, '复杂渲染', 'custom_note: complex')}${complexMarkdown}`);
const nCrlf = cliNote('CRLF笔记', '03-Knowledge', '# CRLF笔记\n\n占位。\n');
const crlfFirst = '---\r\nmkp_version: 1\r\nmkp_space: ' + spaceId + '\r\nmkp_node: ' + nCrlf.node_id + '\r\nmkp_type: note\r\nmkp_title: "CRLF笔记"\r\nmkp_status: active\r\n---\r\n# CRLF笔记\r\n\r\n首段。\r\n';
await writeFile(path.join(vault, nCrlf.path), crlfFirst);
const crlfInfo = parseFrontmatter(crlfFirst);
const nInvalid = cliNote('无效YAML笔记', '03-Knowledge', '# 无效YAML笔记\n\n占位。\n');
// Keep more than one revision so the unsynchronized-file restore guard is exercised.
await writeFile(path.join(vault, nInvalid.path), fmBlock(nInvalid.node_id, '无效YAML笔记') + '# 无效YAML笔记\n\n修改后的占位内容。\n');
runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
const invalidBytes = `---\nmkp_version: 1\nmkp_space: ${spaceId}\nmkp_node: ${nInvalid.node_id}\nmkp_title: "未闭合\nmkp_status: active\n---\n# 无效YAML笔记\n\n格式非法时必须保留完整源码。\n`;
await writeFile(path.join(vault, nInvalid.path), invalidBytes);
const nPermission = cliNote('权限笔记', '03-Knowledge', '# 权限笔记\n\n初始权限内容。\n');
await writeFile(path.join(vault, nPermission.path), `${fmBlock(nPermission.node_id, '权限笔记')}# 权限笔记\n\n初始权限内容。\n`);
const nUnknown = cliNote('未知结果笔记', '03-Knowledge', '# 未知结果笔记\n\n初始未知结果内容。\n');
await writeFile(path.join(vault, nUnknown.path), `${fmBlock(nUnknown.node_id, '未知结果笔记')}# 未知结果笔记\n\n初始未知结果内容。\n`);
const nDelete = cliNote('删除反馈笔记', '03-Knowledge', '# 删除反馈笔记\n\n用于删除恢复反馈。\n');
await writeFile(path.join(vault, nDelete.path), `${fmBlock(nDelete.node_id, '删除反馈笔记')}# 删除反馈笔记\n\n用于删除恢复反馈。\n`);
const nConflict = cliNote('冲突笔记', '03-Knowledge', '# 冲突笔记\n\n服务器初始版本。\n');
await writeFile(path.join(vault, nConflict.path), `${fmBlock(nConflict.node_id, '冲突笔记')}# 冲突笔记\n\n服务器初始版本。\n`);
const nLink = cliNote('链接测试', '03-Knowledge', '# 链接测试\n\n占位。\n');
await writeFile(path.join(vault, nLink.path), `${fmBlock(nLink.node_id, '链接测试')}# 链接测试\n\n[关联阅读](关系笔记.md)\n\n[[03-Knowledge/Alpha/Beta/未命名笔记|未命名]]\n`);
const nProtected = cliNote('文件操作笔记', '00-Inbox', '# 文件操作笔记\n\n用于重命名与移动。\n');
for (const fileName of ['diagram.png', 'manual-zh.pdf', 'scanned.pdf', 'notes-zh.txt', 'plan.docx']) {
  const out = runCli(['mindspace', 'assets', 'import', path.join(fixturesDir, fileName), '--vault', vault, '--state', state, '--json'], { allowFailure: true });
  let asset = null;
  try { asset = JSON.parse(out.stdout); } catch { /* handled below */ }
  assert.ok(asset?.asset_id || asset?.outcome?.asset_id || asset?.outcome?.asset?.asset_id, `asset import failed for ${fileName}: ${out.stderr}\n${out.stdout}`);
}
const reconcile0 = runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
assert.equal(reconcile0.parse_errors, 1, JSON.stringify(reconcile0));

await writeFile(path.join(home, 'config.toml'), `lang = "zh"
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
`, { mode: 0o600 });

// ------------------------------------------------------------- app helpers
let app = null;
let chatPage = null;
let page = null;
const errors = evidence.errors;
function attachPage(win, label) {
  win.setDefaultTimeout(30000);
  win.on('pageerror', error => errors.push(`${label}: ${error.message}`));
  win.on('console', msg => {
    if (msg.type() !== 'error') return;
    const text = msg.text();
    if (!/DevTools|Autofill|Electron Security Warning/.test(text)) errors.push(`${label} console: ${text}`);
  });
  return win;
}
async function launchApp() {
  const env = { ...homeEnv, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20', LEVELER_BINARY: binary };
  delete env.LEVELER_DESKTOP_EXE;
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  const win = await app.firstWindow();
  chatPage = attachPage(win, 'chat');
  await chatPage.waitForFunction(() => window.desktop && document.querySelector('#new-session'), null, { timeout: 30000 });
  return chatPage;
}
async function waitNewWindow(trigger, label) {
  const promise = app.waitForEvent('window');
  await trigger();
  const win = await Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`no new window for ${label}`)), 20000))]);
  return attachPage(win, label);
}
async function resize(width, height) {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(expected => innerWidth === expected.width && innerHeight === expected.height, { width, height });
  await sleep(240);
}
async function setTheme(mode) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await page.getByRole('button', { name: label }).click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(200);
}
async function shot(name) {
  await page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 2500 }).catch(() => {});
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  if (!evidence.screenshots.includes(path.basename(file))) evidence.screenshots.push(path.basename(file));
  return file;
}
async function waitWorkspaceStatus() {
  await page.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return Boolean(tree?.querySelector('.ms-dir-row[title*="03-Knowledge"]'));
  }, null, { timeout: 25000 });
}
async function ensureDirExpanded(name) {
  const row = page.locator('.ms-dir-row[title*="' + name + '"]').first();
  await row.waitFor({ timeout: 15000 });
  const expanded = await row.getAttribute('aria-expanded');
  if (expanded !== 'true') await row.click();
  await page.waitForFunction(dir => document.querySelector('.ms-dir-row[title*="' + dir + '"]')?.getAttribute('aria-expanded') === 'true', name);
}
async function openNoteFromExplorer(directory, title, mode = null) {
  if (directory) await ensureDirExpanded(directory);
  const row = page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: title }).first();
  await row.waitFor({ timeout: 15000 });
  await row.click();
  await page.waitForFunction(expected => {
    const article = document.querySelector('.ms-note-view');
    if (!article || article.querySelector('.ms-state.ms-loading')) return false;
    const heading = article.querySelector('.ms-inline-title, .ms-doc-title');
    if (heading && heading.textContent.includes(expected)) return true;
    return (article.querySelector('.cm-content')?.innerText ?? '').includes(expected);
  }, title, { timeout: 20000 });
  if (mode) {
    const label = mode === 'read' ? '阅读' : (mode === 'source' ? '源码' : '编辑');
    await clickMode(label);
  }
}
async function clickTab(titlePart) {
  const tab = page.locator('.ms-tab').filter({ hasText: titlePart }).first();
  await tab.click();
  await sleep(260);
}
async function clickMode(label) {
  await page.locator('.ms-mode-btn').filter({ hasText: new RegExp(`^${label}$`) }).click();
  await page.waitForFunction(expected => {
    const article = document.querySelector('.ms-note-view');
    if (!article || document.querySelector('.ms-mode-btn.active')?.textContent !== expected) return false;
    if (expected === '阅读') return article.dataset.mode === 'read' && !article.querySelector('.cm-editor');
    return Boolean(article.querySelector('.cm-content'));
  }, label);
}
async function waitSaved() {
  await page.waitForFunction(() => {
    const pill = document.querySelector('.ms-save-label');
    return pill && pill.dataset.saveStatus === 'saved';
  }, null, { timeout: 20000 });
  await sleep(120);
}
async function openProperties() {
  const details = page.locator('.ms-properties');
  if (await details.count()) {
    const open = await details.getAttribute('open');
    if (open === null) { await details.locator('summary').click(); await sleep(160); }
  }
}
async function readFileText(relPath) { return readFile(path.join(vault, relPath), 'utf8'); }
// Exercise the real UI, preload and Main IPC without touching the user's
// pasteboard. Only the OS write at the very end is replaced in this fixture.
async function captureDraftCopy() {
  await app.evaluate(({ clipboard }) => {
    const original = clipboard.writeText;
    const capture = text => { globalThis.v13DraftCopy = text; };
    clipboard.writeText = capture;
    if (clipboard.writeText !== capture) throw new Error('Could not isolate clipboard writes');
    globalThis.v13RestoreClipboard = () => {
      clipboard.writeText = original;
      delete globalThis.v13DraftCopy;
      delete globalThis.v13RestoreClipboard;
    };
  });
  try {
    await page.locator('.ms-conflict button').filter({ hasText: '复制本地草稿' }).click();
    await page.waitForFunction(() => document.querySelector('.toast-text')?.textContent === '已复制本地草稿');
    return await app.evaluate(() => globalThis.v13DraftCopy);
  } finally {
    await app.evaluate(() => globalThis.v13RestoreClipboard());
  }
}


async function waitDirty(timeout = 8000) {
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'dirty', null, { timeout });
}
function managedSnapshot(text) {
  const info = parseFrontmatter(text);
  return info.managed.map(field => [field.key, field.rawValue]);
}
function maskManaged(text) {
  const info = parseFrontmatter(text);
  if (!info.hasFrontmatter) return text;
  const ranges = [];
  for (const field of info.fields) if (field.managed) ranges.push([field.lineStart, field.fieldEnd]);
  if (info.openLineEnd) ranges.push([0, info.openLineEnd]);
  if (info.located?.kind === 'present') ranges.push([info.located.closeLineStart, info.bodyStart]);
  let out = '';
  let pos = 0;
  while (pos <= text.length) {
    const nl = text.indexOf('\n', pos);
    const stop = nl < 0 ? text.length : nl;
    const next = nl < 0 ? text.length : nl + 1;
    if (!ranges.some(([from, to]) => pos < to && (nl < 0 ? stop : next) > from)) out += text.slice(pos, nl < 0 ? stop : next);
    if (nl < 0) break;
    pos = next;
  }
  return out;
}
async function bridgeProcesses() {
  return spawnSync('ps', ['-ax', '-o', 'pid=,ppid=,command='], { encoding: 'utf8' }).stdout.split('\n')
    .filter(line => Number(line.trim().split(/\s+/)[1]) === app.process().pid && line.includes(binary) && line.includes('desktop-bridge'));
}
async function reopenMindspaceWindow() {
  const previous = page;
  await previous.close().catch(() => {});
  page = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace-reopen');
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await resize(1280, 800);
  await sleep(600);
}

let permissionDir = null;
let backupsDir = null;
try {
  evidence.binary_version = spawnSync(binary, ['--version'], { env: homeEnv, encoding: 'utf8' }).stdout.trim();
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
  await chatPage.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('V13_OK'), null, { timeout: 30000 });
  page = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace');
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await waitWorkspaceStatus();
  await resize(1280, 800);
  record('independent_mindspace_window_and_runtime_ready',
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(win => win.webContents.getURL().includes('/mindspace.html'))),
    { windows: 2 });

  // ============================================== Scenario A: normal editing
  mark('scenario-a-fast-navigation');
  await openNoteFromExplorer('03-Knowledge', '链接测试');
  const linkInitial = await readFileText(nLink.path);
  record('a_existing_note_defaults_to_reading',
    await page.locator('.ms-note-view[data-mode="read"] .ms-doc-body').isVisible()
      && await page.locator('.ms-note-view .cm-editor').count() === 0);
  await clickMode('编辑');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  const marker = 'QUICK_NAVIGATION_V13';
  const start = Date.now();
  await page.keyboard.insertText(' ' + marker);
  await waitDirty();
  await page.keyboard.press('Meta+e');
  const readingBefore = await page.locator('.ms-note-view[data-mode="read"]').innerText({ timeout: 900 });
  await page.keyboard.press('Alt+ArrowLeft');
  const leftNote = await page.locator('.ms-note-view').count() === 0;
  await page.keyboard.press('Alt+ArrowRight');
  const readingAfter = await page.evaluate(() => ({
    id: document.querySelector('.ms-note-view')?.dataset.nodeId,
    mode: document.querySelector('.ms-note-view')?.dataset.mode,
    text: document.querySelector('.ms-note-view')?.innerText ?? '',
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
  }));
  const elapsed = Date.now() - start;
  record('a_reading_back_forward_preserves_unsaved_text_before_autosave',
    leftNote && readingBefore.includes(marker) && readingAfter.id === nLink.node_id
      && readingAfter.mode === 'read' && readingAfter.text.includes(marker) && readingAfter.status === 'dirty'
      && elapsed < 900 && await readFileText(nLink.path) === linkInitial,
    { leftNote, status: readingAfter.status, mode: readingAfter.mode, elapsed });
  await page.keyboard.press('Meta+e');
  await waitSaved();
  const afterNavigation = await readFileText(nLink.path);
  record('a_navigation_autosave_commits_once_and_editor_agrees_with_disk',
    afterNavigation.split(marker).length === 2
      && JSON.stringify(managedSnapshot(afterNavigation)) === JSON.stringify(managedSnapshot(linkInitial))
      && (await page.locator('.ms-note-view .cm-content').innerText()).includes(marker));

  mark('scenario-a-close-during-autosave-delay');
  const closeDialog = page.locator('dialog.ms-close-dialog');
  async function editThenClose(text) {
    await page.locator('.ms-note-view .cm-content').click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.insertText(' ' + text);
    await waitDirty();
    await page.locator('.ms-tab.active .ms-tab-close').click();
    await closeDialog.waitFor({ state: 'visible' });
    // Leave the decision open past the entire 900 ms autosave delay.
    await sleep(1200);
  }
  await editThenClose('CANCEL_CLOSE_V13');
  record('a_close_prompt_pauses_autosave_until_a_decision',
    await readFileText(nLink.path) === afterNavigation
      && await page.locator('.ms-save-label').getAttribute('data-save-status') === 'dirty');
  await page.keyboard.press('Escape');
  await closeDialog.waitFor({ state: 'detached' });
  await waitSaved();
  const afterEscape = await readFileText(nLink.path);
  record('a_cancel_close_resumes_pending_autosave', afterEscape.split('CANCEL_CLOSE_V13').length === 2);
  await editThenClose('DISCARD_CLOSE_V13');
  await closeDialog.getByRole('button', { name: '放弃修改并关闭' }).click();
  await closeDialog.waitFor({ state: 'detached' });
  await openNoteFromExplorer('03-Knowledge', '链接测试', 'edit');
  await sleep(1000);
  record('a_discard_after_autosave_deadline_does_not_change_disk_or_editor',
    await readFileText(nLink.path) === afterEscape
      && !(await page.locator('.ms-note-view .cm-content').innerText()).includes('DISCARD_CLOSE_V13'));

  await page.locator('.cm-lp-link[data-href="关系笔记.md"]').click({ timeout: 4000 });
  const linkedArticle = page.locator('.ms-note-view[data-node-id="' + nRelations.node_id + '"]');
  await linkedArticle.waitFor({ timeout: 4000 });
  record('a_relative_link_from_editor_opens_existing_note_in_reading',
    await linkedArticle.getAttribute('data-mode') === 'read' && await linkedArticle.locator('.ms-doc-body').isVisible());

  mark('scenario-a-reading-properties-no-metadata');
  // The relative link has already opened this note. Reopening it would
  // schedule a second read while the properties panel is being expanded.
  await openProperties();
  const readState = await page.evaluate(() => {
    const article = document.querySelector('.ms-note-view');
    const details = article?.querySelector('.ms-properties');
    return {
      mode: article?.dataset.mode,
      text: article?.innerText ?? '',
      propertiesOpen: details?.hasAttribute('open') ?? null,
      propertyRows: [...(details?.querySelectorAll('.ms-properties-row') ?? [])].map(row => ({
        key: row.dataset.fieldKey,
        managed: row.dataset.fieldManaged,
        text: row.innerText,
        input: Boolean(row.querySelector('input, select')),
      })),
      summary: details?.querySelector('.ms-properties-summary')?.innerText ?? '',
      techDetails: article?.querySelectorAll('.ms-tech-detail, .ms-tech-details').length ?? 0,
    };
  });
  const forbiddenMetadata = ['mkp_version:', 'mkp_space:', 'mkp_node:', 'mkp_type:', 'mkp_title:', 'mkp_status:', 'mkp_created:', 'mkp_updated:', 'mkp_relations:'];
  record('a_reading_mode_hides_all_system_metadata_and_shows_user_properties',
    readState.mode === 'read'
      && readState.propertiesOpen === true
      && readState.propertyRows.length === 5
      && readState.propertyRows.every(row => row.managed === 'false' && !row.key.startsWith('mkp_') && row.input === false)
      && readState.propertyRows.some(row => row.key === 'author' && row.text.includes('张三'))
      && readState.propertyRows.some(row => row.key === 'tags')
      && readState.summary.includes('属性 5')
      && !readState.summary.includes('元数据')
      && forbiddenMetadata.every(token => !readState.text.includes(token))
      && readState.text.includes('这是正文')
      && readState.text.includes('正文里合法提到 mkp_title 和 mkp_node 与 mkp_status 字符串')
      && readState.techDetails === 0,
    readState);
  await shot('v13-reading-properties-light-1280');

  mark('scenario-a-edit-custom-properties-and-body');
  const initialFile = await readFileText(nRelations.path);
  const initialManaged = managedSnapshot(initialFile);
  await clickMode('编辑');
  await openProperties();
  const editProps = await page.evaluate(() => ({
    rows: [...document.querySelectorAll('.ms-properties-row')].map(row => ({
      key: row.dataset.fieldKey, managed: row.dataset.fieldManaged, input: Boolean(row.querySelector('input, select')), source: Boolean(row.querySelector('.ms-property-source')),
    })),
    summary: document.querySelector('.ms-properties-summary')?.innerText ?? '',
    articleText: document.querySelector('.ms-note-view')?.innerText ?? '',
  }));
  record('a_edit_properties_panel_contains_only_custom_fields',
    editProps.rows.length === 5
      && editProps.rows.every(row => row.managed === 'false' && !row.key.startsWith('mkp_'))
      && editProps.rows.some(row => row.key === 'author' && row.input)
      && editProps.rows.some(row => row.key === 'summary' && !row.input && row.source)
      && !editProps.summary.includes('元数据')
      && forbiddenMetadata.every(token => !editProps.articleText.includes(token)),
    editProps);

  // Instrument save pill transitions for one edit.
  await page.evaluate(() => {
    window.__v13SaveStates = [];
    const host = document.querySelector('.ms-toolbar');
    if (!host) return;
    const capture = () => {
      const pill = document.querySelector('.ms-save-label');
      const value = pill?.dataset.saveStatus;
      if (value && window.__v13SaveStates.at(-1) !== value) window.__v13SaveStates.push(value);
    };
    capture();
    new MutationObserver(capture).observe(host, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-save-status', 'class'] });
  });
  await page.locator('.ms-property-input[data-field-key="author"]').fill('李四V13');
  await page.locator('.ms-property-input[data-field-key="author"]').press('Enter');
  await waitDirty();
  await shot('v13-save-state-dirty-light-1280');
  await waitSaved();
  const afterAuthor = await readFileText(nRelations.path);
  const saveStates = await page.evaluate(() => window.__v13SaveStates.slice());
  const authorLine = afterAuthor.split('\n').find(line => line.startsWith('author:'));
  record('a_custom_property_autosave_is_lossless_and_save_state_transitions_visible',
    authorLine?.includes('李四V13')
      && JSON.stringify(managedSnapshot(afterAuthor)) === JSON.stringify(initialManaged)
      && maskManaged(afterAuthor).replace(/author:[^\n]*/, 'author:X') === maskManaged(initialFile).replace(/author:[^\n]*/, 'author:X')
      && saveStates.includes('dirty') && saveStates.includes('saving') && saveStates.includes('saved')
      && await page.locator('.toast-text').count() === 0,
    { authorLine, saveStates, toast: await page.locator('.toast-text').allTextContents() });
  await shot('v13-properties-edit-light-1280');

  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' BODY_V13 mkp_status 正文');
  await waitDirty();
  await waitSaved();
  const afterBody = await readFileText(nRelations.path);
  record('a_body_autosave_preserves_system_metadata_node_id_and_mkp_literals_in_body',
    afterBody.includes('BODY_V13 mkp_status 正文')
      && afterBody.includes('正文里合法提到 mkp_title 和 mkp_node 与 mkp_status 字符串')
      && JSON.stringify(managedSnapshot(afterBody)) === JSON.stringify(managedSnapshot(initialFile))
      && parseFrontmatter(afterBody).yamlFields.mkp_node === nRelations.node_id
      && afterBody.slice(0, afterBody.indexOf('正文里合法提到')) === afterAuthor.slice(0, afterAuthor.indexOf('正文里合法提到')),
    { nodeId: parseFrontmatter(afterBody).yamlFields.mkp_node, expected: nRelations.node_id });

  // Reopen the note and verify persisted content/properties.
  await page.locator('.ms-tab.active .ms-tab-close').click();
  await sleep(300);
  await openNoteFromExplorer('03-Knowledge', '关系笔记', 'edit');
  await openProperties();
  const reopened = await page.evaluate(() => ({
    title: document.querySelector('.ms-inline-title')?.textContent ?? '',
    body: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    author: document.querySelector('.ms-property-input[data-field-key="author"]')?.value ?? '',
    article: document.querySelector('.ms-note-view')?.innerText ?? '',
  }));
  const reopenedRows = await page.evaluate(() => [...document.querySelectorAll('.ms-properties-row')].map(row => row.dataset.fieldKey));
  const reopenedDisk = await readFileText(nRelations.path);
  record('a_reopen_restores_edits_and_properties_without_system_fields',
    reopened.author === '李四V13'
      && reopened.body.includes('BODY')
      && reopenedRows.length === 5 && reopenedRows.every(key => !key.startsWith('mkp_'))
      && forbiddenMetadata.every(token => !reopened.article.includes(token))
      && reopenedDisk.includes('BODY_V13 mkp_status 正文')
      && JSON.stringify(managedSnapshot(reopenedDisk)) === JSON.stringify(initialManaged),
    { ...reopened, reopenedRows });

  // ============================================== Source Mode protection
  mark('scenario-a-source-mode-protection');
  await clickMode('源码');
  // CodeMirror measures its visible ranges again after hiding managed rows.
  await page.waitForFunction(() => document.querySelector('.ms-note-view .cm-content')?.innerText.includes('BODY_V13'));
  const sourceState = await page.evaluate(() => {
    const hidden = [...document.querySelectorAll('.ms-note-view .cm-line.cm-src-hidden-managed')];
    const article = document.querySelector('.ms-note-view');
    const content = document.querySelector('.ms-note-view .cm-content');
    return {
      mode: article?.dataset.mode,
      view: document.querySelector('.ms-editor-wrap')?.dataset.frontmatterView,
      hiddenCount: hidden.length,
      hiddenDisplays: hidden.map(line => getComputedStyle(line).display),
      hiddenTexts: hidden.map(line => line.textContent.trim()).filter(Boolean),
      visibleText: content?.innerText ?? '',
      properties: article?.querySelectorAll('.ms-properties').length ?? 0,
    };
  });
  record('a_source_mode_hides_every_system_field_and_delimiter_metadata',
    sourceState.mode === 'source'
      && sourceState.view === 'source'
      && sourceState.hiddenCount >= 9
      && sourceState.hiddenDisplays.every(display => display === 'none')
      && sourceState.hiddenTexts.some(text => text.startsWith('mkp_title:'))
      && sourceState.hiddenTexts.some(text => text.startsWith('mkp_status:'))
      && sourceState.hiddenTexts.some(text => text.includes('mkp_relations:'))
      && sourceState.properties === 0
      && forbiddenMetadata.slice(0, 8).every(token => !sourceState.visibleText.includes(token))
      && sourceState.visibleText.includes('author:')
      && sourceState.visibleText.includes('BODY_V13'),
    sourceState);
  await shot('v13-source-hidden-metadata-light-1280');

  // Protected system lines reject typing at document start.
  const beforeSourceHack = await readFileText(nRelations.path);
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await page.keyboard.insertText('HACK_SYSTEM_V13 ');
  await sleep(400);
  const afterHackFile = await readFileText(nRelations.path);
  const hackState = await page.evaluate(() => ({
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
    content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('a_source_mode_typing_in_protected_metadata_is_rejected',
    !afterHackFile.includes('HACK_SYSTEM_V13')
      && !hackState.content.includes('HACK_SYSTEM_V13')
      && hackState.status === 'saved'
      && JSON.stringify(managedSnapshot(afterHackFile)) === JSON.stringify(initialManaged),
    hackState);

  // Full-document replacement cannot bypass protection.
  await page.keyboard.press('Meta+A');
  await page.keyboard.insertText('REPLACE_ALL_V13');
  await sleep(400);
  const afterReplaceFile = await readFileText(nRelations.path);
  const replaceState = await page.evaluate(() => ({
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
    content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('a_source_mode_select_all_replacement_cannot_bypass_metadata_guard',
    !afterReplaceFile.includes('REPLACE_ALL_V13')
      && !replaceState.content.includes('REPLACE_ALL_V13')
      && replaceState.status === 'saved'
      && afterReplaceFile === beforeSourceHack,
    replaceState);

  // Normal source-mode body edit saves and keeps metadata bytes intact.
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('SOURCE_BODY_V13');
  await waitDirty();
  await waitSaved();
  const afterSourceEdit = await readFileText(nRelations.path);
  record('a_source_mode_body_edit_autosaves_and_preserves_metadata',
    afterSourceEdit.includes('SOURCE_BODY_V13')
      && JSON.stringify(managedSnapshot(afterSourceEdit)) === JSON.stringify(managedSnapshot(initialFile))
      && parseFrontmatter(afterSourceEdit).yamlFields.mkp_node === nRelations.node_id,
    { tail: afterSourceEdit.slice(-120) });

  // Undo/redo on body never destroys frontmatter.
  await clickMode('编辑');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' UNDO_V13');
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('UNDO_V13'));
  await page.keyboard.press('Meta+z');
  await page.waitForFunction(() => !(document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('UNDO_V13'));
  await page.keyboard.press('Meta+Shift+z');
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('UNDO_V13'));
  await waitSaved();
  const afterUndo = await readFileText(nRelations.path);
  record('a_undo_redo_preserves_frontmatter_and_identity',
    afterUndo.includes('UNDO_V13')
      && JSON.stringify(managedSnapshot(afterUndo)) === JSON.stringify(managedSnapshot(initialFile)),
    managedSnapshot(afterUndo));

  // Paste cannot overwrite the system metadata block.
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await page.evaluate(() => {
    const target = document.querySelector('.ms-note-view .cm-content');
    const data = new window.DataTransfer();
    data.setData('text/plain', 'PASTE_SYSTEM_V13');
    target.dispatchEvent(new window.ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await sleep(400);
  const pasteDirty = await page.evaluate(() => document.querySelector('.ms-save-label')?.dataset.saveStatus);
  if (pasteDirty === 'dirty') { await waitDirty(); await waitSaved(); }
  const afterPaste = await readFileText(nRelations.path);
  const pasteBodyIndex = afterPaste.indexOf('PASTE_SYSTEM_V13');
  const pasteFmEnd = afterPaste.indexOf('\n---\n', 4);
  record('a_paste_cannot_bypass_system_metadata_protection',
    JSON.stringify(managedSnapshot(afterPaste)) === JSON.stringify(managedSnapshot(initialFile))
      && parseFrontmatter(afterPaste).valid
      && (pasteBodyIndex < 0 || pasteBodyIndex > pasteFmEnd),
    { pasted: pasteBodyIndex >= 0, pasteBodyIndex, pasteFmEnd });

  // CRLF preservation.
  await openNoteFromExplorer('03-Knowledge', 'CRLF笔记', 'edit');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' CRLF_V13');
  await waitDirty();
  await waitSaved();
  const crlfAfter = await readFileText(nCrlf.path);
  record('a_crlf_body_edit_preserves_crlf_and_frontmatter_bytes',
    crlfAfter.includes('CRLF_V13')
      && crlfAfter.slice(0, crlfAfter.indexOf('# CRLF笔记')) === crlfFirst.slice(0, crlfFirst.indexOf('# CRLF笔记')),
    { crlf: crlfAfter.includes('\r\n') });

  // Invalid YAML never leaks raw system fields and remains byte-identical.
  await openNoteFromExplorer('03-Knowledge', '无效YAML笔记', null);
  const invalidRead = await page.evaluate(() => {
    const article = document.querySelector('.ms-note-view');
    return {
      mode: article?.dataset.mode,
      text: article?.innerText ?? '',
      warning: [...article.querySelectorAll('.ms-banner-warning')].map(el => el.innerText).join('\n'),
      invalidSource: Boolean(article?.querySelector('.ms-invalid-source')),
      properties: Boolean(article?.querySelector('.ms-properties')),
    };
  });
  const invalidDisk = await readFileText(nInvalid.path);
  record('a_invalid_yaml_keeps_bytes_reports_problem_without_exposing_mkp',
    invalidRead.warning.includes('Frontmatter 无法解析')
      && invalidRead.properties === false
      && !invalidRead.text.includes('mkp_version')
      && !invalidRead.text.includes('mkp_node')
      && !invalidRead.text.includes('mkp_title:')
      && invalidDisk === invalidBytes,
    invalidRead);
  const outOfSync = await page.locator('.ms-mode-btn[data-note-mode="edit"]').isDisabled();
  assert.ok(outOfSync && invalidRead.warning.includes('同步'));
  await clickMode('源码');
  await page.waitForFunction(() => document.querySelectorAll('.cm-line.cm-src-hidden-managed').length >= 3);
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.insertText('DO_NOT_WRITE_UNSYNCED');
  await page.keyboard.press('Meta+s');
  const invalidEdit = await page.evaluate(() => ({
    mode: document.querySelector('.ms-note-view')?.dataset.mode,
    hidden: [...document.querySelectorAll('.ms-note-view .cm-line.cm-src-hidden-managed')].map(line => ({ text: line.textContent.trim(), display: getComputedStyle(line).display })),
    visibleText: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    warning: document.querySelector('.ms-frontmatter-invalid')?.innerText ?? '',
  }));
  record('a_invalid_yaml_source_hides_managed_lines_and_keeps_raw_bytes',
    invalidEdit.mode === 'source'
      && await page.locator('.ms-note-view .cm-content[aria-readonly=true]').count() === 1
      && !await page.locator('.ms-toolbar .ms-save-saved').count()
      && !await page.locator('.ms-note-view [contenteditable=true]').count()
      && invalidEdit.hidden.length >= 3
      && invalidEdit.hidden.every(line => line.display === 'none')
      && invalidEdit.hidden.some(line => line.text.startsWith('mkp_title:'))
      && !invalidEdit.visibleText.includes('DO_NOT_WRITE_UNSYNCED')
      && !invalidEdit.visibleText.includes('mkp_version:')
      && !invalidEdit.visibleText.includes('mkp_title:')
      && (await readFileText(nInvalid.path)) === invalidBytes,
    invalidEdit);
  await page.getByRole('tab', { name: '历史', exact: true }).click();
  await page.locator('.ms-revision-row').nth(1).click();
  const restore = page.getByRole('button', { name: '恢复此版本', exact: true });
  await restore.waitFor();
  record('a_unsynced_version_cannot_be_restored_over_an_external_edit',
    await restore.isDisabled() && (await readFileText(nInvalid.path)) === invalidBytes);
  await page.getByRole('tab', { name: '关联', exact: true }).click();

  // ============================================== Scenario B: CAS conflict
  mark('scenario-b-conflict');
  await openNoteFromExplorer('03-Knowledge', '冲突笔记', 'edit');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' LOCALDRAFT_V13');
  await waitDirty();
  const externalConflictContent = `${fmBlock(nConflict.node_id, '冲突笔记')}# 冲突笔记\n\nEXTERNAL_V13_SERVER\n`;
  await writeFile(path.join(vault, nConflict.path), externalConflictContent);
  await page.waitForSelector('.ms-conflict', { timeout: 30000 });
  await sleep(3600); // toast holds are shorter; conflict must remain visible
  const conflictState = await page.evaluate(() => {
    const box = document.querySelector('.ms-conflict');
    const article = document.querySelector('.ms-note-view');
    const pill = document.querySelector('.ms-save-label');
    return {
      text: box?.innerText ?? '',
      sides: [...document.querySelectorAll('.ms-conflict-side')].map(side => side.innerText),
      editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
      status: pill?.dataset.saveStatus,
      pillText: pill?.innerText ?? '',
      banner: document.querySelector('.ms-banner')?.innerText ?? '',
      articleText: article?.innerText ?? '',
      techDetails: document.querySelectorAll('.ms-tech-detail, .ms-tech-details').length,
      conflictVisible: Boolean(box?.isConnected),
    };
  });
  const conflictDisk = await readFileText(nConflict.path);
  record('b_conflict_preserves_both_sides_pauses_autosave_and_never_overwrites',
    conflictState.conflictVisible
      && conflictState.text.includes('保存冲突：未覆盖任何一方内容')
      && conflictState.text.includes('你的编辑内容仍然保留')
      && conflictState.sides.some(text => text.includes('我的本地草稿') && text.includes('LOCALDRAFT_V13'))
      && conflictState.sides.some(text => text.includes('服务器当前版本') && text.includes('EXTERNAL_V13_SERVER'))
      && conflictState.editor.includes('LOCALDRAFT_V13')
      && conflictState.status === 'conflict'
      && conflictState.pillText.includes('保存冲突')
      && conflictState.banner === ''
      && !conflictState.text.includes('mkp_')
      && !conflictState.sides.some(text => text.includes('mkp_'))
      && !/CAS|expected|hash|技术信息|基线哈希|current_hash/i.test(conflictState.text)
      && !/Permission|os error|INTERNAL|MISMATCH/i.test(conflictState.articleText)
      && conflictState.techDetails === 0
      && conflictDisk === externalConflictContent,
    { status: conflictState.status, sides: conflictState.sides, banner: conflictState.banner, text: conflictState.text.slice(0, 240), diskUnchanged: conflictDisk === externalConflictContent });
  await shot('v13-conflict-persistent-light-1280');

  // Closing and reopening the independent MindSpace window restores the
  // persisted draft and persistent conflict state instead of silently losing it.
  await reopenMindspaceWindow();
  await page.waitForSelector('.ms-conflict', { timeout: 30000 });
  const reopenedConflict = await page.evaluate(() => ({
    text: document.querySelector('.ms-conflict')?.innerText ?? '',
    sides: [...document.querySelectorAll('.ms-conflict-side')].map(side => side.innerText),
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
    editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('b_window_reopen_restores_draft_and_persistent_conflict_without_metadata',
    reopenedConflict.text.includes('保存冲突：未覆盖任何一方内容')
      && reopenedConflict.sides.some(text => text.includes('LOCALDRAFT_V13'))
      && reopenedConflict.sides.some(text => text.includes('EXTERNAL_V13_SERVER'))
      && reopenedConflict.status === 'conflict'
      && reopenedConflict.editor.includes('LOCALDRAFT')
      && !reopenedConflict.text.includes('mkp_'),
    reopenedConflict);

  const copiedDraft = await captureDraftCopy();
  record('b_conflict_copy_local_draft', copiedDraft.includes('LOCALDRAFT_V13'), copiedDraft.slice(-60));
  await page.locator('.ms-conflict button').filter({ hasText: '重新加载服务器版本' }).click();
  const conflictDialog = page.locator('dialog.confirm-modal');
  await conflictDialog.waitFor({ state: 'visible' });
  await shot('v13-conflict-resolution-dialog-light-1280');
  await conflictDialog.locator('button').filter({ hasText: '丢弃草稿并重新加载' }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-conflict'), null, { timeout: 20000 });
  await sleep(500);
  const afterConflictReload = await page.evaluate(() => ({
    editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    conflict: Boolean(document.querySelector('.ms-conflict')),
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
  }));
  const afterConflictDisk = await readFileText(nConflict.path);
  record('b_conflict_reload_uses_formal_flow_and_file_converges',
    !afterConflictReload.conflict
      && afterConflictReload.editor.includes('EXTERNAL')
      && !afterConflictReload.editor.includes('LOCALDRAFT')
      && afterConflictDisk === externalConflictContent
      && afterConflictReload.status === 'saved',
    afterConflictReload);

  // ============================================== Scenario C: save failure
  mark('scenario-c-save-failure');
  await openNoteFromExplorer('03-Knowledge', '权限笔记', 'edit');
  const permissionBefore = await readFileText(nPermission.path);
  const permissionManaged = managedSnapshot(permissionBefore);
  permissionDir = path.join(vault, '03-Knowledge');
  await chmod(permissionDir, 0o555);
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' SAVEFAIL_V13');
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'error', null, { timeout: 25000 });
  await sleep(500);
  const failState = await page.evaluate(() => {
    const article = document.querySelector('.ms-note-view');
    const banner = article?.querySelector('.ms-banner-error');
    return {
      bannerText: banner?.innerText ?? '',
      bannerRole: banner?.getAttribute('role') ?? '',
      pillStatus: document.querySelector('.ms-save-label')?.dataset.saveStatus,
      pillText: document.querySelector('.ms-save-label')?.innerText ?? '',
      editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
      toast: document.querySelector('.toast-text')?.textContent ?? '',
      retry: [...(article?.querySelectorAll('.ms-banner-error button') ?? [])].map(button => button.textContent),
      techDetails: article?.querySelectorAll('.ms-tech-detail, .ms-tech-details').length ?? 0,
      articleText: article?.innerText ?? '',
    };
  });
  const permissionDiskDuring = await readFileText(nPermission.path);
  record('c_permission_save_failure_keeps_draft_never_claims_saved_and_hides_internals',
    (failState.bannerText.includes('保存失败') || failState.bannerText.includes('无法保存'))
      && failState.bannerText.includes('当前修改仍保留')
      && failState.bannerRole === 'alert'
      && failState.pillStatus === 'error'
      && failState.pillText.includes('保存失败')
      && !failState.pillText.includes('已保存')
      && !failState.toast.includes('已保存')
      && failState.editor.includes('SAVEFAIL_V13')
      && failState.retry.some(label => label.includes('重试保存'))
      && !/Permission|os error|PERMISSION_DENIED|Exchange|\/Users|INTERNAL/.test(failState.articleText)
      && failState.techDetails === 0
      && permissionDiskDuring === permissionBefore,
    failState);
  await shot('v13-save-failed-light-1280');
  await sleep(2200);
  const stillFailed = await page.evaluate(() => ({
    banner: document.querySelector('.ms-note-view .ms-banner-error')?.innerText ?? '',
    pill: document.querySelector('.ms-save-label')?.dataset.saveStatus,
  }));
  record('c_save_failure_remains_persistent_until_resolved',
    (stillFailed.banner.includes('保存失败') || stillFailed.banner.includes('无法保存')) && stillFailed.pill === 'error', stillFailed);
  await chmod(permissionDir, 0o755);
  await page.locator('.ms-note-view .ms-banner-error button').filter({ hasText: '重试保存' }).click();
  await waitSaved();
  const permissionAfter = await readFileText(nPermission.path);
  const recoveryState = await page.evaluate(() => ({
    banner: document.querySelector('.ms-note-view .ms-banner-error')?.innerText ?? '',
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
  }));
  record('c_permission_recovery_retry_saves_exactly_and_preserves_metadata',
    permissionAfter.includes('SAVEFAIL_V13')
      && JSON.stringify(managedSnapshot(permissionAfter)) === JSON.stringify(permissionManaged)
      && recoveryState.banner === ''
      && recoveryState.status === 'saved',
    { managed: managedSnapshot(permissionAfter), recoveryState });

  // Unknown save result: freeze the shared bridge during autosave, confirm
  // authoritative state, then retry safely.
  mark('scenario-c-unknown-save-result');
  await openNoteFromExplorer('03-Knowledge', '未知结果笔记', 'edit');
  const unknownBefore = await readFileText(nUnknown.path);
  const unknownManaged = managedSnapshot(unknownBefore);
  const freezeBridge = await bridgeProcesses();
  assert.equal(freezeBridge.length, 1, `expected one shared bridge, found ${freezeBridge.length}`);
  const frozenPid = Number(freezeBridge[0].trim().split(/\s+/)[0]);
  process.kill(frozenPid, 'SIGSTOP');
  let killedFrozen = false;
  try {
    await page.locator('.ms-note-view .cm-content').click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.insertText(' UNKNOWN_SAVE_V13');
    await waitDirty();
    await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'unknown', null, { timeout: 45000 });
    const unknownState = await page.evaluate(() => ({
      banner: document.querySelector('.ms-note-view .ms-banner-warning, .ms-note-view .ms-banner-error')?.innerText ?? '',
      status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
      pill: document.querySelector('.ms-save-label')?.innerText ?? '',
      editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
      retry: [...document.querySelectorAll('.ms-note-view .ms-banner button')].map(button => button.textContent),
      topBanner: document.querySelector('.ms-banner-host')?.innerText ?? '',
      techDetails: document.querySelectorAll('.ms-note-view .ms-tech-detail, .ms-note-view .ms-tech-details').length,
    }));
    const unknownDisk = await readFileText(nUnknown.path);
    record('c_unknown_save_result_is_explicit_kept_local_and_never_auto_replayed',
      unknownState.status === 'unknown'
        && unknownState.pill.includes('保存结果未知')
        && unknownState.banner.includes('保存结果尚未确认')
        && unknownState.banner.includes('不会自动重试')
        && unknownState.editor.includes('UNKNOWN')
        && unknownState.retry.some(label => label.includes('确认保存状态'))
        && !unknownState.topBanner.includes('保存笔记')
        && unknownState.techDetails === 0
        && unknownDisk === unknownBefore,
      unknownState);
    await shot('v13-save-unknown-light-1280');
    process.kill(frozenPid, 'SIGKILL');
    killedFrozen = true;
    await page.waitForFunction(() => (document.querySelector('.ms-chrome-right')?.innerText ?? '').includes('Runtime 已连接'), null, { timeout: 40000 });
    await sleep(1200);
    await page.locator('.ms-note-view .ms-banner button').filter({ hasText: '确认保存状态' }).click();
    await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'dirty', null, { timeout: 20000 });
    const confirmState = await page.evaluate(() => ({
      status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
      toast: document.querySelector('.toast-text')?.textContent ?? '',
      editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    }));
    record('c_unknown_save_confirmation_reconciles_authoritative_state_without_overwrite',
      confirmState.status === 'dirty'
        && confirmState.toast.includes('当前修改仍保留')
        && confirmState.editor.includes('UNKNOWN')
        && (await readFileText(nUnknown.path)) === unknownBefore,
      confirmState);
    await page.locator('.ms-note-view .cm-content').click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.press('Meta+s');
    await waitSaved();
    const unknownAfter = await readFileText(nUnknown.path);
    record('c_unknown_save_manual_retry_after_confirmation_saves_with_metadata_intact',
      unknownAfter.includes('UNKNOWN_SAVE_V13')
        && JSON.stringify(managedSnapshot(unknownAfter)) === JSON.stringify(unknownManaged),
      { managed: managedSnapshot(unknownAfter) });
  } finally {
    if (!killedFrozen) {
      try { process.kill(frozenPid, 'SIGKILL'); } catch { /* already gone */ }
    }
  }

  // ============================================== Scenario D: background feedback
  mark('scenario-d-delete-restore');
  const deleteRow = page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: '删除反馈笔记' }).first();
  await deleteRow.waitFor({ timeout: 15000 });
  await deleteRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '删除（移到回收站）' }).click();
  const deleteDialog = page.locator('dialog.confirm-modal');
  await deleteDialog.waitFor({ state: 'visible' });
  await shot('v13-danger-delete-dialog-light-1280');
  await deleteDialog.getByRole('button', { name: '移到回收站' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-restore-deleted'), null, { timeout: 20000 });
  await page.waitForFunction(() => (document.querySelector('.toast-text')?.textContent ?? '').includes('已移到 Vault 回收站'), null, { timeout: 10000 });
  const deleteToast = await page.locator('.toast-text').innerText();
  record('d_delete_feedback_success_and_restore_available',
    deleteToast.includes('已移到 Vault 回收站') && deleteToast.includes('不是 Forget') && deleteToast.includes('恢复最近删除'),
    deleteToast);
  await page.waitForFunction(() => ![...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('删除反馈笔记')));
  await page.locator('.ms-restore-deleted').click();
  const restoreFeedback = await page.waitForFunction(() => {
    if (document.querySelector('.toast-text')?.textContent.includes('已从回收站恢复')) return 'restored';
    const banner = document.querySelector('.ms-banner-host')?.innerText ?? '';
    if (banner.includes('知识服务正忙') && banner.includes('回收站条目仍保留')) return 'busy';
    return false;
  }, null, { timeout: 20000 });
  if (await restoreFeedback.jsonValue() === 'busy') {
    // Only retry a confirmed busy rejection with the original item still in trash.
    record('d_busy_restore_retains_retryable_trash_entry', !await exists(path.join(vault, nDelete.path))
      && await page.locator('.ms-restore-deleted').isEnabled());
    await page.locator('.ms-restore-deleted').click();
  }
  await page.waitForFunction(() => (document.querySelector('.toast-text')?.textContent ?? '').includes('已从回收站恢复'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('删除反馈笔记')), null, { timeout: 15000 });
  record('d_restore_feedback_success_and_file_restored',
    await exists(path.join(vault, nDelete.path)) && (await page.locator('.toast-text').innerText()).includes('已从回收站恢复'),
    {});

  mark('scenario-d-ocr-success-and-failure');
  await ensureDirExpanded('04-Resources');
  await sleep(600);
  // Reader regression: image, PDF, TXT and DOCX still open through real viewers.
  for (const [file, check] of [
    ['diagram.png', 'image'],
    ['manual-zh.pdf', 'pdf'],
    ['notes-zh.txt', 'text'],
    ['plan.docx', 'text'],
  ]) {
    await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: file }).first().click();
    await page.waitForFunction(name => document.querySelector('.ms-asset-title')?.textContent.includes(name), file, { timeout: 30000 });
    await page.waitForFunction(() => document.querySelector('.ms-asset-view') && !document.querySelector('.ms-asset-view .ms-state.ms-loading'), null, { timeout: 30000 });
    await sleep(check === 'pdf' ? 900 : 450);
    const reader = await page.evaluate(() => ({
      title: document.querySelector('.ms-asset-title')?.textContent ?? '',
      canvases: document.querySelectorAll('.ms-asset-view canvas').length,
      image: Boolean(document.querySelector('.ms-asset-view img.ms-image')),
      text: (document.querySelector('.ms-asset-view')?.innerText ?? '').length,
    }));
    assert.ok(reader.title.includes(file), `reader title missing ${file}: ${JSON.stringify(reader)}`);
    assert.ok(check === 'pdf' ? reader.canvases > 0 : check === 'image' ? reader.image : reader.text > 40, `reader failed ${file}: ${JSON.stringify(reader)}`);
  }
  record('d_reader_regression_image_pdf_txt_docx_open', true, {});
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'scanned.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('scanned.pdf'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-asset-view') && !document.querySelector('.ms-asset-view .ms-state.ms-loading'), null, { timeout: 30000 });
  await sleep(700);
  const compareToggle = page.locator('.ms-compare-toggle').first();
  if (await compareToggle.count() && (await compareToggle.innerText()).includes('对照')) { await compareToggle.click(); await sleep(400); }
  await page.locator('button').filter({ hasText: 'OCR 文字提取' }).first().click();
  const ocrConsent = page.locator('dialog.confirm-modal');
  await ocrConsent.waitFor({ state: 'visible', timeout: 20000 });
  await ocrConsent.getByRole('button', { name: '确认发送', exact: true }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-asset-view')?.innerText ?? '').includes('OCR_V13'), null, { timeout: 60000 });
  const ocrOk = await page.evaluate(() => ({
    text: (document.querySelector('.ms-asset-view')?.innerText ?? '').slice(-700),
    rows: document.querySelectorAll('.ms-visual-row').length,
  }));
  record('d_ocr_success_shows_real_result_without_raw_errors',
    ocrOk.rows > 0 && ocrOk.text.includes('OCR_V13') && !/fixture vision failure|VISUAL_|500/.test(ocrOk.text),
    ocrOk);

  // Re-analyze with failing provider -> friendly failure.
  failVision = true;
  const again = page.locator('button').filter({ hasText: '重新分析…' }).first();
  await again.click();
  const consent2 = page.locator('dialog.confirm-modal');
  try { await consent2.waitFor({ state: 'visible', timeout: 3000 }); await consent2.getByRole('button', { name: '确认发送', exact: true }).click(); } catch { /* reanalysis may not need new consent */ }
  await page.waitForFunction(() => {
    const view = document.querySelector('.ms-asset-view');
    if (!view) return false;
    const text = view.innerText;
    return text.includes('视觉解析未完成') || text.includes('视觉服务拒绝') || (text.includes('失败') && text.includes('重试'));
  }, null, { timeout: 60000 });
  await sleep(500);
  const ocrFail = await page.evaluate(() => ({
    text: document.querySelector('.ms-asset-view')?.innerText ?? '',
    techDetails: document.querySelectorAll('.ms-asset-view .ms-tech-detail, .ms-asset-view .ms-tech-details').length,
    banners: [...document.querySelectorAll('.ms-banner')].map(node => node.innerText),
  }));
  failVision = false;
  record('d_ocr_failure_shows_friendly_copy_and_never_raw_provider_error',
    !/fixture vision failure|VISUAL_|server_error|500/.test(ocrFail.text)
      && !ocrFail.banners.some(text => /fixture vision failure|VISUAL_|server_error|500/.test(text))
      && ocrFail.techDetails === 0
      && /失败|未完成|拒绝|重试/.test(ocrFail.text),
    { failedText: ocrFail.text.slice(-500), banners: ocrFail.banners });

  mark('scenario-d-backup-success-and-failure');
  await page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
  await page.waitForSelector('.ms-maintenance-view', { timeout: 15000 });
  await page.locator('.ms-maintenance-tabs button').filter({ hasText: '备份与切换' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-maintenance-host')?.innerText ?? '').includes('一致备份与恢复'), null, { timeout: 20000 });
  await sleep(500);
  backupsDir = path.join(state, 'backups');
  await mkdir(backupsDir, { recursive: true });
  await chmod(backupsDir, 0o555);
  const createBackupButton = page.locator('.ms-maintenance-host button').filter({ hasText: /^创建备份$/ }).first();
  await createBackupButton.click();
  await page.waitForFunction(() => (document.querySelector('.knowledge-banner')?.innerText ?? '').includes('创建备份未完成'), null, { timeout: 30000 });
  const backupFailText = await page.locator('.knowledge-banner').innerText();
  const backupFailDom = await page.evaluate(() => ({
    techDetails: document.querySelectorAll('.ms-maintenance-host .ms-tech-detail, .ms-maintenance-host .ms-tech-details').length,
    errorTexts: [...document.querySelectorAll('.ms-maintenance-host .knowledge-error, .ms-maintenance-host .knowledge-warning, .ms-maintenance-host .knowledge-banner')].map(node => node.innerText),
  }));
  record('d_backup_failure_shows_friendly_persistent_feedback',
    backupFailText.includes('创建备份未完成')
      && !/Permission|os error|\/Users|\/tmp|INTERNAL/.test(backupFailText)
      && backupFailDom.techDetails === 0
      && backupFailDom.errorTexts.every(text => !/Permission|os error|\/Users|\/tmp|INTERNAL/.test(text)),
    { backupFailText, techDetails: backupFailDom.techDetails, errorTexts: backupFailDom.errorTexts });
  await page.evaluate(() => { const scroller = document.querySelector('.ms-content'); if (scroller) scroller.scrollTop = 0; });
  await sleep(200);
  await shot('v13-warning-backup-failed-light-1280');
  await chmod(backupsDir, 0o755);
  await createBackupButton.click();
  await page.waitForFunction(() => (document.querySelector('.knowledge-banner')?.innerText ?? '').includes('备份已创建'), null, { timeout: 60000 });
  const backupOkText = await page.locator('.knowledge-banner').innerText();
  record('d_backup_success_reports_created_backup', backupOkText.includes('备份已创建'), backupOkText);

  mark('scenario-d-runtime-disconnect-and-reconnect');
  const bridgeBefore = await bridgeProcesses();
  assert.equal(bridgeBefore.length, 1, `expected one shared bridge, found ${bridgeBefore.length}`);
  const bridgePid = Number(bridgeBefore[0].trim().split(/\s+/)[0]);
  process.kill(bridgePid, 'SIGKILL');
  await page.waitForFunction(() => (document.querySelector('.ms-chrome-right')?.innerText ?? '').includes('Runtime 未连接'), null, { timeout: 15000 });
  const disconnected = await page.evaluate(() => ({
    chrome: document.querySelector('.ms-chrome-right')?.innerText ?? '',
    banner: document.querySelector('.ms-banner-host')?.innerText ?? '',
    retry: [...document.querySelectorAll('.ms-banner-host button')].some(button => button.textContent.includes('重新连接')),
  }));
  record('d_runtime_disconnect_shows_persistent_connection_feedback',
    disconnected.chrome.includes('Runtime 未连接')
      && disconnected.banner.includes('Runtime 连接已断开')
      && disconnected.retry,
    disconnected);
  await page.waitForFunction(() => (document.querySelector('.ms-chrome-right')?.innerText ?? '').includes('Runtime 已连接'), null, { timeout: 40000 });
  const bridgeAfter = await bridgeProcesses();
  record('d_runtime_reconnect_recovers_with_single_bridge',
    bridgeAfter.length === 1 && Number(bridgeAfter[0].trim().split(/\s+/)[0]) !== bridgePid,
    { before: bridgePid, after: bridgeAfter.map(line => line.trim().split(/\s+/)[0]) });

  mark('scenario-d-review-smoke');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view', { timeout: 15000 });
  await sleep(500);
  const reviewState = await page.evaluate(() => ({
    root: Boolean(document.querySelector('.ms-review-view')),
    text: (document.querySelector('.ms-review-view')?.innerText ?? '').slice(0, 400),
    techDetails: document.querySelectorAll('.ms-review-view .ms-tech-detail, .ms-review-view .ms-tech-details').length,
  }));
  record('d_review_center_remains_available_without_raw_internal_errors',
    reviewState.root && reviewState.text.length > 0 && reviewState.techDetails === 0
      && !/CAS_MISMATCH|MKP_VALIDATION_ERROR|serde_yaml|SqliteError|stack/i.test(reviewState.text),
    reviewState);

  mark('scenario-d-graph-smoke');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 30000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 5 && document.querySelectorAll('.ms-gedge').length >= 2, null, { timeout: 20000 });
  await sleep(1200);
  const graphSmoke = await page.evaluate(() => ({
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    error: document.querySelector('.ms-graph-view .ms-error')?.innerText ?? '',
  }));
  record('d_graph_renders_real_nodes_and_edges_without_metadata_or_raw_errors',
    graphSmoke.nodes >= 5 && graphSmoke.edges >= 2 && graphSmoke.stats.includes('个节点') && graphSmoke.error === '',
    graphSmoke);

  // ============================================== Scenario E: visual + layout
  mark('scenario-e-responsive-visual');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="知识空间工作区"]').click();
  await sleep(300);
  await openNoteFromExplorer('03-Knowledge', '关系笔记', 'edit');
  const layoutChecks = [];
  for (const [width, height] of [[1600, 1000], [1280, 800], [960, 600]]) {
    await resize(width, height);
    for (const theme of ['light', 'dark']) {
      await setTheme(theme);
      const metrics = await page.evaluate(() => {
        const toolbar = document.querySelector('.ms-toolbar')?.getBoundingClientRect();
        const workspace = document.querySelector('.ms-workspace')?.getBoundingClientRect();
        const title = document.querySelector('.ms-doc-title')?.getBoundingClientRect();
        return {
          pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
          bodyOverflow: document.body.scrollWidth > innerWidth + 1,
          toolbar: toolbar ? { left: toolbar.left, right: toolbar.right, width: toolbar.width } : null,
          workspace: workspace ? { left: workspace.left, right: workspace.right, width: workspace.width } : null,
          title: title ? { left: title.left, right: title.right } : null,
          editor: Boolean(document.querySelector('.cm-editor')),
          modeButtons: [...document.querySelectorAll('.ms-mode-btn')].map(button => { const rect = button.getBoundingClientRect(); return { text: button.textContent, left: rect.left, right: rect.right, visible: rect.width > 0 && rect.height > 0 }; }),
        };
      });
      layoutChecks.push({ width, height, theme, ...metrics });
      if ((width === 1280 && theme === 'light') || (width === 1280 && theme === 'dark') || (width === 960 && theme === 'dark')) {
        await shot(`v13-edit-${theme}-${width}x${height}`);
      }
    }
  }
  record('e_responsive_light_dark_no_overflow_and_mode_controls_visible',
    layoutChecks.every(item => item.pageOverflow === false && item.bodyOverflow === false && item.editor
      && item.modeButtons.every(button => button.visible && button.left >= -1 && button.right <= item.width + 1)
      && item.toolbar && item.toolbar.right <= item.workspace.right + 1),
    layoutChecks.map(item => ({ w: item.width, theme: item.theme, overflow: item.pageOverflow, toolbar: item.toolbar })));
  await resize(1280, 800);
  await setTheme('light');
  await clickMode('阅读');
  await shot('v13-read-light-1280');
  await clickMode('编辑');
  await openProperties();
  await shot('v13-properties-edit-light-1280');
  await setTheme('dark');
  await shot('v13-properties-edit-dark-1280');
  await setTheme('light');

  mark('scenario-b-unavailable-draft');
  await page.close();
  // Seed the isolated profile as if an unsaved tab's note disappeared
  // before the next launch. The host must still authorize this Space.
  const localDraft = fmBlock(REL_TARGET, '待恢复', 'author: "张三"') + '# 待恢复\n\nDRAFT_RECOVERY_V13\n';
  await chatPage.evaluate(({ spaceId, id, draft }) => {
    const key = 'codeleveler.mindspace.workspace.v1.space:' + spaceId;
    const activeKey = 'note:' + id;
    localStorage.setItem(key, JSON.stringify({
      spaceId, activeKey,
      tabs: [{ key: activeKey, type: 'note', id, title: '待恢复' }],
      drafts: [{ nodeId: id, draft, savedContent: '', baseHash: 'initial', baseRevision: 'r1' }],
    }));
  }, { spaceId, id: REL_TARGET, draft: localDraft });
  page = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace-recover');
  const recovered = page.getByRole('textbox', { name: '本地未保存草稿' });
  await recovered.waitFor({ timeout: 6000 });
  await page.getByRole('button', { name: '全选草稿' }).click();
  const projection = await recovered.evaluate(input => ({
    readOnly: input.readOnly, selected: input.selectionStart === 0 && input.selectionEnd === input.value.length,
    focused: document.activeElement === input,
    value: input.value,
  }));
  record('b_unavailable_draft_remains_selectable_read_only_without_managed_fields',
    projection.readOnly && projection.selected && projection.focused
      && !projection.value.includes('mkp_') && projection.value.includes('DRAFT_RECOVERY_V13')
      && projection.value.includes('author:') && await page.locator('.ms-note-view .cm-editor').count() === 0,
    projection);
  const previousDraftBox = await recovered.elementHandle();
  await page.getByRole('button', { name: '重新读取', exact: true }).click();
  await previousDraftBox.waitForElementState('hidden', { timeout: 6000 });
  await recovered.waitFor({ timeout: 6000 });
  record('b_read_failure_retry_keeps_recovered_draft', await recovered.inputValue() === projection.value);

  // Final integrity and renderer errors.
  const finalReconcile = runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  record('runtime_reconcile_leaves_fixture_identity_and_only_invalid_yaml_parse_error',
    finalReconcile.identity_conflicts === 0 && finalReconcile.parse_errors === 1,
    finalReconcile);
  record('no_renderer_errors_or_console_errors', errors.length === 0, errors);
  evidence.user_visual_signoff = 'PENDING';
  await rm(path.join(outDir, 'failure.png'), { force: true }).catch(() => {});
  evidence.passed = checks.every(item => item.passed);
  evidence.finished_at = new Date().toISOString();
  console.error(`[ui-v1.3] PASS (${checks.length} checks, ${evidence.screenshots.length} screenshots)`);
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  evidence.finished_at = new Date().toISOString();
  console.error(`[ui-v1.3] FAIL: ${error?.message || error}`);
  if (page) {
    await page.screenshot({ path: path.join(outDir, 'failure.png') }).catch(() => {});
  }
  process.exitCode = 1;
} finally {
  if (permissionDir) await chmod(permissionDir, 0o755).catch(() => {});
  if (backupsDir) await chmod(backupsDir, 0o755).catch(() => {});
  await writeFile(path.join(outDir, 'acceptance.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  await sleep(600);
  for (let attempt = 0; attempt < 4; attempt += 1) {
    await rm(temporary, { recursive: true, force: true, maxRetries: 2, retryDelay: 150 }).catch(() => {});
    await rm(workspaceRoot, { recursive: true, force: true, maxRetries: 2, retryDelay: 150 }).catch(() => {});
    if (!(await exists(temporary)) && !(await exists(workspaceRoot))) break;
    await sleep(250);
  }
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}
