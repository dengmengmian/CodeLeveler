// R3 Knowledge Space deterministic Desktop acceptance.
//
// Real Electron + bridge + Runtime + isolated HOME/Vault; a test-only SSE
// provider. Covers navigation, user note create/edit/revision/restore, stale
// hash conflict without overwrite, search, graph, settings/health/layout
// dry-run, low-risk auto-commit policy toggle, `/remember` routing and
// persistence across renderer reload.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm } from 'node:fs/promises';
import { spawnSync, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'test-output/desktop');
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r3-fixture-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R3 fixture workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

const requests = { turns: 0, captures: 0 };
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw);
  const tools = (body.tools ?? []).map(tool => tool.function?.name);
  if (tools.includes('record_memory_observations')) {
    requests.captures += 1;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: 'r3-capture', object: 'chat.completion', created: 1, model: 'm',
      choices: [{
        index: 0,
        message: {
          role: 'assistant', content: null,
          tool_calls: [{
            id: 'call_capture', type: 'function',
            function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) },
          }],
        },
        finish_reason: 'tool_calls',
      }],
      usage: { prompt_tokens: 100, completion_tokens: 20 },
    }));
    return;
  }
  requests.turns += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'FIXTURE_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R3 Fixture', '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
await writeFile(path.join(home, 'config.toml'), `lang = "zh"
default_model = "fixture/m"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
protocol = "openai_chat"
context_window = 131072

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
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 120
recall_limit = 5
recall_max_bytes = 4096
`, { mode: 0o600 });

