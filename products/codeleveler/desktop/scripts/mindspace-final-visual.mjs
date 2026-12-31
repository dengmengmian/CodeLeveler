// MindSpace UI V1 final visual matrix: real Electron + shared bridge + real
// Runtime on one controlled dataset. Captures the four user-facing groups
// (Markdown read/edit, PDF reader + OCR comparison, graph, AI review +
// related context) in light/dark at 1280x800, 960x600 and 1600x1000, and
// records layout/overflow measurements plus an offline gallery.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const fixtures = path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_FINAL_VISUAL_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1/evidence/final-visual');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };
// The scanned page is a synthetic, rebuildable fixture (image-only PDF). It is
// not assumed to survive docs/dev cleanup; regenerate deterministically when
// missing so the visual/OCR acceptance never depends on an old gitignored file.
const scannedFixture = path.join(fixtures, 'scanned.pdf');
if (!(await exists(scannedFixture))) {
  const generated = spawnSync('python3', [path.join(scriptDir, 'gen-mindspace-scanned-fixture.py')], {
    encoding: 'utf8',
  });
  assert.equal(generated.status, 0, `scanned.pdf fixture generation failed: ${generated.stderr}`);
}

const evidence = {
  scope: 'real Electron + shared bridge + real Runtime + isolated HOME/Vault/workspace + test-only SSE provider; one controlled dataset for all groups',
  passed: false, checks: [], screenshots: [], errors: [], layout: {}, groups: {},
};
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
};

let organizerPlan = null;
let organizerCalls = 0;
let visionCalls = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const reply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'visual-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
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
    const items = (typeof plan === 'function' ? plan(observation.observation_id, payload) : plan) ?? [{ decision: 'noop', reason: 'visual fixture no-op', evidence: ['__OBS__'] }];
    for (const item of items) {
      if (!item.evidence?.length) item.evidence = [observation.observation_id];
      item.evidence = item.evidence.map(id => id === '__OBS__' ? observation.observation_id : id);
    }
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_organizer', type: 'function', function: { name: 'record_mindspace_proposals', arguments: JSON.stringify({ items }) } }] });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    visionCalls += 1;
    reply({
      role: 'assistant', content: null,
      tool_calls: [{ id: 'call_visual', type: 'function', function: {
        name: 'record_visual_analysis',
        arguments: JSON.stringify({
          visible_text: 'ALPHA_R4_PDF 部署窗口 2026 年生效', has_readable_text: true,
          text_regions: ['ALPHA_R4_PDF 部署窗口 2026 年生效'], visual_description: '文档扫描页，包含部署窗口与生效时间。',
          elements: [{ kind: 'text', label: 'ALPHA_R4_PDF', detail: '部署窗口代号' }],
          interpretations: [], unknowns: [], unreadable_regions: [],
        }),
      } }],
    });
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'visual-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'VISUAL_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'visual-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

function cli(fixture, args) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 30000 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}`);
  return out.stdout;
}

async function makeFixture() {
  const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-final-visual-'));
  const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-final-visual-work-')));
  const home = path.join(temporary, 'home');
  const workspace = path.join(workspaceRoot, 'workspace');
  const vault = path.join(home, 'mindspace', 'vault');
  const state = path.join(home, 'mindspace', 'state');
  const profile = path.join(temporary, 'profile');
  await mkdir(home, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await mkdir(path.join(workspace, 'src'), { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), '# MindSpace UI V1 visual workspace\n\nControlled visual acceptance dataset.\n');
  await writeFile(path.join(workspace, 'src', 'runtime.ts'), 'export const runtime = "MindSpace";\n');
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.']);
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
  const env = { ...process.env, LEVELER_HOME: home };
  const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', '视觉验收空间', '--json'], { env, encoding: 'utf8', timeout: 30000 });
  assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
  const spaceId = JSON.parse(init.stdout).space_id;
  await mkdir(path.join(vault, '00-Inbox'), { recursive: true });
  await mkdir(path.join(vault, '01-Projects', 'CodeLeveler'), { recursive: true });
  await mkdir(path.join(vault, '03-Knowledge'), { recursive: true });
  await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', '产品架构.md'), `# 产品架构

CodeLeveler 是 **Agent Runtime**。它把模型理解、任务生命周期、工具执行与持久化事实放在同一条可验证的链路上。

## 设计目标

- **Reliability**：执行、状态与证据始终与事实一致。
- **Continuity**：对话、任务、上下文与知识自然衔接。
- **Autonomy**：模型自主理解、规划并按需恢复异常。
- **Efficiency**：在安全与上下文完整的前提下减少无效消耗。

