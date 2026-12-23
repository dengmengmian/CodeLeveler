// MindSpace UI V1 UX closure acceptance: real Electron + real Runtime +
// isolated HOME/Vault/workspace + local test-only SSE provider. Covers
// inactive/empty/unavailable states, review decision flows, unknown timeout,
// backup/restore, cutover/rollback, forget/authorization, OCR failure and
// non-vision models, large tab sets and bounded graphs.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat, appendFile, unlink, chmod } from 'node:fs/promises';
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
const outDir = process.env.LEVELER_UX_CLOSURE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1/evidence/final-electron');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };

const evidence = { scope: 'real Electron + merged R5 Final Runtime + shared Bridge; local test-only SSE provider', passed: false, checks: [], screenshots: [], errors: [], scenarios: {} };
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
};

// ------------------------------------------------------------- shared provider
let organizerPlan = null;
let hangOrganizer = false;
let failVision = false;
let chatRequests = 0;
let organizerCalls = 0;
let visionCalls = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* keep empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const reply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'ux-closure-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
    organizerCalls += 1;
    if (hangOrganizer) return; // deliberately leave the provider request pending for the UI timeout path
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
      decision: 'create_new', category: 'knowledge', title: 'Closure 提案', filename: 'UX_CLOSURE_DEFAULT',
      content: '来自资料的验收观测 ALPHA_R4_PDF。', evidence: [observation.observation_id],
    }];
    for (const item of items) {
      if (!item.evidence?.length) item.evidence = [observation.observation_id];
      item.evidence = item.evidence.map(id => id === '__OBS__' ? observation.observation_id : id);
    }
    reply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_organizer', type: 'function', function: { name: 'record_mindspace_proposals', arguments: JSON.stringify({ items }) } }] });
    return;
  }
  if (tools.includes('record_visual_analysis')) {
    visionCalls += 1;
    if (failVision) {
      response.writeHead(500, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: { message: 'fixture vision failure', type: 'server_error' } }));
      return;
    }
    reply({
      role: 'assistant', content: null,
      tool_calls: [{ id: 'call_visual', type: 'function', function: {
        name: 'record_visual_analysis',
        arguments: JSON.stringify({
          visible_text: 'CLOSURE_OCR_TEXT diagram label', has_readable_text: true,
          text_regions: ['CLOSURE_OCR_TEXT diagram label'], visual_description: 'closure diagram fixture',
          elements: [{ kind: 'text', label: 'CLOSURE_OCR_TEXT', detail: 'fixture label' }],
          interpretations: [], unknowns: [], unreadable_regions: [],
        }),
      } }],
    });
    return;
  }
  chatRequests += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'ux-closure-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'CLOSURE_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'ux-closure-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const serverPort = server.address().port;

function writeConfigText({ enabled, rollout, spaceId, vision = true }) {
  const mindspace = spaceId
    ? `\n[mindspace]\nenabled = ${enabled}\nvault_path = "mindspace/vault"\nstate_path = "mindspace/state"\nspace_id = "${spaceId}"\nauto_capture = false\nauto_dream = false\ndream_min_pending = 1\nidle_secs = 3600\nrecall_limit = 5\nrecall_max_bytes = 4096\n`
    : '';
  return `lang = "zh"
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
vision = ${vision ? 'true' : 'false'}
pricing = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "${rollout}"
${mindspace}`;
}

async function makeFixture(name, {
  enabled = true, rollout = 'active', vaultMode = 'normal', vision = true,
  seedNotes = true, imports = [], externalImports = [], extraNodes = 0,
} = {}) {
  const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-ux-closure-'));
  const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-ux-closure-work-')));
  const home = path.join(temporary, 'home');
  const workspace = path.join(workspaceRoot, 'workspace');
  const vault = path.join(home, 'mindspace', 'vault');
  const state = path.join(home, 'mindspace', 'state');
  const profile = path.join(temporary, 'profile');
  await mkdir(home, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), `# UX closure workspace ${name}\n`);
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.']);
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
  const env = { ...process.env, LEVELER_HOME: home };
  let spaceId = null;
  if (vaultMode !== 'uninitialized') {
    const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', `UX ${name} Space`, '--json'], { env, encoding: 'utf8', timeout: 30000 });
    assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
    spaceId = JSON.parse(init.stdout).space_id;
    if (seedNotes) {
      await mkdir(path.join(vault, '00-Inbox'), { recursive: true });
      await mkdir(path.join(vault, '01-Projects', 'CodeLeveler'), { recursive: true });
      await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', '产品架构.md'), '# 产品架构\n\nCodeLeveler 是 **Agent Runtime**。\n\n参见 [[Memory Engine]]。\n\n## 目标\n\n- 可靠执行\n');
      await writeFile(path.join(vault, '01-Projects', 'CodeLeveler', 'Memory Engine.md'), '# Memory Engine\n\n负责 Capture、Dream 与 Recall。\n\n关联 [[产品架构]]。\n');
      await writeFile(path.join(vault, '00-Inbox', '欢迎使用 MindSpace.md'), '# 欢迎使用 MindSpace\n\n- 写笔记\n- 读资料\n');
      await mkdir(path.join(vault, '50-Custom'), { recursive: true });
      await writeFile(path.join(vault, '50-Custom', '自定义笔记.md'), '# 自定义笔记\n\n用户自定义目录。\n');
      if (extraNodes > 0) {
        const dir = path.join(vault, '03-Knowledge');
        await mkdir(dir, { recursive: true });
        for (let index = 0; index < extraNodes; index += 1) {
          await writeFile(path.join(dir, `批量节点 ${String(index).padStart(4, '0')}.md`), `# 批量节点 ${index}\n\n用于大规模标签与有界图谱验证的节点 ${index}。\n`);
        }
      }
    } else {
      // Truly empty Vault: remove the bootstrap Home note and reconcile.
      await rm(path.join(vault, 'Home.md'), { force: true });
    }
    const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 60000 });
    assert.equal(reconcile.status, 0, `mindspace reconcile failed: ${reconcile.stdout}\n${reconcile.stderr}`);
    for (const fixtureName of imports) {
      const imported = spawnSync(binary, ['mindspace', 'assets', 'import', path.join(fixtures, fixtureName), '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
      assert.equal(imported.status, 0, `asset import ${fixtureName} failed: ${imported.stderr}`);
    }
    for (const external of externalImports) {
      const imported = spawnSync(binary, ['mindspace', 'assets', 'import', external.path, '--reference-only', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 30000 });
      assert.equal(imported.status, 0, `external asset import failed: ${imported.stderr}`);
    }
  } else {
    await mkdir(vault, { recursive: true });
    await mkdir(state, { recursive: true });
    // A syntactically valid Space binding pointing at an uninitialized vault/state.
    spaceId = spaceId ?? 'sp_01mahfywcfk073k9gqtgb1je5q';
  }
  await writeFile(path.join(home, 'config.toml'), writeConfigText({ enabled, rollout, spaceId, vision }), { mode: 0o600 });
  const fixture = { name, temporary, workspaceRoot, home, workspace, vault, state, profile, spaceId, env: { ...env, LEVELER_BINARY: binary }, app: null, chat: null, page: null };
  return fixture;
}