const evidence = { scope: 'fixture provider, isolated HOME/Vault, real Electron+bridge+Runtime', space_id: spaceId, passed: false };
const errors = [];
let app;
let page;
const launch = async () => {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20' };
  delete env.LEVELER_BINARY;
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};
const shot = async name => page.screenshot({ path: path.join(output, `r3-fixture-${name}.png`) });
const mark = label => console.error(`[r3-fixture] ${label}`);
const ensureKnowledgeOpen = async () => {
  if (!(await page.locator('.knowledge-page').isVisible().catch(() => false))) {
    await page.locator('#nav-knowledge').click();
  }
  await page.waitForSelector('.knowledge-page');
};
const toastText = async () => page.locator('.toast').last().innerText().catch(() => '');
try {
  mark('launch');
  await launch();
  mark('launched');
  // Add the isolated workspace through the real folder-picker seam.
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  mark('add-workspace-clicked');
  const group = page.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor();
  mark('group-visible');
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  await group.locator('.group-new').click();
  mark('session-clicked');
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.locator('#message').fill('你好');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('FIXTURE_OK'));
  mark('session-ready');
  evidence.session_ready = true;

  // Navigation + overview
  await page.locator('#nav-knowledge').click();
  mark('nav-clicked');
  await page.waitForSelector('.knowledge-stats');
  mark('stats-visible');
  await page.waitForFunction(() => document.querySelector('.knowledge-page')?.innerText.includes('mindspace'));
  assert.match(await page.locator('.knowledge-page').innerText(), /R3 Fixture/);
  mark('overview-done');
  evidence.overview = true;

  // Notes: create / edit / revision / restore / conflict
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^笔记$/ }).click();
  mark('notes-tab');
  await page.waitForSelector('.knowledge-toolbar');
  await page.getByRole('button', { name: '新建笔记', exact: true }).click();
  await page.waitForSelector('dialog.knowledge-note-dialog[open]');
  mark('new-note-dialog');
  const form = page.locator('dialog.knowledge-note-dialog');
  await form.locator('label').filter({ hasText: '标题' }).locator('input').fill('R3 验收笔记');
  await form.locator('label').filter({ hasText: '文件名' }).locator('input').fill('r3-fixture-note');
  await form.locator('label').filter({ hasText: 'Markdown 正文' }).locator('textarea').fill('# R3 验收\n\n初始内容 TOKEN_ONE\n');
  await form.getByRole('button', { name: '保存笔记', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('TOKEN_ONE'));
  mark('note-created');
  const vaultNote = path.join(vault, '00-Inbox', 'r3-fixture-note.md');
  assert.match(await readFile(vaultNote, 'utf8'), /TOKEN_ONE/);
  await page.getByRole('button', { name: '编辑 Markdown', exact: true }).click();
  await page.locator('.knowledge-editor').fill('# R3 验收\n\n第二版 TOKEN_TWO\n');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('TOKEN_TWO'));
  assert.match(await readFile(vaultNote, 'utf8'), /TOKEN_TWO/);
  mark('create-edit');
  evidence.create_edit = true;

  // Revision history: read the earlier revision and restore it.
  await page.waitForSelector('.knowledge-revision-row');
  const revisionCount = await page.locator('.knowledge-revision-row').count();
  assert.ok(revisionCount >= 2, `expected >=2 revisions, got ${revisionCount}`);
  const earlier = page.locator('.knowledge-revision-row').filter({ hasText: /Create/i }).first();
  await earlier.click();
  await page.waitForFunction(() => document.querySelector('.knowledge-revision-detail pre')?.textContent.includes('TOKEN_ONE'));
  await page.getByRole('button', { name: '恢复此版本', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '恢复', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('TOKEN_ONE'));
  assert.match(await readFile(vaultNote, 'utf8'), /TOKEN_ONE/);
  mark('revision-restored');
  evidence.revision_restore = true;

  // Conflict: external edit lands between opening the editor and saving.
  await page.getByRole('button', { name: '编辑 Markdown', exact: true }).click();
  await page.locator('.knowledge-editor').fill('# R3 验收\n\n本地草稿 LOCAL_DRAFT\n');
  await writeFile(vaultNote, '# External\n\n外部编辑 EXTERNAL_EDIT\n');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForSelector('.knowledge-conflict');
  const conflictText = await page.locator('.knowledge-conflict').innerText();
  assert.match(conflictText, /LOCAL_DRAFT/);
  assert.match(conflictText, /EXTERNAL_EDIT/);
  assert.match(await readFile(vaultNote, 'utf8'), /EXTERNAL_EDIT/);
  assert.doesNotMatch(await readFile(vaultNote, 'utf8'), /LOCAL_DRAFT/);
  await page.getByRole('button', { name: '重新加载服务器版本', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('EXTERNAL_EDIT'));
  mark('conflict-ok');
  evidence.conflict_no_overwrite = true;

  // Search
  const search = page.locator('.knowledge-search');
  await search.fill('EXTERNAL_EDIT');
  await page.waitForFunction(() => document.querySelector('.knowledge-node-row .knowledge-node-path')?.textContent.includes('r3-fixture-note.md'));
  await page.locator('.knowledge-node-row').first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('EXTERNAL_EDIT'));
  await search.fill('');
  mark('search-ok');
  evidence.search = true;

  // Two linked notes give the graph a real resolved Wikilink edge.
  const createNote = async (title, filename, content, token) => {
    await page.getByRole('button', { name: '新建笔记', exact: true }).click();
    await page.waitForSelector('dialog.knowledge-note-dialog[open]');
    const dialog = page.locator('dialog.knowledge-note-dialog');
    await dialog.locator('label').filter({ hasText: '标题' }).locator('input').fill(title);
    await dialog.locator('label').filter({ hasText: '文件名' }).locator('input').fill(filename);
    await dialog.locator('label').filter({ hasText: 'Markdown 正文' }).locator('textarea').fill(content);
    await dialog.getByRole('button', { name: '保存笔记', exact: true }).click();
    await page.waitForFunction(value => document.querySelector('.knowledge-markdown')?.innerText.includes(value), token);
  };
  await createNote('Graph Target', 'r3-graph-target', 'GRAPH_TARGET_TOKEN', 'GRAPH_TARGET_TOKEN');
  await createNote('Graph Source', 'r3-graph-source', 'See [[r3-graph-target]]', 'r3-graph-target');

  // Graph
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^知识图谱$/ }).click();
  await page.waitForSelector('svg.knowledge-graph-svg');
  await page.waitForSelector('svg.knowledge-graph-svg g.kg-node');
  await page.waitForSelector('svg.knowledge-graph-svg line.kg-edge-wikilink', { timeout: 30000 });
  const wikilinkEdges = await page.locator('svg.knowledge-graph-svg line.kg-edge-wikilink').count();
  assert.ok(wikilinkEdges >= 1, `expected resolved wikilink edge, got ${wikilinkEdges}`);
  const graphFilter = page.locator('.knowledge-graph .knowledge-select');
  await graphFilter.selectOption('wikilink');
  await page.waitForFunction(() => document.querySelectorAll('svg.knowledge-graph-svg line.kg-edge').length === 1);
  await graphFilter.selectOption('all');
  await page.locator('svg.knowledge-graph-svg g.kg-node circle').first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-graph-side')?.innerText.includes('关联'));
  mark('graph-ok');
  evidence.graph = { nodes: await page.locator('svg.knowledge-graph-svg g.kg-node').count(), wikilink_edges: wikilinkEdges, filter: 'wikilink' };

  // Settings: health, layout dry-run, low_auto toggle (explicit confirm)
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^设置与健康$/ }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-settings')?.innerText.includes('计划哈希'));
  const settingsText = await page.locator('.knowledge-settings').innerText();
  assert.match(settingsText, /Watcher/);
  assert.match(settingsText, /健康|体检/);
  assert.match(settingsText, /当前布局/);
  assert.match(settingsText, /默认关闭|关闭/);
  await page.getByRole('button', { name: '开启低风险自动提交', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '开启', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-settings')?.innerText.includes('已开启'));
  await page.getByRole('button', { name: '关闭低风险自动提交', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '关闭', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('.knowledge-settings')?.innerText.includes('已开启'));
  const applyLayout = page.getByRole('button', { name: '应用布局迁移', exact: true });
  let layoutApplied = false;
  if (await applyLayout.count() && await applyLayout.isEnabled()) {
    await applyLayout.click();
    await page.locator('dialog.confirm-modal').getByRole('button', { name: '应用迁移', exact: true }).click();
    await page.waitForFunction(() => (document.querySelector('.knowledge-banner')?.textContent ?? '').length > 0, null, { timeout: 30000 });
    layoutApplied = true;
  }
  mark('settings-ok');
  evidence.settings_health_layout = { health_plan: true, layout_apply: layoutApplied };
  await shot('knowledge-space');

  // `/remember` routes to MindSpace and never creates legacy memory.
  const token = `REMEMBER_${Date.now()}`;
  await page.locator('#nav-knowledge').click();
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true);
  await page.locator('#message').fill(`/remember R3 记住验收 ${token}`);
  await page.locator('#send').click();
  // The authoritative evidence is the Vault file plus the absence of legacy memory.
  const walk = async directory => {
    const found = [];
    const visit = async current => {
      let entries;
      try { entries = await readdir(current, { withFileTypes: true }); } catch { return; }
      for (const entry of entries) {
        const full = path.join(current, entry.name);
        if (entry.isDirectory()) await visit(full);
        else if (entry.isFile()) found.push(full);
      }
    };
    await visit(directory);
    return found;
  };
  let rememberedPath = null;
  for (let attempt = 0; attempt < 30 && !rememberedPath; attempt += 1) {
    for (const file of await walk(vault)) {
      if (!file.endsWith('.md')) continue;
      if ((await readFile(file, 'utf8').catch(() => '')).includes(token)) { rememberedPath = file; break; }
    }
    if (!rememberedPath) await new Promise(resolve => setTimeout(resolve, 500));
  }
  assert.ok(rememberedPath, `remembered note not found in Vault; toast=${await toastText()}`);
  const legacyMemory = await walk(path.join(home, 'memory')).catch(() => []);
  assert.equal(legacyMemory.length, 0, `legacy memory must not be written: ${legacyMemory.join(', ')}`);
  mark('remember-ok');
  evidence.remember = path.relative(vault, rememberedPath);

  // Reload persistence.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.locator('#nav-knowledge').click();
  mark('nav-clicked');
  await page.waitForSelector('.knowledge-stats');
  mark('stats-visible');
  await page.waitForFunction(() => document.querySelector('.knowledge-page')?.innerText.includes('R3 Fixture'));
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^笔记$/ }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-node-path')].some(node => node.textContent.includes('r3-fixture-note.md')));
  mark('reload-ok');
  evidence.reload_persistence = true;

  // Real runtime loss + automatic recovery. Knowledge Space re-queries the
  // authority after the runtime returns instead of keeping stale projection.
  const runtime = await page.evaluate(() => window.desktop.runtimeInfo());
  process.kill(runtime.pid, 'SIGKILL');
  await page.waitForFunction(async old => {
    try { const info = await window.desktop.runtimeInfo(); return info.pid && info.pid !== old; }
    catch { return false; }
  }, runtime.pid, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('#connection-banner')?.hidden !== false, null, { timeout: 30000 }).catch(() => {});
  await ensureKnowledgeOpen();
  await page.locator('.knowledge-page .entry-head button').first().click();
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^笔记$/ }).first().click();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-node-path')].some(node => node.textContent.includes('r3-fixture-note.md')), null, { timeout: 30000 });
  evidence.runtime_loss_recovered = true;
  mark('runtime-loss-recovered');

  // Real Desktop bridge loss + automatic reconnect resync.
  const mainPid = app.process().pid;
  const childIds = execFileSync('pgrep', ['-P', String(mainPid)], { encoding: 'utf8' }).trim().split(/\s+/).filter(Boolean);
  const children = childIds.length ? execFileSync('ps', ['-o', 'pid=,command=', '-p', childIds.join(',')], { encoding: 'utf8' }) : '';
  const bridgeLine = String(children).split('\n').find(line => line.includes('desktop-bridge'));
  const bridgePid = bridgeLine?.trim().split(/\s+/)[0];
  assert.ok(bridgePid, 'desktop bridge child pid');
  process.kill(Number(bridgePid), 'SIGKILL');
  await page.waitForFunction(() => !document.querySelector('#connection-banner')?.hidden, null, { timeout: 15000 });
  await page.waitForFunction(() => document.querySelector('#connection-banner')?.hidden, null, { timeout: 30000 });
  await ensureKnowledgeOpen();
  await page.locator('.knowledge-page .entry-head button').first().click();
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^笔记$/ }).first().click();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-node-path')].some(node => node.textContent.includes('r3-fixture-note.md')), null, { timeout: 30000 });
  evidence.bridge_loss_recovered = true;
  mark('bridge-loss-recovered');

  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r3-fixture-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r3-fixture-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r3-fixture-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
  if (!process.env.LEVELER_KEEP_R3_FIXTURE) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
