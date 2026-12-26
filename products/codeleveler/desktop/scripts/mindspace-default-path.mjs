// MindSpace default Vault directory real Electron acceptance:
// real Electron + shared Bridge + real Runtime + isolated HOME/LEVELER_HOME/
// workspace/Electron profile + deterministic test-only SSE provider.
// Covers new-user default initialization (leveler-mindspace), explicit path
// priority (including the legacy default path), CLI/Desktop/Runtime path
// agreement, restart persistence and no automatic migration of old data.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const outDir = process.env.LEVELER_MINDSPACE_PATH_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-default-vault-path/evidence/real-electron');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = async file => { try { await stat(file); return true; } catch { return false; } };
const sha256 = value => createHash('sha256').update(value).digest('hex');
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

const evidence = {
  scope: 'real Electron + shared Bridge + real Runtime + isolated HOME/LEVELER_HOME/workspace/profile + test-only SSE provider',
  platform: process.platform, arch: process.arch,
  binary, binary_version: null, binary_sha256: null, runtime_head: null, runtime_tree: null,
  started_at: new Date().toISOString(), passed: false, checks: [], screenshots: [], errors: [],
  scenarios: {},
};
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed: Boolean(passed), detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
};
const mark = label => console.error(`[mindspace-path] ${label}`);

// ------------------------------------------------------------ fixture provider
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  if (tools.includes('record_memory_observations')) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'path-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message: { role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] }, finish_reason: 'tool_calls' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'path-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'PATH_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'path-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const serverPort = server.address().port;

function configText(mindspaceSection = '') {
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
rollout = "active"
${mindspaceSection}`;
}

async function makeFixture(name) {
  const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), `leveler-mindspace-path-${name}-`)));
  const home = path.join(temporary, 'home');
  const levelerHome = path.join(home, '.leveler');
  const profile = path.join(temporary, 'profile');
  const workspace = path.join(temporary, 'workspace');
  await mkdir(levelerHome, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), `# mindspace default path ${name}\n`);
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.'], { cwd: workspace });
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
  const env = { ...process.env, HOME: home, LEVELER_HOME: levelerHome, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '6' };
  delete env.LEVELER_DESKTOP_EXE;
  delete env.LEVELER_CONFIG_DIR;
  delete env.DEEPSEEK_API_KEY;
  delete env.LEVELER_API_KEY;
  const fixture = { name, temporary, home, levelerHome, profile, workspace, env, app: null, chat: null, page: null };
  await writeFile(path.join(levelerHome, 'config.toml'), configText(), { mode: 0o600 });
  return fixture;
}

