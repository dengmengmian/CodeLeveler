// MindSpace UI V1.3.1 real Electron acceptance:
// real Electron + shared Bridge + real Runtime + isolated HOME/LEVELER_HOME/
// workspace/Electron profile + deterministic test-only SSE provider.
// Covers fresh default creation, initialized-but-disabled recognition and
// read-only browse plus formal cutover enable, path conflicts, permission
// failure, partial recovery, invalid state, dark/light screenshots and
// CLI/Desktop identity consistency.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { chmod, mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const outDir = process.env.LEVELER_UI_V131_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1-3-1/evidence/real-electron');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };
const sha256 = value => createHash('sha256').update(value).digest('hex');
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

const evidence = {
  scope: 'real Electron + shared Bridge + real Runtime + isolated HOME/Vault/State/profile + test-only SSE provider',
  platform: process.platform, arch: process.arch,
  binary, binary_version: null, binary_sha256: null, runtime_head: null, runtime_tree: null,
  started_at: new Date().toISOString(), passed: false, checks: [], screenshots: [], errors: [], scenarios: {},
};
const checks = evidence.checks;
const mark = label => console.error(`[ui-v1.3.1] ${label}`);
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
  if (tools.includes('record_memory_observations')) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'v131-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message: { role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] }, finish_reason: 'tool_calls' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'v131-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'V131_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'v131-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const serverPort = server.address().port;

function configText(mindspaceSection = '', { memoryRollout = 'active' } = {}) {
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
vision = true
pricing = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "${memoryRollout}"
${mindspaceSection}`;
}

async function makeFixture(name, mindspaceSection = '') {
  const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), `leveler-ui-v131-${name}-`)));
  const home = path.join(temporary, 'home');
  const levelerHome = path.join(home, '.leveler');
  const profile = path.join(temporary, 'profile');
  const env = { ...process.env, HOME: home, LEVELER_HOME: levelerHome, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20' };
  delete env.LEVELER_DESKTOP_EXE;
  delete env.LEVELER_CONFIG_DIR;
  delete env.LEVELER_DESKTOP_PROFILE;
  delete env.DEEPSEEK_API_KEY;
  delete env.LEVELER_API_KEY;
  await mkdir(levelerHome, { recursive: true });
  await writeFile(path.join(levelerHome, 'config.toml'), configText(mindspaceSection), { mode: 0o600 });
  return { name, temporary, home, levelerHome, profile, env, app: null, chat: null, page: null };
}

function cli(fixture, args, { allowFailure = false } = {}) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 60000 });
  if (out.status !== 0 && !allowFailure) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}\n${out.stdout}`);
  if (allowFailure) return out;
  try { return JSON.parse(out.stdout); } catch { throw new Error(`leveler ${args.join(' ')} produced non-JSON: ${out.stdout}`); }
}

async function shot(page, name) {
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}

function childOf(pid, pattern) {
  try {
    const out = execFileSync('pgrep', ['-P', String(pid), '-f', pattern], { encoding: 'utf8' }).trim();
    return out ? out.split('\n').map(Number) : [];
  } catch { return []; }
}

async function closeApp(fixture) {
  if (!fixture.app) return;
  const appPid = fixture.app.process().pid;
  const bridges = childOf(appPid, 'desktop-bridge');
  const daemons = bridges.flatMap(bridge => childOf(bridge, 'serve --no-workspace'));
  await fixture.app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (!alive(appPid) && bridges.every(pid => !alive(pid))) break;
    await sleep(150);
  }
  for (const pid of new Set(daemons)) {
    if (!alive(pid)) continue;
    try { process.kill(pid, 'SIGTERM'); } catch { /* gone */ }
  }
  for (let attempt = 0; attempt < 40; attempt += 1) {
    if ([...new Set(daemons)].every(pid => !alive(pid))) break;
    await sleep(100);
  }
  fixture.app = null;
  fixture.chat = null;
  fixture.page = null;
}

