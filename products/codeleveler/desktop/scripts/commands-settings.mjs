// Settings and command-surface acceptance on the real Electron shell.
// Test-only provider; isolated HOME/workspace; every assertion is driven by a
// real pointer/keyboard operation, not a renderer function call.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-commands-settings-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const runtime = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const wrapper = path.join(temporary, 'runtime-fixture');
const updateCalls = path.join(temporary, 'update-calls');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(updateCalls, '');
await writeFile(path.join(workspace, 'a.txt'), 'alpha\n');
await writeFile(wrapper, `#!/bin/sh
if [ "$1" = "update" ]; then
  printf '%s\\n' "$*" >> ${quote(updateCalls)}
  if [ "$#" -eq 2 ] && [ "$2" = "--check" ]; then
    printf 'current: v1.0.0\\nlatest: v1.0.0\\n'
    exit 0
  fi
  exit 1
fi
exec ${quote(runtime)} "$@"
`, { mode: 0o700 });
const server = createServer(async (request, response) => {
  for await (const _chunk of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'settings', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'SETTINGS_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'settings', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n[models.n]\nprovider="fixture"\nmodel_id="n"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'real Electron + real Runtime; test-only SSE provider and native-folder chooser seam' };
const settings = () => page.evaluate(() => JSON.parse(localStorage.getItem('codeleveler.settings.v1') || '{}'));
let app;
let page;
const errors = [];
const openSettings = async () => {
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
};
const closeSettings = async () => {
  await page.locator('#settings-close').click();
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
};
const chooseMenu = async (rowText, option) => {
  const row = page.locator('.setting-row').filter({ hasText: rowText }).first();
  await row.locator('button').first().click();
  await page.locator('.menu .menu-item').filter({ hasText: option }).first().click();
};
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, HOME: temporary, USERPROFILE: temporary, ELECTRON_RUN_AS_NODE: undefined, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined, LEVELER_BINARY: wrapper, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  // Removed surfaces must be gone from the DOM, not merely hidden.
  assert.deepEqual(
    await page.evaluate(() => ['nav-plugins', 'header-more', 'header-schedule', 'plan-mode', 'preset-picker'].filter(id => document.getElementById(id))),
    [],
  );
  evidence.removed_surfaces_absent = true;
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled);
  const composer = page.locator('#message');
  const catalogRows = () => page.locator('#command-popover .menu-item').evaluateAll(rows => rows.map(row => ({
    id: row.dataset.commandId, disabled: row.disabled, badge: row.querySelector('.badge-unconnected')?.textContent ?? null,
  })));
  await composer.fill('/');
  const homeQuick = await catalogRows();
  const homeIds = homeQuick.map(item => item.id);
  for (const id of ['file', 'help', 'model', 'new', 'plan', 'settings', 'skills']) assert.ok(homeIds.includes(id), id);
  assert.ok(!homeIds.includes('doctor'));
  assert.ok(homeQuick.filter(item => ['file', 'help', 'model', 'new', 'plan', 'settings', 'skills'].includes(item.id)).every(item => !item.disabled));
  await composer.fill('/model');
  const slashModel = page.locator('#command-popover [data-command-id="model"]');
  await slashModel.waitFor();
  assert.equal(await slashModel.isEnabled(), true, '/model can choose a pending model before the first session');
  await slashModel.click();
  const pendingModel = page.locator('.menu .menu-item').filter({ hasText: /^n/ });
  await pendingModel.first().click();
  await composer.fill('/plan');
  await page.locator('#command-popover [data-command-id="plan"]').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^计划$/ }).click();
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.length, 0);
  assert.match(await page.locator('#model-picker').innerText(), /n/);
  assert.match(await page.locator('#mode-picker').innerText(), /计划/);
  await page.locator('#mode-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^对话$/ }).click();
  await page.locator('#model-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^m/ }).first().click();
  evidence.home_launch_choices_without_creation = true;
  await composer.fill('/goal Home task');
  await composer.press('Enter');
  await page.locator('#composer-error').filter({ hasText: '在协作模式中选择「目标」' }).waitFor();
  assert.equal(await composer.inputValue(), '/goal Home task');
  await composer.fill('/resume-codex a-session');
  await composer.press('Enter');
  await page.locator('#composer-error').filter({ hasText: '/resume-codex [session-id]' }).waitFor();
  assert.equal(await composer.inputValue(), '/resume-codex a-session');
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.length, 0);
  assert.equal(await readFile(updateCalls, 'utf8'), '', 'cold startup must not check for updates');
  await composer.fill('/upgrade');
  await composer.press('Enter');
  await page.locator('#settings-dialog[open] .desktop-update-indicator').filter({ hasText: '已是最新' }).waitFor();
  assert.deepEqual((await readFile(updateCalls, 'utf8')).trim().split('\n'), ['update --check']);
  await closeSettings();
  evidence.update_only_checks_runtime = true;
  // Both broad menus contain Desktop commands. Terminal-only entries have
  // instructions when explicitly requested by name or alias.
  await page.locator('#attachment-add').click();
  await page.waitForSelector('#command-popover');
  const desktopCommands = await catalogRows();
  assert.ok(desktopCommands.some(item => item.id === 'file' && !item.disabled));
  assert.equal(await page.locator('#command-popover').getAttribute('data-selected'), 'file');
  await page.keyboard.press('Escape');
  await composer.fill('/help');
  await composer.press('Enter');
  assert.deepEqual(await catalogRows(), desktopCommands);
  await page.keyboard.press('Escape');
  const terminalOnly = { clean: 'clean', save: 'export', 'resume-claude': 'resume-claude', 'resume-codex': 'resume-codex' };
  for (const [token, id] of Object.entries(terminalOnly)) {
    assert.ok(!desktopCommands.some(item => item.id === id));
    await composer.fill(`/${token}`);
    const option = (await catalogRows()).find(item => item.id === id);
    assert.deepEqual(option, { id, disabled: true, badge: '终端专属' });
  }
  await composer.fill('/res');
  assert.ok((await catalogRows()).some(item => item.id === 'restore'));
  assert.ok(!(await catalogRows()).some(item => item.id.startsWith('resume-')));
  for (const id of ['compact', 'permission', 'model', 'thinking', 'plan', 'review', 'diff', 'skills', 'trace', 'usage', 'find', 'tasks', 'new', 'rename', 'fork', 'copy', 'settings', 'mcp', 'schedules', 'theme', 'reload', 'help', 'memory', 'remember', 'dream', 'flush']) {
    assert.equal(desktopCommands.find(item => item.id === id)?.badge, null, `${id} must not claim 未接入`);
  }
  await page.locator('#message').fill('/doct');
  await page.waitForFunction(() => [...document.querySelectorAll('#command-popover .menu-item')].some(item => item.dataset.commandId === 'doctor'));
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#message').inputValue(), '/doct', 'Escape must keep the draft');
  await page.locator('#message').fill('');
  evidence.desktop_discovery = { count: desktopCommands.length, terminal_only_requires_exact_search: true, home_quick: homeQuick.map(item => item.id) };
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  await page.locator('#message').fill('settings probe');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('SETTINGS_OK'));
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  assert.equal((await page.evaluate(id => window.desktop.snapshot(id), sessionId)).model.model, 'm');
  await page.waitForFunction(() => !document.querySelector('#review-entry')?.disabled && !document.querySelector('#model-picker')?.disabled);
  await composer.fill('/');
  const sessionQuick = await catalogRows();
  assert.ok(sessionQuick.length >= 6 && sessionQuick.length <= 9, `unexpected number of quick commands: ${sessionQuick.length}`);
  assert.ok(sessionQuick.every(item => !item.disabled));
  assert.ok(['model', 'review', 'diff', 'find', 'help'].every(id => sessionQuick.some(item => item.id === id)));
  assert.ok(!sessionQuick.some(item => item.id === 'memory' || item.id === 'thinking'));
  await composer.fill('');
  evidence.desktop_discovery.session_quick = sessionQuick.map(item => item.id);

  // The workspace card promises ⌘P; the shortcut must actually open the files
  // view for the selected session.
  if (await page.evaluate(() => document.querySelector('#rightbar').hidden)) await page.locator('#header-right-toggle').click();
  await page.keyboard.press(shortcut('P'));
  await page.waitForSelector('.files-row[data-path="a.txt"]', { timeout: 10000 });
  evidence.meta_p_opens_workspace_files = true;

  // Settings controls are real pointer operations; dropdowns must be inside
  // the modal dialog's top layer or the pointer never reaches them.
  await openSettings();
  const generalText = await page.locator('#settings-content').innerText();
  assert.doesNotMatch(generalText, /语言|显示代码工作视图|上传 Session 日志/);
  evidence.dead_settings_removed = true;
  await page.locator('.theme-card').filter({ hasText: '深色' }).click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'dark');
  await page.locator('.theme-card').filter({ hasText: '浅色' }).click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light');
  const fontBefore = await page.locator('.font-stepper-value').first().innerText();
  await page.locator('.font-stepper-arrow[aria-label="增大字号"]').first().click();
  const fontAfter = await page.locator('.font-stepper-value').first().innerText();
  assert.notEqual(fontBefore, fontAfter);
  await page.locator('.font-expander').first().click();
  await page.locator('input[aria-label="文本字体"]').fill('Menlo, monospace');
  await page.locator('input[aria-label="文本字体"]').press('Enter');
  await chooseMenu('权限', '完全访问');
  await chooseMenu('网页链接默认打开方式', '默认浏览器');
  await chooseMenu('繁忙时的发送行为', '插话发送');
  await chooseMenu('性能与用量', '简洁');
  let saved = await settings();
  assert.equal(saved.defaultPermission, 'full_access');
  assert.equal(saved.linkOpen, 'system');
  assert.equal(saved.busySend, 'steer');
  assert.equal(saved.performance, 'compact');
  assert.equal(saved.textFontFamily, 'Menlo, monospace');
  evidence.settings_controls = saved;
  await page.getByRole('button', { name: '查看快捷键' }).click();
  const shortcuts = page.locator('dialog.shortcuts-dialog[open]');
  await shortcuts.waitFor();
  assert.ok(await shortcuts.locator('kbd').count() >= 14);
  await page.keyboard.press('Escape');
  await shortcuts.waitFor({ state: 'detached' });
  assert.equal(await page.locator('#settings-dialog[open]').isVisible(), true);
  await page.locator('#settings-nav-list button').filter({ hasText: '模型' }).click();
  // R2a split the surfaces: the settings page owns providers and the default
  // model, while the active session's model is the composer picker.
  await page.locator('.provider-default-change').click();
  const defaults = page.getByRole('menuitemradio');
  assert.ok(await defaults.count() >= 2);
  evidence.settings_model_rows = await defaults.count();
  await page.keyboard.press('Escape');
  await closeSettings();
  await page.locator('#model-picker').click();
  await page.waitForSelector('.menu .menu-item');
  await page.locator('.menu [role="menuitemradio"]').filter({ has: page.getByText('n', { exact: true }) }).click();
  await page.waitForFunction(async id => (await window.desktop.snapshot(id)).model.model === 'n', sessionId);
  evidence.model_switch = (await page.evaluate(id => window.desktop.snapshot(id), sessionId)).model;
  await openSettings();
  await page.locator('#settings-nav-list button').filter({ hasText: 'Agent 与技能' }).click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('允许委派子智能体'));
  assert.equal(await page.getByRole('button', { name: '查看配置' }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '设为默认' }).count(), 0);
  await closeSettings();
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light');
  saved = await settings();
  assert.equal(saved.defaultPermission, 'full_access');
  assert.equal(saved.busySend, 'steer');
  evidence.settings_persisted_after_reload = true;

  // A layout saved before the delivery and task-detail tabs were removed must
  // load without them and without losing the remaining tabs.
  await page.evaluate(({ key, id }) => {
    const layout = {
      panes: [{ id: 'pane1', tabs: ['start-tab', 'files-tab', 'legacy-schedule', 'legacy-deliverables'], activeId: 'files-tab' }],
      tabs: {
        'start-tab': { id: 'start-tab', kind: 'start', title: '开始' },
        'files-tab': { id: 'files-tab', kind: 'files', title: '文件' },
        'legacy-schedule': { id: 'legacy-schedule', kind: 'schedule', title: '任务详情' },
        'legacy-deliverables': { id: 'legacy-deliverables', kind: 'deliverables', title: '交付' },
      },
      activePane: 'pane1', seq: 5, expanded: false, paneShare: 0.5,
      floats: [{ id: 'float1', tabId: 'legacy-deliverables', x: 160, y: 120, w: 380, h: 300, z: 1 }],
    };
    localStorage.setItem(key, JSON.stringify({ bySession: { [id]: layout } }));
  }, { key: 'codeleveler.rightbar.v1', id: sessionId });
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  if (await page.evaluate(() => document.querySelector('#rightbar').hidden)) await page.locator('#header-right-toggle').click();
  const paneTabs = await page.evaluate(() => [...document.querySelectorAll('.pane-tab')].map(node => node.innerText.trim()));
  assert.ok(paneTabs.some(text => text.includes('文件')), `remaining tab must render: ${JSON.stringify(paneTabs)}`);
  assert.equal(paneTabs.some(text => /任务详情|交付/.test(text)), false, `removed tabs must not render: ${JSON.stringify(paneTabs)}`);
  assert.equal(await page.locator('.float-window').count(), 0, 'floats of removed tabs must be dropped');
  evidence.legacy_rightbar_layout_migrated = { tabs: paneTabs };
  assert.deepEqual(errors, []);

  // The same anchor opens the view menu repeatedly; each selection must
  // survive. A stale outside-click listener used to swallow every menu after
  // the first.
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  for (const [option, key, value] of [['按目录树', 'groupMode', 'tree'], ['平铺', 'groupMode', 'flat'], ['名称', 'sortMode', 'name'], ['创建时间', 'sortMode', 'created']]) {
    await page.locator('#view-options').click();
    await page.waitForSelector('.menu');
    await page.locator('.menu .menu-item').filter({ hasText: option }).first().click();
    assert.equal((await settings())[key], value, `${option} did not persist`);
  }
  evidence.repeated_view_menu = 'tree/flat/name/created';
  await page.locator('#view-options').click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: '按分区' }).first().click();
  await page.locator('#view-options').click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: '最近更新' }).first().click();
  for (let index = 0; index < 2; index += 1) {
    await page.locator('#account-menu').click();
    await page.waitForSelector('.menu');
    const items = await page.locator('.menu .menu-item').allInnerTexts();
    assert.ok(items.some(text => text.includes('设置')) && items.some(text => text.includes('意见反馈')));
    assert.equal(items.some(text => text.includes('登录')), false);
    await page.keyboard.press('Escape');
  }
  evidence.repeated_account_menu = true;

  // Slash commands are keyboard-driven and must operate on the same session.
  await page.locator('#message').fill('/diff');
  await page.waitForFunction(() => document.querySelector('#command-popover'));
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.review-head, .review-status', { timeout: 15000 });
  evidence.slash_diff = true;
  // The removed @-reference promise must not resurface as a popover, and the
  // typed text stays a plain draft.
  await page.locator('#message').fill('@');
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await page.evaluate(() => document.querySelector('#at-popover')), null);
  assert.equal(await page.locator('#message').inputValue(), '@');
  evidence.at_reference_is_a_plain_draft = true;
  const appClosed = page.waitForEvent('close');
  await composer.fill('/quit');
  await page.keyboard.press('Enter').catch(error => {
    if (!page.isClosed()) throw error;
  });
  await appClosed;
  evidence.slash_quit_closed_window = true;
  const unconfiguredHome = path.join(temporary, 'unconfigured-home');
  await mkdir(unconfiguredHome);
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'unconfigured-profile')}`],
    env: { ...process.env, HOME: temporary, USERPROFILE: temporary, ELECTRON_RUN_AS_NODE: undefined, LEVELER_HOME: unconfiguredHome, LEVELER_CONFIG_DIR: undefined, LEVELER_BINARY: wrapper },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.locator('#provider-setup:not([hidden])').waitFor();
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled);
  const unconfiguredComposer = page.locator('#message');
  assert.deepEqual((await readFile(updateCalls, 'utf8')).trim().split('\n'), ['update --check'],
    'reopening settings and reloading the app must not repeat a completed check on their own');
  await unconfiguredComposer.fill('/settings');
  await unconfiguredComposer.press('Escape');
  await unconfiguredComposer.press('Enter');
  await page.locator('#settings-dialog[open]').waitFor();
  await page.locator('#settings-dialog[open] .desktop-update-indicator').filter({ hasText: '已是最新' }).waitFor();
  assert.deepEqual((await readFile(updateCalls, 'utf8')).trim().split('\n'), ['update --check', 'update --check'],
    'first opening general settings checks once in a fresh window');
  await closeSettings();
  await unconfiguredComposer.fill('ordinary message');
  await unconfiguredComposer.press('Enter');
  await page.locator('#composer-error').filter({ hasText: '尚未配置可用的模型' }).waitFor();
  assert.equal(await unconfiguredComposer.inputValue(), 'ordinary message');
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.length, 0);
  evidence.local_commands_work_without_provider = true;
  assert.deepEqual(errors, []);
  evidence.page_errors = errors;
  evidence.passed = true;
  await writeFile(path.join(output, 'commands-settings-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'commands-settings-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'commands-settings-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