function cli(fixture, args, { allowFailure = false } = {}) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 60000 });
  if (out.status !== 0 && !allowFailure) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}\n${out.stdout}`);
  if (allowFailure) return out;
  return JSON.parse(out.stdout);
}

async function shot(page, name) {
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}

async function bridgePids(app) {
  try {
    return execFileSync('pgrep', ['-P', String(app.process().pid), '-f', 'desktop-bridge'], { encoding: 'utf8' })
      .trim().split('\n').filter(Boolean).map(Number);
  } catch { return []; }
}

async function closeApp(fixture) {
  if (!fixture.app) return { bridge_pids: [], exited: true };
  const pids = await bridgePids(fixture.app);
  await fixture.app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (pids.every(pid => !alive(pid))) break;
    await sleep(120);
  }
  const exited = pids.every(pid => !alive(pid));
  fixture.app = null;
  fixture.chat = null;
  fixture.page = null;
  return { bridge_pids: pids, exited };
}

async function openMindspace(fixture) {
  const launchEnv = { ...fixture.env, LEVELER_BINARY: binary };
  fixture.app = await electron.launch(desktopLaunchOptions({ root, profile: fixture.profile, env: launchEnv }));
  fixture.chat = await fixture.app.firstWindow();
  fixture.chat.setDefaultTimeout(30000);
  fixture.chat.on('pageerror', error => evidence.errors.push(`${fixture.name} chat: ${error.message}`));
  await fixture.chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 30000 });
  await fixture.app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, fixture.workspace);
  await fixture.chat.locator('#add-workspace').click();
  const group = fixture.chat.locator(`.workspace-group[data-workspace-path="${fixture.workspace}"]`);
  await group.waitFor({ timeout: 15000 });
  await group.locator('.group-new').click();
  await fixture.chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 20000 });
  const windowPromise = fixture.app.waitForEvent('window');
  await fixture.chat.locator('#nav-knowledge').click();
  fixture.page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 20000))]);
  fixture.page.setDefaultTimeout(30000);
  fixture.page.on('pageerror', error => evidence.errors.push(`${fixture.name} mindspace: ${error.message}`));
  await fixture.page.waitForFunction(() => window.desktop && document.querySelector('.ms-shell'), null, { timeout: 20000 });
  return fixture.page;
}

async function waitWorkspaceReady(page) {
  await page.waitForFunction(() => {
    const tree = document.querySelector('.ms-explorer-scroll');
    return tree && [...tree.querySelectorAll('.ms-tree-row')].some(row => row.title.includes('03-Knowledge'));
  }, null, { timeout: 30000 });
}

async function waitSetupReady(page) {
  await page.waitForSelector('.ms-home-view .ms-setup', { timeout: 30000 });
}

async function readStoragePaths(page) {
  await page.locator('.ms-rail-btn[aria-label="设置与维护"]').click();
  await page.getByRole('tab', { name: '存储路径' }).click();
  await page.waitForSelector('.ms-storage', { timeout: 20000 });
  const values = await page.locator('.ms-storage dd').allInnerTexts();
  return { vault: values[0], state: values[1] };
}

async function ensureHome(page) {
  if (!(await page.locator('.ms-home-view').count())) {
    await page.locator('.ms-tab').filter({ hasText: '知识首页' }).first().click();
    await page.waitForSelector('.ms-home-view', { timeout: 20000 });
  }
}

async function cleanupFixture(fixture) {
  await closeApp(fixture);
  for (let attempt = 0; attempt < 10; attempt += 1) {
    await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
    if (!(await exists(fixture.temporary))) break;
    await sleep(300);
  }
  return !(await exists(fixture.temporary));
}

try {
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  evidence.binary_sha256 = sha256(await readFile(binary));
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.runtime_tree = spawnSync('git', ['rev-parse', 'HEAD^{tree}'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();

  // -------------------------------------------- Scenario A: fresh user default
  mark('scenario-a: new user default');
  const fresh = await makeFixture('fresh');
  try {
    const oldDefault = path.join(fresh.home, 'Documents', 'MindSpace');
    const newDefault = path.join(fresh.home, 'Documents', 'leveler-mindspace');
    const expectedState = path.join(await realpath(fresh.levelerHome), 'mindspace');
    await mkdir(oldDefault, { recursive: true });
    await writeFile(path.join(oldDefault, 'old-user-note.md'), '# 旧默认目录笔记\n\n不应被自动迁移或改写。\n');
    const oldNoteHash = sha256(await readFile(path.join(oldDefault, 'old-user-note.md')));

    let page = await openMindspace(fresh);
    await waitSetupReady(page);
    const setupState = await page.evaluate(() => ({
      text: document.querySelector('.ms-home-view')?.innerText ?? '',
      legacyPath: document.querySelector('.ms-setup-status')?.innerText ?? '',
    }));
    assert.ok(setupState.text.includes('创建知识空间'), setupState.text);
    await shot(page, 'fresh-setup');

    await page.getByRole('button', { name: '创建知识空间' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('.ms-advanced-summary').click();
    const shown = {
      vault: await dialog.getByRole('textbox', { name: '笔记与资料目录' }).inputValue(),
      state: await dialog.getByRole('textbox', { name: '状态目录' }).inputValue(),
    };
    record('desktop_setup_shows_new_default_vault_and_state',
      shown.vault === newDefault && path.basename(shown.vault) === 'leveler-mindspace'
        && shown.state === expectedState,
      shown);
    await shot(page, 'fresh-setup-dialog');
    await dialog.getByRole('textbox', { name: '空间名称' }).fill('默认目录验收空间');
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);

    const savedConfig = await readFile(path.join(fresh.levelerHome, 'config.toml'), 'utf8');
    const savedVault = /vault_path = "([^"]+)"/.exec(savedConfig)?.[1];
    const savedState = /state_path = "([^"]+)"/.exec(savedConfig)?.[1];
    const savedSpaceId = /space_id = "([^"]+)"/.exec(savedConfig)?.[1];
    record('desktop_initialized_new_default_vault',
      await exists(path.join(newDefault, 'Home.md'))
        && await exists(path.join(newDefault, '00-Inbox'))
        && await exists(path.join(newDefault, '03-Knowledge'))
        && await exists(path.join(newDefault, '.mindspace'))
        && (!await exists(path.join(oldDefault, 'Home.md')))
        && sha256(await readFile(path.join(oldDefault, 'old-user-note.md'))) === oldNoteHash,
      { newDefault, oldDefault, savedConfig });
    record('desktop_setup_persists_new_default_paths',
      savedVault != null && await realpath(savedVault) === await realpath(newDefault)
        && savedState != null && await realpath(savedState) === await realpath(expectedState)
        && savedConfig.includes('enabled = true'),
      { savedVault, savedState });

    const runtimePaths = await readStoragePaths(page);
    const cliStatus = cli(fresh, ['mindspace', 'status', '--json']);
    const cliHealth = cli(fresh, ['mindspace', 'health', '--json']);
    record('desktop_cli_runtime_agree_on_new_default_vault',
      await realpath(runtimePaths.vault) === await realpath(newDefault)
        && await realpath(runtimePaths.state) === await realpath(expectedState)
        && await realpath(cliStatus.vault_path) === await realpath(newDefault)
        && cliStatus.initialized === true
        && await realpath(cliHealth.vault_path) === await realpath(newDefault),
      { runtimePaths, cliStatus, cliHealth });
    await shot(page, 'fresh-storage-paths');

    const closed = await closeApp(fresh);
    record('runtime_bridge_exits_on_desktop_close', closed.exited, closed);

    const created = cli(fresh, ['mindspace', 'notes', 'create', '默认目录笔记', '--content', '# 默认目录笔记\n\n命令行与桌面端共享默认目录。\n', '--json']);
    record('cli_default_path_writes_into_new_default_vault',
      created.outcome?.status === 'applied'
        && await exists(path.join(newDefault, created.outcome.path)),
      created.outcome);
    await sleep(500);

    page = await openMindspace(fresh);
    await waitWorkspaceReady(page);
    await ensureHome(page);
    await page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('默认目录笔记'), null, { timeout: 30000 });
    const restartedPaths = await readStoragePaths(page);
    const notesAfter = cli(fresh, ['mindspace', 'notes', 'list', '--json']);
    const restartedStatus = cli(fresh, ['mindspace', 'status', '--json']);
    const restartedConfig = await readFile(path.join(fresh.levelerHome, 'config.toml'), 'utf8');
    record('restart_keeps_new_default_vault_and_cli_note_visible_in_desktop',
      await realpath(restartedPaths.vault) === await realpath(newDefault)
        && await realpath(restartedPaths.state) === await realpath(expectedState)
        && notesAfter.some(note => note.title === '默认目录笔记')
        && await exists(path.join(newDefault, 'Home.md'))
        && !await exists(path.join(oldDefault, 'Home.md'))
        && sha256(await readFile(path.join(oldDefault, 'old-user-note.md'))) === oldNoteHash,
      { restartedPaths, notes: notesAfter.map(note => note.title) });
    record('space_identity_preserved_across_cli_note_and_restart',
      savedSpaceId != null
        && cliStatus.spaces?.some(space => space.space_id === savedSpaceId)
        && restartedStatus.spaces?.some(space => space.space_id === savedSpaceId)
        && restartedConfig.includes(`space_id = "${savedSpaceId}"`),
      { savedSpaceId, cliSpaces: cliStatus.spaces?.map(space => space.space_id), restartedSpaces: restartedStatus.spaces?.map(space => space.space_id) });
    await shot(page, 'fresh-restarted');

    evidence.scenarios.fresh = {
      home: fresh.home,
      old_default: oldDefault,
      new_default: newDefault,
      old_note_sha256: oldNoteHash,
      new_default_home_sha256: sha256(await readFile(path.join(newDefault, 'Home.md'))),
      space_id: savedSpaceId,
      saved_vault: savedVault,
      saved_state: savedState,
    };
  } finally {
    await cleanupFixture(fresh);
  }

  // ------------------------- Scenario B: explicit path wins; old path untouched
  mark('scenario-b: explicit old default path');
  const legacy = await makeFixture('legacy');
  try {
    const oldVault = path.join(legacy.home, 'Documents', 'MindSpace');
    const newDefault = path.join(legacy.home, 'Documents', 'leveler-mindspace');
    const state = path.join(legacy.levelerHome, 'mindspace');
    const init = cli(legacy, ['mindspace', 'init', '--vault', oldVault, '--state', state, '--name', '旧目录验收空间', '--json']);
    const created = cli(legacy, ['mindspace', 'notes', 'create', '旧目录笔记', '--vault', oldVault, '--state', state, '--content', '# 旧目录笔记\n\n显式路径优先。\n', '--json']);
    const oldNoteFile = path.join(oldVault, created.outcome.path);
    const oldNoteHash = sha256(await readFile(oldNoteFile));
    const oldHomeHash = sha256(await readFile(path.join(oldVault, 'Home.md')));
    const explicitConfig = configText(`
