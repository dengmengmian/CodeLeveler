// Real Electron acceptance for workspace tab lifecycle.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, rename } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp('/tmp/leveler-desktop-workspace-tab-');
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const label = 'run';
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'evidence');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# Workspace tabs fixture\n');
await writeFile(path.join(workspace, 'alpha.md'), '# Alpha\n\nALPHA_BODY\n');
await writeFile(path.join(workspace, 'beta.md'), '# Beta\n\nBETA_BODY\n');
await writeFile(path.join(workspace, 'gamma.md'), '# Gamma\n\nGAMMA_BODY\n');

await mkdir(path.join(workspace, 'src'));
await mkdir(path.join(workspace, 'docs'));
for (const dir of ['src', 'docs']) await writeFile(path.join(workspace, dir, '文件 [1].md'), 'IDENTITY_' + dir);
let secondPageReads = 0;
const server = createServer(async (request, response) => {
  if (request.method === 'GET') {
    if (request.url === '/fail') { response.destroy(); return; }
    if (request.url === '/two') secondPageReads++;
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    response.end('<!doctype html><title>Workspace State Page</title><h1>BROWSER_STATE_OK</h1>');
    return;
  }
  for await (const _chunk of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: { content: 'TABS_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const base = `http://127.0.0.1:${server.address().port}`;
const stateUrl = `${base}/state`;
const modelConfig = [
  'default_model="fixture/m"',
  '[providers.fixture]',
  'protocol="openai_chat"',
  `base_url="${base}"`,
  'api_key="test-only"',
  '[models.m]',
  'provider="fixture"',
  'model_id="fixture"',
  'context_window=131072',
  '',
].join('\n');
await writeFile(path.join(home, 'config.toml'), modelConfig, { mode: 0o600 });
import assert from 'node:assert/strict';

const evidence = { scope: 'real Electron right workspace tabs and browser state; test provider' };
const cases = {};
const errors = [];
let application;
let page;

const launch = async () => {
  const env = { ...globalThis.process.env };
  delete env.ELECTRON_RUN_AS_NODE;
  env.LEVELER_HOME = home;
  delete env.LEVELER_CONFIG_DIR;
  env.LEVELER_BINARY = env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
  env.LEVELER_DAEMON_IDLE_TIMEOUT_SECS = '10';
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env,
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
};
const composerDiagnostics = () => page.evaluate(() => {
  const banner = document.querySelector('#connection-banner');
  const status = document.querySelector('#conversation-status');
  const message = document.querySelector('#message');
  const send = document.querySelector('#send');
  return {
    selected: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
    status: (status?.textContent ?? '').trim(),
    bannerHidden: banner ? banner.hidden : null,
    banner: (banner?.textContent ?? '').trim(),
    messageDisabled: !!message?.disabled,
    messageValue: message?.value ?? null,
    sendDisabled: !!send?.disabled,
    sendHidden: !!send?.hidden,
  };
});
const waitSessionReady = async id => {
  try {
    await page.waitForFunction(expected => {
      const row = document.querySelector(`.session-row[data-session-id="${expected}"]`);
      const status = (document.querySelector('#conversation-status')?.textContent ?? '').trim();
      const banner = document.querySelector('#connection-banner');
      const message = document.querySelector('#message');
      return row?.getAttribute('aria-selected') === 'true'
        && !!message && !message.disabled
        && !['连接 Runtime…', '正在同步状态…'].includes(status)
        && (!banner || banner.hidden);
    }, id);
  } catch (error) {
    const state = await composerDiagnostics().catch(() => null);
    throw new Error(`session ${id} not ready: ${JSON.stringify(state)} (${error.message})`);
  }
};
const waitSendReady = async () => {
  try {
    await page.waitForFunction(() => {
      const send = document.querySelector('#send');
      const message = document.querySelector('#message');
      return !!send && !send.disabled && !send.hidden
        && !!message && message.value.trim() !== '';
    });
  } catch (error) {
    const state = await composerDiagnostics().catch(() => null);
    throw new Error(`composer send not ready: ${JSON.stringify(state)} (${error.message})`);
  }
};
const openDock = async () => {
  if (await page.evaluate(() => document.querySelector('#rightbar').hidden)) {
    await page.locator('#header-right-toggle:visible, #floating-right-toggle:visible').first().click();
    await page.waitForFunction(() => !document.querySelector('#rightbar').hidden);
  }
  await page.waitForSelector('.right-pane');
};
const collapseDock = async () => {
  const toggle = page.locator('#header-right-toggle');
  try {
    await toggle.waitFor({ state: 'visible' });
  } catch (cause) {
    const info = await page.evaluate(() => {
      const node = document.querySelector('#header-right-toggle');
      const header = document.querySelector('#conversation-header');
      const rect = node?.getBoundingClientRect();
      return {
        headerHidden: header?.hidden ?? null,
        headerDisplay: header ? getComputedStyle(header).display : null,
        toggleDisplay: node ? getComputedStyle(node).display : null,
        toggleVisibility: node ? getComputedStyle(node).visibility : null,
        toggleRect: rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : null,
        bodyClass: document.body.className,
        currentSession: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
      };
    });
    throw new Error(`header-right-toggle not visible: ${JSON.stringify(info)}`, { cause });
  }
  await toggle.click();
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
};
const paneState = () => page.evaluate(() => [...document.querySelectorAll('.right-pane')].map(pane => ({
  id: pane.dataset.pane,
  tabs: [...pane.querySelectorAll('.pane-tab')].map(tab => ({
    id: tab.dataset.tabId,
    title: (tab.querySelector('.tab-title')?.textContent ?? '').trim(),
    selected: tab.getAttribute('aria-selected') === 'true',
    closable: !!tab.querySelector('.tab-close'),
  })),
  selected: (pane.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent ?? '').trim() || null,
  selectedId: pane.querySelector('.pane-tab[aria-selected="true"]')?.dataset.tabId ?? null,
})));
const tabTitles = state => state.map(pane => pane.tabs.map(tab => tab.title));
const tabIn = (paneIndex, title) => page.locator('.right-pane').nth(paneIndex)
  .locator('.pane-tab').filter({ hasText: new RegExp(`^${title.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`) }).first();
const menuItem = name => page.locator('.menu').getByRole('menuitem', { name, exact: true });
const addBlank = async (paneIndex = 0) => {
  const before = await page.locator('.right-pane').nth(paneIndex).locator('.pane-tab').count();
  await page.locator('.right-pane').nth(paneIndex).locator('.add-tab').click();
  await page.waitForFunction(({ index, count }) => document.querySelectorAll('.right-pane')[index]
    ?.querySelectorAll('.pane-tab').length === count + 1, { index: paneIndex, count: before });
  await page.waitForFunction(index => document.querySelectorAll('.right-pane')[index]
    ?.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页', paneIndex);
  return (await paneState())[paneIndex].selectedId;
};
const openFilesFromBlank = async (paneIndex = 0) => {
  await page.waitForSelector(`.right-pane:nth-child(${paneIndex + 1}) .start-card`);
  await page.locator('.right-pane').nth(paneIndex).locator('.workspace-files').click();
  await page.waitForSelector('.right-pane .files-view');
};
const openPreview = async name => {
  const filesTab = page.locator('.pane-tab').filter({ hasText: /^文件$/ }).first();
  await filesTab.click();
  await page.waitForSelector('.files-view');
  await page.locator(`.files-row[data-path="${name}"]`).click();
  await page.waitForFunction(title => document.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === title, name);
};
const probeNative = () => application.evaluate(() => {
  const manager = globalThis.__tabs?.manager;
  if (!manager?.selectedId) return null;
  const tab = manager.tabs.get(manager.selectedId);
  if (!tab) return null;
  const contents = tab.view.webContents;
  return { id: tab.id, url: contents.getURL(), title: contents.getTitle(), visible: tab.view.getVisible(), bounds: tab.view.getBounds() };
});
const waitNative = async predicate => {
  for (let index = 0; index < 100; index += 1) {
    const value = await probeNative();
    if (value && predicate(value)) return value;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  return null;
};

try {
  await launch();
  await application.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  const created = await page.evaluate(async () => {
    const folder = await window.desktop.chooseFolder();
    const task = await window.desktop.createTask(folder.id, crypto.randomUUID());
    return { sessionId: task.session.id };
  });
  const sessionId = created.sessionId;
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), sessionId);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitSessionReady(sessionId);
  await page.locator('#message').fill('seed workspace tabs');
  await waitSendReady();
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('TABS_OK'));
  await application.evaluate((_, modulePath) => {
    const { ManualBrowser } = process.getBuiltinModule('module').createRequire(modulePath)(modulePath);
    const original = ManualBrowser.prototype.add;
    globalThis.__tabs = { original, manager: null };
    ManualBrowser.prototype.add = function () {
      globalThis.__tabs.manager = this;
      return original.call(this);
    };
  }, path.join(root, 'src/browser.cjs'));

  // 1. The dock survives the last close, including keyboard deletion.
  await openDock();
  let state = await paneState();
  assert.deepEqual(tabTitles(state), [['新标签页']]);
  assert.equal(state[0].tabs[0].closable, true);
  assert.equal(await tabIn(0, '新标签页').getAttribute('draggable'), 'true');
  const firstId = state[0].selectedId;
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  assert.equal(await page.locator('#rightbar').isVisible(), true);
  const replacement = (await paneState())[0].selectedId;
  assert.notEqual(replacement, firstId);
  await tabIn(0, '新标签页').focus();
  await page.keyboard.press('Delete');
  state = await paneState();
  assert.notEqual(state[0].selectedId, replacement);
  assert.deepEqual(tabTitles(state), [['新标签页']]);
  assert.deepEqual(await page.locator('.start-card-title').allTextContents(), ['侧边聊天', '变更', '终端', '页面']);
  cases.last_close_returns_launcher = true;

  // 2. Repeated additions reuse the blank. File search stays on this session.
  await page.locator('.add-tab').click();
  assert.equal((await paneState())[0].selectedId, state[0].selectedId);
  const query = page.getByPlaceholder('搜索文件或输入 URL');
  await page.screenshot({ path: path.join(output, 'launcher.png') });
  await query.fill('no-such-file');
  await page.getByText('未找到文件').first().waitFor();
  await query.fill('文件 [1].md');
  await page.waitForFunction(() => document.querySelectorAll('.workspace-result').length === 2);
  await query.press('ArrowDown');
  await page.screenshot({ path: path.join(output, 'workspace-search.png') });
  const selected = await page.locator('.workspace-result[aria-selected="true"]').textContent();
  await query.press('Enter');
  await page.locator('.preview-body').getByText('IDENTITY_' + selected.split('/')[0]).waitFor();
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await query.fill('src/文件 [1].md');
  await page.locator('.workspace-result').getByText('src/文件 [1].md').waitFor();
  assert.equal(await page.locator('.workspace-result').count(), 1);
  await query.press('Escape');
  assert.equal(await query.inputValue(), '');
  cases.path_keyboard_and_special_characters = true;
  await query.fill('alpha');
  await query.fill('beta.md');
  await page.locator('.workspace-result').getByText('beta.md').waitFor();
  assert.deepEqual(await page.locator('.workspace-result').allTextContents(), ['beta.md']);
  await query.press('Enter');
  await page.waitForSelector('.preview-body .markdown');
  assert.match(await page.locator('.preview-body').innerText(), /BETA_BODY/);
  const oldName = path.join(workspace, 'beta.md');
  await rename(oldName, oldName + '.moved');
  await page.locator('.preview-toolbar [aria-label="重新读取文件"]').click();
  await page.locator('.preview-body .review-status.error').waitFor();
  assert.doesNotMatch(await page.locator('.preview-body').innerText(), /BETA_BODY/);
  await rename(oldName + '.moved', oldName);
  await page.locator('.preview-body').getByText('重试').click();
  await page.locator('.preview-body').getByText('BETA_BODY').waitFor();
  cases.moved_file_read_failure_and_retry = true;
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  assert.deepEqual(tabTitles(await paneState()), [['新标签页']]);
  await openFilesFromBlank(0);
  assert.deepEqual(tabTitles(await paneState()), [['文件']]);
  await addBlank(0);
  await tabIn(0, '文件').click();
  await page.locator('.add-tab').click();
  assert.deepEqual(tabTitles(await paneState()), [['文件', '新标签页']]);
  await openFilesFromBlank(0);
  assert.deepEqual(tabTitles(await paneState()), [['文件']]);
  cases.plus_blank_and_active_reuse = true;
  cases.search_and_preview = true;

  // 3. Existing resources dedupe and activate without replacing non-empty content.
  await openPreview('alpha.md');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', 'alpha.md']]);
  await openPreview('alpha.md');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', 'alpha.md']], 'opening the same file again does not duplicate it');
  assert.equal(state[0].selected, 'alpha.md');
  await openPreview('beta.md');
  await openPreview('gamma.md');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', 'alpha.md', 'beta.md', 'gamma.md']]);
  assert.equal(state[0].selected, 'gamma.md');
  cases.dedupe_and_preserve_content = true;

  // 4. Closing current chooses the most recently actually visited surviving
  // tab independent of position; closing non-current keeps current.
  await tabIn(0, 'alpha.md').click();
  await tabIn(0, 'gamma.md').click();
  await tabIn(0, 'beta.md').click();
  await tabIn(0, 'alpha.md').locator('.tab-close').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.pane-tab')].some(tab => tab.textContent.trim() === 'alpha.md'));
  state = await paneState();
  assert.equal(state[0].selected, 'beta.md', 'closing a non-current tab keeps beta.md current');
  await tabIn(0, 'beta.md').locator('.tab-close').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.pane-tab')].some(tab => tab.textContent.trim() === 'beta.md'));
  state = await paneState();
  assert.equal(state[0].selected, 'gamma.md', 'closing current activates the most recently visited surviving tab, not the left neighbour');
  await tabIn(0, 'gamma.md').locator('.tab-close').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.pane-tab')].some(tab => tab.textContent.trim() === 'gamma.md'));
  state = await paneState();
  assert.equal(state[0].selected, '文件', 'the remaining visited tab is activated next');
  cases.close_uses_visit_order = true;

  // 5. Manual collapse keeps tabs, active item and browser state.
  await addBlank(0);
  await page.waitForSelector('.right-pane .start-card');
  await page.locator('.right-pane .start-card').filter({ hasText: '页面' }).click();
  await page.waitForSelector('.browser-address-wrap input');
  await page.locator('.browser-address-wrap input').fill(stateUrl);
  await page.locator('.browser-address-wrap input').press('Enter');
  const nativeBefore = await waitNative(value => value.url === stateUrl);
  assert.ok(nativeBefore, 'browser page loaded in the dock');
  await page.waitForFunction(() => document.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === 'Workspace State Page');
  state = await paneState();
  const snapshot = value => value.map(pane => ({
    id: pane.id,
    tabs: pane.tabs.map(tab => ({ id: tab.id, title: tab.title })),
    selected: pane.selected,
    selectedId: pane.selectedId,
  }));
  const beforeCollapse = snapshot(state);
  await collapseDock();
  const hiddenNative = await waitNative(value => value.visible === false);
  assert.ok(hiddenNative, 'native browser view hides when the dock is collapsed');
  await openDock();
  await page.waitForSelector('.right-pane .pane-tab[aria-selected="true"]');
  state = await paneState();
  assert.deepEqual(snapshot(state), beforeCollapse, 'manual collapse/reopen preserves all tabs and active selection');
  assert.equal(await page.locator('.browser-address-wrap input').inputValue(), stateUrl, 'browser URL state is preserved');
  const nativeAfter = await waitNative(value => value.visible && value.url === stateUrl);
  assert.ok(nativeAfter, 'native browser view returns after reopening');
  const rightBox = await page.locator('#rightbar').boundingBox();
  assert.ok(nativeAfter.bounds.x >= Math.floor(rightBox.x) - 2
    && nativeAfter.bounds.x + nativeAfter.bounds.width <= Math.ceil(rightBox.x + rightBox.width) + 2,
  'native browser bounds stay inside the reopened dock');
  cases.manual_collapse_preserves_state = true;
  await addBlank();
  await query.fill('file:///forbidden');
  await page.locator('.workspace-search-status').getByText(/HTTP/).waitFor();
  assert.equal(await page.locator('.workspace-result').count(), 0);
  await query.fill(base + '/two');
  await page.locator('.workspace-result').waitFor();
  await query.press('Enter');
  const otherPage = await waitNative(value => value.visible && value.url === base + '/two');
  assert.ok(otherPage && otherPage.id !== nativeBefore.id);
  assert.equal(await page.evaluate(async () => (await window.desktop.browserState()).tabs.length), 2);
  const address = page.locator('.browser-address-wrap input');
  const navigate = async value => { await address.fill(value); await address.press('Enter'); };
  await navigate(base + '/three');
  assert.ok(await waitNative(value => value.url === base + '/three'));
  await page.locator('.browser-toolbar [aria-label="后退"]').click();
  assert.ok(await waitNative(value => value.url === base + '/two'));
  await page.locator('.browser-toolbar [aria-label="前进"]').click();
  assert.ok(await waitNative(value => value.url === base + '/three'));
  await page.locator('.browser-toolbar [aria-label="后退"]').click();
  assert.ok(await waitNative(value => value.url === base + '/two'));
  const reads = secondPageReads;
  await page.locator('.browser-toolbar [aria-label="刷新"]').click();
  assert.ok(await waitNative(value => value.url === base + '/two' && secondPageReads > reads));
  await navigate('file:///forbidden');
  await page.locator('.browser-error').first().waitFor();
  assert.equal((await probeNative()).url, base + '/two');
  await navigate(base + '/fail');
  await page.locator('.browser-error').getByText(/网页无法打开/).waitFor();
  await page.screenshot({ path: path.join(output, 'browser-error.png') });
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  assert.ok(await waitNative(value => value.id === nativeBefore.id && value.visible && value.url === stateUrl));
  assert.equal(await page.evaluate(async () => (await window.desktop.browserState()).tabs.length), 1);
  cases.browser_isolation_navigation_errors_and_cleanup = true;

  // 6. A temporary overlay cannot rewrite a hidden dock preference.
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(1240, 800));
  await page.waitForFunction(() => innerWidth === 1240);
  await page.locator('#header-summary-toggle').click();
  await page.waitForSelector('#summary-panel.summary-float');
  await collapseDock();
  assert.equal(await page.locator('#summary-panel').isVisible(), false);
  await page.locator('#header-summary-toggle').click();
  await page.waitForSelector('#summary-panel.summary-dock');
  await openDock();
  assert.equal(await page.locator('#summary-panel').isVisible(), false);
  await collapseDock();
  await page.waitForSelector('#summary-panel.summary-dock');
  await page.locator('#header-summary-toggle').click();
  await openDock();
  cases.summary_independent = true;

  // 7. Emptying one split pane collapses only that pane.
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', 'Workspace State Page']]);
  await tabIn(0, 'Workspace State Page').click({ button: 'right' });
  await menuItem('向右分栏').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 2);
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件'], ['Workspace State Page']]);
  await page.locator('.right-pane').nth(1).locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 1);
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件']], 'emptying one pane keeps the other pane intact');
  assert.equal(state[0].selected, '文件');
  assert.equal(await page.locator('#rightbar').evaluate(node => node.hidden), false);
  cases.split_empty_pane_collapses_only_itself = true;

  // 7b. The chevron menu keeps side-chat entry and opens the workspace page
  // even when no blank tab remains.
  const menuButton = page.locator('.right-pane .add-tab-menu').first();
  await menuButton.click();
  await page.waitForSelector('.menu');
  const menuLabels = await page.locator('.menu .menu-item .menu-label').allTextContents();
  assert.ok(!menuLabels.includes('新建标签页'), 'the chevron menu does not duplicate direct + tab creation');
  assert.ok(menuLabels.includes('打开工作区'), 'the chevron menu offers 打开工作区');
  assert.ok(menuLabels.includes('新建侧边聊天'), 'the chevron menu keeps 新建侧边聊天');
  await menuItem('打开工作区').click();
  await page.waitForFunction(() => document.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', '新标签页']], '打开工作区 creates a blank workspace tab when none exists');
  await tabIn(0, '文件').click();
  await menuButton.click();
  await page.waitForSelector('.menu');
  await menuItem('打开工作区').click();
  await page.waitForFunction(() => document.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件', '新标签页']], '打开工作区 reuses an existing blank tab');
  await tabIn(0, '新标签页').locator('.tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual(tabTitles(await paneState()), [['文件']]);
  cases.chevron_menu_and_open_workspace = true;

  // 8. The workspace reveal runs a real opacity transition (~180ms), keeps
  // layout and focus intact, and disappears under reduced motion.
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  const toMs = list => list.split(',').map(value => Number.parseFloat(value) * (value.trim().endsWith('ms') ? 1 : 1000));
  const motion = await page.evaluate(() => getComputedStyle(document.querySelector('#rightbar')).transitionDuration);
  const durations = toMs(motion);
  assert.ok(durations.some(value => value >= 120 && value <= 260), `rightbar transition should be about 180ms, got ${motion}`);
  const reveal = await page.evaluate(() => {
    const bar = document.querySelector('#rightbar');
    const rect = bar.getBoundingClientRect();
    globalThis.__motionEvents = [];
    for (const type of ['transitionrun', 'animationstart']) {
      bar.addEventListener(type, event => {
        globalThis.__motionEvents.push({ type, property: event.propertyName ?? '', animation: event.animationName ?? '' });
      });
    }
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
  });
  await page.evaluate(() => document.querySelector('#header-right-toggle').click());
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await page.evaluate(() => {
    document.querySelector('#message').focus();
    globalThis.__motionEvents = [];
    document.querySelector('#header-right-toggle').click();
  });
  await page.waitForFunction(() => !document.querySelector('#rightbar').hidden);
  await page.waitForFunction(() => globalThis.__motionEvents.some(event =>
    event.type === 'animationstart' || (event.type === 'transitionrun' && event.property === 'opacity')), null, { timeout: 2000 });
  const revealed = await page.evaluate(() => {
    const bar = document.querySelector('#rightbar');
    const rect = bar.getBoundingClientRect();
    return {
      rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
      active: document.activeElement?.id ?? '',
      events: [...globalThis.__motionEvents],
    };
  });
  assert.deepEqual(revealed.rect, { x: reveal.x, y: reveal.y, width: reveal.width, height: reveal.height }, 'opacity reveal must not move or resize the dock');
  assert.equal(revealed.active, 'message', 'the reveal must not steal focus');
  await page.waitForFunction(() => getComputedStyle(document.querySelector('#rightbar')).opacity === '1');
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const reduced = await page.evaluate(() => getComputedStyle(document.querySelector('#rightbar')).transitionDuration);
  assert.ok(toMs(reduced).every(value => value <= 1), `reduced motion must disable workspace transition, got ${reduced}`);
  await page.evaluate(() => document.querySelector('#header-right-toggle').click());
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await page.evaluate(() => {
    globalThis.__motionEvents = [];
    document.querySelector('#header-right-toggle').click();
  });
  await page.waitForFunction(() => !document.querySelector('#rightbar').hidden);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const reducedEvents = await page.evaluate(() => globalThis.__motionEvents);
  assert.equal(reducedEvents.length, 0, `reduced motion must not run a workspace reveal, got ${JSON.stringify(reducedEvents)}`);
  await page.emulateMedia({ reducedMotion: null });
  cases.reduced_motion_respected = true;

  // 9. Saved layout reloads without resurrecting an extra fixed start tab.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), sessionId);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitSessionReady(sessionId);
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('TABS_OK'));
  await openDock();
  assert.deepEqual(tabTitles(await paneState()), [['文件']]);
  cases.layout_persists_without_extra_start = true;

  // 10. Returning to a session restores the fresh launcher and its identity.
  await page.locator('.right-pane .pane-tab[aria-selected="true"] .tab-close').click();
  const savedBlank = (await paneState())[0].selectedId;
  assert.deepEqual(tabTitles(await paneState()), [['新标签页']]);

  const other = path.join(temporary, 'other-project');
  await mkdir(other);
  await writeFile(path.join(other, 'alpha.md'), 'SECOND_PROJECT_ONLY');
  await application.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, other);
  const otherId = await page.evaluate(async () => {
    const folder = await window.desktop.chooseFolder();
    const task = await window.desktop.createTask(folder.id, crypto.randomUUID());
    return task.session.id;
  });
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), otherId);
  await page.locator(`.session-row[data-session-id="${otherId}"]`).click();
  await waitSessionReady(otherId);
  await openDock();
  assert.deepEqual(tabTitles(await paneState()), [['新标签页']], 'another session opens its own blank page');
  await openFilesFromBlank(0);
  await openPreview('alpha.md');
  await page.locator('.preview-body').getByText('SECOND_PROJECT_ONLY').waitFor();
  const otherLayout = await paneState();
  assert.deepEqual(tabTitles(otherLayout), [['文件', 'alpha.md']], 'opening content from the start page replaces it in place');
  assert.equal(otherLayout[0].selected, 'alpha.md');

  // Keep the workspace open in B and switch back to A (empty layout).
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitSessionReady(sessionId);
  assert.equal(await page.locator('#rightbar').isVisible(), true);
  assert.equal((await paneState())[0].selectedId, savedBlank);
  const reopened = await paneState();
  assert.equal(reopened.length, 1, 'reopening the workspace shows a single pane');
  assert.deepEqual(tabTitles(reopened), [['新标签页']], 'reopening the workspace shows exactly one start page');
  assert.equal(reopened[0].tabs.length, 1);
  assert.equal(reopened[0].tabs[0].closable, true, 'the reopened start page is closable');
  assert.equal(reopened[0].selected, '新标签页');

  // Manual collapse/reopen still preserves that start page.
  const startId = reopened[0].selectedId;
  await collapseDock();
  await openDock();
  const manual = await paneState();
  assert.deepEqual(tabTitles(manual), [['新标签页']], 'manual collapse/reopen keeps a single start page');
  assert.equal(manual[0].selectedId, startId, 'manual collapse/reopen preserves the existing start page');

  // B's saved tabs remain intact after visiting A.
  await page.locator(`.session-row[data-session-id="${otherId}"]`).click();
  await waitSessionReady(otherId);
  assert.equal(await page.locator('#rightbar').evaluate(node => node.hidden), false, 'B keeps its workspace open');
  assert.deepEqual(await paneState(), otherLayout, 'other session tabs are restored intact');
  await page.locator('.preview-body').getByText('SECOND_PROJECT_ONLY').waitFor();
  cases.project_same_name_isolation = true;
  cases.closed_last_tab_session_restores_launcher = true;

  assert.deepEqual(errors, []);
  evidence.cases = cases;
  evidence.pageErrors = errors;
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.cases = cases;
  evidence.error = error.message;
  evidence.pageErrors = errors;
  evidence.passed = false;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`).catch(() => {});
  throw error;
} finally {
  if (application) await application.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
