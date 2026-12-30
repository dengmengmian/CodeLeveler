// Real Electron acceptance for workspace tab lifecycle.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp('/tmp/leveler-desktop-workspace-tab-');
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const label = 'run';
const output = path.join(temporary, 'evidence');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# Workspace tabs fixture\n');
await writeFile(path.join(workspace, 'alpha.md'), '# Alpha\n\nALPHA_BODY\n');
await writeFile(path.join(workspace, 'beta.md'), '# Beta\n\nBETA_BODY\n');
await writeFile(path.join(workspace, 'gamma.md'), '# Gamma\n\nGAMMA_BODY\n');

const server = createServer(async (request, response) => {
  if (request.method === 'GET') {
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
  if (!await toggle.isVisible()) {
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
    throw new Error(`header-right-toggle not visible: ${JSON.stringify(info)}`);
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
  await page.locator('.right-pane').nth(paneIndex).locator('.start-card').filter({ hasText: '工作区文件' }).click();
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
    return { sessionId: task.session.id, folderId: folder.id };
  });
  const sessionId = created.sessionId;
  const folderId = created.folderId;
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

  // 1. A lone blank tab is closable; closing the last tab collapses and a
  // later open shows a fresh blank page.
  await openDock();
  let state = await paneState();
  assert.equal(state.length, 1);
  assert.deepEqual(tabTitles(state), [['开始']]);
  assert.equal(state[0].tabs[0].closable, true, 'a lone blank start tab must expose its close control');
  assert.equal(await tabIn(0, '开始').getAttribute('draggable'), 'true', 'start is no longer pinned');
  const firstId = state[0].tabs[0].id;
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await openDock();
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['开始']]);
  assert.equal(state[0].tabs[0].closable, true);
  assert.notEqual(state[0].tabs[0].id, firstId, 'reopening after last close creates a fresh blank page');
  await tabIn(0, '开始').focus();
  await page.keyboard.press('Delete');
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await openDock();
  assert.deepEqual(tabTitles(await paneState()), [['开始']]);
  cases.blank_closable_last_autocollapse = true;

  // 1b. Choosing content from the default start consumes that blank; closing
  // the last content tab collapses the dock and reopening shows a fresh start.
  await openFilesFromBlank(0);
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['文件']], 'choosing 工作区文件 from the default start replaces it in place');
  assert.equal(state[0].selected, '文件');
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await openDock();
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['开始']], 'reopening after closing the last content tab shows a fresh start page');
  assert.equal(state[0].tabs[0].closable, true);
  cases.default_start_consumed_and_reopen = true;

  // 2. + adds another closable blank; content reuses only the active blank
  // and preserves older user blank or non-empty tabs.
  const oldBlank = (await paneState())[0].selectedId;
  const newBlank = await addBlank(0);
  assert.notEqual(newBlank, oldBlank, '+ creates an additional blank page');
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['开始', '新标签页']]);
  assert.ok(state[0].tabs.every(tab => tab.closable));
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  state = await paneState();
  assert.equal(state[0].selectedId, oldBlank, 'closing the current blank activates the surviving blank');
  assert.equal(await page.locator('#rightbar').evaluate(node => node.hidden), false, 'dock stays open while tabs remain');
  const secondBlank = await addBlank(0);
  await openFilesFromBlank(0);
  state = await paneState();
  assert.deepEqual(tabTitles(state), [['开始', '文件']], 'active blank is reused; the older user blank stays');
  assert.equal(state[0].selected, '文件');
  assert.notEqual(state[0].selectedId, secondBlank, 'reused blank becomes the resource tab');
  assert.ok(state[0].tabs.every(tab => tab.closable));
  await tabIn(0, '开始').locator('.tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.equal((await paneState())[0].selected, '文件', 'closing a non-current tab keeps the current tab');
  cases.plus_blank_and_active_reuse = true;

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
  await page.locator('.right-pane .start-card').filter({ hasText: '浏览器' }).click();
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

  // 6. Summary state is independent from the right workspace, but a narrow
  // combined view auto-hides the dock and restores it when room returns.
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(1240, 800));
  await page.waitForFunction(() => innerWidth === 1240);
  await page.locator('#header-summary-toggle').click();
  await page.waitForFunction(() => !document.querySelector('#summary-panel').hidden);
  await collapseDock();
  assert.equal(await page.locator('#summary-panel').evaluate(node => node.hidden), false, 'closing workspace does not close summary');
  await openDock();
  await page.waitForFunction(() => document.querySelector('#summary-panel').hidden);
  assert.equal(await page.locator('#summary-panel').evaluate(node => node.hidden), true, 'a narrow shared width hides the summary dock');
  await collapseDock();
  await page.waitForFunction(() => !document.querySelector('#summary-panel').hidden);
  assert.equal(await page.locator('#summary-panel').evaluate(node => node.hidden), false, 'width recovery restores the remembered summary preference');
  await page.locator('#header-summary-toggle').click();
  await page.waitForFunction(() => document.querySelector('#summary-panel').hidden);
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
  assert.ok(menuLabels.includes('新建旁问'), 'the chevron menu keeps 新建旁问');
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

  // 10. Returning to a session whose last tab was closed collapses the
  // workspace instead of leaving an empty open dock; the icon then opens one
  // closable start page while another session's tabs stay intact.
  await page.locator('.right-pane .pane-tab[aria-selected="true"] .tab-close').click();
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  const emptyLayout = await page.evaluate(id => {
    const saved = JSON.parse(localStorage.getItem('codeleveler.rightbar.v1') || '{}');
    const layout = saved?.bySession?.[id];
    return layout ? { panes: layout.panes.map(pane => pane.tabs), tabs: Object.keys(layout.tabs ?? {}) } : null;
  }, sessionId);
  assert.deepEqual(emptyLayout, { panes: [[]], tabs: [] }, 'closing the last tab persists an empty layout for the session');

  const otherId = await page.evaluate(async folder => {
    const task = await window.desktop.createTask(folder, crypto.randomUUID());
    return task.session.id;
  }, folderId);
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), otherId);
  await page.locator(`.session-row[data-session-id="${otherId}"]`).click();
  await waitSessionReady(otherId);
  await openDock();
  assert.deepEqual(tabTitles(await paneState()), [['开始']], 'another session opens its own blank page');
  await openFilesFromBlank(0);
  await openPreview('alpha.md');
  const otherLayout = await paneState();
  assert.deepEqual(tabTitles(otherLayout), [['文件', 'alpha.md']], 'opening content from the start page replaces it in place');
  assert.equal(otherLayout[0].selected, 'alpha.md');

  // Keep the workspace open in B and switch back to A (empty layout).
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitSessionReady(sessionId);
  assert.equal(await page.locator('#rightbar').evaluate(node => node.hidden), true,
    'returning to a session whose last tab was closed collapses the workspace');
  assert.equal(await page.locator('.right-pane:visible').count(), 0, 'no blank dock pane is visible in the collapsed workspace');

  await openDock();
  const reopened = await paneState();
  assert.equal(reopened.length, 1, 'reopening the workspace shows a single pane');
  assert.deepEqual(tabTitles(reopened), [['开始']], 'reopening the workspace shows exactly one start page');
  assert.equal(reopened[0].tabs.length, 1);
  assert.equal(reopened[0].tabs[0].closable, true, 'the reopened start page is closable');
  assert.equal(reopened[0].selected, '开始');

  // Manual collapse/reopen still preserves that start page.
  const startId = reopened[0].selectedId;
  await collapseDock();
  await openDock();
  const manual = await paneState();
  assert.deepEqual(tabTitles(manual), [['开始']], 'manual collapse/reopen keeps a single start page');
  assert.equal(manual[0].selectedId, startId, 'manual collapse/reopen preserves the existing start page');

  // B's saved tabs remain intact after visiting A.
  await page.locator(`.session-row[data-session-id="${otherId}"]`).click();
  await waitSessionReady(otherId);
  assert.equal(await page.locator('#rightbar').evaluate(node => node.hidden), false, 'B keeps its workspace open');
  assert.deepEqual(await paneState(), otherLayout, 'other session tabs are restored intact');
  cases.closed_last_tab_session_collapses_on_revisit = true;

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