async function openApp(fixture) {
  fixture.app = await electron.launch(desktopLaunchOptions({ root, profile: fixture.profile, env: fixture.env }));
  fixture.chat = await fixture.app.firstWindow();
  fixture.chat.setDefaultTimeout(30000);
  fixture.chat.on('pageerror', error => evidence.errors.push(`${fixture.name} chat: ${error.message}`));
  await fixture.chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 30000 });
  const windowPromise = fixture.app.waitForEvent('window', { timeout: 30000 });
  await fixture.chat.locator('#nav-knowledge').click();
  fixture.page = await windowPromise;
  fixture.page.setDefaultTimeout(30000);
  fixture.page.on('pageerror', error => evidence.errors.push(`${fixture.name} mindspace: ${error.message}`));
  await fixture.page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 30000 });
  return fixture.page;
}

async function waitSetup(page) {
  await page.waitForSelector('.ms-home-view .ms-setup', { timeout: 60000 });
}
async function waitWorkspaceReady(page) {
  await page.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return tree && [...tree.querySelectorAll('.ms-tree-row')].some(row => row.title.includes('03-Knowledge'));
  }, null, { timeout: 60000 });
}
async function readStoragePaths(page) {
  await page.locator('.ms-rail-btn[aria-label="设置与维护"]').click();
  await page.getByRole('tab', { name: '存储路径' }).click();
  await page.waitForSelector('.ms-storage', { timeout: 20000 });
  const values = await page.locator('.ms-storage dd').allInnerTexts();
  return { vault: values[0], state: values[1] };
}
async function cleanupFixture(fixture) {
  await closeApp(fixture);
  for (let attempt = 0; attempt < 10; attempt += 1) {
    await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
    if (!(await exists(fixture.temporary))) break;
    await sleep(300);
  }
}

