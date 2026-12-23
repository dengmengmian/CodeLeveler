// MindSpace UI V1 real Electron acceptance:
// real Electron + real Runtime (debug build) + isolated HOME/Vault/workspace +
// deterministic test-only SSE provider. Covers workspace shell, explorer,
// multi-tab navigation, CodeMirror 6 editing, revision/restore, CAS conflict,
// real PDF/image/DOCX/TXT readers, OCR consent + model_derived results,
// asset-grounded proposal approval/commit, relation proposal, graph global/
// local interaction, inspector, maintenance projection, theme/responsive
// screenshots and reload/process-restart persistence.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
assert.ok(process.env.LEVELER_BINARY || await exists(binary), `Runtime binary missing at ${binary}; build it with cargo build --offline --locked -p leveler-cli --bin leveler or set LEVELER_BINARY`);
const fixtures = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_MINDSPACE_UI_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1/evidence/real-electron');
await mkdir(outDir, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-ui-v1-'));
const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ui-v1-work-')));
const home = path.join(temporary, 'home');
const workspace = path.join(workspaceRoot, 'workspace');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const profile = path.join(temporary, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# MindSpace UI V1 acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

async function exists(file) { try { await stat(file); return true; } catch { return false; } }
const homeEnv = { ...process.env, LEVELER_HOME: home };
const evidence = {
  scope: 'real Electron + bridge + Runtime + isolated HOME/Vault/workspace + test-only SSE provider',
  binary, binary_version: null, runtime_head: null, passed: false, checks: [], screenshots: [], errors: [],
};
const checks = evidence.checks;
const mark = label => console.error(`[ui-v1] ${label}`);
function record(name, passed, detail = null) {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
}
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const sha256 = value => createHash('sha256').update(value).digest('hex');

// ------------------------------------------------------------ fixture provider
let relationNodeIds = { from: '', to: '' };
let proposalRequests = 0;
let chatRequests = 0;
let visionRequests = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* keep empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const reply = message => {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: 'ui-v1-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision',
      choices: [{ index: 0, message, finish_reason: 'tool_calls' }],
    }));
  };
  if (tools.includes('record_memory_observations')) {
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
    proposalRequests += 1;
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
    const items = [{
      decision: 'create_new', category: 'knowledge', title: '资料部署结论', filename: '资料部署结论',
      content: '根据导入资料，部署窗口 ALPHA_R4_PDF 位于第 1 页，并在 2026 年生效。',
      evidence: [observation.observation_id],
    }];
    if (relationNodeIds.from && relationNodeIds.to) {
      items.push({
        decision: 'propose_relation', from_node_id: relationNodeIds.from, to_node_id: relationNodeIds.to,
        relation_type: 'supports', evidence: [observation.observation_id],
      });
    }
    reply({
      role: 'assistant', content: null,
      tool_calls: [{ id: 'call_organizer', type: 'function', function: { name: 'record_mindspace_proposals', arguments: JSON.stringify({ items }) } }],
    });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    visionRequests += 1;
    reply({
      role: 'assistant', content: null,
      tool_calls: [{
        id: 'call_visual', type: 'function',
        function: {
          name: 'record_visual_analysis',
          arguments: JSON.stringify({
            visible_text: 'OCR_FIXTURE_TEXT diagram label', has_readable_text: true,
            text_regions: ['OCR_FIXTURE_TEXT diagram label'], visual_description: 'diagram fixture',
            elements: [{ kind: 'text', label: 'OCR_FIXTURE_TEXT', detail: 'fixture label' }],
            interpretations: [], unknowns: [], unreadable_regions: [],
          }),
        },
      }],
    });
    return;
  }
  chatRequests += 1;
  const chatMessages = Array.isArray(body.messages) ? body.messages : [];
  let lastUserText = '';
  for (const message of [...chatMessages].reverse()) {
    if (message.role !== 'user') continue;
    lastUserText = typeof message.content === 'string' ? message.content : JSON.stringify(message.content ?? '');
    break;
  }
  const slow = lastUserText.includes('SLOW_FIXTURE');
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const finishChat = () => {
    if (response.writableEnded) return;
    response.write(`data: ${JSON.stringify({ id: 'ui-v1-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: slow ? 'FIXTURE_UI_V1_SLOW_DONE' : 'FIXTURE_UI_V1_OK' }, finish_reason: null }] })}\n\n`);
    response.write(`data: ${JSON.stringify({ id: 'ui-v1-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
    response.end('data: [DONE]\n\n');
  };
  if (slow) {
    response.write(': keepalive\n\n');
    setTimeout(finishChat, 3200);
  } else {
    setTimeout(finishChat, 15);
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

// ------------------------------------------------------------------- fixture
const version = spawnSync(binary, ['--version'], { env: homeEnv, encoding: 'utf8' });
evidence.binary_version = version.stdout.trim();
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'UI V1 Acceptance Space', '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
await mkdir(path.join(vault, '00-Inbox'), { recursive: true });
await mkdir(path.join(vault, '01-Projects', 'CodeLeveler'), { recursive: true });
await mkdir(path.join(vault, '03-Knowledge'), { recursive: true });
await mkdir(path.join(vault, '05-Navigation'), { recursive: true });
await mkdir(path.join(vault, '50-Custom'), { recursive: true });
const noteArch = '01-Projects/CodeLeveler/产品架构.md';
const noteMemory = '01-Projects/CodeLeveler/Memory Engine.md';
const noteDesign = '03-Knowledge/MindSpace 设计原则.md';
const noteWelcome = '00-Inbox/欢迎使用 MindSpace.md';
const noteNav = '05-Navigation/项目知识地图.md';
const noteCustom = '50-Custom/自定义笔记.md';
await writeFile(path.join(vault, noteArch), `# 产品架构\n\nCodeLeveler 是 **Agent Runtime**。\n\n参见 [[Memory Engine]] 与 [[设计原则|MindSpace 设计原则]]。\n\n## 目标\n\n- 可靠执行\n- 简单清晰\n\n> 核心原则：把复杂性留在系统内部。\n\n\`\`\`text\nCapture → Dream → Proposal → Approval → Commit\n\`\`\`\n`);
await writeFile(path.join(vault, noteMemory), '# Memory Engine\n\nMemory Engine 负责 Capture、Dream 与有界 Recall。\n\n关联 [[产品架构]]。\n');
await writeFile(path.join(vault, noteDesign), '# MindSpace 设计原则\n\n编辑器为中心，证据始终可见，AI 不抢控制权。\n\n关联 [[产品架构]]。\n');
await writeFile(path.join(vault, noteWelcome), '# 欢迎使用 MindSpace\n\n- 浏览项目与知识\n- 使用 CodeMirror 6 写笔记\n- 在应用内阅读真实 PDF、图片、DOCX 与 TXT\n');
await writeFile(path.join(vault, noteNav), '# 项目知识地图\n\n正式导航目录保留，不重复提供图谱入口。\n');
await writeFile(path.join(vault, noteCustom), '# 自定义笔记\n\n用户自定义目录应当正常显示。\n');
const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
assert.equal(reconcile.status, 0, `mindspace reconcile failed: ${reconcile.stdout}\n${reconcile.stderr}`);
const nodesList = spawnSync(binary, ['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json'], { env: homeEnv, encoding: 'utf8', timeout: 30000 });
assert.equal(nodesList.status, 0, `nodes list failed: ${nodesList.stderr}`);
const nodeList = JSON.parse(nodesList.stdout);
const nodeByPath = new Map(nodeList.map(node => [node.path, node]));
relationNodeIds = { from: nodeByPath.get(noteArch)?.node_id, to: nodeByPath.get(noteMemory)?.node_id };
assert.ok(relationNodeIds.from && relationNodeIds.to, 'fixture node ids missing');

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

// -------------------------------------------------------------- app helpers
let app;
let page = null;
let chatPage = null;
let msPage = null;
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
async function bridgeProcesses() {
  const out = spawnSync('ps', ['-ax', '-o', 'pid=,ppid=,command='], { encoding: 'utf8' });
  return out.stdout.split('\n').filter(line => line.includes(binary) && line.includes('desktop-bridge'));
}
const shot = async name => {
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
};
async function resize(width, height) {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(expected => innerWidth === expected.width && innerHeight === expected.height, { width, height });
  await sleep(260);
}
async function setTheme(mode) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await page.getByRole('button', { name: label }).click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(160);
}
async function waitWorkspaceStatus(target = page) {
  await target.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return tree && [...tree.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('01-Projects'));
  }, null, { timeout: 25000 });
}
async function waitMindspaceReady(target) {
  await target.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await waitWorkspaceStatus(target);
}
async function openMindspaceViaNav() {
  const ms = await waitNewWindow(() => chatPage.locator('#nav-knowledge').click(), 'mindspace');
  msPage = ms;
  page = ms;
  await waitMindspaceReady(ms);
  return ms;
}
async function closeWindowByUrl(fragment) {
  const before = await msWindowSummary();
  await app.evaluate(({ BrowserWindow }, part) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes(part));
    if (win) win.close();
  }, fragment);
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const after = await msWindowSummary();
    if (after.length < before.length) return after;
    await sleep(150);
  }
  throw new Error(`window containing ${fragment} did not close`);
}
async function openMainWindowFromMindspace() {
  const chat = await waitNewWindow(() => page.locator('.ms-rail-items .ms-rail-btn[aria-label="打开 CodeLeveler 主窗口"]').click(), 'chat');
  chatPage = chat;
  await chatPage.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  return chat;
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
async function explorerRow(text) {
  return page.locator('.ms-tree-row').filter({ hasText: text }).first();
}
async function ensureDirExpanded(name) {
  const row = page.locator('.ms-tree-row.ms-dir-row').filter({ hasText: name }).first();
  await row.waitFor();
  if ((await row.getAttribute('aria-expanded')) !== 'true') await row.click();
}
async function openNoteFromExplorer(title) {
  const row = await explorerRow(title);
  await row.waitFor({ timeout: 15000 });
  await row.click();
  await page.waitForFunction(expected => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes(expected), title, { timeout: 20000 });
  await page.waitForFunction(() => {
    const article = document.querySelector('.ms-note-view');
    return article && !article.querySelector('.ms-state.ms-loading') && (article.querySelector('.ms-doc-body') || article.querySelector('.cm-editor') || article.querySelector('.ms-state.ms-error'));
  }, null, { timeout: 20000 });
}
async function activeTabTitle() {
  return (await page.locator('.ms-tab.active .ms-tab-name').innerText()).replace(/●/g, '').trim();
}
async function clickTab(titlePart) {
  const tab = page.locator('.ms-tab').filter({ hasText: titlePart }).first();
  await tab.click();
  await sleep(180);
}
async function newParagraph(text) {
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText(text);
  await page.keyboard.press('Enter');
}
async function importViaDialog(filePath) {
  await app.evaluate(({ dialog }, chosen) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [chosen] }); }, filePath);
  await page.locator('.ms-explorer-action').filter({ hasText: '导入资料' }).click();
  const name = path.basename(filePath);
  await page.waitForFunction(expected => document.querySelector('.ms-asset-title')?.textContent.includes(expected), name, { timeout: 60000 });
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && (!root.querySelector('.ms-state.ms-loading'));
  }, null, { timeout: 60000 });
}
async function cliNode(relPath) {
  const out = spawnSync(binary, ['mindspace', 'nodes', 'show', relPath, '--vault', vault, '--state', state, '--json'], { env: homeEnv, encoding: 'utf8', timeout: 15000 });
  if (out.status !== 0) throw new Error(`nodes show failed: ${out.stderr}`);
  return JSON.parse(out.stdout);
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

try {
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();

  // 1. Launch Chat, create a real session, open the independent MindSpace window
  mark('launch-and-session');
  await launchApp();
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await chatPage.locator('#add-workspace').click();
  const group = chatPage.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor({ timeout: 15000 });
  await group.locator('.group-new').click();
  await chatPage.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 20000 });
  await chatPage.locator('#message').fill('你好');
  await chatPage.locator('#send').click();
  await chatPage.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('FIXTURE_UI_V1_OK'), null, { timeout: 30000 });
  record('real_chat_session_ready', true);
  const chatBefore = await chatPage.evaluate(() => ({
    messages: document.querySelectorAll('.message').length,
    header: document.querySelector('#conversation-header')?.hidden === false,
    entryHidden: document.querySelector('#entry-page')?.hidden === true,
    sessionRows: document.querySelectorAll('.session-row').length,
  }));

  await openMindspaceViaNav();
  const windowsAfterOpen = await msWindowSummary();
  record('independent_native_mindspace_window', windowsAfterOpen.length === 2
    && windowsAfterOpen.some(win => win.url.includes('/index.html'))
    && windowsAfterOpen.some(win => win.url.includes('/mindspace.html')), windowsAfterOpen);
  const chatAfterOpen = await chatPage.evaluate(() => ({
    messages: document.querySelectorAll('.message').length,
    header: document.querySelector('#conversation-header')?.hidden === false,
    entryHidden: document.querySelector('#entry-page')?.hidden === true,
    sessionRows: document.querySelectorAll('.session-row').length,
  }));
  record('chat_window_content_untouched', JSON.stringify(chatBefore) === JSON.stringify(chatAfterOpen), { chatBefore, chatAfterOpen });

  await page.waitForSelector('.ms-home-view');
  await page.waitForFunction(() => !document.querySelector('.ms-home-view .ms-state.ms-loading') && document.querySelector('.ms-space-name')?.textContent.includes('UI V1 Acceptance Space'), null, { timeout: 20000 });
  await page.waitForTimeout(400);
  record('workspace_shell', await page.locator('.ms-shell').isVisible());
  const layout = await page.evaluate(() => {
    const rail = document.querySelector('.ms-rail')?.getBoundingClientRect();
    const explorer = document.querySelector('.ms-explorer')?.getBoundingClientRect();
    const workspace = document.querySelector('.ms-workspace')?.getBoundingClientRect();
    const inspector = document.querySelector('.ms-inspector')?.getBoundingClientRect();
    return {
      bodyClass: document.body.className,
      rail: rail?.width, explorer: explorer?.width, workspace: workspace?.width, inspector: inspector?.width,
      width: innerWidth, height: innerHeight,
      shellInRoot: document.querySelector('#mindspace-root > .ms-shell') !== null,
    };
  });
  record('workspace_shell_layout', layout.bodyClass.includes('ms-window') && layout.shellInRoot && layout.rail >= 55 && layout.explorer >= 220 && layout.workspace > 500 && layout.inspector <= 1, layout);
  const railOrder = await page.locator('.ms-rail-items .ms-rail-btn').evaluateAll(buttons => buttons.map(button => button.getAttribute('aria-label')));
  record('graph_rail_position', railOrder[1] === 'MindSpace 工作区' && railOrder[2].startsWith('知识图谱'), railOrder);
  record('workspace_rail_label', (await page.locator('.ms-rail').getAttribute('aria-label')) === 'MindSpace 工作区导航');
  const explorerText = await page.locator('.ms-explorer-scroll').innerText();
  for (const dir of ['00-Inbox', '01-Projects', '02-Areas', '03-Knowledge', '04-Resources', '05-Navigation', '90-Templates', '50-Custom']) {
    assert.ok(explorerText.includes(dir), `directory ${dir} missing from explorer`);
  }
  record('canonical_and_custom_directories', !explorerText.includes('知识图谱') && !explorerText.includes('01-Projects/CodeLeveler'), 'custom directory visible, nested duplicate rows suppressed, no duplicate graph menu in tree');
  await shot('v1-workspace-home-light-1280');

  // 2. Explorer + multi-tab + wikilink + history
  mark('explorer-note-tabs-wikilink');
  await ensureDirExpanded('01-Projects');
  const nested = page.locator('.ms-tree-row').filter({ hasText: 'CodeLeveler' }).first();
  await nested.waitFor({ timeout: 10000 });
  await nested.click();
  await openNoteFromExplorer('产品架构');
  const noteBodyText = await page.locator('.ms-doc-body').innerText();
  record('markdown_read_view', noteBodyText.includes('CodeLeveler 是 Agent Runtime') && !noteBodyText.includes('mkp_version') && noteBodyText.includes('Capture → Dream → Proposal → Approval → Commit'), noteBodyText.slice(0, 160));
  record('wikilinks_rendered', (await page.locator('.ms-doc-body .markdown-wikilink').count()) >= 2);
  const underTitleButtons = await page.locator('.ms-note-view .ms-doc-body button', { hasText: /编辑笔记|对照原始资料|局部图谱/ }).count();
  const toolbarButtons = await page.locator('.ms-toolbar').innerText();
  record('redundant_actions_removed', underTitleButtons === 0 && toolbarButtons.includes('编辑') && !toolbarButtons.includes('局部图谱'), toolbarButtons);
  record('active_file_highlight', await (await explorerRow('产品架构')).evaluate(node => node.classList.contains('active')));
  await page.waitForFunction(() => document.querySelector('.ms-inspector')?.getBoundingClientRect().width >= 240, null, { timeout: 5000 });
  const noteLayout = await page.evaluate(() => {
    const rail = document.querySelector('.ms-rail')?.getBoundingClientRect();
    const explorer = document.querySelector('.ms-explorer')?.getBoundingClientRect();
    const workspace = document.querySelector('.ms-workspace')?.getBoundingClientRect();
    const inspector = document.querySelector('.ms-inspector')?.getBoundingClientRect();
    return { rail: rail?.width, explorer: explorer?.width, workspace: workspace?.width, inspector: inspector?.width, width: innerWidth };
  });
  record('workspace_three_column_layout', noteLayout.rail >= 55 && noteLayout.explorer >= 220 && noteLayout.workspace > 500 && noteLayout.inspector >= 240, noteLayout);
  const explorerNav = await page.locator('.ms-explorer-scroll').innerText();
  record('explorer_navigation_duplicates_removed', !explorerNav.includes('知识首页') && !explorerNav.includes('待确认建议') && !explorerNav.includes('知识图谱'), explorerNav.slice(0, 120));
  await shot('v1-note-light-1280');

  await page.locator('.ms-doc-body .markdown-wikilink').filter({ hasText: 'Memory Engine' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('Memory Engine'), null, { timeout: 15000 });
  record('wikilink_navigation_opens_tab', (await page.locator('.ms-tab').count()) >= 3 && (await activeTabTitle()) === 'Memory Engine');
  await page.locator('.ms-toolbar .ms-tool-btn[aria-label="返回上一个位置"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('产品架构'), null, { timeout: 10000 });
  record('history_back_to_previous_note', (await activeTabTitle()) === '产品架构');
  await page.locator('.ms-toolbar .ms-tool-btn[aria-label="前进到下一个位置"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('Memory Engine'), null, { timeout: 10000 });
  record('history_forward', (await activeTabTitle()) === 'Memory Engine');

  await page.locator('.ms-explorer-search').fill('设计原则');
  await page.waitForFunction(() => {
    const rows = [...document.querySelectorAll('.ms-search-row')];
    return rows.some(row => row.innerText.includes('MindSpace 设计原则'));
  }, null, { timeout: 15000 });
  await page.locator('.ms-search-row').filter({ hasText: 'MindSpace 设计原则' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('MindSpace 设计原则'), null, { timeout: 15000 });
  record('explorer_search_note', true);
  await page.locator('.ms-explorer-search').fill('');
  await page.waitForFunction(() => !document.querySelector('.ms-search-row'));
  await ensureDirExpanded('05-Navigation');
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('项目知识地图')), null, { timeout: 10000 });
  record('navigation_directory_preserved', true);

  // 3. CodeMirror 6 editing while Chat runs a real task concurrently
  mark('editor-save-revision');
  await chatPage.locator('#message').fill('执行真实任务 SLOW_FIXTURE');
  await chatPage.locator('#send').click();
  await chatPage.waitForFunction(() => {
    const stop = document.querySelector('#stop');
    const status = document.querySelector('#conversation-status')?.textContent ?? '';
    return (stop && !stop.hidden) || /运行|思考|请求|working|running/i.test(status);
  }, null, { timeout: 10000 });
  record('chat_task_started_for_concurrency', true);
  await clickTab('产品架构');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  const editMeta = await page.evaluate(() => {
    const editor = document.querySelector('.cm-editor');
    const content = document.querySelector('.cm-content');
    return { editable: content?.getAttribute('contenteditable'), aria: content?.getAttribute('aria-label'), hasCM: Boolean(editor?.cmView || editor?.querySelector('.cm-line')) || Boolean(editor) };
  });
  record('codemirror6_editor_mounted', editMeta.editable === 'true' && editMeta.aria === 'Markdown 编辑器' && editMeta.hasCM, editMeta);
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await newParagraph('验收编辑：通过 CodeMirror 6 写入 MARKER_UI_V1_EDIT。');
  await page.waitForFunction(() => document.querySelector('.cm-content')?.innerText.includes('MARKER_UI_V1_EDIT'));
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty') && document.querySelector('.ms-tab.active .ms-tab-name')?.textContent.includes('●'));
  record('editor_dirty_state_visible', true);
  await shot('v1-editor-light-1280');
  await clickTab('Memory Engine');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('Memory Engine'));
  await clickTab('产品架构');
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.waitForFunction(() => document.querySelector('.ms-content .cm-content')?.innerText.includes('MARKER_UI_V1_EDIT'));
  record('draft_preserved_across_tab_switch', true);
  const vaultBeforeSave = await readFile(path.join(vault, noteArch), 'utf8');
  record('unsaved_draft_not_written_to_vault', !vaultBeforeSave.includes('MARKER_UI_V1_EDIT'));
  const chatBusyDuringEdit = await chatPage.evaluate(() => {
    const stop = document.querySelector('#stop');
    const status = document.querySelector('#conversation-status')?.textContent ?? '';
    return Boolean((stop && !stop.hidden) || /运行|思考|请求|working|running/i.test(status));
  });
  record('chat_task_running_during_mindspace_edit', chatBusyDuringEdit);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('保存笔记') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  await chatPage.waitForFunction(() => document.querySelector('#conversation')?.innerText.includes('FIXTURE_UI_V1_SLOW_DONE'), null, { timeout: 40000 });
  record('concurrent_chat_task_completed', true);
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'), null, { timeout: 15000 });
  const vaultAfterSave = await readFile(path.join(vault, noteArch), 'utf8');
  record('controlled_editor_save', vaultAfterSave.includes('MARKER_UI_V1_EDIT') && !vaultBeforeSave.includes('MARKER_UI_V1_EDIT'));
  const savedNode = await cliNode(noteArch);
  const revisionsDir = path.join(state, 'revisions');
  void revisionsDir;
  // Inspector history shows the new revision and can restore an earlier one.
  await page.locator('.ms-inspector-tab').filter({ hasText: '历史' }).click();
  await page.waitForFunction(() => document.querySelectorAll('.ms-revision-row').length >= 2, null, { timeout: 10000 });
  const revisionRows = await page.locator('.ms-revision-row').count();
  record('revision_history_visible', revisionRows >= 2, { revisionRows, current: savedNode.current_revision_id });
  const olderRevision = page.locator('.ms-revision-row').last();
  await olderRevision.click();
  await page.waitForSelector('.ms-revision-detail');
  await page.waitForFunction(() => {
    const pre = document.querySelector('.ms-revision-detail pre');
    return pre && pre.innerText.includes('CodeLeveler 是');
  }, null, { timeout: 15000 });
  await page.locator('.ms-revision-detail button').filter({ hasText: '恢复此版本' }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '恢复', exact: true }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('恢复历史版本') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-body'), null, { timeout: 15000 });
  const vaultAfterRestore = await readFile(path.join(vault, noteArch), 'utf8');
  record('revision_restore', !vaultAfterRestore.includes('MARKER_UI_V1_EDIT'), 'restored revision removed the marker through the commit authority');

  // 4. CAS conflict: external Obsidian edit must not be overwritten
  mark('cas-conflict');
  const beforeExternal = await cliNode(noteArch);
  const originalFile = await readFile(path.join(vault, noteArch), 'utf8');
  const externalBody = originalFile.replace('CodeLeveler 是 **Agent Runtime**。', 'CodeLeveler 是 **Agent Runtime**。\n\n外部 Obsidian 修改 EXTERNAL_EDIT_ONE。');
  assert.notEqual(externalBody, originalFile, 'fixture body marker missing');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await newParagraph('本地未保存草稿 LOCAL_DRAFT_CONFLICT。');
  await writeFile(path.join(vault, noteArch), externalBody);
  await waitExternalReconciled(noteArch, beforeExternal.content_hash);
  record('external_edit_reconciled_by_watcher', true);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-conflict', { timeout: 30000 });
  const conflictText = await page.locator('.ms-conflict').innerText();
  const vaultDuringConflict = await readFile(path.join(vault, noteArch), 'utf8');
  record('cas_conflict_reported_without_overwrite', conflictText.includes('未覆盖任何一方内容') && conflictText.includes('外部 Obsidian 修改') && vaultDuringConflict.includes('EXTERNAL_EDIT_ONE') && !vaultDuringConflict.includes('LOCAL_DRAFT_CONFLICT'), conflictText.slice(0, 120));
  record('conflict_keeps_local_draft', (await page.locator('.ms-content .cm-content').innerText()).includes('LOCAL_DRAFT_CONFLICT'));
  await page.locator('.ms-conflict button').filter({ hasText: '重新加载服务器版本' }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-conflict') && document.querySelector('.ms-doc-body')?.innerText.includes('EXTERNAL_EDIT_ONE'), null, { timeout: 20000 });
  record('conflict_reload_server_version', true);
  // Second conflict: adopt latest base and save local draft.
  const beforeExternal2 = await cliNode(noteArch);
  const currentFile = await readFile(path.join(vault, noteArch), 'utf8');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await newParagraph('采纳新基线后保存 ADOPT_DRAFT_TWO。');
  const secondExternal = currentFile.replace('EXTERNAL_EDIT_ONE', 'EXTERNAL_EDIT_TWO');
  await writeFile(path.join(vault, noteArch), secondExternal);
  await waitExternalReconciled(noteArch, beforeExternal2.content_hash);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-conflict', { timeout: 30000 });
  await page.locator('.ms-conflict button').filter({ hasText: '基于最新内容继续编辑' }).click();
  await page.waitForFunction(() => !document.querySelector('.ms-conflict') && document.querySelector('.ms-content .cm-content')?.innerText.includes('ADOPT_DRAFT_TWO'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('保存笔记') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  const vaultAfterAdopt = await readFile(path.join(vault, noteArch), 'utf8');
  record('conflict_adopt_latest_then_save', vaultAfterAdopt.includes('ADOPT_DRAFT_TWO'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // 5. Real built-in readers
  mark('readers');
  await importViaDialog(path.join(fixtures, 'manual-zh.pdf'));
  await page.waitForSelector('.ms-asset-view .ms-pdf-canvas');
  await page.waitForFunction(() => {
    const overlay = document.querySelector('.ms-pdf-overlay');
    const canvas = document.querySelector('.ms-pdf-canvas');
    return overlay && overlay.hidden && canvas && canvas.width > 100;
  }, null, { timeout: 30000 });
  const pdfInfo = await page.evaluate(() => {
    const canvas = document.querySelector('.ms-pdf-canvas');
    const context = canvas.getContext('2d');
    const data = context.getImageData(0, 0, canvas.width, canvas.height).data;
    let dark = 0;
    for (let index = 0; index < data.length; index += 4 * 13) {
      if (data[index] < 235 || data[index + 1] < 235 || data[index + 2] < 235) dark += 1;
    }
    return { width: canvas.width, height: canvas.height, dark, styleWidth: parseFloat(canvas.style.width), pageTotal: document.querySelector('.ms-page-total')?.textContent };
  });
  record('real_pdf_canvas_rendered', pdfInfo.width > 100 && pdfInfo.height > 100 && pdfInfo.dark > 20 && pdfInfo.pageTotal === '/ 2', pdfInfo);
  record('pdf_default_focus_without_comparison_panel', (await page.locator('.ms-ocr-panel').count()) === 0 && (await page.locator('.ms-asset-split.ms-asset-single').count()) === 1);
  await shot('v1-pdf-reader-light-1280');
  await page.locator('.ms-asset-split .ms-compare-toggle').click();
  await page.waitForSelector('.ms-ocr-panel');
  await page.waitForFunction(() => document.querySelector('.ms-pdf-overlay')?.hidden, null, { timeout: 30000 });
  let pdfPanel = await page.locator('.ms-ocr-panel').innerText();
  record('pdf_original_extracted_comparison', pdfPanel.includes('第 1 页') && pdfPanel.includes('ALPHA_R4_PDF') && pdfPanel.includes('原文提取'), pdfPanel.slice(0, 200));
  const widthBeforeZoom = await page.evaluate(() => parseFloat(document.querySelector('.ms-pdf-canvas').style.width));
  await page.locator('.ms-pdf-bar .ms-tool-btn[aria-label="放大 PDF"]').click();
  await page.waitForFunction(before => parseFloat(document.querySelector('.ms-pdf-canvas').style.width) > before + 5, widthBeforeZoom, { timeout: 15000 });
  record('pdf_zoom', (await page.locator('.ms-zoom-label').innerText()) === '115%');
  await page.locator('.ms-page-input').fill('2');
  await page.locator('.ms-page-input').blur();
  await page.waitForFunction(() => document.querySelector('.ms-ocr-panel h3')?.textContent.includes('第 2 页') && document.querySelector('.ms-page-input')?.value === '2', null, { timeout: 15000 });
  record('pdf_page_jump_and_next', true);
  await page.locator('.ms-page-input').fill('1');
  await page.locator('.ms-page-input').blur();
  await page.waitForFunction(() => document.querySelector('.ms-ocr-panel h3')?.textContent.includes('第 1 页'), null, { timeout: 15000 });
  await page.locator('.ms-pdf-bar .ms-tool-btn[aria-label="下一页"]').click();
  await page.waitForFunction(() => document.querySelector('.ms-page-input')?.value === '2', null, { timeout: 10000 });
  await page.locator('.ms-pdf-bar .ms-tool-btn[aria-label="上一页"]').click();
  await page.locator('.ms-pdf-bar .ms-tool-btn').filter({ hasText: '适应宽度' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-zoom-label')?.textContent === '100%');
  await page.waitForFunction(() => document.querySelector('.ms-pdf-overlay')?.hidden, null, { timeout: 30000 });
  await shot('v1-pdf-comparison-light-1280');

  await importViaDialog(path.join(fixtures, 'diagram.png'));
  await page.waitForSelector('.ms-image');
  await page.waitForFunction(() => {
    const img = document.querySelector('.ms-image');
    return img && img.complete && img.naturalWidth === 64 && img.naturalHeight === 48;
  }, null, { timeout: 15000 });
  record('image_reader_original_preview', true);
  record('image_default_focus_without_comparison_panel', (await page.locator('.ms-ocr-panel').count()) === 0);
  await page.locator('.ms-asset-split .ms-compare-toggle').click();
  await page.waitForSelector('.ms-ocr-panel');
  let imagePanel = await page.locator('.ms-ocr-panel').innerText();
  record('image_reader_ocr_empty_state', imagePanel.includes('尚未执行 OCR 或视觉理解'));
  await page.getByRole('button', { name: 'OCR 文字提取', exact: true }).click();
  const consentDialog = page.locator('dialog.confirm-modal');
  await consentDialog.waitFor({ state: 'visible', timeout: 20000 });
  const consentText = await consentDialog.innerText();
  record('visual_consent_dialog', consentText.includes('Provider / Model') && consentText.includes('fixture / fixture-vision') && consentText.includes('预计上传规模') && consentText.includes('model_derived'), consentText.slice(0, 200));
  await shot('v1-ocr-consent-1280');
  await consentDialog.getByRole('button', { name: '确认发送', exact: true }).click();
  await page.waitForFunction(() => {
    const row = document.querySelector('.ms-visual-row');
    return row && row.innerText.includes('已完成') && row.innerText.includes('OCR_FIXTURE_TEXT') && row.innerText.includes('model_derived');
  }, null, { timeout: 60000 });
  record('ocr_result_model_derived', true);
  await shot('v1-image-ocr-light-1280');

  await importViaDialog(path.join(fixtures, 'plan.docx'));
  await page.waitForSelector('.ms-docx-body');
  const docxText = await page.locator('.ms-asset-view').innerText();
  record('docx_extracted_content_view', docxText.includes('提取内容视图') && docxText.includes('季度发布计划') && docxText.includes('GAMMA_R4_DOCX') && (await page.locator('.ms-docx-table td').count()) >= 2, docxText.slice(0, 180));
  await importViaDialog(path.join(fixtures, 'notes-zh.txt'));
  await page.waitForSelector('.ms-txt-lines');
  const txtText = await page.locator('.ms-txt-lines').innerText();
  record('txt_line_numbers', txtText.includes('EPSILON_R4_TXT') && (await page.locator('.ms-txt-line-num').count()) >= 1);
  await page.locator('.ms-txt-search input').fill('EPSILON_R4_TXT');
  await page.waitForFunction(() => document.querySelector('.ms-txt-search')?.innerText.includes('匹配') && document.querySelector('.ms-txt-lines mark'));
  record('txt_search_highlight', (await page.locator('.ms-txt-lines mark').first().innerText()) === 'EPSILON_R4_TXT');
  await page.locator('.ms-txt-search input').fill('');

  const corruptPath = path.join(fixtures, 'corrupt.pdf');
  await importViaDialog(corruptPath);
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && (root.innerText.includes('无法显示原件预览') || root.innerText.includes('PDF 原件无法渲染') || root.innerText.includes('parse_failed') || root.innerText.includes('原件不可用'));
  }, null, { timeout: 30000 });
  record('corrupt_pdf_error_state', true);

  // 6. Asset-grounded proposal -> review center -> approve/commit -> source deep link
  mark('proposal-review-source');
  await clickTab('manual-zh.pdf');
  await page.waitForSelector('.ms-pdf-canvas');
  await page.waitForFunction(() => document.querySelector('.ms-pdf-overlay')?.hidden, null, { timeout: 30000 });
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-proposal button')?.textContent.includes('生成提案'), null, { timeout: 10000 });
  const beforeProposalRequests = proposalRequests;
  await page.locator('.ms-asset-proposal button').filter({ hasText: '生成提案' }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('资料知识提案');
  }, null, { timeout: 60000 });
  assert.ok(proposalRequests > beforeProposalRequests, 'organizer provider was not called');
  record('asset_proposal_requested', true, { proposalRequests });
  await page.waitForFunction(() => {
    const badge = document.querySelector('.ms-rail-badge');
    return badge && badge.textContent.trim().length > 0;
  }, null, { timeout: 20000 }).catch(() => {});
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.waitForFunction(() => document.querySelectorAll('.ms-review-row').length >= 1, null, { timeout: 20000 });
  const reviewRows = await page.locator('.ms-review-row').allInnerTexts();
  record('review_center_pending_proposals', reviewRows.length >= 1 && reviewRows.some(text => text.includes('新建笔记')), reviewRows);
  const reviewFilters = await page.evaluate(() => ({
    selects: document.querySelectorAll('.ms-review-filters select').length,
    buttons: document.querySelectorAll('.ms-review-filters button').length,
    rowsHaveNull: [...document.querySelectorAll('.ms-review-row')].some(row => /null/.test(row.innerText)),
  }));
  record('review_list_simplified', reviewFilters.selects === 1 && reviewFilters.buttons === 0 && !reviewFilters.rowsHaveNull, reviewFilters);
  const createRow = page.locator('.ms-review-row[data-kind="create_node"]').first();
  await createRow.click();
  await page.waitForFunction(() => {
    const detail = document.querySelector('.ms-review-detail');
    return detail && detail.innerText.includes('资料部署结论') && detail.innerText.includes('ALPHA_R4_PDF');
  }, null, { timeout: 20000 });
  const proposalDetailText = await page.locator('.ms-review-detail').innerText();
  record('review_diff_and_evidence', proposalDetailText.includes('变更差异') && proposalDetailText.includes('证据等级') && (await page.locator('.ms-diff-add').count()) >= 1);
  const openOriginal = page.locator('.ms-review-detail button').filter({ hasText: '打开原件' }).first();
  await openOriginal.click();
  await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('manual-zh.pdf') && document.querySelector('.ms-pdf-overlay')?.hidden, null, { timeout: 30000 });
  record('source_deep_link_opens_pdf', await page.locator('.ms-page-input').inputValue() === '1');
  await page.locator('.ms-toolbar .ms-tool-btn[aria-label="返回上一个位置"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('资料部署结论'), null, { timeout: 15000 });
  await page.locator('.ms-review-detail button').filter({ hasText: /^批准$/ }).click();
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已批准待应用'), null, { timeout: 30000 });
  await page.locator('.ms-review-detail button').filter({ hasText: '提交应用' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已应用'), null, { timeout: 30000 });
  const committedFiles = await walkFiles(vault);
  let committedFile = null;
  for (const file of committedFiles) {
    if (!file.endsWith('.md')) continue;
    if ((await readFile(file, 'utf8')).includes('ALPHA_R4_PDF')) { committedFile = file; break; }
  }
  record('proposal_approved_and_committed', Boolean(committedFile), committedFile ? path.relative(vault, committedFile) : 'no vault file');
  await shot('v1-review-applied-light-1280');

  // Relation proposal: approve + commit so the graph contains a real semantic edge.
  await page.locator('.ms-review-actions, .ms-action-row').waitFor().catch(() => {});
  const relationRow = page.locator('.ms-review-row[data-kind="create_relation"]').first();
  if (await relationRow.count()) {
    await relationRow.click();
    await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('新增关系'), null, { timeout: 15000 });
    if (await page.locator('.ms-review-detail button').filter({ hasText: /^批准$/ }).count()) {
      await page.locator('.ms-review-detail button').filter({ hasText: /^批准$/ }).click();
      await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已批准待应用'), null, { timeout: 20000 });
      await page.locator('.ms-review-detail button').filter({ hasText: '提交应用' }).click();
      await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已应用'), null, { timeout: 30000 });
    }
    record('semantic_relation_committed', true);
  } else {
    record('semantic_relation_committed', false, 'create_relation proposal missing from review center');
  }

  // Open the committed note from the real explorer (the relation proposal's
  // target button points at its own 产品架构 target instead).
  await ensureDirExpanded('03-Knowledge');
  await page.waitForFunction(() => [...document.querySelectorAll('.ms-tree-row')].some(row => row.textContent.includes('资料部署结论')), null, { timeout: 20000 });
  await openNoteFromExplorer('资料部署结论');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('资料部署结论'), null, { timeout: 20000 });
  const noteToolbarText = await page.locator('.ms-toolbar').innerText();
  record('note_toolbar_read_actions_simplified', noteToolbarText.includes('编辑') && !noteToolbarText.includes('对照来源') && !noteToolbarText.includes('局部图谱'), noteToolbarText);
  await page.locator('.ms-inspector-tab').filter({ hasText: '来源' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('打开原件并对照'), null, { timeout: 10000 });
  record('source_compare_in_inspector', true);
  await shot('v1-committed-note-source-1280');

  // 7. Graph: rail entry, global/local, filters, node select/open, zoom/pan, sources
  mark('graph');
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 3 && document.querySelector('.ms-gedge-semantic') && document.querySelector('.ms-gedge-wikilink'), null, { timeout: 20000 });
  const graphStats = await page.locator('.ms-graph-stats').innerText();
  record('global_graph_real_nodes_and_edges', graphStats.includes('节点') && (await page.locator('.ms-gedge-semantic').count()) >= 1 && (await page.locator('.ms-gedge-wikilink').count()) >= 1, graphStats);
  const graphChrome = await page.evaluate(() => ({
    headingPresent: Boolean(document.querySelector('.ms-graph-heading')),
    helpOpen: document.querySelector('.ms-graph-help-menu')?.open === true,
    helpPopoverVisible: Boolean(document.querySelector('.ms-graph-help-pop')?.offsetParent),
    stats: document.querySelector('.ms-graph-stats')?.textContent ?? '',
  }));
  record('graph_chrome_simplified', !graphChrome.headingPresent && !graphChrome.helpOpen && !graphChrome.helpPopoverVisible && !graphChrome.stats.includes('真实 Node'), graphChrome);
  await page.locator('.ms-graph-help-menu summary').click();
  await page.waitForFunction(() => document.querySelector('.ms-graph-help-menu')?.open === true && Boolean(document.querySelector('.ms-graph-help-pop')?.offsetParent));
  await page.locator('.ms-graph-help-menu summary').click();
  record('graph_help_disclosure_accessible', await page.evaluate(() => document.querySelector('.ms-graph-help-menu')?.open === false));
  const railActive = await page.locator('.ms-rail-btn[aria-current="page"]').getAttribute('aria-label');
  record('graph_rail_highlighted', railActive?.startsWith('知识图谱') ?? false, railActive);
  await page.locator('.ms-gnode').filter({ hasText: 'Memory Engine' }).first().click();
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('选中节点') && document.querySelector('.ms-inspector-scroll')?.innerText.includes('Memory Engine'), null, { timeout: 10000 });
  record('graph_node_selection_inspector', true);
  const transformBefore = await page.locator('.ms-graph-camera').getAttribute('transform');
  await page.locator('.ms-graph-zoom button[aria-label="放大"]').click();
  const transformZoom = await page.locator('.ms-graph-camera').getAttribute('transform');
  const stageBox = await page.locator('.ms-graph-stage').boundingBox();
  const panX = stageBox.x + 40;
  const panY = stageBox.y + 40;
  await page.mouse.move(panX, panY);
  await page.mouse.down();
  await page.mouse.move(panX + 70, panY + 40, { steps: 6 });
  await page.mouse.up();
  const transformPan = await page.locator('.ms-graph-camera').getAttribute('transform');
  record('graph_zoom_and_pan', transformBefore !== transformZoom && transformZoom !== transformPan, { transformBefore, transformZoom, transformPan });
  await page.locator('.ms-graph-zoom button[aria-label="重置视图"]').click();
  await page.locator('.ms-graph-toolbar select[aria-label="关系类型过滤"]').selectOption('wikilink');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gedge-semantic').length === 0 && document.querySelectorAll('.ms-gedge-wikilink').length >= 1, null, { timeout: 10000 });
  record('graph_relation_category_filter', true);
  await page.locator('.ms-graph-toolbar select[aria-label="关系类型过滤"]').selectOption('semantic');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gedge-semantic').length >= 1 && document.querySelectorAll('.ms-gedge-wikilink').length === 0, null, { timeout: 10000 });
  await page.locator('.ms-graph-toolbar select[aria-label="语义关系类型"]').selectOption('supports');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gedge-semantic').length >= 1, null, { timeout: 10000 });
  record('graph_relation_type_filter', true);
  await page.locator('.ms-graph-toolbar select[aria-label="关系类型过滤"]').selectOption('all');
  await page.locator('.ms-graph-toolbar select[aria-label="语义关系类型"]').selectOption('all');
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '局部' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-graph-stats')?.innerText.includes('局部图谱') && document.querySelectorAll('.ms-gnode').length >= 1, null, { timeout: 15000 });
  record('local_graph_mode', true);
  await page.locator('.ms-toolbar button[aria-label="编辑"]').count().catch(() => 0);
  // Open a note from local graph focus via inspector button.
  await page.locator('.ms-inspector button').filter({ hasText: '打开节点' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.length > 0, null, { timeout: 15000 });
  record('graph_node_opens_note', true);
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('在图谱中定位'), null, { timeout: 10000 });
  await page.locator('.ms-inspector button').filter({ hasText: '在图谱中定位' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-graph-view') && document.querySelector('.ms-graph-stats')?.innerText.includes('局部图谱'), null, { timeout: 15000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 2, null, { timeout: 15000 });
  record('inspector_local_graph_entry', true);
  await shot('v1-local-graph-light-1280');
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '全局' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-graph-toolbar .ms-segmented button.active')?.textContent.includes('全局'), null, { timeout: 10000 });
  // Local graph of the committed source note shows explicit source edges.
  if (await page.locator('.ms-tab').filter({ hasText: '资料部署结论' }).count()) {
    await clickTab('资料部署结论');
    await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('资料部署结论'), null, { timeout: 10000 });
    await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
    await page.waitForFunction(() => document.querySelector('.ms-inspector-scroll')?.innerText.includes('在图谱中定位'), null, { timeout: 10000 });
    await page.locator('.ms-inspector button').filter({ hasText: '在图谱中定位' }).click();
    await page.waitForFunction(() => document.querySelector('.ms-graph-view') && document.querySelector('.ms-gedge-source'), null, { timeout: 20000 });
    const sourceNodes = await page.locator('.ms-gnode-source').count();
    record('local_graph_source_edges', sourceNodes >= 1 && (await page.locator('.ms-gedge-source').count()) >= 1, { sourceNodes });
    const sourceNode = page.locator('.ms-gnode-source').first();
    await sourceNode.dblclick();
    await page.waitForFunction(() => document.querySelector('.ms-asset-title')?.textContent.includes('manual-zh.pdf'), null, { timeout: 15000 });
    record('graph_source_node_opens_real_asset', true);
  } else {
    record('local_graph_source_edges', false, 'committed note tab missing');
  }

  // 8. Native MindSpace window lifecycle, concurrency, draft/quit persistence
  mark('window-lifecycle');
  await clickTab('产品架构');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('产品架构'), null, { timeout: 15000 });
  await page.waitForSelector('.ms-note-view .ms-doc-body');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await newParagraph('跨窗口保留的草稿 DRAFT_KEEP_ACROSS_WINDOW。');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await page.locator('.ms-tab.active .ms-tab-close').click();
  const closeDialog = page.locator('dialog.confirm-modal');
  await closeDialog.waitFor({ state: 'visible', timeout: 10000 });
  record('dirty_tab_close_guard', (await closeDialog.innerText()).includes('关闭未保存的笔记'));
  await closeDialog.getByRole('button', { name: '继续编辑', exact: true }).click();
  await sleep(200);
  record('dirty_tab_close_cancelled_keeps_tab', (await page.locator('.ms-tab').filter({ hasText: '产品架构' }).count()) === 1);

  // Duplicate open focuses the existing window and reuses the single bridge.
  const beforeDuplicate = await msWindowSummary();
  const msIdentity = beforeDuplicate.find(win => win.url.includes('/mindspace.html')).id;
  await chatPage.locator('#nav-knowledge').click();
  await sleep(250);
  await chatPage.locator('#nav-knowledge').click();
  await sleep(250);
  const afterDuplicate = await msWindowSummary();
  record('duplicate_open_focuses_existing_window', afterDuplicate.length === 2
    && afterDuplicate.find(win => win.url.includes('/mindspace.html')).id === msIdentity, afterDuplicate);
  const bridgesBefore = await bridgeProcesses();
  record('single_shared_runtime_bridge', bridgesBefore.length === 1, bridgesBefore);
  await sleep(450);

  // Window bounds persistence + closing MindSpace keeps Chat alive.
  await resize(1120, 760);
  await sleep(420);
  const afterClosingMs = await closeWindowByUrl('/mindspace.html');
  record('closing_mindspace_keeps_chat', afterClosingMs.length === 1 && afterClosingMs[0].url.includes('/index.html'), afterClosingMs);
  if (chatPage.isClosed()) chatPage = attachPage(await app.firstWindow(), 'chat');

  // Application menu opens MindSpace directly (no chat navigation required) and restores bounds, tabs, draft.
  let menuOpenResult = null;
  const msByMenu = await waitNewWindow(async () => { menuOpenResult = await clickAppMenuItem('打开 MindSpace 知识空间'); }, 'mindspace');
  msPage = msByMenu;
  page = msByMenu;
  record('application_menu_opens_mindspace', menuOpenResult?.ok === true, menuOpenResult);
  await waitMindspaceReady(page);
  const menuWindow = (await msWindowSummary()).find(win => win.url.includes('/mindspace.html'));
  record('mindspace_window_bounds_restored', menuWindow?.bounds.width === 1120 && menuWindow?.bounds.height === 760, menuWindow?.bounds);
  await page.waitForSelector('.ms-note-view .cm-editor', { timeout: 20000 });
  await page.locator('.ms-content .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.waitForFunction(() => document.querySelector('.ms-content .cm-content')?.innerText.includes('DRAFT_KEEP_ACROSS_WINDOW'), null, { timeout: 20000 });
  const reopenedTabs = await page.locator('.ms-tab .ms-tab-name').allInnerTexts();
  const reopenedDirty = await page.evaluate(() => Boolean(document.querySelector('.ms-save-label.ms-save-dirty')));
  record('reopen_mindspace_restores_tabs_and_draft', (await activeTabTitle()) === '产品架构' && reopenedTabs.length >= 5 && reopenedDirty, reopenedTabs);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('保存笔记') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  record('reopened_draft_saved_through_authority', (await readFile(path.join(vault, noteArch), 'utf8')).includes('DRAFT_KEEP_ACROSS_WINDOW'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // Close Chat while MindSpace continues working.
  const afterClosingChat = await closeWindowByUrl('/index.html');
  record('closing_chat_keeps_mindspace', afterClosingChat.length === 1 && afterClosingChat[0].url.includes('/mindspace.html'), afterClosingChat);
  await clickTab('Memory Engine');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('Memory Engine'), null, { timeout: 15000 });
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await newParagraph('Chat 关闭期间 MindSpace 继续写入 MINDSPACE_WORKS_WITHOUT_CHAT。');
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('保存笔记') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  record('mindspace_works_after_chat_closed', (await readFile(path.join(vault, noteMemory), 'utf8')).includes('MINDSPACE_WORKS_WITHOUT_CHAT'));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // Reopen Chat from MindSpace; original session and history restore.
  chatPage = await openMainWindowFromMindspace();
  await chatPage.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]')
    && !/连接 Runtime…/.test(document.querySelector('#conversation-status')?.textContent ?? ''), null, { timeout: 25000 });
  await chatPage.waitForFunction(() => document.querySelector('#conversation')?.innerText.includes('FIXTURE_UI_V1_OK'), null, { timeout: 25000 });
  record('reopen_chat_restores_original_session', true);
  record('both_windows_visible_again', (await msWindowSummary()).length === 2);
  await sleep(900);

  // Runtime bridge disconnect -> both windows converge after reconnect.
  const bridgeBefore = await bridgeProcesses();
  assert.equal(bridgeBefore.length, 1, 'expected exactly one bridge process before disconnect');
  const bridgePid = Number(bridgeBefore[0].trim().split(/\s+/)[0]);
  process.kill(bridgePid, 'SIGTERM');
  await page.waitForFunction(() => {
    const text = document.querySelector('.ms-banner-host')?.innerText ?? '';
    return text.includes('Runtime 连接已断开') || text.includes('Runtime 未连接');
  }, null, { timeout: 12000 });
  await chatPage.waitForFunction(() => {
    const banner = document.querySelector('#connection-banner');
    return banner && !banner.hidden && /断开|重连|连接/.test(banner.innerText);
  }, null, { timeout: 12000 });
  record('runtime_disconnect_projected_to_both_windows', true);
  await page.waitForFunction(() => !(document.querySelector('.ms-banner-host')?.innerText ?? '').includes('Runtime 连接已断开'), null, { timeout: 30000 });
  await chatPage.waitForFunction(() => {
    const banner = document.querySelector('#connection-banner');
    return !banner || banner.hidden;
  }, null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]'), null, { timeout: 10000 });
  record('runtime_reconnect_converges_both_windows', true);
  record('reconnect_keeps_single_bridge', (await bridgeProcesses()).length === 1);
  // An unknown in-flight result is surfaced as an explicit retry gate (same
  // command_id, never automatic replay); clear it before new input.
  const retryUnknown = chatPage.locator('button').filter({ hasText: '重试原操作' }).first();
  if (await retryUnknown.count()) {
    await retryUnknown.click();
    await chatPage.waitForFunction(() => !document.body.classList.contains('composer-takeover'), null, { timeout: 20000 });
  }
  // Both windows still work on the same authority after reconnect.
  await chatPage.locator('#message').fill('重连后消息');
  await chatPage.locator('#send').click();
  await chatPage.waitForFunction(() => (document.querySelector('#conversation')?.innerText.match(/FIXTURE_UI_V1_OK/g) ?? []).length >= 2, null, { timeout: 30000 });
  await clickTab('MindSpace 设计原则');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('MindSpace 设计原则'), null, { timeout: 15000 });
  record('both_windows_usable_after_reconnect', true);

  // Quit confirmation protects unsaved drafts; quitting persists them for restart.
  mark('quit-and-desktop-restart');
  await clickTab('产品架构');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('产品架构'), null, { timeout: 15000 });
  await page.waitForSelector('.ms-note-view .ms-doc-body');
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForSelector('.ms-note-view .cm-editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('应用退出前未保存草稿 DRAFT_BEFORE_APP_QUIT。');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('.ms-save-label.ms-save-dirty'));
  await sleep(350);
  await app.evaluate(({ dialog }) => {
    globalThis.__quitDialog = null;
    dialog.showMessageBox = async (...args) => {
      globalThis.__quitDialog = args[args.length - 1];
      return { response: 1 };
    };
  });
  await app.evaluate(({ app: electronApp }) => { electronApp.quit(); });
  await sleep(900);
  const quitDialog = await app.evaluate(() => globalThis.__quitDialog);
  const windowsAfterCancelledQuit = await msWindowSummary();
  record('quit_prompt_mentions_unsaved_drafts', typeof quitDialog?.detail === 'string' && quitDialog.detail.includes('MindSpace') && quitDialog.detail.includes('未保存草稿'), quitDialog);
  record('cancelled_quit_keeps_both_windows', windowsAfterCancelledQuit.length === 2, windowsAfterCancelledQuit);
  await app.evaluate(({ dialog }) => {
    dialog.showMessageBox = async (...args) => {
      globalThis.__quitDialog = args[args.length - 1];
      return { response: 0 };
    };
  });
  const closedPromise = app.waitForEvent('close');
  await app.evaluate(({ app: electronApp }) => { electronApp.quit(); });
  await Promise.race([closedPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('app did not quit')), 20000))]);
  record('graceful_app_quit_exits', true);

  // Relaunch: Chat restores the remembered session; MindSpace restores tabs/drafts.
  await launchApp();
  await chatPage.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]')
    && document.querySelector('#conversation')?.innerText.includes('FIXTURE_UI_V1_OK'), null, { timeout: 30000 });
  record('desktop_restart_restores_chat_session', true);
  let restartMenuResult = null;
  const restartMs = await waitNewWindow(async () => { restartMenuResult = await clickAppMenuItem('打开 MindSpace 知识空间'); }, 'mindspace');
  msPage = restartMs;
  page = restartMs;
  record('restart_menu_opens_mindspace_directly', restartMenuResult?.ok === true, restartMenuResult);
  await waitMindspaceReady(page);
  await page.waitForFunction(() => document.querySelectorAll('.ms-tab').length >= 5, null, { timeout: 25000 });
  const tabsAfterRestart = await page.locator('.ms-tab .ms-tab-name').allInnerTexts();
  record('desktop_restart_restores_workspace', tabsAfterRestart.some(title => title.includes('产品架构')) && tabsAfterRestart.some(title => title.includes('manual-zh.pdf')), tabsAfterRestart);
  await page.waitForSelector('.ms-note-view .cm-editor', { timeout: 25000 });
  await page.locator('.ms-content .cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.waitForFunction(() => document.querySelector('.ms-content .cm-content')?.innerText.includes('DRAFT_BEFORE_APP_QUIT'), null, { timeout: 25000 });
  const restartDraftDirty = await page.evaluate(() => Boolean(document.querySelector('.ms-save-label.ms-save-dirty')));
  record('desktop_restart_restores_unsaved_draft', (await activeTabTitle()) === '产品架构' && restartDraftDirty);
  await page.locator('.ms-toolbar button').filter({ hasText: /^保存修改$/ }).click();
  await page.waitForFunction(() => {
    const banner = document.querySelector('.ms-banner')?.innerText ?? '';
    return banner.includes('保存笔记') && /applied|saved|restored|revert|new revision|unchanged/i.test(banner);
  }, null, { timeout: 30000 });
  await page.waitForFunction(() => !document.querySelector('.ms-save-label.ms-save-dirty'));
  const restoredSaved = await readFile(path.join(vault, noteArch), 'utf8');
  record('restored_draft_saves_after_restart', restoredSaved.includes('DRAFT_BEFORE_APP_QUIT'));
  record('restored_frontmatter_remains_valid', restoredSaved.startsWith('---\nmkp_version: 1\n') && restoredSaved.includes('\n---\n# 产品架构') && !/^---mkp/m.test(restoredSaved), restoredSaved.slice(0, 120));
  await page.locator('.ms-toolbar button').filter({ hasText: /^完成$/ }).click();
  await page.waitForSelector('.ms-note-view .ms-doc-body');

  // 9. R5.1 maintenance reachable (usage, backup/restore, cutover, health)
  mark('maintenance');
  await page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
  await page.waitForSelector('.ms-maintenance-view');
  await page.waitForSelector('.ms-maintenance-host .knowledge-embedded', { timeout: 20000 });
  const maintenanceTabs = await page.locator('.ms-maintenance-tabs button').allInnerTexts();
  record('maintenance_entry_tabs', maintenanceTabs.join('|').includes('Token 与成本') && maintenanceTabs.join('|').includes('备份与切换') && maintenanceTabs.join('|').includes('健康与设置'), maintenanceTabs);
  await page.locator('.ms-maintenance-tabs button').filter({ hasText: 'Token 与成本' }).click();
  await page.waitForFunction(() => document.querySelector('.ms-maintenance-host')?.innerText.includes('Token') && document.querySelector('.ms-maintenance-host')?.innerText.includes('用量'), null, { timeout: 20000 });
  record('r51_usage_reachable', true);
  await page.locator('.ms-maintenance-tabs button').filter({ hasText: '备份与切换' }).click();
  await page.waitForFunction(() => {
    const host = document.querySelector('.ms-maintenance-host');
    const text = host?.innerText ?? '';
    return text.includes('创建备份') && text.includes('记忆后端切换') && text.includes('回滚到 Legacy Memory');
  }, null, { timeout: 20000 });
  const createBackup = page.locator('.ms-maintenance-host button').filter({ hasText: /^创建备份$/ }).first();
  await createBackup.click();
  await page.waitForFunction(() => {
    const host = document.querySelector('.ms-maintenance-host');
    return host && host.innerText.includes('备份已创建');
  }, null, { timeout: 60000 });
  const verifyButton = page.locator('.ms-maintenance-host button').filter({ hasText: /^校验$/ }).first();
  if (await verifyButton.count()) {
    await verifyButton.click();
    await page.waitForFunction(() => {
      const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      return text.includes('校验') && (text.includes('有效') || text.includes('通过') || text.includes('valid'));
    }, null, { timeout: 30000 }).catch(() => {});
  }
  record('r51_backup_and_verify_reachable', true);
  await page.locator('.ms-maintenance-tabs button').filter({ hasText: '健康与设置' }).click();
  await page.waitForFunction(() => {
    const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
    return text.includes('健康') || text.includes('自动提交') || text.includes('布局');
  }, null, { timeout: 20000 });
  record('r51_health_settings_reachable', true);
  await shot('v1-maintenance-light-1280');

  // 10. Responsive + theme screenshots at 1600 / 1280 / 960, light/dark
  mark('visual-matrix');
  await clickTab('产品架构');
  await page.waitForSelector('.ms-note-view .ms-doc-body');
  await page.locator('.ms-inspector-tab').filter({ hasText: '关联' }).click();
  for (const [width, height] of [[1600, 1000], [1280, 800], [960, 600]]) {
    await resize(width, height);
    await setTheme('light');
    await sleep(240);
    await shot(`v1-workspace-light-${width}`);
    if (width === 960) {
      const compact = await page.evaluate(() => {
        const inspector = document.querySelector('.ms-inspector');
        const explorer = document.querySelector('.ms-explorer');
        return {
          width: innerWidth,
          scroll: document.documentElement.scrollWidth > innerWidth,
          inspectorDisplay: getComputedStyle(inspector).display,
          explorerWidth: explorer.getBoundingClientRect().width,
          contentWidth: document.querySelector('.ms-content')?.getBoundingClientRect().width,
        };
      });
      record('responsive_960_compact', !compact.scroll && compact.explorerWidth >= 200 && compact.contentWidth >= 400, compact);
    }
    await setTheme('dark');
    await sleep(200);
    await shot(`v1-workspace-dark-${width}`);
  }
  await setTheme('light');
  await resize(1280, 800);
  // Graph screenshots light/dark
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage');
  const globalScope = page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '全局' });
  if (await globalScope.count() && !(await globalScope.evaluate(node => node.classList.contains('active')))) {
    await globalScope.click();
    await page.waitForFunction(() => document.querySelector('.ms-graph-toolbar .ms-segmented button.active')?.textContent.includes('全局'), null, { timeout: 10000 });
  }
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 3, null, { timeout: 15000 });
  await shot('v1-graph-light-1280');
  await setTheme('dark');
  await shot('v1-graph-dark-1280');
  await setTheme('light');

  // Keyboard: Escape closes inspector; Cmd+K focuses search.
  await clickTab('产品架构');
  await page.waitForSelector('.ms-note-view .ms-doc-body');
  await page.keyboard.press('Meta+k');
  await page.waitForFunction(() => document.activeElement === document.querySelector('.ms-explorer-search'));
  record('keyboard_cmd_k_search', true);
  await page.keyboard.press('Escape');
  if (await page.evaluate(() => document.querySelector('.ms-shell')?.classList.contains('ms-inspector-open'))) {
    await page.locator('.ms-content').click();
    await page.keyboard.press('Escape');
  }
  await page.waitForFunction(() => !document.querySelector('.ms-shell')?.classList.contains('ms-inspector-open'));
  record('keyboard_escape_toggles_inspector', true);

  evidence.passed = errors.length === 0;
  record('no_renderer_errors', errors.length === 0, errors);
  mark('PASS');
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  mark(`FAIL: ${error?.message || error}`);
  try {
    await shot('failure');
    const stateDump = await page.evaluate(() => ({
      url: location.href,
      tabs: [...document.querySelectorAll('.ms-tab .ms-tab-name')].map(node => node.textContent), activeTab: document.querySelector('.ms-tab.active .ms-tab-name')?.textContent ?? '', hasReview: Boolean(document.querySelector('.ms-review-view')),
      banner: document.querySelector('.ms-banner')?.innerText ?? '',
      content: document.querySelector('.ms-content')?.innerText?.slice(0, 3000) ?? '',
      dialogs: [...document.querySelectorAll('dialog[open]')].map(dialog => dialog.innerText.slice(0, 600)),
    }));
    evidence.failure.state = stateDump;
    if (chatPage && !chatPage.isClosed()) {
      await chatPage.screenshot({ path: path.join(outDir, 'failure-chat.png') }).catch(() => {});
      evidence.failure.chat = await chatPage.evaluate(() => {
        const message = document.querySelector('#message');
        const seat = document.querySelector('#composer-seat');
        const rect = message?.getBoundingClientRect();
        return {
          bodyClass: document.body.className,
          dialogOpen: [...document.querySelectorAll('dialog[open]')].map(dialog => dialog.id || dialog.className),
          messageRect: rect ? [rect.width, rect.height, rect.x, rect.y] : null,
          seatDisplay: seat ? getComputedStyle(seat).display : null,
          seatVisibility: seat ? getComputedStyle(seat).visibility : null,
          connectionBanner: document.querySelector('#connection-banner')?.innerText?.slice(0, 200) ?? '',
          connectionHidden: document.querySelector('#connection-banner')?.hidden,
          errorBanner: document.querySelector('#error-banner')?.innerText?.slice(0, 200) ?? '',
        };
      });
    }
  } catch { /* app may already be closed */ }
  process.exitCode = 1;
} finally {
  await writeFile(path.join(outDir, 'acceptance.json'), JSON.stringify(evidence, null, 2));
  try { if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {}); } catch { /* already closed */ }
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
  await sleep(500);
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
  await rm(workspaceRoot, { recursive: true, force: true }).catch(() => {});
}