[mindspace]
enabled = true
vault_path = "${oldVault}"
state_path = "${state}"
space_id = "${init.space_id}"
auto_capture = false
auto_dream = false
`);
    await writeFile(path.join(legacy.levelerHome, 'config.toml'), explicitConfig, { mode: 0o600 });
    const configHash = sha256(explicitConfig);
    assert.equal(await exists(newDefault), false);

    let page = await openMindspace(legacy);
    await waitWorkspaceReady(page);
    const setupPresent = await page.locator('.ms-home-view .ms-setup').count();
    const homeText = await page.locator('.ms-home-view').innerText();
    const runtimePaths = await readStoragePaths(page);
    const configAfter = await readFile(path.join(legacy.levelerHome, 'config.toml'), 'utf8');
    record('explicit_old_vault_wins_over_new_default',
      setupPresent === 0
        && await realpath(runtimePaths.vault) === await realpath(oldVault)
        && await realpath(runtimePaths.state) === await realpath(state)
        && !await exists(newDefault)
        && sha256(configAfter) === configHash,
      { runtimePaths, newDefaultExists: await exists(newDefault) });
    const observedOldNoteHash = sha256(await readFile(oldNoteFile));
    record('explicit_old_vault_note_visible_and_unchanged',
      homeText.includes('旧目录笔记')
        && observedOldNoteHash === oldNoteHash
        && await exists(path.join(oldVault, 'Home.md')),
      { homeText, oldNoteHash, observedOldNoteHash });
    await shot(page, 'legacy-opened');

    const closed = await closeApp(legacy);
    record('legacy_runtime_bridge_exits_on_desktop_close', closed.exited, closed);

    page = await openMindspace(legacy);
    await waitWorkspaceReady(page);
    await ensureHome(page);
    await page.waitForFunction(() => document.querySelector('.ms-home-view')?.innerText.includes('旧目录笔记'), null, { timeout: 30000 });
    const restartedPaths = await readStoragePaths(page);
    record('explicit_old_vault_survives_restart_without_new_default_creation',
      await realpath(restartedPaths.vault) === await realpath(oldVault)
        && await realpath(restartedPaths.state) === await realpath(state)
        && !await exists(newDefault)
        && sha256(await readFile(oldNoteFile)) === oldNoteHash
        && sha256(await readFile(path.join(legacy.levelerHome, 'config.toml'))) === configHash,
      { restartedPaths, newDefaultExists: await exists(newDefault) });
    await shot(page, 'legacy-restarted');

    evidence.scenarios.legacy = {
      home: legacy.home,
      explicit_vault: oldVault,
      explicit_state: state,
      space_id: init.space_id,
      old_note_sha256: oldNoteHash,
      old_home_sha256: oldHomeHash,
      config_sha256: configHash,
      new_default_created: await exists(newDefault),
    };
  } finally {
    await cleanupFixture(legacy);
  }

  // ---- Scenario C: old explicit config + occupied default state + missing vault
  mark('scenario-c: stale explicit config can create into suggested fresh defaults');
  const stale = await makeFixture('stale');
  try {
    const oldVault = path.join(stale.home, 'Documents', 'MindSpace');
    const occupiedState = path.join(stale.levelerHome, 'mindspace');
    const newVault = path.join(stale.home, 'Documents', 'leveler-mindspace');
    const expectedState = path.join(stale.levelerHome, 'mindspace-2');
    const init = cli(stale, ['mindspace', 'init', '--vault', oldVault, '--state', occupiedState, '--name', '旧默认验收空间', '--json']);
    const createdOld = cli(stale, ['mindspace', 'notes', 'create', '旧数据笔记', '--vault', oldVault, '--state', occupiedState, '--content', '# 旧数据笔记\n\n保留。\n', '--json']);
    const oldNoteBytes = await readFile(path.join(oldVault, createdOld.outcome.path));
    await rm(oldVault, { recursive: true, force: true });
    const oldStateHash = sha256(await readFile(path.join(occupiedState, 'state.sqlite')));
    await writeFile(path.join(stale.levelerHome, 'config.toml'), configText(`