async function setWindowSize(fixture, width, height) {
  await fixture.app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await fixture.page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  await sleep(160);
}

async function launchFixture(fixture, { openMindspace = true } = {}) {
  const launchEnv = { ...fixture.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '8' };
  delete launchEnv.LEVELER_DESKTOP_EXE;
  fixture.app = await electron.launch(desktopLaunchOptions({ root, profile: fixture.profile, env: launchEnv }));
  fixture.chat = await fixture.app.firstWindow();
  fixture.chat.setDefaultTimeout(30000);
  fixture.chat.on('pageerror', error => evidence.errors.push(`${fixture.name} chat: ${error.message}`));
  await fixture.chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await fixture.app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, fixture.workspace);
  await fixture.chat.locator('#add-workspace').click();
  const group = fixture.chat.locator(`.workspace-group[data-workspace-path="${fixture.workspace}"]`);
  await group.waitFor({ timeout: 15000 });
  await group.locator('.group-new').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 20000 });
  await fixture.chat.locator('#message').fill('closure probe');
  await fixture.chat.locator('#send').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('CLOSURE_OK'), null, { timeout: 30000 });
  if (openMindspace) {
    const windowPromise = fixture.app.waitForEvent('window');
    await fixture.chat.locator('#nav-knowledge').click();
    fixture.page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
    fixture.page.setDefaultTimeout(30000);
    fixture.page.on('pageerror', error => evidence.errors.push(`${fixture.name} mindspace: ${error.message}`));
    await fixture.page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 20000 });
    await setWindowSize(fixture, 1280, 800);
  }
  return fixture;
}

async function cleanupFixture(fixture) {
  try { if (fixture.app) await fixture.app.evaluate(({ app }) => app.exit(0)); } catch { /* already closed */ }
  await sleep(1200);
  for (let attempt = 0; attempt < 8; attempt += 1) {
    await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
    await rm(fixture.workspaceRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }).catch(() => {});
    if (!(await exists(fixture.temporary)) && !(await exists(fixture.workspaceRoot))) break;
    await sleep(500);
  }
  fixture.app = null;
}

