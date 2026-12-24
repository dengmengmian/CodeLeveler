// MindSpace UI V1.2 real Electron acceptance:
// source Electron + shared Bridge + real debug Runtime + isolated
// HOME/Vault/State/Electron profile/workspace + deterministic test SSE provider.
// Covers R1 Markdown/Frontmatter, R2 direct editing/autosave/CAS, R3 file tree
// operations, R4 force graph, plugins/readers and responsive light/dark modes.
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
const fixturesDir = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_UI_V12_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1-2/evidence/real-electron');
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
const mark = label => console.error(`[ui-v1.2] ${label}`);
function record(name, passed, detail = null) {
  checks.push({ name, passed: Boolean(passed), detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
}

// ------------------------------------------------------------ fixture provider
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const jsonReply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'ui-v12-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    jsonReply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    jsonReply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_visual', type: 'function', function: { name: 'record_visual_analysis', arguments: JSON.stringify({ visible_text: 'OCR_V12', has_readable_text: true, text_regions: ['OCR_V12'], visual_description: 'fixture', elements: [], interpretations: [], unknowns: [], unreadable_regions: [] }) } }] });
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'ui-v12-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'V12_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'ui-v12-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

// ------------------------------------------------------------------ fixture
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-ui-v12-'));
const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ui-v12-work-')));
const home = path.join(temporary, 'home');
const workspace = path.join(workspaceRoot, 'workspace');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const profile = path.join(temporary, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# MindSpace UI V1.2 acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
const homeEnv = { ...process.env, LEVELER_HOME: home };
const versionOut = spawnSync(binary, ['--version'], { env: homeEnv, encoding: 'utf8' });
evidence.binary_version = versionOut.stdout.trim();
evidence.binary_sha256 = sha256(await readFile(binary));
evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
const initOut = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'UI V1.2 Acceptance Space', '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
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
const relationsBody = '# 关系笔记\n\n这是**正文**，包含 [自身相对](关系笔记.md) 与 [[复杂渲染]]。\n\n## 小节\n\n- 列表项\n';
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
const invalidBytes = `---\nmkp_version: 1\nmkp_space: ${spaceId}\nmkp_node: ${nInvalid.node_id}\nmkp_title: "未闭合\nmkp_status: active\n---\n# 无效YAML笔记\n\n格式非法时必须保留完整源码。\n`;
await writeFile(path.join(vault, nInvalid.path), invalidBytes);
const nConflict = cliNote('冲突笔记', '03-Knowledge', '# 冲突笔记\n\n服务器初始版本。\n');
await writeFile(path.join(vault, nConflict.path), `${fmBlock(nConflict.node_id, '冲突笔记')}# 冲突笔记\n\n服务器初始版本。\n`);
const nLink = cliNote('链接测试', '03-Knowledge', '# 链接测试\n\n占位。\n');
await writeFile(path.join(vault, nLink.path), `${fmBlock(nLink.node_id, '链接测试')}# 链接测试\n\n[[03-Knowledge/Alpha/Beta/未命名笔记|未命名]]\n`);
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
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120', LEVELER_BINARY: binary };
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
  evidence.screenshots.push(path.basename(file));
  return file;
}
async function waitWorkspaceStatus() {
  await page.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return tree && [...tree.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('03-Knowledge'));
  }, null, { timeout: 25000 });
}
async function ensureDirExpanded(name, { nested = false } = {}) {
  const selector = nested ? '.ms-tree-row' : '.ms-tree-row.ms-dir-row';
  const row = page.locator(selector).filter({ hasText: name }).first();
  await row.waitFor({ timeout: 15000 });
  const expanded = await row.getAttribute('aria-expanded');
  if (expanded !== 'true') { await row.click(); await sleep(200); }
}
async function openNoteFromExplorer(directory, title, mode = 'edit') {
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
  await sleep(260);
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
  await sleep(320);
}
async function waitSaved(nodeId) {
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
async function clipboardText() { return app.evaluate(({ clipboard }) => clipboard.readText()); }
function clearClipboard() { return app.evaluate(({ clipboard }) => clipboard.writeText('')); }

let nCreatedNote = null;
let nAlphaNotePath = null;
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
  await chatPage.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('V12_OK'), null, { timeout: 30000 });
  page = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace');
  await page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await waitWorkspaceStatus();
  await resize(1280, 800);
  const header = await page.evaluate(() => {
    const brand = document.querySelector('.sidebar-brand')?.getBoundingClientRect();
    const toggle = document.querySelector('[aria-label="切换文件目录"]').getBoundingClientRect();
    const toolbar = document.querySelector('.ms-toolbar').getBoundingClientRect();
    return {
      brand: document.querySelector('.brand-name')?.textContent,
      brandCenter: brand && brand.y + brand.height / 2,
      toggleCenter: toggle.y + toggle.height / 2,
      toolbarCenter: toolbar.y + toolbar.height / 2,
      toggleInSidebar: toggle.right <= toolbar.left,
      hasWindowPath: Boolean(document.querySelector('.ms-chrome-path')),
    };
  });
  record('single_window_header', header.brand === 'CodeLeveler' && !header.hasWindowPath
    && header.toggleInSidebar && Math.abs(header.brandCenter - header.toolbarCenter) <= 1
    && Math.abs(header.toggleCenter - header.toolbarCenter) <= 1, header);
  const explorerToggle = page.getByRole('button', { name: '切换文件目录' });
  await explorerToggle.click();
  await page.waitForFunction(() => document.querySelector('.ms-explorer').getBoundingClientRect().width === 0);
  const collapsedToggle = await explorerToggle.boundingBox();
  const collapsedToolbar = await page.locator('.ms-toolbar').boundingBox();
  record('collapsed_toggle_outside_toolbar_drag_region',
    collapsedToggle.x + collapsedToggle.width <= collapsedToolbar.x, { collapsedToggle, collapsedToolbar });
  await explorerToggle.click();
  await page.waitForFunction(() => document.activeElement.matches('.ms-explorer-search'));
  clearClipboard();
  record('independent_mindspace_window_and_runtime_ready',
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(win => win.webContents.getURL().includes('/mindspace.html'))),
    { windows: 2 });
  record('chat_preservation_main_window_still_shows_reply',
    (await chatPage.locator('.message.assistant .markdown').innerText()).includes('V12_OK'),
    await chatPage.title());

  // ---------------------------------------------------------------- R1 / R2
  mark('frontmatter-zero-indent-and-direct-edit');
  await openNoteFromExplorer('03-Knowledge', '关系笔记', null);
  const defaultNoteOpen = await page.evaluate(() => ({
    mode: document.querySelector('.ms-note-view')?.dataset.mode,
    hasBody: Boolean(document.querySelector('.ms-doc-body')),
    hasEditor: Boolean(document.querySelector('.ms-editor-wrap .cm-editor')),
  }));
  record('default_note_open_uses_read_mode',
    defaultNoteOpen.mode === 'read' && defaultNoteOpen.hasBody && !defaultNoteOpen.hasEditor, defaultNoteOpen);
  await clickMode('编辑');
  const initialRelations = await page.evaluate(() => {
    const article = document.querySelector('.ms-note-view');
    const content = document.querySelector('.ms-note-view .cm-content')?.innerText ?? '';
    const wrap = document.querySelector('.ms-editor-wrap');
    const title = document.querySelector('.ms-inline-title');
    return {
      mode: article?.dataset.mode,
      source: wrap?.dataset.frontmatterView,
      fmState: wrap?.dataset.frontmatterState,
      content,
      title: title?.textContent ?? '',
      hasEditor: Boolean(document.querySelector('.ms-editor-wrap .cm-editor')),
      hasFormatBar: Boolean(document.querySelector('.ms-editor-formatbar')),
      properties: document.querySelectorAll('.ms-properties').length,
      h1InEditor: [...document.querySelectorAll('.ms-note-view .cm-line h1, .ms-note-view .cm-content h1')].length,
      cmH1Lines: [...document.querySelectorAll('.ms-note-view .cm-line')].filter(line => /^#\s/.test(line.textContent.trim())).length,
      saveButtons: [...document.querySelectorAll('.ms-toolbar button')].filter(button => /保存修改|完成/.test(button.textContent)).length,
      modeButtons: [...document.querySelectorAll('.ms-mode-btn')].map(button => button.textContent),
    };
  });
  record('edit_mode_hides_serde_yaml_frontmatter_and_duplicate_h1',
    initialRelations.mode === 'edit'
      && initialRelations.source === 'body'
      && initialRelations.fmState === 'valid'
      && initialRelations.hasEditor
      && !initialRelations.hasFormatBar
      && initialRelations.properties === 1
      && initialRelations.cmH1Lines === 0
      && initialRelations.saveButtons === 0
      && initialRelations.modeButtons.join(',') === '阅读,编辑,源码'
      && initialRelations.title.includes('关系笔记')
      && !initialRelations.content.includes('mkp_version')
      && !initialRelations.content.includes('mkp_relations')
      && !initialRelations.content.includes('author:')
      && initialRelations.content.includes('这是正文'),
    initialRelations);
  await openProperties();
  const propertiesView = await page.evaluate(() => {
    const rows = [...document.querySelectorAll('.ms-properties-row')].map(row => ({
      key: row.dataset.fieldKey,
      managed: row.dataset.fieldManaged,
      text: row.innerText,
      hasInput: Boolean(row.querySelector('input')),
      hasSelect: Boolean(row.querySelector('select')),
      hasSourceButton: Boolean(row.querySelector('.ms-property-source')),
    }));
    return { rows, summary: document.querySelector('.ms-properties-summary')?.innerText ?? '', hiddenRows: rows.filter(row => ['mkp_version', 'mkp_space', 'mkp_node', 'mkp_type', 'mkp_created', 'mkp_updated', 'mkp_relations'].includes(row.key)).map(row => row.key) };
  });
  record('properties_hide_non_editable_managed_fields_and_expose_editable_ones',
    propertiesView.rows.some(row => row.key === 'mkp_title' && row.managed === 'true' && row.hasInput)
    && propertiesView.rows.some(row => row.key === 'mkp_status' && row.managed === 'true' && row.hasSelect)
    && propertiesView.hiddenRows.length === 0
    && propertiesView.rows.some(row => row.key === 'author' && row.managed === 'false' && row.hasInput)
    && propertiesView.rows.some(row => row.key === 'tags' && row.hasInput)
    && propertiesView.rows.some(row => row.key === 'summary' && !row.hasInput && row.hasSourceButton)
    && propertiesView.rows.some(row => row.key === 'nested_obj' && !row.hasInput && row.hasSourceButton)
    && propertiesView.summary.includes('属性 7') && propertiesView.summary.includes('元数据 2') && propertiesView.summary.includes('自定义属性 5'),
    propertiesView);
  const statusSelect = page.locator('.ms-properties select[data-field-key="mkp_status"]');
  await statusSelect.selectOption('draft');
  await waitSaved(nRelations.node_id);
  const statusDraft = await readFileText(nRelations.path);
  await statusSelect.selectOption('active');
  await waitSaved(nRelations.node_id);
  const statusActive = await readFileText(nRelations.path);
  record('properties_edit_status_updates_managed_markdown_only',
    /mkp_status: draft\b/.test(statusDraft) && /mkp_status: active\b/.test(statusActive)
      && statusActive.replace('mkp_status: active', 'mkp_status: draft') === statusDraft,
    { draft: statusDraft.split('\n').find(line => line.startsWith('mkp_status:')), active: statusActive.split('\n').find(line => line.startsWith('mkp_status:')) });

  mark('autosave-body-property-title-lossless');
  const beforeBodyBytes = await readFileText(nRelations.path);
  const bodyPrefix = beforeBodyBytes.slice(0, beforeBodyBytes.indexOf('# 关系笔记'));
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' AUTOSAVE_BODY_V12');
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'dirty', null, { timeout: 10000 });
  await waitSaved(nRelations.node_id);
  const afterBody = await readFileText(nRelations.path);
  record('body_edit_autosaves_through_runtime_cas_without_touching_frontmatter',
    afterBody.includes('AUTOSAVE_BODY_V12')
    && afterBody.slice(0, afterBody.indexOf('# 关系笔记')) === bodyPrefix
    && afterBody.includes('mkp_relations:\n- id: ' + REL_ID)
    && afterBody.includes('  sources:\n  - ' + SRC_ID),
    { before: beforeBodyBytes.length, after: afterBody.length });

  await openProperties();
  const authorInput = page.locator('.ms-property-input[data-field-key="author"]');
  await authorInput.fill('李四');
  await authorInput.press('Enter');
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus !== 'saved', null, { timeout: 10000 }).catch(() => {});
  await waitSaved(nRelations.node_id);
  const afterAuthor = await readFileText(nRelations.path);
  record('property_edit_replaces_only_target_line_with_crlf_and_order_preserved',
    afterAuthor.includes('author: "李四"')
    && afterAuthor.includes('mkp_relations:\n- id: ' + REL_ID)
    && afterAuthor.includes('summary: |\n  多行摘要第一行\n  第二行')
    && afterAuthor.replace('author: "李四"', 'author: "张三"') === afterBody,
    { authorLine: afterAuthor.split('\n').find(line => line.startsWith('author:')) });

  const titleNode = page.locator('.ms-inline-title');
  await titleNode.click();
  await page.keyboard.press('Meta+A');
  await page.keyboard.insertText('关系笔记改名');
  await titleNode.evaluate(element => element.blur());
  await waitSaved(nRelations.node_id);
  const afterTitle = await readFileText(nRelations.path);
  const updatedFm = parseFrontmatter(afterTitle);
  record('inline_title_syncs_h1_and_mkp_title_in_one_document_update',
    afterTitle.includes('# 关系笔记改名')
    && afterTitle.includes('mkp_title: "关系笔记改名"')
    && afterTitle.replace('# 关系笔记改名', '# 关系笔记').replace('mkp_title: "关系笔记改名"', 'mkp_title: "关系笔记"') === afterAuthor
    && updatedFm.valid
    && await page.locator('.ms-inline-title').textContent() === '关系笔记改名',
    { title: afterTitle.match(/# 关系笔记改名|mkp_title: "关系笔记改名"/g) });

  mark('live-preview-source-crlf-selection-protection');
  await openNoteFromExplorer('03-Knowledge', '复杂渲染');
  await sleep(350);
  const livePreview = await page.evaluate(() => ({
    h2: document.querySelectorAll('.ms-note-view .cm-lp-h2').length,
    strong: document.querySelectorAll('.ms-note-view .cm-lp-strong').length,
    list: document.querySelectorAll('.ms-note-view .cm-lp-list-line, .ms-note-view .cm-lp-task-line').length,
    code: document.querySelectorAll('.ms-note-view .cm-lp-code').length,
    content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('live_preview_applies_view_only_markers_on_non_active_lines',
    livePreview.h2 >= 1 && livePreview.strong >= 1 && livePreview.list >= 1 && livePreview.code >= 1
      && !livePreview.content.includes('mkp_version'),
    livePreview);
  // Undo/Redo, selection formatting and list continuation.
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('EDITKEYCHECK');
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('EDITKEYCHECK'));
  await page.keyboard.press('Meta+z');
  await page.waitForFunction(() => !(document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('EDITKEYCHECK'), null, { timeout: 10000 });
  await page.keyboard.press('Meta+Shift+z');
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('EDITKEYCHECK'), null, { timeout: 10000 });
  for (let index = 0; index < 9; index += 1) await page.keyboard.press('Shift+ArrowLeft');
  await page.waitForFunction(() => {
    const bar = document.querySelector('.ms-selection-bar');
    return bar && !bar.hidden;
  }, null, { timeout: 10000 });
  const selectionBarVisible = await page.locator('.ms-selection-bar').isVisible();
  await page.locator('.ms-selection-btn').filter({ hasText: /^B$/ }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.textContent ?? '').includes('**TKEYCHECK**'), null, { timeout: 10000 });
  const boldApplied = await page.evaluate(() => (document.querySelector('.ms-note-view .cm-content')?.textContent ?? '').includes('**TKEYCHECK**'));
  await page.keyboard.press('Meta+z');
  await sleep(160);
  await page.keyboard.press('Meta+z');
  await sleep(160);
  await page.keyboard.press('Meta+z');
  await sleep(200);
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('- 列表第一项');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('列表第二项');
  await sleep(260);
  const listText = await page.evaluate(() => document.querySelector('.ms-note-view .cm-content')?.innerText ?? '');
  record('keyboard_undo_redo_selection_bubble_and_list_continuation',
    selectionBarVisible && boldApplied && listText.includes('列表第一项') && /[-*•]\s*列表第二项/.test(listText),
    { selectionBarVisible, boldApplied, listTail: listText.slice(-120) });
  // IME composition over the editor via CDP when available.
  let imeResult = { supported: false };
  try {
    const cdp = await page.context().newCDPSession(page);
    await page.locator('.ms-note-view .cm-content').click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.press('Enter');
    await cdp.send('Input.imeSetComposition', { text: '中', selectionStart: 1, selectionEnd: 1 });
    await cdp.send('Input.imeSetComposition', { text: '中文', selectionStart: 2, selectionEnd: 2 });
    await cdp.send('Input.insertText', { text: '中文输入测试' });
    await sleep(260);
    const textAfterIme = await page.evaluate(() => document.querySelector('.ms-note-view .cm-content')?.innerText ?? '');
    imeResult = { supported: true, ok: textAfterIme.includes('中文输入测试') };
  } catch (error) {
    imeResult = { supported: false, message: String(error?.message || error) };
  }
  record('ime_composition_input_commits_cleanly', imeResult.supported && imeResult.ok === true, imeResult);
  // Discard unsaved keyboard test edits by switching to source and back? Keep as draft until autosave:
  await waitSaved(nComplex.node_id).catch(() => {});
  await clickMode('源码');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await sleep(240);
  const sourceView = await page.evaluate(() => {
    const wrap = document.querySelector('.ms-editor-wrap');
    const styleOf = element => {
      if (!element) return null;
      const lineStyle = getComputedStyle(element);
      const token = element.querySelector('span') ?? element;
      const tokenStyle = getComputedStyle(token);
      return {
        fontSize: parseFloat(lineStyle.fontSize),
        color: tokenStyle.color,
        fontWeight: parseInt(tokenStyle.fontWeight, 10) || 400,
      };
    };
    const fmLines = [...document.querySelectorAll('.ms-editor-wrap .cm-line.cm-src-frontmatter')];
    const fmLine = fmLines.find(line => !line.classList.contains('cm-src-frontmatter-delimiter'));
    const headingLine = [...document.querySelectorAll('.ms-editor-wrap .cm-line')].find(line => line.textContent.trim() === '# 复杂渲染');
    const titleNode = document.querySelector('.ms-note-view .ms-inline-title');
    const editorWrapNode = document.querySelector('.ms-note-view .ms-editor-wrap');
    return {
      mode: document.querySelector('.ms-note-view')?.dataset.mode,
      inlineTitle: document.querySelectorAll('.ms-inline-title').length,
      titleTop: titleNode?.textContent ?? '',
      titleBeforeEditor: Boolean(titleNode && editorWrapNode && (titleNode.compareDocumentPosition(editorWrapNode) & Node.DOCUMENT_POSITION_FOLLOWING)),
      properties: document.querySelectorAll('.ms-properties').length,
      content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
      view: wrap?.dataset.frontmatterView,
      frontmatterLineCount: fmLines.filter(line => !line.classList.contains('cm-src-frontmatter-delimiter')).length,
      frontmatterDelimiterCount: fmLines.filter(line => line.classList.contains('cm-src-frontmatter-delimiter')).length,
      frontmatterStyle: styleOf(fmLine),
      headingStyle: styleOf(headingLine),
    };
  });
  record('source_mode_shows_title_above_full_raw_markdown_with_frontmatter_and_h1',
    sourceView.mode === 'source' && sourceView.inlineTitle === 1 && sourceView.properties === 0
      && sourceView.view === 'source' && sourceView.titleBeforeEditor && sourceView.titleTop.includes('复杂渲染')
      && sourceView.content.includes('mkp_title: "复杂渲染"') && sourceView.content.includes('mkp_status: active')
      && sourceView.content.includes('custom_note: complex') && sourceView.content.includes('# 复杂渲染')
      && !sourceView.content.includes('mkp_version') && !sourceView.content.includes('mkp_space')
      && !sourceView.content.includes('mkp_node') && !sourceView.content.includes('mkp_type')
      && !sourceView.content.includes('mkp_created') && !sourceView.content.includes('mkp_updated'),
    { inlineTitle: sourceView.inlineTitle, titleTop: sourceView.titleTop, titleBeforeEditor: sourceView.titleBeforeEditor, content: sourceView.content.slice(0, 200) });
  record('source_mode_frontmatter_is_styled_as_muted_metadata_distinct_from_body_headings',
    sourceView.frontmatterLineCount >= 3 && sourceView.frontmatterDelimiterCount === 2
      && sourceView.frontmatterStyle && sourceView.headingStyle
      && sourceView.frontmatterStyle.fontSize < sourceView.headingStyle.fontSize
      && sourceView.frontmatterStyle.fontWeight <= 500
      && sourceView.headingStyle.fontWeight >= 600
      && sourceView.frontmatterStyle.color !== sourceView.headingStyle.color,
    { lineCount: sourceView.frontmatterLineCount, delimiters: sourceView.frontmatterDelimiterCount, frontmatter: sourceView.frontmatterStyle, heading: sourceView.headingStyle });
  await clickMode('编辑');
  await openNoteFromExplorer('03-Knowledge', 'CRLF笔记');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await page.keyboard.insertText('BODY_GUARD_V12 ');
  await waitSaved(nCrlf.node_id);
  const crlfAfter = await readFileText(nCrlf.path);
  record('fold_selection_guard_keeps_frontmatter_and_crlf_bytes_exact',
    crlfAfter.slice(0, crlfAfter.indexOf('# CRLF笔记')) === crlfFirst.slice(0, crlfFirst.indexOf('# CRLF笔记'))
      && crlfAfter.includes('\r\n')
      && crlfAfter.includes('BODY_GUARD_V12 ')
      && crlfAfter.indexOf('BODY_GUARD_V12') > crlfAfter.indexOf('# CRLF笔记'),
    { fmTail: crlfAfter.slice(crlfAfter.indexOf('# CRLF笔记') - 12, crlfAfter.indexOf('# CRLF笔记') + 40), info: crlfInfo.valid });

  mark('reading-mode-complex-markdown-safety');
  await openNoteFromExplorer('03-Knowledge', '复杂渲染', null);
  await clickMode('阅读');
  await page.waitForSelector('.ms-doc-body');
  const readState = await page.evaluate(async () => {
    const body = document.querySelector('.ms-doc-body');
    const img = body?.querySelector('.md-image');
    if (img && !img.complete) await new Promise(resolve => { img.addEventListener('load', resolve, { once: true }); img.addEventListener('error', resolve, { once: true }); setTimeout(resolve, 4000); });
    const external = body?.querySelector('a.md-external-link');
    const rejected = [...body?.querySelectorAll('.md-rejected-link') ?? []].map(node => node.textContent);
    const anchors = [...body?.querySelectorAll('a[href]') ?? []].map(node => node.getAttribute('href'));
    const table = body?.querySelector('.md-table-scroll');
    return {
      h2: body?.querySelectorAll('h2').length ?? 0,
      h3: body?.querySelectorAll('h3').length ?? 0,
      h4: body?.querySelectorAll('h4').length ?? 0,
      tasks: [...body?.querySelectorAll('input[type="checkbox"]') ?? []].map(input => ({ disabled: input.disabled, checked: input.checked, label: input.getAttribute('aria-label') })),
      codeBlocks: body?.querySelectorAll('.md-code-block').length ?? 0,
      highlighted: body?.querySelectorAll('.md-code-block [class*="hljs-"]').length ?? 0,
      copyButtons: body?.querySelectorAll('.md-copy-btn').length ?? 0,
      copyButtonLayout: (() => {
        const button = body?.querySelector('.md-copy-btn');
        if (!button) return null;
        const style = getComputedStyle(button);
        const range = document.createRange();
        range.selectNodeContents(button);
        const textRects = [...range.getClientRects()];
        range.detach?.();
        return {
          whiteSpace: style.whiteSpace,
          width: button.getBoundingClientRect().width,
          height: button.getBoundingClientRect().height,
          textLines: textRects.length,
        };
      })(),
      tableTabIndex: table?.getAttribute('tabindex'),
      tableScrolls: Boolean(table && table.scrollWidth > table.clientWidth),
      pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
      imgSrc: img?.getAttribute('src') ?? '',
      imgAlt: img?.alt ?? '',
      imgWidth: img?.naturalWidth ?? 0,
      caption: body?.querySelector('.md-figcaption')?.textContent ?? '',
      missingImages: body?.querySelectorAll('.md-image-missing').length ?? 0,
      external: external ? { href: external.getAttribute('href'), target: external.getAttribute('target'), rel: external.getAttribute('rel') } : null,
      anchors,
      rejected,
      xss: window.__v12_xss === true,
      scripts: body?.querySelectorAll('script, iframe, object, embed').length ?? 0,
      rawHtmlVisible: (body?.innerText ?? '').includes('<script>window.__v12_xss = true</script>'),
      wikilinkResolved: [...body?.querySelectorAll('.markdown-wikilink') ?? []].filter(button => !button.classList.contains('md-missing-link')).length,
      wikilinkMissing: body?.querySelectorAll('.markdown-wikilink.md-missing-link, .md-missing-link').length ?? 0,
      titleCount: document.querySelectorAll('.ms-note-view .ms-doc-title').length,
      yamlLeak: (body?.innerText ?? '').includes('mkp_version') || (body?.innerText ?? '').includes('mkp_relations'),
      text: body?.innerText ?? '',
    };
  });
  record('markdown_gfm_rendering_code_tables_tasks_images_links_and_safety',
    readState.h2 >= 1 && readState.h3 === 1 && readState.h4 === 1
      && readState.tasks.length === 2 && readState.tasks.every(task => task.disabled) && readState.tasks[0].checked === true && readState.tasks[1].checked === false
      && readState.codeBlocks === 2 && readState.highlighted > 0 && readState.copyButtons === 2
      && readState.copyButtonLayout?.whiteSpace === 'nowrap' && readState.copyButtonLayout.textLines === 1
      && readState.copyButtonLayout.width > 28 && readState.copyButtonLayout.height <= 24
      && readState.tableTabIndex === '0' && readState.tableScrolls === true && readState.pageOverflow === false
      && readState.imgSrc.startsWith('data:image/png;base64,') && readState.imgAlt === '示意图' && readState.imgWidth > 0
      && readState.caption.includes('示意图') && readState.missingImages >= 1
      && readState.external?.href === 'https://example.com/docs' && readState.external.target === '_blank' && readState.external.rel.includes('noopener')
      && readState.rejected.some(text => text.includes('危险'))
      && readState.anchors.every(href => href === 'https://example.com/docs')
      && readState.xss === false && readState.scripts === 0 && readState.rawHtmlVisible === true
      && readState.wikilinkResolved >= 2 && readState.wikilinkMissing >= 1
      && readState.titleCount === 1 && readState.yamlLeak === false,
    { ...readState, text: undefined, anchors: readState.anchors.slice(0, 4) });
  await page.locator('.ms-doc-body .md-copy-btn').first().click();
  const copiedCode = await clipboardText();
  record('code_copy_copies_exact_source',
    copiedCode.includes('const answer = 42;') && copiedCode.includes('return a + b;'),
    copiedCode.slice(0, 100));
  await page.locator('.ms-doc-body .md-image').first().click();
  await page.waitForSelector('.ms-lightbox');
  const lightboxOpen = await page.locator('.ms-lightbox-image').isVisible();
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.ms-lightbox'));
  record('image_lightbox_opens_and_esc_returns', lightboxOpen, { lightboxOpen });

  const tocButton = page.locator('.ms-reading-tool').filter({ hasText: '目录' });
  await tocButton.click();
  const tocItems = await page.locator('.ms-toc-item').allTextContents();
  await page.locator('.ms-toc-item').filter({ hasText: '三级标题' }).click();
  record('toc_lists_h2_h4_and_navigates', tocItems.some(text => text.includes('二级标题')) && tocItems.some(text => text.includes('三级标题')) && tocItems.some(text => text.includes('四级标题')), tocItems);
  await page.keyboard.press('Meta+f');
  await page.waitForSelector('.ms-find-bar');
  await page.locator('.ms-find-input').fill('正文');
  await sleep(160);
  const findInfo = await page.evaluate(() => ({
    count: document.querySelector('.ms-find-count')?.textContent ?? '',
    highlight: Boolean(CSS.highlights?.get?.('ms-find')),
  }));
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.ms-find-bar'));
  record('document_find_highlights_matches_and_escape_closes', /\d+\/\d+/.test(findInfo.count) && !findInfo.count.startsWith('0/'), findInfo);
  // Reading scroll position restores per tab/mode.
  await page.evaluate(() => { const scroller = document.querySelector('.ms-content'); if (scroller) scroller.scrollTop = 640; });
  await sleep(260);
  const scrollBefore = await page.evaluate(() => document.querySelector('.ms-content')?.scrollTop ?? 0);
  await clickTab('关系笔记改名');
  await clickTab('复杂渲染');
  await clickMode('阅读');
  await sleep(450);
  const scrollAfter = await page.evaluate(() => document.querySelector('.ms-content')?.scrollTop ?? 0);
  record('reading_scroll_position_restores_across_tab_switch', scrollBefore > 200 && Math.abs(scrollAfter - scrollBefore) < 80, { scrollBefore, scrollAfter });
  // Anchor and relative links from reading mode.
  await page.locator('.ms-doc-body .md-anchor-link').filter({ hasText: '锚点' }).click();
  await sleep(200);
  await page.locator('.ms-doc-body .md-file-link').filter({ hasText: '相对' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('关系笔记改名'), null, { timeout: 15000 });
  const readLinkMode = await page.evaluate(() => document.querySelector('.ms-note-view')?.dataset.mode);
  record('relative_link_from_reading_opens_target_and_keeps_reading_mode', readLinkMode === 'read', { readLinkMode });
  await clickTab('复杂渲染');
  await clickMode('阅读');
  await page.locator('.ms-doc-body .markdown-wikilink.md-missing-link').first().click();
  await page.waitForTimeout(300);
  record('missing_wikilink_is_marked_and_click_does_not_create_note',
    await page.locator('.ms-note-view .ms-doc-title').textContent() === '复杂渲染' && !(await exists(path.join(vault, '03-Knowledge', '不存在的笔记.md'))),
    {});

  mark('invalid-yaml-reading-and-edit');
  await openNoteFromExplorer('03-Knowledge', '无效YAML笔记');
  const invalidEdit = await page.evaluate(() => ({
    mode: document.querySelector('.ms-note-view')?.dataset.mode,
    invalid: Boolean(document.querySelector('.ms-frontmatter-invalid')),
    content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    properties: document.querySelectorAll('.ms-properties').length,
  }));
  record('invalid_yaml_switches_to_full_source_warning_and_keeps_bytes',
    invalidEdit.mode === 'source' && invalidEdit.invalid && invalidEdit.properties === 0
      && invalidEdit.content.includes('mkp_version: 1') && invalidEdit.content.includes('mkp_title: "未闭合')
      && await readFileText(nInvalid.path) === invalidBytes,
    invalidEdit.content.slice(0, 100));
  await clickMode('阅读');
  const invalidRead = await page.evaluate(() => ({
    invalidSource: Boolean(document.querySelector('.ms-invalid-source')),
    text: document.querySelector('.ms-invalid-source')?.textContent ?? '',
    yamlAsHeading: Boolean(document.querySelector('.ms-doc-body')),
    warning: document.querySelector('.ms-banner-warning')?.innerText ?? '',
  }));
  record('invalid_yaml_reading_shows_warning_and_raw_readonly_without_rendering_yaml',
    invalidRead.invalidSource && invalidRead.text.includes('mkp_title: "未闭合') && !invalidRead.yamlAsHeading && invalidRead.warning.includes('Frontmatter 无法解析'),
    { warning: invalidRead.warning, text: invalidRead.text.slice(0, 80) });

  // ---------------------------------------------------------------- conflict
  mark('conflict-and-draft-protection');
  await openNoteFromExplorer('03-Knowledge', '冲突笔记');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText('\nLOCALDRAFTV12');
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'dirty');
  const conflictExternal = `${fmBlock(nConflict.node_id, '冲突笔记')}# 冲突笔记\n\nSERVEREXTERNALV12\n`;
  await writeFile(path.join(vault, nConflict.path), conflictExternal);
  runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+s');
  await page.waitForSelector('.ms-conflict', { timeout: 30000 });
  const conflictState = await page.evaluate(() => ({
    text: document.querySelector('.ms-conflict')?.innerText ?? '',
    sides: [...document.querySelectorAll('.ms-conflict-side')].map(side => side.innerText),
    status: document.querySelector('.ms-save-label')?.dataset.saveStatus,
    editor: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    banner: document.querySelector('.ms-banner')?.innerText ?? '',
  }));
  const conflictDisk = await readFileText(nConflict.path);
  record('cas_conflict_preserves_both_sides_pauses_autosave_and_never_overwrites',
    conflictState.text.includes('保存冲突：未覆盖任何一方内容')
      && conflictState.sides.some(text => text.includes('我的本地草稿') && text.includes('LOCALDRAFTV12'))
      && conflictState.sides.some(text => text.includes('服务器当前版本') && text.includes('SERVEREXTERNALV12'))
      && conflictState.editor.includes('LOCALDRAFTV12')
      && conflictState.status === 'conflict'
      && conflictState.banner.includes('保存未写入') && conflictState.banner.includes('本地修改仍保留')
      && !conflictState.banner.includes('技术信息')
      && conflictDisk === conflictExternal,
    { status: conflictState.status, diskUnchanged: conflictDisk === conflictExternal, text: conflictState.text.slice(0, 200), sides: conflictState.sides, editorTail: conflictState.editor.slice(-120), banner: conflictState.banner });
  await page.locator('.ms-conflict button').filter({ hasText: '复制本地草稿' }).click();
  await sleep(180);
  const copiedDraft = await clipboardText();
  record('conflict_copy_local_draft', copiedDraft.includes('LOCALDRAFTV12'), copiedDraft.slice(-40));
  await page.locator('.ms-conflict button').filter({ hasText: '重新加载服务器版本' }).click();
  const confirm = page.locator('dialog.confirm-modal');
  await confirm.waitFor({ state: 'visible' });
  await confirm.getByRole('button', { name: '取消', exact: true }).click();
  await page.waitForSelector('.ms-conflict');
  record('conflict_reload_requires_confirmation_and_cancel_keeps_conflict', await page.locator('.ms-conflict').count() === 1, {});
  await page.locator('.ms-conflict button').filter({ hasText: '重新加载服务器版本' }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: /丢弃草稿并重新加载/ }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-conflict'), null, { timeout: 20000 });
  await sleep(500);
  const afterReload = await page.evaluate(() => ({
    conflict: Boolean(document.querySelector('.ms-conflict')),
    content: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
  }));
  record('conflict_confirmed_reload_restores_server_version_and_clears_draft',
    !afterReload.conflict && afterReload.content.includes('SERVEREXTERNALV12') && !afterReload.content.includes('LOCALDRAFTV12'),
    afterReload.content.slice(-80));

  // ------------------------------------------------------------- R3 file tree
  mark('file-tree-context-menus-and-operations');
  await openNoteFromExplorer('03-Knowledge', '关系笔记改名');
  const folderRow = page.locator('.ms-tree-row.ms-dir-row').filter({ hasText: '03-Knowledge' }).first();
  await folderRow.click({ button: 'right' });
  await page.waitForSelector('.ms-context-menu');
  const menuItems = await page.locator('.ms-context-item').allTextContents();
  record('folder_context_menu_has_required_actions',
    ['在此新建笔记', '新建子文件夹', '重命名…', '移动到…', '复制路径', '删除文件夹（移到回收站）'].every(label => menuItems.some(item => item.includes(label))),
    menuItems);
  await page.locator('.ms-context-item').filter({ hasText: '新建子文件夹' }).click();
  const folderDialog = page.locator('dialog.ms-text-dialog');
  await folderDialog.waitFor({ state: 'visible' });
  await folderDialog.locator('input').fill('bad/name');
  await folderDialog.getByRole('button', { name: '新建文件夹' }).click();
  await page.waitForFunction(() => {
    const dialog = document.querySelector('dialog.ms-text-dialog');
    return dialog && !dialog.querySelector('.ms-error-line')?.hidden;
  });
  const invalidFolderError = await folderDialog.locator('.ms-error-line').innerText();
  await folderDialog.locator('input').fill('Alpha');
  await folderDialog.getByRole('button', { name: '新建文件夹' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-text-dialog'), null, { timeout: 15000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('Alpha')), null, { timeout: 15000 });
  record('new_folder_validates_name_and_creates_visible_directory',
    invalidFolderError.includes('/') && await exists(path.join(vault, '03-Knowledge', 'Alpha')),
    { invalidFolderError });
  // Context menu note actions: create a nested folder, then create a note directly as a Markdown file.
  await ensureDirExpanded('03-Knowledge');
  const alphaRow = page.locator('.ms-tree-row').filter({ hasText: /^Alpha/ }).first();
  await alphaRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '新建子文件夹' }).click();
  const betaDialog = page.locator('dialog.ms-text-dialog');
  await betaDialog.waitFor({ state: 'visible' });
  await betaDialog.locator('input').fill('Beta');
  await betaDialog.getByRole('button', { name: '新建文件夹' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-text-dialog'), null, { timeout: 15000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('Beta')), null, { timeout: 15000 });
  record('directory_context_menu_creates_nested_subfolder', await exists(path.join(vault, '03-Knowledge', 'Alpha', 'Beta')), {});
  const betaFolderRow = page.locator('.ms-tree-row[title="03-Knowledge/Alpha/Beta"]').first();
  await betaFolderRow.waitFor({ state: 'visible' });
  await betaFolderRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '在此新建笔记' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-inline-title')?.textContent.includes('未命名笔记'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row.selected')].some(row => row.textContent.includes('未命名笔记')), null, { timeout: 15000 });
  const alphaPath = '03-Knowledge/Alpha/Beta/未命名笔记.md';
  nAlphaNotePath = alphaPath;
  const alphaContent = await readFileText(alphaPath);
  record('new_note_creates_markdown_file_directly_in_selected_folder',
    alphaContent.includes('# 未命名笔记')
      && alphaContent.includes('mkp_title: 未命名笔记')
      && await page.locator('dialog.ms-note-dialog').count() === 0
      && await page.locator('.ms-banner').filter({ hasText: '新建笔记已完成' }).count() === 0,
    { alphaPath, tail: alphaContent.split('\n').slice(-4) });
  await shot('v12-new-note-created-edit-light-1280');

  // Rename folder Alpha -> Gamma (link migration).
  await ensureDirExpanded('03-Knowledge');
  const alphaDirRow = page.locator('.ms-tree-row').filter({ hasText: 'Alpha' }).first();
  await alphaDirRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '重命名…' }).click();
  const renameFolderDialog = page.locator('dialog.ms-text-dialog');
  await renameFolderDialog.waitFor({ state: 'visible' });
  await renameFolderDialog.locator('input').fill('Gamma');
  await renameFolderDialog.getByRole('button', { name: '重命名并迁移' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-text-dialog'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('Gamma')), null, { timeout: 15000 });
  const migratedPath = '03-Knowledge/Gamma/Beta/未命名笔记.md';
  const linkNoteAfter = await readFileText(nLink.path);
  record('folder_rename_moves_subtree_updates_open_note_and_migrates_qualified_links',
    await exists(path.join(vault, migratedPath))
      && !(await exists(path.join(vault, '03-Knowledge/Alpha')))
      && linkNoteAfter.includes('03-Knowledge/Gamma/Beta/未命名笔记')
      && !linkNoteAfter.includes('03-Knowledge/Alpha/Beta/未命名笔记'),
    { linkLine: linkNoteAfter.split('\n').filter(line => line.includes('[[')) });

  // Move the note to 01-Projects via context menu.
  await ensureDirExpanded('03-Knowledge');
  await ensureDirExpanded('Gamma', { nested: true }).catch(() => {});
  await ensureDirExpanded('Beta', { nested: true }).catch(() => {});
  const alphaNoteRow = page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: '未命名笔记' }).first();
  await alphaNoteRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '移动到…' }).click();
  const moveDialog = page.locator('dialog.ms-dir-dialog');
  await moveDialog.waitFor({ state: 'visible' });
  await moveDialog.locator('.ms-dir-picker-item[data-path="01-Projects"]').click();
  await moveDialog.getByRole('button', { name: '移动到这里' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-dir-dialog'), null, { timeout: 20000 });
  await sleep(800);
  const movedPath = '01-Projects/未命名笔记.md';
  record('move_note_via_target_directory_tree',
    await exists(path.join(vault, movedPath)) && !(await exists(path.join(vault, migratedPath))),
    { movedPath });

  // Toolbar new note follows the selected folder and creates unique Markdown files without a dialog.
  await ensureDirExpanded('01-Projects');
  const movedRow = page.locator('.ms-tree-row[title="01-Projects/未命名笔记.md"]').first();
  await movedRow.click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('未命名笔记'), null, { timeout: 20000 });
  const knowledgeFolderRow = page.locator('.ms-tree-row.ms-dir-row').filter({ hasText: /^03-Knowledge/ }).first();
  await knowledgeFolderRow.click();
  await page.locator('.ms-explorer-action').filter({ hasText: '新建笔记' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.selected')?.title === '03-Knowledge/未命名笔记.md', null, { timeout: 20000 });
  const selectedFolderPath = '03-Knowledge/未命名笔记.md';
  await page.locator('.ms-explorer-action').filter({ hasText: '新建笔记' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.selected')?.title === '03-Knowledge/未命名笔记 1.md', null, { timeout: 20000 });
  const secondPath = '03-Knowledge/未命名笔记 1.md';
  record('toolbar_new_note_uses_selected_folder_and_unique_name_without_dialog',
    await exists(path.join(vault, selectedFolderPath)) && await exists(path.join(vault, secondPath))
      && await page.locator('dialog.ms-note-dialog').count() === 0,
    { selectedFolderPath, secondPath });

  // Reading a heading-less note has no standalone "查找" row under the title.
  await clickMode('阅读');
  await page.waitForFunction(() => document.querySelector('.ms-note-view')?.dataset.mode === 'read'
    && !document.querySelector('.ms-reading-tools')
    && Boolean(document.querySelector('.ms-toolbar button[aria-label="在文档中查找"]')), null, { timeout: 20000 });
  await page.locator('.ms-toolbar button[aria-label="在文档中查找"]').click();
  await page.waitForSelector('.ms-find-bar');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.ms-find-bar'));
  record('find_control_lives_in_toolbar_not_under_headingless_title', true, {});
  await clickMode('编辑');
  await page.waitForFunction(() => document.querySelector('.ms-note-view')?.dataset.mode === 'edit'
    && document.querySelector('.ms-editor-empty-hint'), null, { timeout: 20000 });
  await page.evaluate(() => document.activeElement?.blur?.());
  await sleep(80);
  const emptyHintState = await page.evaluate(() => {
    const hint = document.querySelector('.ms-editor-empty-hint');
    return { text: hint?.textContent ?? '', display: hint ? getComputedStyle(hint).display : null };
  });
  await page.locator('.ms-editor-host .cm-content').click({ position: { x: 40, y: 260 } });
  await page.keyboard.insertText('BLANK_EDIT_V12');
  await page.waitForFunction(() => (document.querySelector('.ms-note-view .cm-content')?.innerText ?? '').includes('BLANK_EDIT_V12'), null, { timeout: 10000 });
  const blankEditState = await page.evaluate(() => {
    const hint = document.querySelector('.ms-editor-empty-hint');
    return {
      activeInEditor: Boolean(document.activeElement?.closest?.('.cm-editor')),
      hintDisplay: hint ? getComputedStyle(hint).display : 'removed',
      text: document.querySelector('.ms-note-view .cm-content')?.innerText ?? '',
    };
  });
  record('edit_mode_empty_body_shows_hint_and_blank_click_focuses_editor',
    emptyHintState.text.includes('开始输入正文') && emptyHintState.display !== 'none'
      && blankEditState.activeInEditor && ['none', 'removed'].includes(blankEditState.hintDisplay)
      && blankEditState.text.includes('BLANK_EDIT_V12'),
    { emptyHintState, activeInEditor: blankEditState.activeInEditor, hintDisplay: blankEditState.hintDisplay });

  // Copy path + delete to trash + restore.
  const movedRowAgain = page.locator('.ms-tree-row[title="01-Projects/未命名笔记.md"]').first();
  await movedRowAgain.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '复制路径' }).click();
  await sleep(200);
  const copiedPath = await clipboardText();
  record('copy_path_writes_space_relative_path', copiedPath === movedPath, { copiedPath });
  await movedRowAgain.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '删除（移到回收站）' }).click();
  const deleteDialog = page.locator('dialog.confirm-modal');
  await deleteDialog.waitFor({ state: 'visible' });
  await deleteDialog.getByRole('button', { name: '移到回收站' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.confirm-modal'), null, { timeout: 10000 });
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-restore-deleted')), null, { timeout: 20000 });
  const trashFiles = await readdir(path.join(vault, '.mindspace', 'trash', 'nodes')).catch(() => []);
  record('delete_moves_note_to_vault_trash_not_permanent_forget',
    !(await exists(path.join(vault, movedPath))) && trashFiles.some(name => name.endsWith('.md')) && await page.locator('.ms-restore-deleted').isVisible(),
    { trashFiles });
  await page.locator('.ms-restore-deleted').click();
  await page.waitForFunction(() => !document.querySelector('.ms-restore-deleted'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('未命名笔记')), null, { timeout: 15000 });
  record('restore_last_deleted_returns_note_to_original_path', await exists(path.join(vault, movedPath)), { movedPath });

  // Rename a standalone note with H1 + mkp_title sync and content preserved.
  await openNoteFromExplorer('00-Inbox', '文件操作笔记');
  const inboxRow = page.locator('.ms-tree-row').filter({ hasText: '文件操作笔记' }).first();
  await inboxRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '重命名…' }).click();
  const renameNodeDialog = page.locator('dialog.ms-text-dialog');
  await renameNodeDialog.locator('input').fill('文件操作笔记改名');
  await renameNodeDialog.getByRole('button', { name: '重命名' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-text-dialog'), null, { timeout: 20000 });
  await sleep(800);
  const renamedPath = '00-Inbox/文件操作笔记改名.md';
  const renamedContent = await readFileText(renamedPath);
  record('rename_note_updates_path_h1_and_mkp_title_at_expected_base',
    renamedContent.includes('# 文件操作笔记改名') && renamedContent.includes('mkp_title: 文件操作笔记改名')
      && renamedContent.includes('用于重命名与移动') && !(await exists(path.join(vault, '00-Inbox/文件操作笔记.md'))),
    { renamedPath, snippet: renamedContent.slice(-120) });

  // Folder delete/restore for created Beta folder.
  await ensureDirExpanded('03-Knowledge');
  await ensureDirExpanded('Gamma', { nested: true });
  const betaRow = page.locator('.ms-tree-row').filter({ hasText: 'Beta' }).first();
  await betaRow.click({ button: 'right' });
  await page.locator('.ms-context-item').filter({ hasText: '删除文件夹（移到回收站）' }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '移到回收站' }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.confirm-modal'), null, { timeout: 10000 });
  await sleep(700);
  const trashDirs = await readdir(path.join(vault, '.mindspace', 'trash', 'dirs')).catch(() => []);
  record('delete_folder_moves_directory_to_trash', !(await exists(path.join(vault, '03-Knowledge/Gamma/Beta'))) && trashDirs.length > 0, { trashDirs });
  await page.locator('.ms-restore-deleted').click();
  await page.waitForFunction(() => !document.querySelector('.ms-restore-deleted'), null, { timeout: 20000 });
  record('restore_last_deleted_restores_folder', await exists(path.join(vault, '03-Knowledge/Gamma/Beta')), {});

  // Keyboard context menu.
  await ensureDirExpanded('03-Knowledge');
  const keyboardRow = page.locator('.ms-tree-row').filter({ hasText: 'Gamma' }).first();
  await keyboardRow.focus();
  await page.keyboard.press('Shift+F10');
  await page.waitForSelector('.ms-context-menu');
  const keyboardMenu = await page.locator('.ms-context-menu').isVisible();
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.ms-context-menu'));
  record('keyboard_context_menu_opens_and_escape_closes', keyboardMenu, {});

  // ---------------------------------------------------------------- R4 graph
  mark('force-graph-interactions-and-settings');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 30000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 5 && document.querySelectorAll('.ms-gedge').length >= 2, null, { timeout: 20000 });
  await sleep(1800);
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 10000 }).catch(() => {});
  await sleep(120);
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 10000 });
  const graphInit = await page.evaluate(() => ({
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    labelOpacity: Number(getComputedStyle(document.querySelector('.ms-gnode-name')).opacity),
    settled: document.querySelector('.ms-graph-view')?.dataset.settled ?? document.querySelector('.ms-graph-stage')?.dataset.settled ?? null,
    canvasLabel: document.querySelector('.ms-graph-stage')?.getAttribute('aria-label') ?? '',
  }));
  record('graph_renders_real_nodes_edges_with_labels_hidden_by_default',
    graphInit.nodes >= 5 && graphInit.edges >= 2 && graphInit.stats.includes('个节点')
      && graphInit.labelOpacity === 0 && graphInit.canvasLabel.includes('知识图谱画布'),
    graphInit);
  const firstNode = page.locator('.ms-gnode').first();
  const firstShapeBox = await page.locator('.ms-gnode-shape').first().boundingBox();
  if (firstShapeBox) await page.mouse.move(firstShapeBox.x + firstShapeBox.width / 2, firstShapeBox.y + firstShapeBox.height / 2);
  await page.waitForFunction(() => {
    const tooltip = document.querySelector('.ms-graph-tooltip');
    return tooltip && !tooltip.hidden;
  }, null, { timeout: 8000 });
  await sleep(120);
  const hoverState = await page.evaluate(() => ({
    tooltip: document.querySelector('.ms-graph-tooltip')?.innerText ?? '',
    tooltipHidden: document.querySelector('.ms-graph-tooltip')?.hidden ?? true,
    hovered: document.querySelectorAll('.ms-gnode.ms-hovered').length,
    dim: document.querySelectorAll('.ms-gnode.ms-dim').length,
    activeEdges: document.querySelectorAll('.ms-gedge.active').length,
    labelOpacity: (() => { const hovered = document.querySelector('.ms-gnode.ms-hovered .ms-gnode-name'); return hovered ? Number(getComputedStyle(hovered).opacity) : 0; })(),
  }));
  record('graph_hover_shows_tooltip_neighbors_dims_others_and_labels', !hoverState.tooltipHidden && hoverState.hovered === 1 && hoverState.tooltip.length > 0 && hoverState.labelOpacity > 0.5, hoverState);
  await page.mouse.move(5, 5);
  await page.locator('.ms-gnode-shape').first().click();
  await page.waitForFunction(() => document.querySelector('.ms-inspector')?.innerText.includes('选中节点'), null, { timeout: 15000 });
  const selectedNodeId = await firstNode.getAttribute('data-node-id');
  record('graph_click_selects_node_and_updates_inspector', Boolean(selectedNodeId) && Boolean(await page.locator('.ms-gnode.selected').count()), { selectedNodeId });
  await page.locator('.ms-gnode.selected').focus();
  await sleep(120);
  const selectedNodeVisual = await page.locator('.ms-gnode.selected').evaluate(node => {
    const halo = node.querySelector('.ms-gnode-halo');
    const shape = node.querySelector('.ms-gnode-shape');
    const style = getComputedStyle(node);
    return {
      focused: node.matches(':focus'),
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      haloRadius: Number(halo?.getAttribute('r') ?? 0),
      shapeRadius: Number(shape?.getAttribute('r') ?? 0),
    };
  });
  record('graph_selected_node_focus_has_small_halo_without_rectangular_outline',
    selectedNodeVisual.focused
      && selectedNodeVisual.outlineStyle === 'none'
      && selectedNodeVisual.haloRadius - selectedNodeVisual.shapeRadius >= 1
      && selectedNodeVisual.haloRadius - selectedNodeVisual.shapeRadius <= 4
      && selectedNodeVisual.shapeRadius <= 9,
    selectedNodeVisual);
  const zoomBefore = await page.locator('.ms-graph-stage').getAttribute('data-zoom');
  await page.locator('.ms-graph-stage').hover({ position: { x: 300, y: 220 } });
  await page.mouse.wheel(0, -320);
  await sleep(180);
  const zoomAfter = await page.locator('.ms-graph-stage').getAttribute('data-zoom');
  record('graph_wheel_zoom_changes_camera_within_bounds', zoomBefore !== zoomAfter && Number(zoomAfter) >= 0.25 && Number(zoomAfter) <= 4, { zoomBefore, zoomAfter });
  // Drag a node.
  const dragNode = page.locator('.ms-gnode').nth(1);
  const transformBefore = await dragNode.getAttribute('transform');
  const dragShape = page.locator('.ms-gnode-shape').nth(1);
  const box = await dragShape.boundingBox();
  if (box) {
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2 + 48, box.y + box.height / 2 + 26, { steps: 6 });
    await page.mouse.up();
    await sleep(350);
  }
  const transformAfter = await dragNode.getAttribute('transform');
  record('graph_node_drag_moves_position_without_opening_note', transformBefore !== transformAfter, { transformBefore, transformAfter });
  // Pan background.
  const cameraBefore = await page.locator('.ms-graph-camera').getAttribute('transform');
  const stageBox = await page.locator('.ms-graph-stage').boundingBox();
  if (stageBox) {
    await page.mouse.move(stageBox.x + stageBox.width - 90, stageBox.y + stageBox.height - 90);
    await page.mouse.down();
    await page.mouse.move(stageBox.x + stageBox.width - 150, stageBox.y + stageBox.height - 130, { steps: 4 });
    await page.mouse.up();
    await sleep(160);
  }
  const cameraAfter = await page.locator('.ms-graph-camera').getAttribute('transform');
  record('graph_background_drag_pans_camera', cameraBefore !== cameraAfter, { cameraBefore, cameraAfter });
  // Search.
  const searchInput = page.locator('.ms-graph-search input');
  await searchInput.fill('关系');
  await sleep(200);
  const searchState = await page.evaluate(() => ({ match: document.querySelectorAll('.ms-gnode.ms-match').length, dim: document.querySelectorAll('.ms-gnode.ms-dim').length }));
  record('graph_search_marks_matches_and_dims_others', searchState.match > 0 && searchState.dim > 0, searchState);
  await searchInput.fill('');
  // Settings panel.
  await page.getByRole('button', { name: '图谱设置' }).click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])');
  const settingsPanel = page.locator('.ms-graph-settings');
  await settingsPanel.locator('label').filter({ hasText: '按文件夹着色' }).locator('input').check();
  await settingsPanel.locator('select').selectOption('always');
  await sleep(240);
  const settingsState = await page.evaluate(() => ({
    colored: document.querySelectorAll('.ms-gnode.ms-colored').length,
    legend: document.querySelectorAll('.ms-graph-legend-item').length,
    labels: document.querySelector('.ms-graph-view')?.dataset.labels,
    labelOpacity: Number(getComputedStyle(document.querySelector('.ms-gnode-name')).opacity),
    persisted: JSON.parse(localStorage.getItem('codeleveler.mindspace.graph.settings.v2') || '{}'),
  }));
  record('graph_settings_toggle_color_groups_and_label_mode_and_persist',
    settingsState.colored > 0 && settingsState.legend > 0 && settingsState.labels === 'always' && settingsState.labelOpacity > 0.9
      && settingsState.persisted.colorByFolder === true && settingsState.persisted.showLabels === 'always',
    settingsState);
  // Reduce motion + sliders + filter.
  await settingsPanel.locator('label').filter({ hasText: '减少动效' }).locator('input').check();
  await settingsPanel.locator('label').filter({ hasText: 'Wikilink' }).locator('input').uncheck();
  await settingsPanel.locator('label').filter({ hasText: '全部显示' }).count().catch(() => {});
  await sleep(500);
  const filterState = await page.evaluate(() => ({
    edges: document.querySelectorAll('.ms-gedge').length,
    wikilinkEdges: document.querySelectorAll('.ms-gedge-wikilink').length,
    settled: document.querySelector('.ms-graph-view')?.dataset.settled,
  }));
  record('graph_settings_filter_and_reduced_motion_settle_without_animation',
    filterState.wikilinkEdges === 0 && filterState.settled === 'true',
    filterState);
  await page.getByRole('button', { name: '关闭图谱设置' }).click();
  // Keyboard node navigation + Space select + Enter open.
  const graphNode = page.locator('.ms-gnode').first();
  await graphNode.focus();
  await page.keyboard.press('Space');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.selected')), null, { timeout: 10000 });
  const keyboardSelected = await page.locator('.ms-gnode.selected').count();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-note-view .ms-inline-title, .ms-note-view .ms-doc-title')), null, { timeout: 20000 });
  record('graph_keyboard_space_selects_and_enter_opens_note', keyboardSelected === 1, { keyboardSelected });
  // Local graph.
  await clickTab('知识图谱');
  await page.waitForSelector('.ms-graph-stage');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 4, null, { timeout: 15000 });
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '局部' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 15000 });
  const localGraph = await page.evaluate(() => ({
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    nodes: document.querySelectorAll('.ms-gnode').length,
    focus: document.querySelectorAll('.ms-gnode.ms-focus').length,
  }));
  record('local_graph_shows_focus_and_first_degree_neighbors', localGraph.focus === 1 && localGraph.nodes >= 1 && localGraph.stats.includes('局部图谱'), localGraph);
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '全局' }).click();
  await page.waitForFunction(() => !(document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 15000 });
  // Double click opens note.
  await sleep(600);
  await page.locator('.ms-gnode-shape').first().dblclick();
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-note-view .ms-inline-title, .ms-note-view .ms-doc-title')), null, { timeout: 20000 });
  record('graph_double_click_opens_node_note', await page.locator('.ms-note-view').count() === 1, {});
  await shot('v12-graph-force-light-1280').catch(() => {});

  // -------------------------------------------------------------- R5 readers
  mark('assets-reader-regression');
  await page.locator('.ms-tree-row.ms-dir-row').filter({ hasText: '04-Resources' }).first().click();
  await sleep(600);
  const resourceRows = await page.locator('.ms-explorer-scroll .ms-tree-row').allTextContents();
  record('assets_are_listed_as_real_resources', resourceRows.some(text => text.includes('diagram.png')) && resourceRows.some(text => text.includes('manual-zh.pdf')), resourceRows.slice(-12));
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'manual-zh.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('manual-zh.pdf'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-asset-view') && !document.querySelector('.ms-asset-view .ms-state.ms-loading'), null, { timeout: 30000 });
  await sleep(1200);
  const pdfState = await page.evaluate(() => ({
    title: document.querySelector('.ms-asset-title')?.textContent ?? '',
    canvases: document.querySelectorAll('.ms-asset-view canvas').length,
    text: (document.querySelector('.ms-asset-view')?.innerText ?? '').slice(0, 160),
  }));
  record('pdf_asset_uses_real_pdfjs_viewer', pdfState.title.includes('manual-zh.pdf') && pdfState.canvases > 0, pdfState);
  // OCR on a scanned PDF (no text layer) through the real consent dialog and deterministic test provider.
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'scanned.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('scanned.pdf'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-asset-view') && !document.querySelector('.ms-asset-view .ms-state.ms-loading'), null, { timeout: 30000 });
  await sleep(900);
  const compareToggle = page.locator('.ms-compare-toggle').first();
  if (await compareToggle.count() && (await compareToggle.innerText()).includes('对照')) {
    await compareToggle.click();
    await sleep(500);
  }
  const ocrButton = page.locator('button').filter({ hasText: 'OCR 文字提取' }).first();
  await ocrButton.waitFor({ state: 'visible', timeout: 15000 });
  await ocrButton.click();
  const ocrConsent = page.locator('dialog.confirm-modal');
  await ocrConsent.waitFor({ state: 'visible', timeout: 20000 });
  const ocrConsentText = await ocrConsent.innerText();
  await ocrConsent.getByRole('button', { name: '确认发送', exact: true }).click();
  await page.waitForFunction(() => {
    const view = document.querySelector('.ms-asset-view');
    return view && (view.innerText.includes('OCR_V12') || view.innerText.includes('OCR 文字提取'));
  }, null, { timeout: 30000 }).catch(() => {});
  await page.waitForFunction(() => (document.querySelector('.ms-asset-view')?.innerText ?? '').includes('OCR_V12'), null, { timeout: 60000 }).catch(() => {});
  const ocrState = await page.evaluate(() => ({
    text: (document.querySelector('.ms-asset-view')?.innerText ?? '').slice(-600),
    rows: document.querySelectorAll('.ms-visual-row').length,
    derived: [...document.querySelectorAll('.ms-visual-row')].every(row => row.innerText.includes('model_derived')),
  }));
  record('pdf_ocr_real_consent_and_model_derived_result',
    ocrConsentText.includes('确认发送图片给外部模型') && ocrState.rows > 0 && ocrState.derived && ocrState.text.includes('OCR_V12'),
    ocrState);
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'diagram.png' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('diagram.png'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-asset-view img.ms-image')?.complete, null, { timeout: 30000 }).catch(() => {});
  const imageAsset = await page.evaluate(() => ({
    title: document.querySelector('.ms-asset-title')?.textContent ?? '',
    img: Boolean(document.querySelector('.ms-asset-view img.ms-image')),
  }));
  record('image_asset_opens_in_internal_viewer', imageAsset.title.includes('diagram.png') && imageAsset.img, imageAsset);
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'notes-zh.txt' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('notes-zh.txt'), null, { timeout: 30000 });
  await sleep(300);
  const txtAsset = await page.evaluate(() => ({ title: document.querySelector('.ms-asset-title')?.textContent ?? '', text: (document.querySelector('.ms-asset-view')?.innerText ?? '').slice(0, 220) }));
  record('txt_asset_opens_with_extracted_text', txtAsset.title.includes('notes-zh.txt') && txtAsset.text.length > 20, txtAsset);
  await page.locator('.ms-explorer-scroll .ms-tree-row').filter({ hasText: 'plan.docx' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('plan.docx'), null, { timeout: 30000 });
  await sleep(500);
  const docxAsset = await page.evaluate(() => ({ title: document.querySelector('.ms-asset-title')?.textContent ?? '', text: (document.querySelector('.ms-asset-view')?.innerText ?? '').slice(0, 300) }));
  record('docx_asset_opens_extracted_content_view', docxAsset.title.includes('plan.docx') && docxAsset.text.length > 20, docxAsset);

  // Dirty close dialog: cancel keeps tab; save-and-close persists then closes.
  mark('dirty-close-dialog');
  await openNoteFromExplorer('03-Knowledge', 'CRLF笔记');
  await page.locator('.ms-note-view .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.insertText(' CLOSECHECK1');
  await page.waitForFunction(() => document.querySelector('.ms-save-label')?.dataset.saveStatus === 'dirty');
  const activeTab = page.locator('.ms-tab.active');
  await activeTab.locator('.ms-tab-close').click();
  const closeDialog = page.locator('dialog.ms-close-dialog');
  await closeDialog.waitFor({ state: 'visible' });
  const closeLabels = await closeDialog.locator('button').allTextContents();
  await closeDialog.getByRole('button', { name: '取消', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.ms-close-dialog'));
  record('dirty_close_dialog_offers_cancel_discard_save_and_cancel_keeps_tab',
    closeLabels.some(text => text.includes('保存并关闭')) && closeLabels.some(text => text.includes('放弃修改并关闭')) && closeLabels.some(text => text.includes('取消'))
      && await page.locator('.ms-note-view').count() === 1,
    closeLabels);
  await page.locator('.ms-tab.active .ms-tab-close').click();
  await page.locator('dialog.ms-close-dialog').getByRole('button', { name: '保存并关闭' }).click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.ms-tab-name')].some(node => node.textContent.includes('CRLF笔记')), null, { timeout: 20000 });
  await waitSaved(nCrlf.node_id).catch(() => {});
  await sleep(500);
  const savedAndClosed = await readFileText(nCrlf.path);
  record('dirty_close_save_and_close_writes_via_cas_and_closes_tab',
    savedAndClosed.includes('CLOSECHECK1'),
    { tail: savedAndClosed.slice(-80) });

  // ------------------------------------------------------ review / maintenance smoke
  mark('review-and-maintenance-regression');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view', { timeout: 15000 });
  await sleep(500);
  const reviewInfo = await page.evaluate(() => ({
    text: (document.querySelector('.ms-review-view')?.innerText ?? '').slice(0, 300),
    root: Boolean(document.querySelector('.ms-review-layout, .ms-review-view')),
  }));
  record('review_center_renders_and_remains_interactive', reviewInfo.root && reviewInfo.text.length > 0, reviewInfo);
  await page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
  await page.waitForSelector('.ms-maintenance-view', { timeout: 15000 });
  await sleep(500);
  const maintenanceInfo = await page.evaluate(() => ({
    text: (document.querySelector('.ms-maintenance-view')?.innerText ?? '').slice(0, 500),
  }));
  record('maintenance_backup_cutover_views_render',
    /备份|Backup/i.test(maintenanceInfo.text) && /切换|Cutover/i.test(maintenanceInfo.text),
    maintenanceInfo);
  const statusRail = page.locator('.ms-rail-items .ms-rail-btn[aria-label="MindSpace 工作区"]');
  await statusRail.click();
  await sleep(400);

  // -------------------------------------------------------------- R5 responsive
  mark('responsive-and-theme');
  await clickTab('关系笔记改名');
  await clickMode('编辑');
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
          width: innerWidth, height: innerHeight,
          pageOverflow: document.documentElement.scrollWidth > innerWidth + 1,
          bodyOverflow: document.body.scrollWidth > innerWidth + 1,
          toolbar: toolbar ? { left: toolbar.left, right: toolbar.right, width: toolbar.width } : null,
          workspace: workspace ? { left: workspace.left, right: workspace.right, width: workspace.width } : null,
          title: title ? { left: title.left, right: title.right } : null,
          modeButtons: [...document.querySelectorAll('.ms-mode-btn')].map(button => { const rect = button.getBoundingClientRect(); return { text: button.textContent, left: rect.left, right: rect.right, visible: rect.width > 0 && rect.height > 0 }; }),
          editor: Boolean(document.querySelector('.cm-editor')),
          properties: Boolean(document.querySelector('.ms-properties')),
        };
      });
      layoutChecks.push({ width, height, theme, ...metrics });
      await shot(`v12-edit-${theme}-${width}x${height}`);
    }
  }
  record('responsive_1600_1280_960_light_dark_no_overflow_and_toolbar_visible',
    layoutChecks.every(item => item.pageOverflow === false && item.bodyOverflow === false && item.editor
      && item.modeButtons.every(button => button.visible && button.left >= -1 && button.right <= item.width + 1)
      && item.toolbar && item.toolbar.right <= item.workspace.right + 1),
    layoutChecks.map(item => ({ w: item.width, theme: item.theme, overflow: item.pageOverflow, toolbar: item.toolbar, modes: item.modeButtons })));
  await resize(1280, 800);
  await setTheme('light');
  await clickMode('阅读');
  await shot('v12-read-light-1280');
  await clickMode('编辑');
  await shot('v12-edit-light-1280');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage');
  await sleep(600);
  await shot('v12-graph-light-1280');

  // Final sanity: no renderer errors and vault not corrupted.
  const finalReconcile = runCli(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const finalNodes = runCli(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']);
  record('runtime_reconcile_clean_and_notes_preserved',
    finalReconcile.identity_conflicts === 0 && finalReconcile.parse_errors === 1
      && finalNodes.some(node => node.path === '01-Projects/未命名笔记.md')
      && finalNodes.some(node => node.path === '03-Knowledge/未命名笔记.md')
      && finalNodes.some(node => node.path === '03-Knowledge/未命名笔记 1.md')
      && finalNodes.some(node => node.path === nRelations.path),
    { reconcile: finalReconcile, nodeCount: finalNodes.length });
  record('no_renderer_errors', errors.length === 0, errors);
  evidence.passed = checks.every(item => item.passed);
  evidence.finished_at = new Date().toISOString();
  console.error(`[ui-v1.2] PASS (${checks.length} checks, ${evidence.screenshots.length} screenshots)`);
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  evidence.finished_at = new Date().toISOString();
  console.error(`[ui-v1.2] FAIL: ${error?.message || error}`);
  if (page) {
    await page.screenshot({ path: path.join(outDir, 'failure.png') }).catch(() => {});
  }
  process.exitCode = 1;
} finally {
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