## 运行链路

Capture → Dream → Proposal → Approval → Commit。知识不会绕过审批写入 Vault。

参见 [[Memory Engine]]、[[MindSpace 设计原则]] 与 [[资料阅读器规范]]。
`);
  await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', 'Memory Engine.md'), `# Memory Engine

Memory Engine 负责 Capture、Dream 与有界 Recall。每条持久记忆都保留来源与证据等级。

关联 [[产品架构]] 与 [[资料阅读器规范]]。
`);
  await writeFile(path.join(vault, '03-Knowledge', 'MindSpace 设计原则.md'), `# MindSpace 设计原则

1. 编辑器与阅读区是主内容，AI 不抢控制权。
2. 证据始终可见，模型派生结果明确标注 model_derived。
3. 一次审批绑定一个明确动作，结果未知时不自动重放。

关联 [[产品架构]]。
`);
  await writeFile(path.join(vault, '03-Knowledge', '资料阅读器规范.md'), `# 资料阅读器规范

- PDF 在应用内由 PDF.js 渲染，支持页码、缩放与来源对照。
- 图片、DOCX、TXT 均在内部阅读，不跳出应用。
- OCR 结果为模型识别，需用户显式同意上传页面图片。

关联 [[MindSpace 设计原则]] 与 [[产品架构]]。
`);
  await writeFile(path.join(vault, '00-Inbox', '欢迎使用 MindSpace.md'), '# 欢迎使用 MindSpace\n\n- 浏览项目与知识\n- 使用 CodeMirror 6 写笔记\n- 在应用内阅读真实 PDF、图片、DOCX 与 TXT\n- 在审核中心批准或拒绝 AI 提案\n');
  await mkdir(path.join(vault, '50-Custom'), { recursive: true });
  await writeFile(path.join(vault, '50-Custom', '自定义笔记.md'), '# 自定义笔记\n\n用户自定义目录正常显示，不进入重复导航。\n');
  const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 60000 });
  assert.equal(reconcile.status, 0, `reconcile failed: ${reconcile.stderr}`);
  for (const file of ['manual-zh.pdf', 'scanned.pdf', 'diagram.png']) {
    const imported = spawnSync(binary, ['mindspace', 'assets', 'import', path.join(fixtures, file), '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
    const parsedImport = JSON.parse(imported.stdout || '{}');
    const importedId = parsedImport.outcome?.asset?.asset_id ?? parsedImport.asset_id;
    assert.ok(imported.status === 0 || (file === 'scanned.pdf' && imported.status === 2 && importedId),
      `asset import ${file} failed: status=${imported.status} ${imported.stderr} ${imported.stdout?.slice(0, 200)}`);
  }
  const assetDir = path.join(temporary, 'visual-assets');
  await mkdir(assetDir, { recursive: true });
  for (const file of ['visual-a.txt', 'visual-b.txt', 'visual-c.txt']) {
    const full = path.join(assetDir, file);
    await writeFile(full, `视觉验收观察 ${file} VISUAL_FIXTURE_TOKEN：部署窗口 ALPHA_R4_PDF 在 2026 年生效。\n`);
    const out = spawnSync(binary, ['mindspace', 'assets', 'import', full, '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
    assert.equal(out.status, 0, `visual asset import ${file} failed: ${out.stderr}`);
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
  const nodes = JSON.parse(cli({ env }, ['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']));
  const archNode = nodes.find(node => node.path === '01-Projects/CodeLeveler/产品架构.md');
  const memoryNode = nodes.find(node => node.path === '01-Projects/CodeLeveler/Memory Engine.md');
  assert.ok(archNode && memoryNode, 'visual fixture nodes missing');
  return { temporary, workspaceRoot, home, workspace, vault, state, profile, spaceId, archNode, memoryNode, env: { ...env, LEVELER_BINARY: binary } };
}

async function setWindowSize(fixture, width, height) {
  await fixture.app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await fixture.page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  await sleep(140);
}

async function setTheme(fixture, mode) {
  const current = await fixture.page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await fixture.page.getByRole('button', { name: label }).click();
  await fixture.page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(140);
}

async function shot(fixture, name) {
  await fixture.page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 3000 }).catch(() => {});
  await sleep(70);
  const file = path.join(outDir, `${name}.png`);
  await fixture.page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}

const GRID = [
  { width: 1280, height: 800, theme: 'light' },
  { width: 1280, height: 800, theme: 'dark' },
  { width: 960, height: 600, theme: 'light' },
  { width: 960, height: 600, theme: 'dark' },
  { width: 1600, height: 1000, theme: 'light' },
  { width: 1600, height: 1000, theme: 'dark' },
];

async function measureLayout(fixture) {
  return fixture.page.evaluate(() => {
    const rect = selector => {
      const node = document.querySelector(selector);
      if (!node) return null;
      const box = node.getBoundingClientRect();
      return { x: Math.round(box.x), y: Math.round(box.y), width: Math.round(box.width), height: Math.round(box.height) };
    };
    return {
      viewport: { width: innerWidth, height: innerHeight, scrollWidth: document.documentElement.scrollWidth },
      content: (() => { const node = document.querySelector('.ms-content'); return node ? { scrollWidth: node.scrollWidth, clientWidth: node.clientWidth, scrollHeight: node.scrollHeight, clientHeight: node.clientHeight } : null; })(),
      shell: rect('.ms-shell'), rail: rect('.ms-rail'), explorer: rect('.ms-explorer'), workspace: rect('.ms-workspace'),
      inspector: rect('.ms-inspector'), editor: rect('.ms-editor-host'), noteBody: rect('.ms-doc-body'),
      pdfStage: rect('.ms-pdf-stage'), pdfMain: rect('.ms-pdf-main'), ocrPanel: rect('.ms-ocr-panel'),
      graphToolbar: rect('.ms-graph-toolbar'), graphStage: rect('.ms-graph-stage'), graphFooter: rect('.ms-graph-footer'),
      graphNodes: document.querySelectorAll('.ms-gnode').length, graphEdges: document.querySelectorAll('.ms-gedge').length,
      tabs: document.querySelectorAll('.ms-tab').length,
      tabBarOverflow: (() => { const node = document.querySelector('.ms-tabs'); return node ? node.scrollWidth > node.clientWidth + 1 : false; })(),
      activeTab: document.querySelector('.ms-tab.active .ms-tab-name')?.textContent ?? '',
      theme: document.documentElement.dataset.theme,
    };
  });
}

async function clearBanners(fixture) {
  await fixture.page.evaluate(async () => {
    for (let guard = 0; guard < 6; guard += 1) {
      const close = document.querySelector('.ms-banner-close');
      if (!close) break;
      close.click();
      await new Promise(resolve => setTimeout(resolve, 45));
    }
  });
  await sleep(80);
}

async function captureGrid(fixture, prefix) {
  const samples = [];
  for (const cell of GRID) {
    await setTheme(fixture, cell.theme);
    await setWindowSize(fixture, cell.width, cell.height);
    const name = `${prefix}-${cell.theme}-${cell.width}`;
    await shot(fixture, name);
    samples.push({ name, width: cell.width, height: cell.height, ...(await measureLayout(fixture)) });
  }
  return samples;
}

function overflowSafe(sample) {
  return sample.viewport.scrollWidth <= sample.viewport.width + 1
    && (!sample.content || sample.content.scrollWidth <= sample.content.clientWidth + 1);
}

async function launchFixture(fixture) {
  const env = { ...fixture.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' };
  delete env.LEVELER_DESKTOP_EXE;
  fixture.app = await electron.launch(desktopLaunchOptions({ root, profile: fixture.profile, env }));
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
  await fixture.chat.locator('#message').fill('visual probe');
  await fixture.chat.locator('#send').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('VISUAL_OK'), null, { timeout: 30000 });
  const windowPromise = fixture.app.waitForEvent('window');
  await fixture.chat.locator('#nav-knowledge').click();
  fixture.page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  fixture.page.setDefaultTimeout(30000);
  fixture.page.on('pageerror', error => evidence.errors.push(`mindspace pageerror: ${error.message}`));
  fixture.page.on('console', msg => { if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning/.test(msg.text())) evidence.errors.push(`mindspace console: ${msg.text()}`); });
  await fixture.page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await fixture.page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 20000 });
  await setWindowSize(fixture, 1280, 800);
}

async function openAssetBySearch(fixture, term) {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="知识空间工作区"]').click();
  await page.waitForSelector('.ms-explorer-search');
  await page.locator('.ms-explorer-search').fill(term);
  await page.waitForFunction(text => [...document.querySelectorAll('.ms-search-row[data-asset-id]')].some(row => row.textContent.includes(text)), term, { timeout: 20000 });
  await page.locator('.ms-search-row[data-asset-id]').filter({ hasText: term }).first().click();
  await page.waitForFunction(text => document.querySelector('.ms-asset-title')?.textContent.includes(text), term, { timeout: 30000 });
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && !root.querySelector('.ms-state.ms-loading');
  }, null, { timeout: 30000 });
  await page.locator('.ms-explorer-search').fill('');
  await page.waitForFunction(() => document.querySelector('.ms-explorer-scroll')?.innerText.includes('工作区'), null, { timeout: 15000 });
}

async function openNoteBySearch(fixture, term) {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label="知识空间工作区"]').click();
  await page.waitForSelector('.ms-explorer-search');
  await page.locator('.ms-explorer-search').fill(term);
  await page.waitForFunction(text => [...document.querySelectorAll('.ms-search-row[data-node-id]')].some(row => row.textContent.includes(text)), term, { timeout: 20000 });
  await page.locator('.ms-search-row[data-node-id]').filter({ hasText: term }).first().click();
  await page.waitForFunction(text => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes(text), term, { timeout: 30000 });
  await page.waitForFunction(() => !document.querySelector('.ms-note-view .ms-state.ms-loading'), null, { timeout: 20000 });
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

async function pruneTabs(fixture, keepSubstrings = []) {
  await fixture.page.evaluate(async keep => {
    for (let guard = 0; guard < 40; guard += 1) {
      const tabs = [...document.querySelectorAll('.ms-tab')];
      const target = tabs.find(tab => !tab.classList.contains('active')
        && !keep.some(key => (tab.querySelector('.ms-tab-name')?.textContent ?? '').includes(key)));
      if (!target) break;
      target.querySelector('.ms-tab-close')?.click();
      await new Promise(resolve => setTimeout(resolve, 40));
    }
  }, keepSubstrings);
  await sleep(120);
}

async function openProposals(fixture, filter = 'all', mode = 'AI 提案') {
  const page = fixture.page;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await page.waitForSelector('.ms-review-view');
  await page.locator('.ms-review-mode button').filter({ hasText: mode }).click();
  await page.waitForFunction(expected => document.querySelector('.ms-review-mode button[aria-selected="true"]')?.textContent.includes(expected), mode);
  const select = page.locator('.ms-review-filters select');
  await select.selectOption(filter);
  await page.waitForFunction(value => document.querySelector('.ms-review-filters select')?.value === value, filter);
}

async function selectReviewRow(fixture, text, status = null) {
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

let fixture = null;
try {
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  fixture = await makeFixture();
  evidence.space_id = fixture.spaceId;
  await launchFixture(fixture);
  const page = fixture.page;

  // Controlled review/context records: one applied create_new + relation, one conflict
  // attention item, and one pending proposal for the review screenshot.
  organizerPlan = () => [
    { decision: 'create_new', category: 'knowledge', title: '部署验收结论', filename: '视觉验收-部署结论', content: '根据导入资料，部署窗口 ALPHA_R4_PDF 在 2026 年生效。', evidence: ['__OBS__'] },
    { decision: 'propose_relation', from_node_id: fixture.archNode.node_id, to_node_id: fixture.memoryNode.node_id, relation_type: 'supports', evidence: ['__OBS__'] },
  ];
  await proposeFromAsset(fixture, 'visual-a.txt');
  await openProposals(fixture, 'pending');
  await selectReviewRow(fixture, '视觉验收-部署结论', '待确认');
  await clickReviewButton(fixture, '批准');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已批准待应用'), null, { timeout: 20000 });
  await clickReviewButton(fixture, '提交应用');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已应用'), null, { timeout: 30000 });
  await openProposals(fixture, 'pending');
  await selectReviewRow(fixture, '新增关系', '待确认');
  await clickReviewButton(fixture, '批准');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已批准待应用'), null, { timeout: 20000 });
  await clickReviewButton(fixture, '提交应用');
  await page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已应用'), null, { timeout: 30000 });

  organizerPlan = () => [{ decision: 'conflict', node_id: fixture.archNode.node_id, reason: '资料中的部署时间与已验证知识冲突，需要人工确认', evidence: ['__OBS__'] }];
  await proposeFromAsset(fixture, 'visual-b.txt');
  const issues = JSON.parse(cli(fixture, ['mindspace', 'issues', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json']));
  const appliedProposals = JSON.parse(cli(fixture, ['mindspace', 'proposals', 'list', '--status', 'applied', '--vault', fixture.vault, '--state', fixture.state, '--json']));
  record('visual_dataset_real_relation_and_issue',
    Array.isArray(issues) && issues.some(issue => String(issue.reason ?? '').includes('部署时间'))
      && Array.isArray(appliedProposals) && appliedProposals.some(item => JSON.stringify(item).includes('create_relation')),
    { issues: issues.length, applied: appliedProposals.map(item => item.kind ?? item.proposal_id) });

  organizerPlan = () => [{ decision: 'propose_relation', from_node_id: fixture.memoryNode.node_id, to_node_id: fixture.archNode.node_id, relation_type: 'depends_on', evidence: ['__OBS__'] }];
  await proposeFromAsset(fixture, 'visual-c.txt');

  // 1. Markdown reading + editing.
  await openNoteBySearch(fixture, '产品架构');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-body')?.innerText.includes('Agent Runtime'), null, { timeout: 20000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-inspector .ms-panel-item').length > 0, null, { timeout: 20000 });
  await pruneTabs(fixture, ['知识首页']);
  await clearBanners(fixture);
  const readGroup = await captureGrid(fixture, 'markdown-read');
  evidence.groups.markdown_read = readGroup;
  const read1280 = readGroup.find(item => item.width === 1280 && item.theme === 'light');
  record('visual_markdown_overflow_free_all_sizes', readGroup.every(overflowSafe), readGroup.map(item => ({ name: item.name, viewport: item.viewport, content: item.content })));
  record('visual_inspector_balanced_1280', read1280.inspector.width <= 330 && read1280.workspace.width >= 520, { workspace: read1280.workspace, inspector: read1280.inspector });
  const read960 = readGroup.find(item => item.width === 960 && item.theme === 'light');
  record('visual_960_layout_usable', read960.workspace.width >= 600 && read960.inspector.width === 0 && read960.viewport.scrollWidth <= 961, { workspace: read960.workspace, inspector: read960.inspector });
  const editButtons = await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).count();
  const refreshButtons = await page.locator('.ms-toolbar button').filter({ hasText: /刷新/ }).count();
  record('visual_no_duplicate_actions', editButtons === 1 && refreshButtons === 0, { editButtons, refreshButtons });

  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  await page.locator('.ms-toolbar button').filter({ hasText: /^编辑$/ }).click();
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-content .cm-content')) && document.querySelector('.ms-editor-host')?.dataset.nodeId, null, { timeout: 15000 });
  await page.waitForFunction(() => document.querySelector('.cm-content')?.innerText.includes('CodeLeveler 是') && document.querySelector('.ms-doc-title')?.innerText.includes('产品架构'), null, { timeout: 10000 });
  await page.evaluate(() => {
    const lines = [...document.querySelectorAll('.cm-content .cm-line')];
    const target = lines.find(line => line.textContent.includes('CodeLeveler 是')) ?? lines.find(line => line.textContent.includes('# 产品架构'));
    target?.scrollIntoView({ block: 'start' });
    const scroller = document.querySelector('.cm-scroller');
    if (scroller) scroller.scrollTop = Math.max(0, scroller.scrollTop - 24);
  });
  await sleep(160);
  await pruneTabs(fixture, ['知识首页']);
  await clearBanners(fixture);
  const editGroup = await captureGrid(fixture, 'markdown-edit');
  evidence.groups.markdown_edit = editGroup;
  const edit1280 = editGroup.find(item => item.width === 1280 && item.theme === 'light');
  record('visual_editor_primary_content', edit1280.editor.width >= 520 && editGroup.every(overflowSafe), {
    editor: edit1280.editor, workspace: edit1280.workspace, inspector: edit1280.inspector,
  });
  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  // The note toolbar uses a mode switch (阅读 / 编辑 / 源码) instead of a
  // legacy “完成” button; returning to read mode must show the rendered body.
  await page.locator('.ms-mode-switch .ms-mode-btn').filter({ hasText: /^阅读$/ }).click();
  await page.waitForFunction(() => !document.querySelector('.cm-content') && document.querySelector('.ms-note-view .ms-doc-body'), null, { timeout: 15000 });

  // 2. PDF internal reader + OCR comparison.
  await openAssetBySearch(fixture, 'scanned.pdf');
  await page.waitForSelector('.ms-pdf-stage canvas', { timeout: 30000 });
  const ocrPanelBefore = await page.locator('.ms-ocr-panel').isVisible().catch(() => false);
  await pruneTabs(fixture, ['知识首页']);
  await clearBanners(fixture);
  const pdfReaderGroup = await captureGrid(fixture, 'pdf-reader');
  evidence.groups.pdf_reader = pdfReaderGroup;
  const pdf1280 = pdfReaderGroup.find(item => item.width === 1280 && item.theme === 'light');
  record('visual_pdf_default_focus_area', !ocrPanelBefore && pdf1280.pdfStage.width >= 520 && pdf1280.pdfStage.height >= 420 && pdfReaderGroup.every(overflowSafe), {
    ocrPanelBefore, pdfStage: pdf1280.pdfStage, pdfMain: pdf1280.pdfMain,
  });

  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  await page.locator('.ms-asset-split .ms-compare-toggle').click();
  await page.waitForSelector('.ms-ocr-panel');
  await page.getByRole('button', { name: 'OCR 文字提取', exact: true }).click();
  const consent = page.locator('dialog.confirm-modal');
  await consent.waitFor({ state: 'visible', timeout: 20000 });
  await consent.getByRole('button', { name: '确认发送', exact: true }).click();
  await page.waitForFunction(() => {
    const row = document.querySelector('.ms-visual-row');
    return row && row.dataset.status === 'completed' && (row.innerText.includes('ALPHA_R4_PDF') || row.innerText.includes('OCR'));
  }, null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('.ms-pdf-stage canvas')?.classList.contains('ms-loading'), null, { timeout: 15000 }).catch(() => {});
  await sleep(300);
  await pruneTabs(fixture, ['知识首页']);
  await clearBanners(fixture);
  const pdfOcrGroup = await captureGrid(fixture, 'pdf-ocr');
  evidence.groups.pdf_ocr = pdfOcrGroup;
  const ocr1280 = pdfOcrGroup.find(item => item.width === 1280 && item.theme === 'light');
  const ocrRowText = await page.locator('.ms-visual-row').first().innerText();
  record('visual_pdf_ocr_comparison_visible',
    ocrPanelBefore === false && ocr1280.ocrPanel?.width >= 220 && ocrRowText.includes('model_derived')
      && ocrRowText.includes('已完成') && pdfOcrGroup.every(overflowSafe),
    { ocrPanel: ocr1280.ocrPanel, ocrRow: ocrRowText.slice(0, 200) });

  // 3. Knowledge graph.
  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 30000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length >= 4 && document.querySelectorAll('.ms-gedge').length >= 1, null, { timeout: 20000 });
  await sleep(200);
  await pruneTabs(fixture, ['知识首页']);
  await clearBanners(fixture);
  const graphGroup = await captureGrid(fixture, 'graph');
  evidence.groups.graph = graphGroup;
  const graph1280 = graphGroup.find(item => item.width === 1280 && item.theme === 'light');
  const controlsOverlap = graph1280.graphToolbar && graph1280.graphStage
    ? graph1280.graphToolbar.y + graph1280.graphToolbar.height <= graph1280.graphStage.y + 1
    : false;
  const railOrder = await page.evaluate(() => {
    const items = [...document.querySelectorAll('.ms-rail-items .ms-rail-btn')];
    const labels = items.map(item => item.getAttribute('aria-label') ?? '');
    return { labels, graphIndex: labels.findIndex(label => label.includes('知识图谱')), workspaceIndex: labels.findIndex(label => label === '知识空间工作区') };
  });
  record('visual_graph_controls_do_not_cover_nodes',
    controlsOverlap && graphGroup.every(overflowSafe) && graph1280.graphNodes >= 4 && graph1280.graphNodes <= 240,
    { toolbar: graph1280.graphToolbar, stage: graph1280.graphStage, graphNodes: graph1280.graphNodes, graphEdges: graph1280.graphEdges });
  record('visual_graph_rail_below_workspace', railOrder.graphIndex > railOrder.workspaceIndex && railOrder.workspaceIndex >= 0, railOrder);

  // 4. AI review + related context.
  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  await openNoteBySearch(fixture, '产品架构');
  await openProposals(fixture, 'pending');
  await selectReviewRow(fixture, '新增关系', '待确认');
  await pruneTabs(fixture, ['知识首页', '产品架构']);
  await sleep(200);
  const reviewGroup = await captureGrid(fixture, 'review-context');
  evidence.groups.review_context = reviewGroup;
  const review1280 = reviewGroup.find(item => item.width === 1280 && item.theme === 'light');
  const reviewInfo = await page.evaluate(() => ({
    detailFull: document.querySelector('.ms-review-detail')?.innerText ?? '',
    detail: (document.querySelector('.ms-review-detail')?.innerText ?? '').slice(0, 260),
    techCollapsed: !document.querySelector('.ms-review-detail .ms-review-tech')?.hasAttribute('open'),
    refreshButtons: [...document.querySelectorAll('.ms-review-view button')].filter(button => /刷新/.test(button.textContent ?? '')).length,
    approveButtons: [...document.querySelectorAll('.ms-review-detail button')].filter(button => /^批准$/.test((button.textContent ?? '').trim())).length,
    inspectorText: (document.querySelector('.ms-inspector')?.innerText ?? '').slice(0, 120),
    tabs: document.querySelectorAll('.ms-tab').length,
    approveVisible: (() => {
      const button = [...document.querySelectorAll('.ms-review-detail button')].find(item => /^批准$/.test((item.textContent ?? '').trim()));
      if (!button) return false;
      const box = button.getBoundingClientRect();
      return box.top >= 0 && box.bottom <= innerHeight;
    })(),
  }));
  record('visual_review_concise_with_related_context',
    reviewInfo.detailFull.includes('visual-c.txt') && reviewInfo.detailFull.includes('证据')
      && reviewInfo.techCollapsed
      && reviewInfo.refreshButtons === 0 && reviewInfo.approveButtons === 1
      && reviewInfo.inspectorText.includes('审核中心') && reviewGroup.every(overflowSafe),
    { detail: reviewInfo.detail, techCollapsed: reviewInfo.techCollapsed, refreshButtons: reviewInfo.refreshButtons, approveButtons: reviewInfo.approveButtons, inspectorText: reviewInfo.inspectorText });
  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  const scrollInfo = await page.evaluate(() => {
    const main = document.querySelector('.ms-review-main');
    const content = document.querySelector('.ms-content');
    if (main) main.scrollTop = main.scrollHeight;
    if (content) content.scrollTop = content.scrollHeight;
    return {
      main: main ? { scrollTop: main.scrollTop, scrollHeight: main.scrollHeight, clientHeight: main.clientHeight } : null,
      content: content ? { scrollTop: content.scrollTop, scrollHeight: content.scrollHeight, clientHeight: content.clientHeight } : null,
    };
  });
  // Cross a review poll tick (5s) so an unchanged list refresh cannot silently reset scroll.
  await sleep(5300);
  const actionsGeometry = await page.evaluate(() => {
    const button = [...document.querySelectorAll('.ms-review-detail button')].find(item => /^批准$/.test((item.textContent ?? '').trim()));
    const main = document.querySelector('.ms-review-main');
    const box = button?.getBoundingClientRect();
    return {
      mainScrollTop: main?.scrollTop ?? null,
      buttonTop: box ? Math.round(box.top) : null,
      buttonBottom: box ? Math.round(box.bottom) : null,
      innerHeight,
    };
  });
  const actionsVisible = Boolean(actionsGeometry.mainScrollTop > 0 && actionsGeometry.buttonTop >= 0 && actionsGeometry.buttonBottom <= actionsGeometry.innerHeight);
  record('visual_review_actions_reachable_in_viewport', actionsVisible, { scrollInfo, actionsGeometry });
  await shot(fixture, 'review-actions-light-1280');
  await setTheme(fixture, 'dark');
  await page.evaluate(() => {
    const main = document.querySelector('.ms-review-main');
    if (main) main.scrollTop = main.scrollHeight;
  });
  await sleep(160);
  await shot(fixture, 'review-actions-dark-1280');
  await setTheme(fixture, 'light');
  record('visual_tabs_not_crowded', reviewGroup.every(item => item.tabs <= 4 && !item.tabBarOverflow), reviewGroup.map(item => ({ name: item.name, tabs: item.tabs, tabBarOverflow: item.tabBarOverflow })));

  await openProposals(fixture, 'all', '待处理事项');
  await selectReviewRow(fixture, '部署时间', '待处理');
  await setTheme(fixture, 'light');
  await setWindowSize(fixture, 1280, 800);
  await shot(fixture, 'review-issue-light-1280');
  await setTheme(fixture, 'dark');
  await shot(fixture, 'review-issue-dark-1280');

  const contextGroups = ['markdown_read', 'markdown_edit', 'pdf_reader', 'pdf_ocr', 'graph'];
  const responsiveSamples = contextGroups.flatMap(group => evidence.groups[group]);
  // Note/asset pages always reserve the bounded inspector column at >=1280
  // and collapse it at 960. The graph page deliberately owns its full canvas
  // (its inspector is not mounted), so only its width bound is enforced.
  const responsiveOffenders = responsiveSamples.filter(sample => {
    const graph = sample.name.startsWith('graph-');
    if (sample.width === 960) {
      return sample.inspector.width !== 0 || sample.workspace.width < 600;
    }
    if (sample.width < 1280) return false;
    if (sample.inspector.width > 330) return true;
    return graph ? sample.workspace.width < 900 : sample.inspector.width <= 0;
  });
  record('visual_responsive_inspector_breakpoint', responsiveOffenders.length === 0, {
    samples: responsiveSamples.map(sample => ({ name: sample.name, inspector: sample.inspector?.width, workspace: sample.workspace?.width })),
    offenders: responsiveOffenders.map(sample => sample.name),
  });
  record('no_renderer_errors', evidence.errors.length === 0, evidence.errors);
  evidence.passed = evidence.checks.every(item => item.passed);
  console.error(`[final-visual] PASS (${evidence.screenshots.length} screenshots)`);
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  console.error(`[final-visual] FAIL: ${error?.message || error}`);
  if (fixture?.page) {
    evidence.debug = {
      banner: await fixture.page.locator('.ms-banner').allInnerTexts().catch(() => []),
      detail: await fixture.page.locator('.ms-review-detail').innerText().catch(() => ''),
      activeTab: await fixture.page.locator('.ms-tab.active').innerText().catch(() => ''),
      editorText: await fixture.page.locator('.cm-content').allInnerTexts().catch(() => []),
      editorHost: await fixture.page.locator('.ms-editor-host').evaluateAll(els => els.map(el => ({ node: el.dataset.nodeId || '', text: el.innerText.slice(0, 200) }))).catch(() => []),
      noteTitle: await fixture.page.locator('.ms-doc-title').allInnerTexts().catch(() => []),
    };
    await fixture.page.screenshot({ path: path.join(outDir, 'failure.png') }).catch(() => {});
  }
  process.exitCode = 1;
} finally {
  await writeFile(path.join(outDir, 'visual-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  await writeGallery(evidence).catch(() => {});
  if (fixture?.app) await fixture.app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (fixture) {
    await sleep(1000);
    for (let attempt = 0; attempt < 8; attempt += 1) {
      await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
      await rm(fixture.workspaceRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }).catch(() => {});
      if (!(await exists(fixture.temporary)) && !(await exists(fixture.workspaceRoot))) break;
      await sleep(400);
    }
  }
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}

async function writeGallery(data) {
  const groups = [
    ['Markdown 阅读与编辑', ['markdown-read', 'markdown-edit']],
    ['PDF 内部阅读与 OCR 对照', ['pdf-reader', 'pdf-ocr']],
    ['知识图谱', ['graph']],
    ['AI 审核与关联上下文', ['review-context', 'review-issue']],
  ];
  const esc = value => String(value).replace(/[&<>"']/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch]));
  const sections = groups.map(([title, prefixes]) => {
    const files = data.screenshots.filter(name => prefixes.some(prefix => name === `${prefix}-light-1280.png` || name === `${prefix}-dark-1280.png` || name === `${prefix}-light-960.png` || name === `${prefix}-dark-960.png` || name === `${prefix}-light-1600.png` || name === `${prefix}-dark-1600.png` || name === `${prefix}-light-1280.png` || name === `${prefix}-dark-1280.png` || name === prefix));
    const cards = files.map(name => `<figure><img src="${esc(name)}" alt="${esc(name)}"><figcaption>${esc(name)}</figcaption></figure>`).join('\n');
    return `<section><h2>${esc(title)}</h2><div class="grid">${cards}</div></section>`;
  }).join('\n');
  const checksHtml = (data.checks ?? []).map(check => `<li class="${check.passed ? 'ok' : 'fail'}">${check.passed ? 'PASS' : 'FAIL'} · ${esc(check.name)}</li>`).join('\n');
  const html = `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>MindSpace UI V1 最终视觉评审</title>