try {
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  evidence.binary_sha256 = sha256(await readFile(binary));
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.runtime_tree = spawnSync('git', ['rev-parse', 'HEAD^{tree}'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();

  // ------------------------------------------------- Scenario A: fresh HOME
  mark('scenario-a: fresh HOME default creation and restart');
  const fresh = await makeFixture('fresh');
  try {
    const expectedVault = path.join(fresh.home, 'Documents', 'leveler-mindspace');
    const expectedState = path.join(fresh.levelerHome, 'mindspace');
    let page = await openApp(fresh);
    await waitSetup(page);
    const setupText = await page.locator('.ms-home-view').innerText();
    record('fresh_home_shows_initial_setup', setupText.includes('创建知识空间') && !setupText.includes('已找到知识空间'), setupText.slice(0, 400));
    await shot(page, 'a-fresh-light');
    await page.getByRole('button', { name: '切换到深色主题' }).click().catch(() => {});
    await shot(page, 'a-fresh-dark');
    await page.getByRole('button', { name: '切换到浅色主题' }).click().catch(() => {});
    await page.getByRole('button', { name: '创建知识空间' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('.ms-advanced-summary').click();
    const defaults = {
      name: await dialog.getByRole('textbox', { name: '空间名称' }).inputValue(),
      vault: await dialog.getByRole('textbox', { name: '笔记与资料目录' }).inputValue(),
      state: await dialog.getByRole('textbox', { name: '状态目录' }).inputValue(),
    };
    record('fresh_home_create_defaults_are_authoritative',
      defaults.name === '我的知识空间'
        && defaults.vault === expectedVault
        && defaults.state === expectedState
        && path.basename(defaults.vault) === 'leveler-mindspace',
      defaults);
    await shot(page, 'a-create-dialog-defaults');
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);
    const createdConfig = await readFile(path.join(fresh.levelerHome, 'config.toml'), 'utf8');
    const spaceId = /space_id = "([^"]+)"/.exec(createdConfig)?.[1];
    record('fresh_home_create_succeeds_with_new_defaults',
      Boolean(spaceId)
        && createdConfig.includes(`vault_path = "${defaults.vault}"`)
        && createdConfig.includes(`state_path = "${expectedState}"`)
        && createdConfig.includes('enabled = true')
        && await exists(path.join(expectedVault, 'Home.md')),
      { spaceId, defaults });
    await shot(page, 'a-created');

    // Create a Markdown note through the real Desktop UI.
    await page.getByRole('button', { name: '新建笔记', exact: true }).first().click();
    await page.waitForFunction(() => document.querySelector('.ms-doc-title')?.textContent?.includes('未命名笔记'), null, { timeout: 30000 });
    const nodesAfterCreate = cli(fresh, ['mindspace', 'nodes', 'list', '--json']);
    const cliStatus = cli(fresh, ['mindspace', 'status', '--json']);
    record('desktop_created_note_matches_cli_identity',
      nodesAfterCreate.some(node => node.title === '未命名笔记')
        && cliStatus.initialized === true
        && cliStatus.enabled === true
        && cliStatus.vault_path === defaults.vault
        && cliStatus.state_path === expectedState
        && cliStatus.spaces[0].space_id === spaceId,
      { cliStatus, titles: nodesAfterCreate.map(node => node.title) });
    await shot(page, 'a-note-created');

    // Restart Electron and verify the original space opens without setup.
    await closeApp(fresh);
    page = await openApp(fresh);
    await waitWorkspaceReady(page);
    await page.waitForFunction(() => document.body.innerText.includes('未命名笔记'), null, { timeout: 30000 });
    const setupAfterRestart = await page.locator('.ms-home-view .ms-setup').count();
    const restartedPaths = await readStoragePaths(page);
    const restartedStatus = cli(fresh, ['mindspace', 'status', '--json']);
    const nodesAfterRestart = cli(fresh, ['mindspace', 'nodes', 'list', '--json']);
    const createdNoteCount = (list) => list.filter(node => node.title === '未命名笔记').length;
    record('restart_opens_original_space_without_duplicate_init',
      setupAfterRestart === 0
        && restartedStatus.spaces.length === 1
        && restartedStatus.spaces[0].space_id === spaceId
        && restartedStatus.spaces[0].node_count >= 1
        && createdNoteCount(nodesAfterCreate) === 1
        && createdNoteCount(nodesAfterRestart) === 1
        && await realpath(restartedPaths.vault) === await realpath(expectedVault),
      { setupAfterRestart, restartedStatus, restartedPaths, before: nodesAfterCreate.map(n => n.title), after: nodesAfterRestart.map(n => n.title) });
    await shot(page, 'a-restarted');
    evidence.scenarios.a = { vault: defaults.vault, state: expectedState, space_id: spaceId, node_count: nodesAfterCreate.length };
  } finally {
    await cleanupFixture(fresh);
  }

  // ------------------------------------ Scenario B: initialized but disabled
  mark('scenario-b: initialized disabled recognition, browse, formal enable');
  const disabled = await makeFixture('disabled');
  try {
    const vault = path.join(disabled.home, 'Documents', 'legacy-explicit-space');
    const state = path.join(disabled.levelerHome, 'mindspace');
    const init = cli(disabled, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', '已存在空间', '--json']);
    cli(disabled, ['mindspace', 'notes', 'create', '已有笔记', '--vault', vault, '--state', state, '--content', '# 已有笔记\n\n已初始化但未启用。\n', '--json']);
    cli(disabled, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
    const config = configText(`
[mindspace]
enabled = false
vault_path = "${vault}"
state_path = "${state}"
space_id = "${init.space_id}"
auto_capture = false
auto_dream = false
`);
    await writeFile(path.join(disabled.levelerHome, 'config.toml'), config, { mode: 0o600 });
    const configHash = sha256(config);
    const nodesBefore = cli(disabled, ['mindspace', 'nodes', 'list', '--json']);

    let page = await openApp(disabled);
    await waitSetup(page);
    const foundText = await page.locator('.ms-home-view').innerText();
    record('disabled_space_is_recognized_not_offered_for_recreation',
      foundText.includes('已找到知识空间')
        && foundText.includes('已存在空间')
        && foundText.includes('尚未启用')
        && await page.getByRole('button', { name: '创建知识空间' }).count() === 0
        && await page.getByRole('button', { name: '打开知识空间' }).count() === 1
        && await page.getByRole('button', { name: '启用记忆' }).count() === 1,
      foundText.slice(0, 600));
    await shot(page, 'b-initialized-disabled-card');
    record('opening_disabled_space_does_not_enable_backend',
      sha256(await readFile(path.join(disabled.levelerHome, 'config.toml'))) === configHash,
      { configHash });

    await page.getByRole('button', { name: '打开知识空间' }).click();
    await waitWorkspaceReady(page);
    await page.waitForFunction(() => document.querySelector('.ms-browse-banner')?.innerText.includes('只读浏览'), null, { timeout: 30000 });
    await page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('已有笔记'), null, { timeout: 30000 });
    await page.locator('.ms-recent-link').filter({ hasText: '已有笔记' }).click();
    await page.waitForFunction(() => document.querySelector('.ms-note-view')?.innerText.includes('已初始化但未启用'), null, { timeout: 30000 });
    const browseText = await page.locator('.ms-note-view').innerText();
    const configAfterBrowse = await readFile(path.join(disabled.levelerHome, 'config.toml'), 'utf8');
    const statusAfterBrowse = cli(disabled, ['mindspace', 'status', '--json']);
    record('disabled_space_can_be_browsed_read_only',
      browseText.includes('已初始化但未启用')
        && await page.locator('.ms-note-view[data-mode="read"]').isVisible()
        && await page.locator('.ms-mode-btn[data-note-mode="edit"]').isDisabled()
        && await page.locator('.ms-mode-btn[data-note-mode="source"]').isDisabled()
        && !(await page.locator('.cm-editor').count())
        && sha256(configAfterBrowse) === configHash
        && statusAfterBrowse.initialized === true
        && statusAfterBrowse.enabled === false,
      { browseText: browseText.slice(0, 300), enabled: statusAfterBrowse.enabled });
    await shot(page, 'b-disabled-read-only-browse');

    // Open settings -> maintenance and enable via the existing controlled cutover UI.
    await page.locator('.ms-rail-btn[aria-label="设置与维护"]').click();
    await page.getByRole('tab', { name: '备份与切换', exact: true }).click();
    await page.waitForFunction(() => document.body.innerText.includes('记忆后端切换'), null, { timeout: 30000 });
    await page.waitForFunction(() => [...document.querySelectorAll('button')].some(button => button.textContent?.trim() === '启用 MindSpace' && !button.disabled), null, { timeout: 30000 });
    await shot(page, 'b-cutover-preflight');
    await page.getByRole('button', { name: '启用 MindSpace', exact: true }).click();
    const confirm = page.locator('.confirm-modal');
    await confirm.waitFor({ state: 'visible', timeout: 30000 });
    await shot(page, 'b-cutover-confirm');
    await confirm.getByRole('button', { name: '启用 MindSpace', exact: true }).click();
    let enabledStatus = null;
    for (let attempt = 0; attempt < 60; attempt += 1) {
      enabledStatus = cli(disabled, ['mindspace', 'status', '--json']);
      if (enabledStatus.enabled === true) break;
      await sleep(300);
    }
    assert.ok(enabledStatus?.enabled === true, `cutover did not enable MindSpace: ${JSON.stringify(enabledStatus)}`);
    await sleep(1200);
    const homeTab = page.locator('.ms-tab').filter({ hasText: '知识首页' });
    if (await homeTab.count()) await homeTab.first().click();
    else await page.locator('.ms-rail-btn[aria-label="MindSpace 工作区"]').click();
    await page.waitForFunction(() => document.querySelector('.ms-home-view .ms-home-title') && !document.querySelector('.ms-browse-banner'), null, { timeout: 30000 });
    await waitWorkspaceReady(page);
    const enabledConfig = await readFile(path.join(disabled.levelerHome, 'config.toml'), 'utf8');
    const nodesAfter = cli(disabled, ['mindspace', 'nodes', 'list', '--json']);
    const enabledSpaceId = /space_id = "([^"]+)"/.exec(enabledConfig)?.[1];
    record('formal_cutover_enables_existing_space_preserving_identity_and_nodes',
      enabledStatus.enabled === true
        && enabledStatus.initialized === true
        && enabledStatus.spaces[0].space_id === init.space_id
        && enabledSpaceId === init.space_id
        && nodesAfter.length === nodesBefore.length
        && nodesAfter.some(node => node.title === '已有笔记')
        && await exists(path.join(state, 'cutover')),
      { enabledStatus, enabledSpaceId, before: nodesBefore.length, after: nodesAfter.length });
    await shot(page, 'b-enabled-workspace');
    evidence.scenarios.b = { space_id: init.space_id, vault, state, nodes_before: nodesBefore.length, nodes_after: nodesAfter.length };
  } finally {
    await cleanupFixture(disabled);
  }

  // ------------------------------------------- Scenario C: path conflicts
  mark('scenario-c: non-empty target conflict and retry with valid paths');
  const conflict = await makeFixture('conflict');
  try {
    const occupiedVault = path.join(conflict.home, 'Documents', 'leveler-mindspace');
    const occupiedFile = path.join(occupiedVault, 'keep.txt');
    await mkdir(occupiedVault, { recursive: true });
    await writeFile(occupiedFile, 'keep-this-user-file\n');
    const occupiedHash = sha256(await readFile(occupiedFile));
    const page = await openApp(conflict);
    await waitSetup(page);
    await page.getByRole('button', { name: '创建知识空间' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('.ms-advanced-summary').click();
    const vaultInput = dialog.getByRole('textbox', { name: '笔记与资料目录' });
    const stateInput = dialog.getByRole('textbox', { name: '状态目录' });
    await vaultInput.fill(occupiedVault);
    const freshState = path.join(conflict.levelerHome, 'fresh-state');
    await stateInput.fill(freshState);
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    await dialog.locator('.ms-error-line').waitFor({ state: 'visible', timeout: 30000 });
    const errorText = await dialog.locator('.ms-error-line').innerText();
    const preservedValues = { vault: await vaultInput.inputValue(), state: await stateInput.inputValue() };
    record('non_empty_vault_is_safely_rejected_with_specific_copy',
      errorText.includes('目标文件夹包含其他内容')
        && !/std::|panicked|DIRECTORY_NOT_EMPTY|\.rs:/.test(errorText)
        && preservedValues.vault === occupiedVault
        && preservedValues.state === freshState
        && sha256(await readFile(occupiedFile)) === occupiedHash
        && !(await exists(freshState)),
      { errorText, preservedValues, occupiedHash });
    await shot(page, 'c-directory-conflict');

    const validVault = path.join(conflict.home, 'Documents', '有效 空间 leveler-mindspace');
    const validState = path.join(conflict.levelerHome, '状态 目录');
    await vaultInput.fill(validVault);
    await stateInput.fill(validState);
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);
    record('conflict_retry_with_new_paths_succeeds_and_keeps_original',
      await exists(path.join(validVault, 'Home.md'))
        && await exists(path.join(validState, 'state.sqlite'))
        && sha256(await readFile(occupiedFile)) === occupiedHash,
      { validVault, validState });
    await shot(page, 'c-created-with-unicode-space-path');
  } finally {
    await cleanupFixture(conflict);
  }

  // ------------------------- Scenario D: partial init, mismatch, permission
  mark('scenario-d: partial recovery, permission failure and invalid state');
  const partial = await makeFixture('partial');
  try {
    const vault = path.join(partial.home, 'Partial Notes');
    const state = path.join(partial.levelerHome, 'partial-state');
    await mkdir(path.join(vault, '03-Knowledge'), { recursive: true });
    await mkdir(path.join(vault, '00-Inbox'), { recursive: true });
    await mkdir(state, { recursive: true });
    await writeFile(path.join(vault, 'Home.md'), '# Home\n\npartial-home-content\n');
    await writeFile(path.join(partial.levelerHome, 'config.toml'), configText(`
[mindspace]
enabled = false
vault_path = "${vault}"
state_path = "${state}"
`), { mode: 0o600 });
    const page = await openApp(partial);
    await waitSetup(page);
    const recoveryText = await page.locator('.ms-home-view').innerText();
    record('partial_initialization_is_detected_with_recovery_action',
      recoveryText.includes('知识空间初始化未完成')
        && recoveryText.includes('不会被删除')
        && await page.getByRole('button', { name: '恢复初始化' }).count() === 1,
      recoveryText.slice(0, 500));
    await shot(page, 'd-partial-incomplete');
    await page.getByRole('button', { name: '恢复初始化' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    const prefilled = {
      vault: await dialog.getByRole('textbox', { name: '笔记与资料目录' }).inputValue(),
      state: await dialog.getByRole('textbox', { name: '状态目录' }).inputValue(),
    };
    record('partial_recovery_dialog_prefills_existing_paths', prefilled.vault === vault && prefilled.state === state, prefilled);
    await dialog.getByRole('button', { name: '恢复并启用' }).click();
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);
    const homeAfter = await readFile(path.join(vault, 'Home.md'), 'utf8');
    record('partial_recovery_completes_without_deleting_user_content',
      homeAfter.includes('partial-home-content')
        && await exists(path.join(state, 'state.sqlite')),
      { homeAfter: homeAfter.slice(0, 200) });
    await shot(page, 'd-partial-recovered');
  } finally {
    await cleanupFixture(partial);
  }

  const permission = await makeFixture('permission');
  try {
    const lockedParent = path.join(permission.home, 'locked-parent');
    await mkdir(lockedParent, { recursive: true });
    await chmod(lockedParent, 0o500);
    try {
      const page = await openApp(permission);
      await waitSetup(page);
      await page.getByRole('button', { name: '创建知识空间' }).click();
      const dialog = page.locator('.ms-setup-dialog');
      await dialog.waitFor({ state: 'visible' });
      await dialog.locator('.ms-advanced-summary').click();
      await dialog.getByRole('textbox', { name: '笔记与资料目录' }).fill(path.join(lockedParent, 'vault'));
      await dialog.getByRole('textbox', { name: '状态目录' }).fill(path.join(permission.levelerHome, 'state-permission'));
      await dialog.getByRole('button', { name: '创建并启用' }).click();
      await dialog.locator('.ms-error-line').waitFor({ state: 'visible', timeout: 30000 });
      const permissionError = await dialog.locator('.ms-error-line').innerText();
      record('permission_failure_is_classified_without_raw_os_error',
        permissionError.includes('无法写入所选目录')
          && !/Permission denied|ENOENT|\.rs:/.test(permissionError)
          && await dialog.getByRole('textbox', { name: '笔记与资料目录' }).inputValue() === path.join(lockedParent, 'vault'),
        { permissionError });
      await shot(page, 'd-permission-failure');
    } finally {
      await chmod(lockedParent, 0o700);
    }
  } finally {
    await cleanupFixture(permission);
  }

  const mismatch = await makeFixture('mismatch');
  try {
    const goodVault = path.join(mismatch.home, 'good-vault');
    const goodState = path.join(mismatch.levelerHome, 'good-state');
    const missingVault = path.join(mismatch.home, 'missing-vault');
    const init = cli(mismatch, ['mindspace', 'init', '--vault', goodVault, '--state', goodState, '--name', '身份空间', '--json']);
    await writeFile(path.join(mismatch.levelerHome, 'config.toml'), configText(`
[mindspace]
enabled = false
vault_path = "${missingVault}"
state_path = "${goodState}"
space_id = "${init.space_id}"
`), { mode: 0o600 });
    const configHash = sha256(await readFile(path.join(mismatch.levelerHome, 'config.toml')));
    const page = await openApp(mismatch);
    await waitSetup(page);
    const invalidText = await page.locator('.ms-home-view').innerText();
    record('invalid_or_inaccessible_state_is_not_reported_as_create_required',
      invalidText.includes('无法打开知识空间')
        && invalidText.includes('无法找到知识空间笔记目录')
        && !invalidText.includes('请选择创建或打开知识空间')
        && sha256(await readFile(path.join(mismatch.levelerHome, 'config.toml'))) === configHash,
      invalidText.slice(0, 500));
    await shot(page, 'd-invalid-state');
  } finally {
    await cleanupFixture(mismatch);
  }

  // ---- Scenario D2: create succeeds but the response is lost (unknown outcome)
  mark('scenario-d2: dropped create response is reconciled from authoritative state');
  const interrupted = await makeFixture('interrupted');
  try {
    const vault = path.join(interrupted.home, 'Interrupted Notes');
    const state = path.join(interrupted.levelerHome, 'interrupted-state');
    const page = await openApp(interrupted);
    await waitSetup(page);
    await page.getByRole('button', { name: '创建知识空间' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('.ms-advanced-summary').click();
    await dialog.getByRole('textbox', { name: '笔记与资料目录' }).fill(vault);
    await dialog.getByRole('textbox', { name: '状态目录' }).fill(state);
    // Fault injection at the Electron main -> renderer delivery boundary:
    // the real Runtime executes the create command, but its response event is
    // dropped. Status/other events continue to flow over the real bridge.
    await interrupted.app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('mindspace.html'));
      const wc = win.webContents;
      const original = wc.send.bind(wc);
      globalThis.__droppedConfigureResponse = false;
      wc.send = function patchedSend(channel, ...args) {
        if (channel === 'desktop:event' && !globalThis.__droppedConfigureResponse) {
          const frame = args[0];
          if (frame?.event === 'runtime'
            && frame.data?.type === 'mind_space_action_finished'
            && frame.data?.action === 'configure_space') {
            globalThis.__droppedConfigureResponse = true;
            return;
          }
        }
        return original(channel, ...args);
      };
    });
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    const disabledWhilePending = await dialog.locator('button[type="submit"]').isDisabled();
    await page.waitForFunction(() => {
      const line = document.querySelector('.ms-setup-dialog .ms-error-line');
      return line && !line.hidden && line.textContent.includes('无法确认创建结果');
    }, null, { timeout: 45000 });
    const verifying = await page.evaluate(() => document.querySelector('.ms-setup-dialog .ms-error-line')?.textContent ?? '');
    const dropped = await interrupted.app.evaluate(() => Boolean(globalThis.__droppedConfigureResponse));
    await shot(page, 'd-unknown-result-verifying');
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);
    const finalStatus = cli(interrupted, ['mindspace', 'status', '--json']);
    const finalConfig = await readFile(path.join(interrupted.levelerHome, 'config.toml'), 'utf8');
    const spacesInConfig = (finalConfig.match(/^space_id = /gm) ?? []).length;
    record('dropped_create_response_is_reconciled_without_blind_retry',
      dropped === true
        && verifying.includes('无法确认创建结果')
        && !verifying.includes('/private/')
        && disabledWhilePending === true
        && finalStatus.initialized === true
        && finalStatus.enabled === true
        && finalStatus.spaces.length === 1
        && finalStatus.spaces[0].vault_path === vault
        && finalStatus.state_path === state
        && spacesInConfig === 1
        && await exists(path.join(vault, 'Home.md')),
      { dropped, verifying, disabledWhilePending, finalStatus, spacesInConfig });
    await shot(page, 'd-unknown-result-reconciled');
    evidence.scenarios.interrupted = { space_id: finalStatus.spaces[0].space_id, vault, state };
  } finally {
    await cleanupFixture(interrupted);
  }

  evidence.passed = true;
} catch (error) {
  evidence.failure = String(error?.stack ?? error?.message ?? error);
  evidence.passed = false;
} finally {
  server.close();
  evidence.finished_at = new Date().toISOString();
  evidence.checks = checks;
  for (const fixture of []) await cleanupFixture(fixture).catch(() => {});
  await writeFile(path.join(outDir, 'acceptance.json'), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify({ passed: evidence.passed, checks: evidence.checks.map(item => ({ name: item.name, passed: item.passed })), failure: evidence.failure, screenshots: evidence.screenshots, outDir }, null, 2));
  if (!evidence.passed) process.exitCode = 1;
}