[mindspace]
enabled = true
vault_path = "${oldVault}"
state_path = "${occupiedState}"
space_id = "${init.space_id}"
auto_capture = false
auto_dream = false
`), { mode: 0o600 });
    assert.equal(await exists(newVault), false);
    assert.equal(await exists(expectedState), false);

    const page = await openMindspace(stale);
    await waitSetupReady(page);
    await page.getByRole('button', { name: '创建知识空间' }).click();
    const dialog = page.locator('.ms-setup-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('.ms-advanced-summary').click();
    const shown = {
      vault: await dialog.getByRole('textbox', { name: '笔记与资料目录' }).inputValue(),
      state: await dialog.getByRole('textbox', { name: '状态目录' }).inputValue(),
    };
    record('create_dialog_uses_new_default_vault_and_skips_occupied_state_for_existing_config',
      shown.vault === newVault
        && path.basename(shown.vault) === 'leveler-mindspace'
        && shown.state === expectedState
        && shown.state !== occupiedState,
      shown);
    await shot(page, 'stale-existing-config-create-dialog');
    await dialog.getByRole('textbox', { name: '空间名称' }).fill('新默认验收空间');
    await dialog.getByRole('button', { name: '创建并启用' }).click();
    await dialog.waitFor({ state: 'detached', timeout: 30000 });
    await waitWorkspaceReady(page);
    const savedConfig = await readFile(path.join(stale.levelerHome, 'config.toml'), 'utf8');
    const savedSpaceId = /space_id = "([^"]+)"/.exec(savedConfig)?.[1];
    record('existing_stale_config_can_create_new_space_without_overwriting_old_data',
      await exists(path.join(newVault, 'Home.md'))
        && await exists(path.join(expectedState, 'state.sqlite'))
        && !(await exists(oldVault))
        && sha256(await readFile(path.join(occupiedState, 'state.sqlite'))) === oldStateHash
        && savedConfig.includes(`vault_path = "${newVault}"`)
        && savedConfig.includes(`state_path = "${expectedState}"`)
        && savedSpaceId != null && savedSpaceId !== init.space_id,
      {
        vault: shown.vault,
        state: shown.state,
        old_note_len: oldNoteBytes.length,
        old_state_sha256: oldStateHash,
        saved_space_id: savedSpaceId,
        savedConfig: savedConfig.split('\n').filter(line => /vault_path|state_path|space_id/.test(line)),
      });
    await shot(page, 'stale-new-space-created');
    evidence.scenarios.stale = {
      old_vault: oldVault,
      new_vault: newVault,
      occupied_state: occupiedState,
      suggested_state: expectedState,
      old_space_id: init.space_id,
    };
  } finally {
    await cleanupFixture(stale);
  }

  record('no_renderer_errors', evidence.errors.length === 0, evidence.errors);
  evidence.passed = checks.every(item => item.passed);
  evidence.finished_at = new Date().toISOString();
  console.error(`[mindspace-path] PASS (${checks.length} checks, ${evidence.screenshots.length} screenshots)`);
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  evidence.finished_at = new Date().toISOString();
  console.error(`[mindspace-path] FAIL: ${error?.message || error}`);
  if (evidence.scenarios) evidence.scenarios.failure = error?.message || String(error);
  process.exitCode = 1;
} finally {
  await writeFile(path.join(outDir, 'acceptance.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}