<style>
:root { color-scheme: light dark; --bg:#f7f7f8; --fg:#1d1f24; --muted:#6b7280; --card:#fff; --border:#e4e6ea; }
@media (prefers-color-scheme: dark){:root{--bg:#15171b;--fg:#eef0f4;--muted:#9aa1ad;--card:#1e2128;--border:#2c303a;}}
body{margin:0;padding:24px;background:var(--bg);color:var(--fg);font:14px/1.55 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;}
h1{font-size:22px;margin:0 0 6px;} h2{font-size:16px;margin:28px 0 12px;} p.meta{color:var(--muted);margin:0 0 14px;}
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:14px;}
figure{margin:0;background:var(--card);border:1px solid var(--border);border-radius:10px;overflow:hidden;}
figure img{display:block;width:100%;height:auto;background:#fff;}
figcaption{padding:6px 10px;font-size:12px;color:var(--muted);}
ul{padding-left:18px;} li.ok{color:#1f7a45;} li.fail{color:#b42318;}
</style></head><body>
<h1>MindSpace UI V1 最终视觉评审</h1>
<p class="meta">真实 Electron 窗口截图 · 同一组受控数据 · 浅色/深色 · 1280×800 / 960×600 / 1600×1000 · ${esc(data.passed ? '自动布局检查 PASS' : '自动布局检查 FAIL')} · 用户视觉签核：待确认</p>
${sections}
<section><h2>自动布局检查</h2><ul>${checksHtml}</ul></section>
</body></html>`;
  await writeFile(path.join(outDir, 'gallery.html'), html);
}