function cli(fixture, args) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 30000 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}`);
  return out.stdout;
}

async function shot(fixture, name) {
  await fixture.page.waitForFunction(() => !document.getAnimations().some(animation => animation.playState === 'running'), null, { timeout: 3000 }).catch(() => {});
  await sleep(80);
  const file = path.join(outDir, `${name}.png`);
  await fixture.page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}

async function scrollMaintenanceToText(fixture, selector, text) {
  await fixture.page.evaluate(({ selector, text }) => {
    const host = document.querySelector('.ms-content');
    const node = [...document.querySelectorAll(selector)].find(item => (item.innerText ?? '').includes(text));
    if (!host || !node) return;
    host.scrollTop += node.getBoundingClientRect().top - host.getBoundingClientRect().top - 16;
  }, { selector, text });
  await sleep(160);
}

async function setTheme(fixture, mode) {
  const current = await fixture.page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  const label = mode === 'dark' ? '切换到深色主题' : '切换到浅色主题';
  await fixture.page.getByRole('button', { name: label }).click();
  await fixture.page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode);
  await sleep(120);
}

async function runBackendStates() {
  const states = [];
  const legacy = await makeFixture('legacy', { enabled: false, rollout: 'active', imports: [] });
  try {
    await launchFixture(legacy);
    await legacy.page.waitForSelector('.ms-home-view');
    await legacy.page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('Legacy Memory'), null, { timeout: 20000 });
    const home = await legacy.page.locator('.ms-home-view').innerText();
    record('edge_legacy_home', home.includes('当前使用 Legacy Memory') && !home.includes('Vault:'), home);
    const explorer = await legacy.page.locator('.ms-explorer-scroll').innerText();
    record('edge_legacy_explorer', explorer.includes('当前使用 Legacy Memory'), explorer);
    await shot(legacy, 'edge-legacy-light-1280');
    await legacy.page.locator('.ms-home-view button').filter({ hasText: '打开备份与切换' }).click();
    await legacy.page.waitForSelector('.ms-maintenance-view .ms-maintenance-host');
    await legacy.page.waitForFunction(() => document.querySelector('.ms-maintenance-tabs')?.innerText.includes('Token 与成本'), null, { timeout: 20000 });
    const tabs = await legacy.page.locator('.ms-maintenance-tabs button').allInnerTexts();
    record('edge_legacy_maintenance_tabs', tabs.length === 2 && tabs.includes('Token 与成本') && tabs.includes('备份与切换'), tabs);
    await legacy.page.waitForFunction(() => document.querySelector('.ms-maintenance-host')?.innerText.includes('记忆后端切换'), null, { timeout: 20000 });
    await shot(legacy, 'edge-legacy-maintenance-light-1280');
    states.push('legacy');
  } finally { await cleanupFixture(legacy); }

  const disabled = await makeFixture('disabled', { enabled: false, rollout: 'off' });
  try {
    await launchFixture(disabled);
    await disabled.page.waitForSelector('.ms-home-view');
    await disabled.page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('知识空间已禁用'), null, { timeout: 20000 });
    const home = await disabled.page.locator('.ms-home-view').innerText();
    record('edge_disabled_home', home.includes('知识空间已禁用') && !home.includes('legacy memory rollout'), home);
    const explorer = await disabled.page.locator('.ms-explorer-scroll').innerText();
    record('edge_disabled_explorer', explorer.includes('知识空间已禁用'), explorer);
    states.push('disabled');
  } finally { await cleanupFixture(disabled); }

  const uninitialized = await makeFixture('uninitialized', { enabled: true, rollout: 'active', vaultMode: 'uninitialized' });
  try {
    await launchFixture(uninitialized);
    await uninitialized.page.waitForSelector('.ms-home-view');
    await uninitialized.page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('MindSpace 尚未初始化'), null, { timeout: 20000 });
    const home = await uninitialized.page.locator('.ms-home-view').innerText();
    record('edge_uninitialized_home', home.includes('MindSpace 尚未初始化') && !home.includes('/home/mindspace/state'), home);
    await shot(uninitialized, 'edge-uninitialized-light-1280');
    states.push('uninitialized');
  } finally { await cleanupFixture(uninitialized); }

  const empty = await makeFixture('empty', { enabled: true, rollout: 'active', seedNotes: false });
  try {
    await launchFixture(empty);
    await empty.page.waitForSelector('.ms-home-view');
    await empty.page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('暂无笔记'), null, { timeout: 20000 });
    const home = await empty.page.locator('.ms-home-view').innerText();
    record('edge_empty_vault_home', home.includes('暂无笔记') && home.includes('新建笔记'), home);
    const explorer = await empty.page.locator('.ms-explorer-scroll').innerText();
    record('edge_empty_vault_explorer', explorer.includes('暂无笔记'), explorer);
    await empty.page.locator('.ms-explorer-action').filter({ hasText: '新建笔记' }).click();
    await empty.page.waitForSelector('dialog.ms-note-dialog[open]');
    await empty.page.locator('dialog.ms-note-dialog button').filter({ hasText: '取消' }).click();
    record('edge_empty_new_note_dialog', true);
    await shot(empty, 'edge-empty-vault-light-1280');
    states.push('empty');
  } finally { await cleanupFixture(empty); }
  evidence.scenarios.backend_states = states;
}


async function openAssetBySearch(fixture, term) {
  const page = fixture.page;
  await page.locator('.ms-explorer-search').fill(term);
  await page.waitForFunction(text => [...document.querySelectorAll('.ms-search-row')].some(row => row.textContent.includes(text)), term, { timeout: 20000 });
  const row = page.locator('.ms-search-row[data-asset-id]').filter({ hasText: term }).first();
  await row.click();
  await page.waitForFunction(text => document.querySelector('.ms-asset-title')?.textContent.includes(text), term, { timeout: 30000 });
  await page.waitForFunction(() => {
    const root = document.querySelector('.ms-asset-view');
    return root && !root.querySelector('.ms-state.ms-loading');
  }, null, { timeout: 30000 });
  await page.locator('.ms-explorer-search').fill('');
  await page.waitForFunction(() => document.querySelector('.ms-explorer-scroll')?.innerText.includes('工作区'), null, { timeout: 15000 });
}

async function ensureInspectorTab(fixture, label) {
  await fixture.page.locator('.ms-inspector-tab').filter({ hasText: label }).click();
}

async function proposeFromAsset(fixture, term) {
  await openAssetBySearch(fixture, term);
  await ensureInspectorTab(fixture, '关联');
  const button = fixture.page.locator('.ms-asset-proposal button').filter({ hasText: '生成提案' });
  await button.waitFor({ timeout: 15000 });
  await button.click();
}

async function openReviews(fixture) {
  await fixture.page.locator('.ms-rail-items .ms-rail-btn[aria-label^="待确认建议"]').click();
  await fixture.page.waitForSelector('.ms-review-view');
}

async function selectReviewRow(fixture, text) {
  const row = fixture.page.locator('.ms-review-row').filter({ hasText: text }).first();
  try {
    await row.waitFor({ timeout: 20000 });
  } catch (error) {
    console.error('[closure-debug-rows]', JSON.stringify({
      rows: await fixture.page.locator('.ms-review-row').allInnerTexts().catch(() => []),
      banner: await fixture.page.locator('.ms-banner').innerText().catch(() => ''),
      filter: await fixture.page.locator('.ms-review-filters select').inputValue().catch(() => ''),
      detail: await fixture.page.locator('.ms-review-detail').innerText().catch(() => ''),
    }));
    throw error;
  }
  await row.click();
  await fixture.page.waitForFunction(expected => document.querySelector('.ms-review-detail')?.innerText.includes(expected), text, { timeout: 20000 });
}

async function clickReviewButton(fixture, label, exact = true) {
  const buttons = fixture.page.locator('.ms-review-detail button');
  const target = exact ? buttons.filter({ hasText: new RegExp(`^${label}$`) }).first() : buttons.filter({ hasText: label }).first();
  await target.waitFor({ timeout: 10000 });
  await target.click();
}

async function waitReviewState(fixture, state) {
  await fixture.page.waitForFunction(expected => document.querySelector('.ms-review-detail')?.innerText.includes(expected), state, { timeout: 30000 });
}

async function cliNode(fixture, relPath) {
  return JSON.parse(cli(fixture, ['mindspace', 'nodes', 'show', relPath, '--vault', fixture.vault, '--state', fixture.state, '--json']));
}

async function waitReconciled(fixture, relPath, previousHash, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const node = await cliNode(fixture, relPath);
      if (node.content_hash && node.content_hash !== previousHash) return node.content_hash;
    } catch { /* state may be briefly held by runtime */ }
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

async function waitCutoverButton(fixture, label, timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const button = fixture.page.locator('.ms-maintenance-host .knowledge-card').filter({ hasText: '记忆后端切换' }).getByRole('button', { name: label, exact: true });
    if (await button.count() && await button.isEnabled()) return button;
    const preflight = fixture.page.locator('.ms-maintenance-host .knowledge-card').filter({ hasText: '记忆后端切换' }).getByRole('button', { name: '重新预检', exact: true });
    if (await preflight.count()) await preflight.click().catch(() => {});
    await sleep(800);
  }
  throw new Error(`cutover button ${label} not ready within ${timeoutMs}ms`);
}

async function runActiveClosure() {
  const externalDir = await mkdtemp(path.join(os.tmpdir(), 'leveler-ux-external-'));
  const externalFile = path.join(externalDir, 'ext-unauth.txt');
  await writeFile(externalFile, '# External reference\n\nCLOSURE_EXTERNAL_OK\n');
  const fixture = await makeFixture('active', { imports: ['manual-zh.pdf', 'notes-zh.txt', 'diagram.png'] });
  try {
    const importExternal = spawnSync(binary, ['mindspace', 'assets', 'import', externalFile, '--reference-only', '--vault', fixture.vault, '--state', fixture.state, '--json'], { env: fixture.env, encoding: 'utf8', timeout: 30000 });
    assert.equal(importExternal.status, 0, `external asset import failed: ${importExternal.stderr}`);
    const proposalDir = path.join(fixture.temporary, 'proposal-assets');
    await mkdir(proposalDir, { recursive: true });
    for (const name of ['prop-defer.txt', 'prop-reject.txt', 'prop-update.txt', 'prop-attention.txt', 'prop-timeout.txt']) {
      const file = path.join(proposalDir, name);
      await writeFile(file, `资料观察 ${name} EPSILON_R4_TXT 记录\n`);
      const imported = spawnSync(binary, ['mindspace', 'assets', 'import', file, '--vault', fixture.vault, '--state', fixture.state, '--json'], { env: fixture.env, encoding: 'utf8', timeout: 30000 });
      assert.equal(imported.status, 0, `proposal asset import ${name} failed: ${imported.stderr}`);
    }
    const nodes = JSON.parse(cli(fixture, ['mindspace', 'nodes', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json']));
    const archNode = nodes.find(node => node.path === '01-Projects/CodeLeveler/产品架构.md');
    assert.ok(archNode, 'fixture note missing');
    await launchFixture(fixture);
    await fixture.page.waitForSelector('.ms-home-view');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 20000 });
    const activeWindow = await fixture.page.evaluate(() => ({
      width: innerWidth, height: innerHeight,
      rail: document.querySelector('.ms-rail')?.getBoundingClientRect().width ?? 0,
      explorer: document.querySelector('.ms-explorer')?.getBoundingClientRect().width ?? 0,
      workspace: document.querySelector('.ms-workspace')?.getBoundingClientRect().width ?? 0,
      inspector: document.querySelector('.ms-inspector')?.getBoundingClientRect().width ?? 0,
    }));
    record('active_window_1280_layout', activeWindow.width === 1280 && activeWindow.height === 800 && activeWindow.explorer >= 200 && activeWindow.workspace > 500, activeWindow);

    // 1. Review: defer -> resume -> reject
    organizerPlan = () => [{ decision: 'create_new', category: 'knowledge', title: '暂缓示例', filename: '暂缓示例', content: '资料观察 EPSILON_R4_TXT 暂缓示例。', evidence: ['__OBS__'] }];
    await proposeFromAsset(fixture, 'prop-defer.txt');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 30000 });
    await openReviews(fixture);
    await selectReviewRow(fixture, '暂缓示例');
    await clickReviewButton(fixture, '暂缓');
    await waitReviewState(fixture, '已暂缓');
    record('review_defer', true);
    await clickReviewButton(fixture, '恢复');
    await waitReviewState(fixture, '待确认');
    record('review_resume', true);

    organizerPlan = () => [{ decision: 'create_new', category: 'knowledge', title: '拒绝示例', filename: '拒绝示例', content: '资料观察 EPSILON_R4_TXT 拒绝示例。', evidence: ['__OBS__'] }];
    await proposeFromAsset(fixture, 'prop-reject.txt');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 30000 });
    await openReviews(fixture);
    await selectReviewRow(fixture, '拒绝示例');
    await clickReviewButton(fixture, '拒绝');
    await waitReviewState(fixture, '已拒绝');
    record('review_reject', true);

    // 2. Review: update proposal -> approve -> external edit -> commit conflict -> keep -> reassess -> new proposal commit
    organizerPlan = () => [{
      decision: 'update_existing', node_id: archNode.node_id,
      old_text: 'CodeLeveler 是 **Agent Runtime**。',
      new_text: 'CodeLeveler 是 **Agent Runtime**。\n\n审查建议 REVIEW_CONFLICT_SUGGESTION。',
      reason: '补充运行架构说明',
    }];
    await proposeFromAsset(fixture, 'prop-update.txt');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 30000 });
    await openReviews(fixture);
    await selectReviewRow(fixture, '产品架构');
    const updateRow = fixture.page.locator('.ms-review-row[data-kind="update_node"]').first();
    await updateRow.click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('审查建议'), null, { timeout: 20000 });
    await clickReviewButton(fixture, '批准');
    await waitReviewState(fixture, '已批准待应用');
    const catBefore = await cliNode(fixture, '01-Projects/CodeLeveler/产品架构.md');
    await appendFile(path.join(fixture.vault, '01-Projects', 'CodeLeveler', '产品架构.md'), '\n\n外部并发修改 REVIEW_EXTERNAL_EDIT。\n');
    await waitReconciled(fixture, '01-Projects/CodeLeveler/产品架构.md', catBefore.content_hash);
    await clickReviewButton(fixture, '提交应用');
    await fixture.page.locator('.ms-review-detail button').filter({ hasText: /^重新评估$/ }).waitFor({ timeout: 40000 });
    record('review_conflict_reported', (await fixture.page.locator('.ms-review-detail').innerText()).includes('冲突'));
    await clickReviewButton(fixture, '保留人工版本');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('已保留当前人工版本'), null, { timeout: 15000 });
    record('review_conflict_keep_manual', true);
    organizerPlan = () => [{ decision: 'create_new', category: 'knowledge', title: '重新评估结果', filename: '重新评估结果', content: '重新评估后的资料观察 EPSILON_R4_TXT。', evidence: ['__OBS__'] }];
    await clickReviewButton(fixture, '重新评估');
    const dialog = fixture.page.locator('dialog.confirm-modal');
    await dialog.waitFor({ state: 'visible', timeout: 10000 });
    await dialog.getByRole('button', { name: '重新评估', exact: true }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('重新评估'), null, { timeout: 30000 });
    await fixture.page.waitForFunction(() => [...document.querySelectorAll('.ms-review-row')].some(row => row.innerText.includes('重新评估结果')), null, { timeout: 40000 });
    await selectReviewRow(fixture, '重新评估结果');
    await clickReviewButton(fixture, '批准');
    await waitReviewState(fixture, '已批准待应用');
    await clickReviewButton(fixture, '提交应用');
    await waitReviewState(fixture, '已应用');
    record('review_reassess_and_commit', true);
    await shot(fixture, 'review-applied-light-1280');

    // 3. Attention: conflict assessment creates an issue; close it from review UI.
    organizerPlan = () => [{ decision: 'conflict', node_id: archNode.node_id, reason: '需要人工处理的资料冲突', evidence: ['__OBS__'] }];
    await proposeFromAsset(fixture, 'prop-attention.txt');
    await fixture.page.waitForFunction(() => {
      const banner = document.querySelector('.ms-banner')?.innerText ?? '';
      return banner.includes('提案') || banner.includes('冲突') || banner.includes('待处理');
    }, null, { timeout: 30000 });
    await openReviews(fixture);
    await fixture.page.locator('.ms-review-mode button').filter({ hasText: '待处理事项' }).click();
    await fixture.page.waitForFunction(() => [...document.querySelectorAll('.ms-review-row')].some(row => row.innerText.includes('需要人工处理的资料冲突')), null, { timeout: 20000 });
    await selectReviewRow(fixture, '需要人工处理的资料冲突');
    await clickReviewButton(fixture, '关闭');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('已解决'), null, { timeout: 30000 });
    record('review_attention_close', true);

    // 5. External reference unauthorized -> authorize -> original disappears
    await openAssetBySearch(fixture, 'ext-unauth.txt');
    const externalText = await fixture.page.locator('.ms-asset-view').innerText();
    record('edge_external_unauthorized', externalText.includes('外部引用') && externalText.includes('外部引用尚未授权提取内容'), externalText.slice(0, 180));
    await shot(fixture, 'edge-external-unauthorized-light-1280');
    await fixture.page.locator('.ms-asset-actions summary[aria-label="更多操作"]').click();
    await fixture.page.locator('.ms-overflow-item').filter({ hasText: '授权提取内容' }).click();
    await fixture.page.waitForFunction(() => {
      const root = document.querySelector('.ms-asset-view');
      return root && !root.innerText.includes('外部引用尚未授权提取内容') && !root.querySelector('.ms-state.ms-loading');
    }, null, { timeout: 30000 });
    await fixture.page.waitForFunction(() => document.querySelector('.ms-txt-doc')?.innerText.includes('CLOSURE_EXTERNAL_OK'), null, { timeout: 30000 });
    record('edge_external_authorized_extract', true);
    await chmod(externalFile, 0o000);
    await fixture.page.locator('.ms-asset-actions summary[aria-label="更多操作"]').click();
    await fixture.page.locator('.ms-overflow-item').filter({ hasText: '重新解析' }).click();
    await fixture.page.waitForFunction(() => {
      const root = document.querySelector('.ms-asset-view');
      const visible = root?.innerText ?? '';
      return visible.includes('无法访问该资料（权限不足）') && visible.includes('原件当前不可验证') && !root?.querySelector('.ms-state.ms-loading');
    }, null, { timeout: 30000 });
    const revokedVisible = await fixture.page.locator('.ms-asset-view').innerText();
    const revokedTech = await fixture.page.locator('.ms-asset-view .ms-tech-detail').allTextContents();
    record('edge_external_permission_revoked',
      revokedVisible.includes('无法访问该资料（权限不足）')
        && !revokedVisible.includes('Permission denied (os error 13)')
        && revokedTech.some(text => text.includes('Permission denied (os error 13)')),
      { visible: revokedVisible.slice(0, 240), technical: revokedTech.map(text => text.slice(0, 160)) });
    record('edge_permission_not_misreported_as_missing', !revokedVisible.includes('原始文件已移动或不可用'), revokedVisible.slice(0, 160));
    await shot(fixture, 'edge-external-permission-revoked-light-1280');
    await chmod(externalFile, 0o600);
    await unlink(externalFile);
    await fixture.page.locator('.ms-asset-actions summary[aria-label="更多操作"]').click();
    await fixture.page.locator('.ms-overflow-item').filter({ hasText: '重新解析' }).click();
    await fixture.page.waitForFunction(() => {
      const root = document.querySelector('.ms-asset-view');
      const visible = root?.innerText ?? '';
      return visible.includes('原始文件已移动或不可用') && !root?.querySelector('.ms-state.ms-loading');
    }, null, { timeout: 30000 });
    const missingVisible = await fixture.page.locator('.ms-asset-view').innerText();
    record('edge_missing_external_original',
      missingVisible.includes('原始文件已移动或不可用')
        && !/No such file|os error 2|Permission denied/.test(missingVisible),
      missingVisible.slice(0, 240));
    await shot(fixture, 'edge-external-missing-light-1280');

    // 6. OCR failure state
    failVision = true;
    await openAssetBySearch(fixture, 'diagram.png');
    await fixture.page.locator('.ms-asset-split .ms-compare-toggle').click();
    await fixture.page.waitForSelector('.ms-ocr-panel');
    await fixture.page.getByRole('button', { name: 'OCR 文字提取', exact: true }).click();
    const consent = fixture.page.locator('dialog.confirm-modal');
    await consent.waitFor({ state: 'visible', timeout: 20000 });
    await consent.getByRole('button', { name: '确认发送', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const row = document.querySelector('.ms-visual-row');
      return row && (row.dataset.status === 'failed' || row.dataset.status === 'cancelled' || row.dataset.status === 'interrupted') && row.innerText.includes('视觉服务拒绝了请求');
    }, null, { timeout: 60000 });
    const ocrRowText = await fixture.page.locator('.ms-visual-row').innerText();
    const ocrRowTech = await fixture.page.locator('.ms-visual-row .ms-tech-detail').allTextContents();
    record('edge_ocr_failure_state',
      ocrRowText.includes('视觉服务拒绝了请求')
        && !ocrRowText.includes('ProviderUnavailable')
        && ocrRowTech.some(text => text.includes('VISUAL_PROVIDER_REJECTED')),
      { visible: ocrRowText.slice(0, 240), technical: ocrRowTech.map(text => text.slice(0, 160)) });
    failVision = false;
    await shot(fixture, 'edge-ocr-failure-light-1280');

    // 7. Backup -> verify -> create note -> restore -> cutover rollback/re-enable
    await fixture.page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
    await fixture.page.waitForSelector('.ms-maintenance-view .ms-maintenance-host');
    await fixture.page.locator('.ms-maintenance-tabs button').filter({ hasText: '备份与切换' }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-maintenance-host')?.innerText.includes('记忆后端切换'), null, { timeout: 30000 });
    const hostText = async () => fixture.page.locator('.ms-maintenance-host').innerText();
    const backupCard = fixture.page.locator('.ms-maintenance-host .knowledge-card').filter({ hasText: '一致备份与恢复' }).first();
    await backupCard.getByRole('button', { name: '创建备份', exact: true }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-maintenance-host')?.innerText.includes('备份已创建') || document.querySelector('.ms-banner')?.innerText.includes('备份已创建'), null, { timeout: 60000 });
    const backupRow = backupCard.locator('.knowledge-data-row').filter({ hasText: 'bk_' }).first();
    await backupRow.waitFor({ timeout: 20000 });
    const backupId = (await backupRow.locator('.knowledge-data-cell').first().innerText()).trim();
    record('closure_backup_created', backupId.startsWith('bk_'), backupId);
    await backupRow.getByRole('button', { name: '校验', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      return text.includes('备份校验') && (text.includes('完整有效') || text.includes('有效'));
    }, null, { timeout: 60000 });
    record('closure_backup_verified', true);
    await scrollMaintenanceToText(fixture, '.ms-maintenance-host h2', '一致备份与恢复');
    await shot(fixture, 'maintenance-backup-light-1280');

    await fixture.page.locator('.ms-rail-items .ms-rail-btn[aria-label="MindSpace 工作区"]').click();
    await fixture.page.waitForSelector('.ms-explorer-action');
    await fixture.page.locator('.ms-explorer-action').filter({ hasText: '新建笔记' }).click();
    const noteDialog = fixture.page.locator('dialog.ms-note-dialog');
    await noteDialog.waitFor({ state: 'visible', timeout: 10000 });
    const fields = noteDialog.locator('.ms-field');
    await fields.filter({ hasText: '标题' }).locator('input').fill('恢复前新增笔记');
    await fields.filter({ hasText: '文件名' }).locator('input').fill('ux-restore-after');
    await fields.filter({ hasText: 'Markdown' }).locator('textarea').fill('# 恢复前新增\n\nRECOVERY_AFTER_BACKUP_TOKEN\n');
    await noteDialog.getByRole('button', { name: '创建笔记', exact: true }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('恢复前新增笔记'), null, { timeout: 30000 });
    const afterBackupPath = path.join(fixture.vault, '00-Inbox', 'ux-restore-after.md');
    assert.match(await readFile(afterBackupPath, 'utf8'), /RECOVERY_AFTER_BACKUP_TOKEN/);

    await fixture.page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
    await fixture.page.waitForSelector('.ms-maintenance-view .ms-maintenance-host');
    await fixture.page.locator('.ms-maintenance-tabs button').filter({ hasText: '备份与切换' }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-maintenance-host')?.innerText.includes('记忆后端切换'), null, { timeout: 30000 });
    const restoreCard = fixture.page.locator('.ms-maintenance-host .knowledge-card').filter({ hasText: '一致备份与恢复' }).first();
    const restoreRow = restoreCard.locator('.knowledge-data-row').filter({ hasText: backupId }).first();
    await restoreRow.getByRole('button', { name: '恢复预检', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      return text.includes('恢复预检') && /可恢复|预检阻断/.test(text);
    }, null, { timeout: 60000 });
    const replaceCheckbox = restoreCard.locator('.knowledge-checkbox-row input[type="checkbox"]').first();
    if (await replaceCheckbox.count()) {
      if (!(await replaceCheckbox.isChecked())) await replaceCheckbox.check();
    }
    await fixture.page.waitForFunction(() => {
      const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      const apply = [...document.querySelectorAll('.ms-maintenance-host button')].find(button => button.textContent.includes('恢复备份并重建索引'));
      return text.includes('可恢复') && apply && !apply.disabled;
    }, null, { timeout: 60000 });
    await restoreCard.getByRole('button', { name: '恢复备份并重建索引', exact: true }).click();
    await fixture.page.locator('dialog.confirm-modal').getByRole('button', { name: '确认恢复', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const text = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      const banner = document.querySelector('.ms-banner')?.innerText ?? '';
      return text.includes('恢复备份完成') || banner.includes('恢复备份完成') || text.includes('恢复完成');
    }, null, { timeout: 90000 });
    record('closure_restore_applied', !(await exists(afterBackupPath)), 'post-backup note removed by restore');
    const displaced = (await readdir(path.join(fixture.home, 'mindspace'))).filter(name => name.startsWith('.r5-pre-restore'));
    let displacedContains = false;
    for (const name of displaced) {
      for (const file of await walkFiles(path.join(fixture.home, 'mindspace', name))) {
        if (file.endsWith('.md') && (await readFile(file, 'utf8').catch(() => '')).includes('RECOVERY_AFTER_BACKUP_TOKEN')) displacedContains = true;
      }
    }
    record('closure_restore_displaced_preserved', displaced.length >= 1 && displacedContains, displaced);
    await scrollMaintenanceToText(fixture, '.ms-maintenance-host h3', '最近一次恢复结果');
    await shot(fixture, 'maintenance-restored-light-1280');

    const rollbackButton = await waitCutoverButton(fixture, '回滚到 Legacy Memory');
    await rollbackButton.click();
    await fixture.page.locator('dialog.confirm-modal').getByRole('button', { name: '回滚到 Legacy Memory', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const host = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      const banner = document.querySelector('.ms-banner')?.innerText ?? '';
      return /回滚到 Legacy Memory完成|roll(ed)?_back|rolled_back/.test(`${host}\n${banner}`);
    }, null, { timeout: 60000 });
    assert.match(await readFile(path.join(fixture.home, 'config.toml'), 'utf8'), /enabled = false/);
    record('closure_cutover_rollback', true);
    await fixture.page.waitForFunction(() => {
      const tabs = document.querySelector('.ms-maintenance-tabs')?.innerText ?? '';
      return tabs.includes('备份与切换') && tabs.includes('Token 与成本') && !tabs.includes('健康与设置');
    }, null, { timeout: 30000 });
    await fixture.page.locator('.ms-tab').filter({ hasText: '知识首页' }).click();
    await fixture.page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('当前使用 Legacy Memory'), null, { timeout: 20000 });
    record('closure_workspace_reflects_rollback', true);
    await fixture.page.locator('.ms-rail-bottom .ms-rail-btn[aria-label="设置与维护"]').click();
    await fixture.page.waitForSelector('.ms-maintenance-view .ms-maintenance-host');
    await fixture.page.locator('.ms-maintenance-tabs button').filter({ hasText: '备份与切换' }).click();
    const enableButton = await waitCutoverButton(fixture, '启用 MindSpace');
    await enableButton.click();
    await fixture.page.locator('dialog.confirm-modal').getByRole('button', { name: '启用 MindSpace', exact: true }).click();
    await fixture.page.waitForFunction(() => {
      const host = document.querySelector('.ms-maintenance-host')?.innerText ?? '';
      const banner = document.querySelector('.ms-banner')?.innerText ?? '';
      return /启用 MindSpace完成|"backend":|MindSpace（mindspace）/.test(`${host}\n${banner}`);
    }, null, { timeout: 60000 });
    await fixture.page.waitForFunction(() => {
      const tabs = document.querySelector('.ms-maintenance-tabs')?.innerText ?? '';
      return tabs.includes('健康与设置');
    }, null, { timeout: 30000 });
    assert.match(await readFile(path.join(fixture.home, 'config.toml'), 'utf8'), /enabled = true/);
    record('closure_cutover_reapply', true);
    await scrollMaintenanceToText(fixture, '.ms-maintenance-host h3', '最近一次切换结果');
    await shot(fixture, 'maintenance-reapply-light-1280');

    // 8. Forget asset from reader overflow menu; managed original removed
    const assetsBeforeForget = JSON.parse(cli(fixture, ['mindspace', 'assets', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json']));
    const beforeItems = Array.isArray(assetsBeforeForget) ? assetsBeforeForget : assetsBeforeForget.items ?? [];
    const notesAsset = beforeItems.find(asset => String(asset.original_filename ?? '').includes('notes-zh'));
    assert.ok(notesAsset, 'notes-zh asset missing before forget');
    await fixture.page.locator('.ms-rail-items .ms-rail-btn[aria-label="MindSpace 工作区"]').click();
    await fixture.page.waitForSelector('.ms-explorer-action');
    await openAssetBySearch(fixture, 'notes-zh.txt');
    await fixture.page.locator('.ms-asset-actions summary[aria-label="更多操作"]').click();
    await fixture.page.locator('.ms-overflow-item').filter({ hasText: '遗忘资料' }).click();
    const forgetDialog = fixture.page.locator('dialog.confirm-modal');
    await forgetDialog.waitFor({ state: 'visible', timeout: 10000 });
    await forgetDialog.getByRole('button', { name: '遗忘资料', exact: true }).click();
    await fixture.page.waitForFunction(() => ![...document.querySelectorAll('.ms-tab')].some(tab => tab.innerText.includes('notes-zh.txt')), null, { timeout: 30000 });
    const assetsAfter = JSON.parse(cli(fixture, ['mindspace', 'assets', 'list', '--vault', fixture.vault, '--state', fixture.state, '--json']));
    const afterItems = Array.isArray(assetsAfter) ? assetsAfter : assetsAfter.items ?? [];
    record('edge_forget_asset', !afterItems.some(asset => asset.asset_id === notesAsset.asset_id), { before: notesAsset.asset_id, after: afterItems.map(a => a.asset_id) });
    // 4. Unknown/timeout state: freeze the shared bridge during a review action, let the UI
    // action timeout fire, then kill the frozen bridge so the request is never executed.
    organizerPlan = () => [{ decision: 'create_new', category: 'knowledge', title: '未知示例', filename: '未知示例', content: '资料观察 EPSILON_R4_TXT 未知示例。', evidence: ['__OBS__'] }];
    await proposeFromAsset(fixture, 'prop-timeout.txt');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('资料知识提案'), null, { timeout: 30000 });
    await openReviews(fixture);
    await fixture.page.locator('.ms-review-mode button').filter({ hasText: 'AI 提案' }).click();
    await fixture.page.waitForFunction(() => [...document.querySelectorAll('.ms-review-row')].some(row => row.innerText.includes('未知示例')), null, { timeout: 20000 });
    await selectReviewRow(fixture, '未知示例');
    const bridgeLines = spawnSync('ps', ['-ax', '-o', 'pid=,command='], { encoding: 'utf8' }).stdout.split('\n')
      .filter(line => line.includes(binary) && line.includes('desktop-bridge'));
    assert.equal(bridgeLines.length, 1, `expected one shared bridge, found ${bridgeLines.length}`);
    const bridgePid = Number(bridgeLines[0].trim().split(/\s+/)[0]);
    process.kill(bridgePid, 'SIGSTOP');
    await clickReviewButton(fixture, '批准');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-banner')?.innerText.includes('结果未知'), null, { timeout: 40000 });
    const timeoutBanner = await fixture.page.locator('.ms-banner').innerText();
    record('review_unknown_timeout_state', timeoutBanner.includes('结果未知') && timeoutBanner.includes('不会自动重放'), timeoutBanner);
    process.kill(bridgePid, 'SIGKILL');
    await fixture.page.waitForFunction(() => document.querySelector('.ms-chrome-right')?.innerText.includes('Runtime 未连接'), null, { timeout: 10000 });
    const disconnected = await fixture.page.evaluate(() => ({
      chrome: document.querySelector('.ms-chrome-right')?.innerText ?? '',
      banner: document.querySelector('.ms-banner-host')?.innerText ?? '',
      retryVisible: [...document.querySelectorAll('.ms-banner-host button')].some(button => button.textContent.includes('重新连接')),
    }));
    record('runtime_disconnect_visible', disconnected.chrome.includes('Runtime 未连接') && disconnected.banner.includes('Runtime 连接已断开') && disconnected.retryVisible, disconnected);
    await fixture.page.waitForFunction(() => document.querySelector('.ms-chrome-right')?.innerText.includes('Runtime 已连接'), null, { timeout: 30000 });
    const bridgeAfter = spawnSync('ps', ['-ax', '-o', 'pid=,command='], { encoding: 'utf8' }).stdout.split('\n')
      .filter(line => line.includes(binary) && line.includes('desktop-bridge'));
    assert.equal(bridgeAfter.length, 1, `expected one shared bridge after reconnect, found ${bridgeAfter.length}`);
    const bridgeAfterPid = Number(bridgeAfter[0].trim().split(/\s+/)[0]);
    assert.notEqual(bridgeAfterPid, bridgePid);
    record('bridge_reconnect_restored', true, { old: bridgePid, current: bridgeAfterPid });
    await fixture.page.waitForFunction(() => document.querySelector('.ms-review-detail')?.innerText.includes('待确认'), null, { timeout: 20000 });
    record('review_unknown_not_auto_replayed', true);
    await shot(fixture, 'review-unknown-timeout-light-1280');

    evidence.scenarios.active = 'completed';
  } finally {
    await cleanupFixture(fixture);
    await rm(externalDir, { recursive: true, force: true }).catch(() => {});
  }
}


async function openMindspaceFor(fixture) {
  const windowPromise = fixture.app.waitForEvent('window');
  await fixture.chat.locator('#nav-knowledge').click();
  fixture.page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  fixture.page.setDefaultTimeout(30000);
  fixture.page.on('pageerror', error => evidence.errors.push(`${fixture.name} mindspace: ${error.message}`));
  await fixture.page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 20000 });
  await setWindowSize(fixture, 1280, 800);
}

async function runVisionAndScale() {
  const noVision = await makeFixture('no-vision', { vision: false, imports: ['diagram.png'] });
  try {
    await launchFixture(noVision);
    await noVision.page.waitForSelector('.ms-home-view');
    await noVision.page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 20000 });
    await openAssetBySearch(noVision, 'diagram.png');
    await noVision.page.locator('.ms-asset-split .ms-compare-toggle').click();
    await noVision.page.waitForSelector('.ms-ocr-panel');
    const panel = await noVision.page.locator('.ms-ocr-panel').innerText();
    const noVisionTech = await noVision.page.locator('.ms-ocr-panel .ms-tech-detail').allTextContents();
    record('edge_no_vision_model',
      panel.includes('暂不可用')
        && panel.includes('当前没有可用的视觉模型')
        && !panel.includes('No configured provider/model')
        && noVisionTech.some(text => text.includes('No configured provider/model'))
        && (await noVision.page.locator('.ms-ocr-actions button').count()) === 0,
      { visible: panel.slice(0, 200), technical: noVisionTech.map(text => text.slice(0, 160)) });
    await shot(noVision, 'edge-no-vision-light-1280');
  } finally { await cleanupFixture(noVision); }

  const large = await makeFixture('large', { extraNodes: 300 });
  try {
    const largeNodes = JSON.parse(cli(large, ['mindspace', 'nodes', 'list', '--limit', '1000', '--vault', large.vault, '--state', large.state, '--json']));
    const bulk = largeNodes.filter(node => node.path.startsWith('03-Knowledge/批量节点')).slice(0, 40);
    record('large_fixture_nodes', largeNodes.length >= 300 && bulk.length >= 40, { nodes: largeNodes.length, bulk: bulk.length });
    await launchFixture(large, { openMindspace: false });
    const sessionId = await large.chat.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
    assert.ok(sessionId, 'chat session id missing');
    const tabs = [
      { key: 'home', type: 'home', id: null, title: '知识首页' },
      ...bulk.map(node => ({ key: `note:${node.node_id}`, type: 'note', id: node.node_id, title: node.title || node.path })),
    ];
    const snapshot = {
      spaceId: large.spaceId,
      tabs,
      activeKey: tabs[tabs.length - 1].key,
      history: [tabs[tabs.length - 1].key],
      historyIndex: 0,
      expanded: ['03-Knowledge'],
      explorerOpen: true,
      inspectorOpen: true,
      inspectorTab: 'related',
      graphScope: 'global',
      graphRelationType: 'all',
      drafts: [],
    };
    await large.chat.evaluate(({ key, value }) => localStorage.setItem(key, value), { key: `codeleveler.mindspace.workspace.v1.${sessionId}`, value: JSON.stringify(snapshot) });
    await openMindspaceFor(large);
    await large.page.waitForFunction(() => document.querySelectorAll('.ms-tab').length >= 41, null, { timeout: 30000 });
    await large.app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
      win?.setSize(1280, 800);
    });
    await large.page.waitForFunction(() => innerWidth === 1280, null, { timeout: 10000 });
    const tabInfo = await large.page.evaluate(() => ({
      innerWidth,
      scrollWidth: document.documentElement.scrollWidth,
      tabs: document.querySelectorAll('.ms-tab').length,
      active: document.querySelector('.ms-tab.active .ms-tab-name')?.textContent ?? '',
      tabStripScrollable: document.querySelector('.ms-tabs')?.scrollWidth > document.querySelector('.ms-tabs')?.clientWidth,
    }));
    record('large_tab_set_renders_without_page_overflow', tabInfo.tabs >= 41 && tabInfo.active.includes('批量节点') && tabInfo.scrollWidth <= tabInfo.innerWidth, tabInfo);
    await large.page.locator('.ms-tab').nth(1).click();
    await large.page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('批量节点'), null, { timeout: 20000 });
    record('large_tab_set_switch_works', true);
    await shot(large, 'edge-large-tabs-light-1280');
    await large.page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
    await large.page.waitForSelector('.ms-graph-stage');
    await large.page.waitForFunction(() => {
      const stats = document.querySelector('.ms-graph-stats')?.innerText ?? '';
      return stats.includes('/ 共') && stats.includes('大图已简化');
    }, null, { timeout: 30000 });
    const graphInfo = await large.page.evaluate(() => ({
      stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
      nodes: document.querySelectorAll('.ms-gnode').length,
      edges: document.querySelectorAll('.ms-gedge').length,
      degrade: Boolean(document.querySelector('.ms-graph-degrade')),
      filters: [...document.querySelectorAll('.ms-graph-toolbar select')].map(select => select.getAttribute('aria-label')),
    }));
    record('large_graph_bounded_and_degraded', graphInfo.nodes > 100 && graphInfo.nodes <= 240 && graphInfo.degrade && graphInfo.stats.includes('大图已简化'), graphInfo);
    await shot(large, 'edge-large-graph-light-1280');
  } finally { await cleanupFixture(large); }

  const denied = await makeFixture('unauthorized-space', { seedNotes: true });
  try {
    const deniedVault = path.join(denied.temporary, 'denied-vault');
    await mkdir(deniedVault, { recursive: true });
    const secondInit = spawnSync(binary, ['mindspace', 'init', '--vault', deniedVault, '--state', denied.state, '--name', '受限 Space', '--json'], { env: denied.env, encoding: 'utf8', timeout: 30000 });
    assert.equal(secondInit.status, 0, `second mindspace init failed: ${secondInit.stdout}\n${secondInit.stderr}`);
    const deniedSpaceId = JSON.parse(secondInit.stdout).space_id;
    const deny = spawnSync('sqlite3', [path.join(denied.state, 'state.sqlite'), `UPDATE access_policies SET policy_json = json_set(policy_json, '$.default_effect', 'deny_owner') WHERE space_id = '${deniedSpaceId}'; SELECT changes();`], { encoding: 'utf8', timeout: 10000 });
    assert.equal(deny.status, 0, `policy update failed: ${deny.stderr}`);
    assert.equal(deny.stdout.trim(), '1', `expected one policy row updated: ${deny.stdout}`);
    await launchFixture(denied, { openMindspace: false });
    const deniedSid = await denied.chat.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
    assert.ok(deniedSid, 'denied fixture session id missing');
    const deniedSnapshot = {
      spaceId: deniedSpaceId,
      tabs: [{ key: 'home', type: 'home', id: null, title: '知识首页' }],
      activeKey: 'home', history: ['home'], historyIndex: 0, expanded: [], explorerOpen: true,
      inspectorOpen: true, inspectorTab: 'related', graphScope: 'global', graphRelationType: 'all', drafts: [],
    };
    await denied.chat.evaluate(({ key, value }) => localStorage.setItem(key, value), { key: `codeleveler.mindspace.workspace.v1.${deniedSid}`, value: JSON.stringify(deniedSnapshot) });
    await openMindspaceFor(denied);
    await denied.page.waitForSelector('.ms-home-view');
    await denied.page.waitForFunction(() => {
      const home = document.querySelector('.ms-home-view')?.innerText ?? '';
      const banner = document.querySelector('.ms-banner')?.innerText ?? '';
      return /不存在或无权访问/.test(banner) && home.includes('概览') && !home.includes('正在读取知识空间');
    }, null, { timeout: 20000 });
    const deniedText = await denied.page.locator('.ms-home-view').innerText();
    const deniedBanner = await denied.page.locator('.ms-banner').first().innerText();
    record('edge_unauthorized_space_falls_back_safely', deniedBanner.includes('不存在或无权访问') && deniedText.includes('概览') && !deniedText.includes('TypeError'), deniedBanner.slice(0, 200));
    await shot(denied, 'edge-unauthorized-space-light-1280');
  } finally { await cleanupFixture(denied); }
}

try {
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  const only = process.env.LEVELER_UX_CLOSURE_ONLY || '';
  if (!only || only.includes('backend')) await runBackendStates();
  if (!only || only.includes('active')) await runActiveClosure();
  if (!only || only.includes('vision')) await runVisionAndScale();
  evidence.passed = evidence.errors.length === 0;
  record('no_renderer_errors', evidence.errors.length === 0, evidence.errors);
  console.error('[ux-closure] PASS');
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  console.error(`[ux-closure] FAIL: ${error?.message || error}`);
  process.exitCode = 1;
} finally {
  await writeFile(path.join(outDir, 'closure-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}

export { evidence, makeFixture, launchFixture, cleanupFixture, cli, shot, setTheme, record, fixtures, binary, outDir, sleep, path };
