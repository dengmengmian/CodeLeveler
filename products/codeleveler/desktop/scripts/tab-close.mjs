// Real Electron acceptance for right-dock tab and pane lifecycle: blank tabs
// are closable, closing the last tab collapses the dock, an emptied pane
// collapses, and closing a view never touches the session or its running turn.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp('/tmp/leveler-desktop-tab-close-');
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const workspace2 = path.join(temporary, 'workspace-two');
const label = process.env.LEVELER_EVIDENCE_LABEL || 'run';
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop/tab-close', label);
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(workspace2, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# Tabs fixture\n\nTAB_CLOSE_FIXTURE\n');
await writeFile(path.join(workspace, 'main.ts'), 'export const answer = 42;\n');
await writeFile(path.join(workspace2, 'OTHER.md'), '# Another workspace\n');

const server = createServer(async (request, response) => {
  let body = '';
  for await (const chunk of request) body += chunk;
  const slow = body.includes('SLOW_TURN');
  if (slow) { slowRequests += 1; await new Promise(resolve => setTimeout(resolve, 6000)); }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: { content: slow ? 'SLOW_OK' : 'TAB_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
  if (slow) slowResponses += 1;
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="fixture"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'real Electron right dock, per-session layout, view close only; test provider' };
const cases = {};
const diagnostics = { slowRequests: 0 };
let slowRequests = 0;
let slowResponses = 0;
let application;
let page;
const errors = [];

const launch = async () => {
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, ELECTRON_RUN_AS_NODE: undefined, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
};
const waitConnected = async () => {
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
};
const openDock = async () => {
  if (await page.evaluate(() => document.querySelector('#rightbar').hidden)) {
    await page.locator('#header-right-toggle:visible, #floating-right-toggle:visible').first().click();
    await page.waitForFunction(() => !document.querySelector('#rightbar').hidden);
  }
  await page.waitForSelector('.right-pane .pane-tab');
};
const paneState = () => page.evaluate(() => [...document.querySelectorAll('.right-pane')].map(pane => ({
  id: pane.dataset.pane,
  tabs: [...pane.querySelectorAll('.pane-tab')].map(tab => (tab.querySelector('.tab-title')?.textContent ?? '').trim()),
  selected: (pane.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent ?? '').trim() || null,
  body: pane.querySelector('.pane-body')?.innerText.slice(0, 40) ?? '',
})));
const tabIn = (paneIndex, title) => page.locator('.right-pane').nth(paneIndex)
  .locator('.pane-tab').filter({ hasText: new RegExp(`^${title}$`) }).first();
const openTabMenu = async (paneIndex, title) => {
  await tabIn(paneIndex, title).click({ button: 'right' });
  await page.waitForSelector('.menu');
};
const menuItem = name => page.locator('.menu').getByRole('menuitem', { name, exact: true });
const menuState = () => page.locator('.menu .menu-item').evaluateAll(items => items.map(item => ({
  label: (item.querySelector('.menu-label')?.textContent ?? '').trim(),
  disabled: item.disabled,
})));
const closeMenu = async () => {
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu'));
};
const split = async () => {
  const active = page.locator('.right-pane').first().locator('.pane-tab[aria-selected="true"]');
  await active.click({ button: 'right' });
  await page.waitForSelector('.menu');
  await menuItem('向右分栏').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 2);
};
const closeViaMenu = async (paneIndex, title) => {
  await openTabMenu(paneIndex, title);
  await menuItem('关闭').click();
};
const addBlank = async paneIndex => {
  const pane = page.locator('.right-pane').nth(paneIndex);
  const before = await pane.locator('.pane-tab').count();
  await pane.locator('.add-tab').click();
  await page.waitForFunction(({ index, count }) => document.querySelectorAll('.right-pane')[index]?.querySelectorAll('.pane-tab').length === count + 1, { index: paneIndex, count: before });
  await page.waitForFunction(index => document.querySelectorAll('.right-pane')[index]?.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页', paneIndex);
};
const openFiles = async () => {
  await openDock();
  if (await page.locator('.pane-tab').filter({ hasText: /^文件$/ }).count()) {
    await page.locator('.pane-tab').filter({ hasText: /^文件$/ }).first().click();
    await page.waitForSelector('.files-view');
    return;
  }
  if (!(await page.locator('.start-card').count())) {
    const add = page.locator('.right-pane:has(.pane-tab[aria-selected="true"]) .add-tab').first();
    if (await add.count()) await add.click();
    else await page.locator('.right-pane .add-tab').first().click();
  }
  await page.waitForSelector('.start-card');
  await page.locator('.start-card').filter({ hasText: '工作区文件' }).click();
  await page.waitForSelector('.files-view');
};
const savedLayout = () => page.evaluate(() => {
  const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
  const saved = JSON.parse(localStorage.getItem('codeleveler.rightbar.v1') || '{}');
  const layout = saved.bySession?.[id];
  return layout ? {
    panes: layout.panes.map(pane => ({ id: pane.id, tabs: pane.tabs.length })),
    activePane: layout.activePane,
  } : null;
});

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
  await waitConnected();

  // T01: one start is a closable blank page; closing it collapses the dock.
  await openDock();
  const initial = await paneState();
  assert.equal(initial.length, 1);
  assert.deepEqual(initial[0].tabs, ['开始']);
  assert.equal(initial[0].selected, '开始');
  const firstStart = await page.locator('.pane-tab[aria-selected="true"]').getAttribute('data-tab-id');
  await openTabMenu(0, '开始');
  let items = await menuState();
  assert.equal(items.find(item => item.label === '关闭')?.disabled, false, 'the lone blank tab is closable');
  assert.equal(items.find(item => item.label === '关闭其他')?.disabled, true);
  await page.screenshot({ path: path.join(output, 'single-start-close-enabled.png') });
  await closeMenu();
  await tabIn(0, '开始').focus();
  await page.keyboard.press('Delete');
  await page.waitForFunction(() => document.querySelector('#rightbar').hidden);
  await openDock();
  const afterCollapse = await paneState();
  assert.deepEqual(afterCollapse.map(pane => pane.tabs), [['开始']]);
  assert.notEqual(await page.locator('.pane-tab[aria-selected="true"]').getAttribute('data-tab-id'), firstStart, 'reopening creates a fresh blank page');
  cases.single_start_closable_and_collapses = true;

  // T02: two start panes; the left one closes and the right one fills.
  await split();
  assert.equal((await paneState()).length, 2);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['开始'], ['开始']]);
  await page.screenshot({ path: path.join(output, 'two-starts.png') });
  await openTabMenu(0, '开始');
  items = await menuState();
  await page.screenshot({ path: path.join(output, 'two-starts-close-menu.png') });
  assert.equal(items.find(item => item.label === '关闭')?.disabled, false, 'a start with another pane is closable');
  assert.equal(items.find(item => item.label === '关闭其他')?.disabled, true);
  await menuItem('关闭').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['开始']]);
  await page.screenshot({ path: path.join(output, 'after-close-left.png') });
  assert.deepEqual(await savedLayout(), { panes: [{ id: 'pane1', tabs: 1 }], activePane: 'pane1' });
  cases.two_starts_close_left = true;
  // T03: the symmetric close from the right pane.
  await split();
  await closeViaMenu(1, '开始');
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['开始']]);
  await page.screenshot({ path: path.join(output, 'after-close-right.png') });
  await openTabMenu(0, '开始');
  items = await menuState();
  assert.equal(items.find(item => item.label === '关闭其他')?.disabled, true, 'a lone start has nothing else to close');
  await closeMenu();
  cases.two_starts_close_right = true;

  // T12: restart restores the single-pane layout, not the closed pane.
  await application.evaluate(({ app }) => app.exit(0));
  await new Promise(resolve => setTimeout(resolve, 1200));
  await launch();
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), sessionId);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitConnected();
  await openDock();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['开始']]);
  assert.equal(await page.locator('.right-pane').count(), 1);
  await page.screenshot({ path: path.join(output, 'after-restart.png') });
  cases.restart_does_not_resurrect_pane = true;

  // T06: opening a view reuses the active blank; a fresh blank closes beside it.
  await openFiles();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']], 'opening files reuses the blank start page');
  await addBlank(0);
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 2);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件', '新标签页']]);
  await closeViaMenu(0, '新标签页');
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']]);
  await page.waitForSelector('.pane-body .files-row[data-path="README.md"]');
  await page.screenshot({ path: path.join(output, 'multi-tab-close-start.png') });
  cases.multi_tab_close_start = true;
  // A closed start stays closed when the saved layout loads again.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), sessionId);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitConnected();
  await openDock();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']]);
  assert.equal((await paneState())[0].selected, '文件');
  cases.closed_start_stays_closed = true;

  // The tab close button follows the same rule: it exists when close is legal.
  await addBlank(0);
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 2);
  assert.equal(await tabIn(0, '新标签页').locator('.tab-close').count(), 1);
  await tabIn(0, '新标签页').focus();
  await page.keyboard.press('Delete');
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']]);
  await page.waitForSelector('.pane-body .files-view');
  await addBlank(0);
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 2);
  await tabIn(0, '文件').locator('.tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['新标签页']]);
  assert.equal((await paneState())[0].selected, '新标签页');
  await page.waitForSelector('.pane-body .start-guide');
  cases.close_non_last_tab = true;

  // T04/T05: the last tab of one pane closes and the pane collapses.
  await openFiles();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']]);
  await addBlank(0);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件', '新标签页']]);
  await split();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件'], ['新标签页']]);
  await tabIn(0, '文件').locator('.tab-close').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['新标签页']]);
  await page.waitForSelector('.pane-body .start-guide');
  await page.screenshot({ path: path.join(output, 'pane-collapse-last-tab.png') });
  cases.empty_pane_collapses = true;

  // T07/T08: close-others is scoped to the current pane, including its start.
  await openFiles();
  await addBlank(0);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件', '新标签页']]);
  await openTabMenu(0, '文件');
  items = await menuState();
  assert.equal(items.find(item => item.label === '关闭其他')?.disabled, false);
  await menuItem('关闭其他').click();
  await page.waitForFunction(() => document.querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件']]);
  await addBlank(0);
  await tabIn(0, '新标签页').click();
  await split();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件'], ['新标签页']]);
  // A fresh blank keeps the blank tab while Meta+T consumes the active blank.
  await addBlank(1);
  // A browser tab is the second, non-singleton tab of the right pane.
  await page.keyboard.press('Meta+T');
  await page.waitForFunction(() => [...document.querySelectorAll('.right-pane')[1].querySelectorAll('.pane-tab')]
    .some(tab => tab.querySelector('.tab-title')?.textContent === '浏览器'));
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件'], ['新标签页', '浏览器']]);
  await openTabMenu(1, '浏览器');
  await menuItem('关闭其他').click();
  await page.waitForFunction(() => document.querySelectorAll('.right-pane')[1].querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件'], ['浏览器']]);
  await page.screenshot({ path: path.join(output, 'close-others-scope.png') });
  cases.close_others_same_pane = true;

  // T10: a rapid repeated close is idempotent.
  await addBlank(1);
  await page.waitForFunction(() => document.querySelectorAll('.right-pane')[1].querySelectorAll('.pane-tab').length === 2);
  await page.evaluate(() => {
    const pane = [...document.querySelectorAll('.right-pane')].at(-1);
    const button = [...pane.querySelectorAll('.pane-tab')]
      .find(tab => tab.querySelector('.tab-title')?.textContent === '新标签页')?.querySelector('.tab-close');
    button?.click();
    button?.click();
  });
  await page.waitForFunction(() => document.querySelectorAll('.right-pane')[1].querySelectorAll('.pane-tab').length === 1);
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['文件'], ['浏览器']]);
  cases.rapid_close_idempotent = true;

  // T11: floats close without leaving a view behind, and dock back.
  await tabIn(1, '浏览器').click({ button: 'right' });
  await page.waitForSelector('.menu');
  await menuItem('浮动窗口').click();
  await page.waitForSelector('.rightbar-float');
  await page.screenshot({ path: path.join(output, 'float-tab.png') });
  await page.locator('.rightbar-float button[aria-label="关闭浮动窗口"]').click();
  await page.waitForFunction(() => !document.querySelector('.rightbar-float'));
  const afterFloat = await paneState();
  assert.equal(afterFloat.length, 1, 'floating the last tab of a split pane collapses that pane');
  assert.deepEqual(afterFloat.map(pane => pane.tabs), [['文件']]);
  await page.keyboard.press('Meta+T');
  await page.waitForFunction(() => [...document.querySelectorAll('.right-pane')[0].querySelectorAll('.pane-tab')]
    .some(tab => tab.querySelector('.tab-title')?.textContent === '浏览器'));
  await tabIn(0, '浏览器').click({ button: 'right' });
  await page.waitForSelector('.menu');
  await menuItem('浮动窗口').click();
  await page.waitForSelector('.rightbar-float');
  await page.locator('.rightbar-float button[aria-label="返回停靠区"]').click();
  await page.waitForFunction(() => !document.querySelector('.rightbar-float'));
  assert.deepEqual((await paneState())[0].tabs, ['文件', '浏览器']);
  await page.screenshot({ path: path.join(output, 'float-docked.png') });
  cases.float_no_orphan = true;

  // T13: closing a view while the turn runs does not cancel the turn.
  await openFiles();
  await page.locator('#message').fill('SLOW_TURN');
  await page.locator('#send').click();
  await page.waitForFunction(id => window.desktop.snapshot(id).then(snapshot => snapshot.task_status === 'running'), sessionId);
  const runningTabs = page.locator('.pane-tab').filter({ hasText: /^文件$/ }).first();
  assert.ok(await runningTabs.count());
  await runningTabs.locator('.tab-close').click();
  const stillRunning = await page.evaluate(id => window.desktop.snapshot(id).then(snapshot => snapshot.task_status), sessionId);
  assert.equal(stillRunning, 'running', 'closing the view must not cancel the running turn');
  // Poll the real runtime until the answer lands, recording the status
  // transitions so a reconnect cannot masquerade as a finished turn.
  const startedAt = Date.now();
  const timeline = [];
  let finished = null;
  for (let index = 0; index < 160; index += 1) {
    const snapshot = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
    timeline.push({
      at: Date.now() - startedAt,
      status: snapshot.task_status,
      messages: (snapshot.messages ?? []).map(message => `${message.role}:${String(message.text ?? '').slice(0, 24)}`),
      errors: snapshot.turn_errors ?? null,
    });
    if (JSON.stringify(snapshot).includes('SLOW_OK')) { finished = snapshot; break; }
    await new Promise(resolve => setTimeout(resolve, 250));
  }
  diagnostics.slowRequests = slowRequests;
  diagnostics.slowResponses = slowResponses;
  diagnostics.timeline = timeline;
  diagnostics.finished = finished ? {
    status: finished.task_status,
    messages: (finished.messages ?? []).map(message => ({ role: message.role, text: String(message.text ?? '').slice(0, 120) })),
    errors: finished.turn_errors ?? finished.errors ?? null,
  } : null;
  assert.ok(finished, 'the turn finished after its view closed');
  await page.waitForFunction(() => document.querySelector('#conversation')?.innerText.includes('SLOW_OK'), null, { timeout: 30000 });
  await page.keyboard.press('Escape').catch(() => {});
  await page.screenshot({ path: path.join(output, 'agent-survives-view-close.png') });
  cases.running_agent_survives = true;

  // T15: dock layouts are per workspace session and do not bleed.
  const beforeSwitch = (await paneState()).map(pane => pane.tabs);
  await application.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace2);
  const secondWorkspace = await page.evaluate(async () => {
    const folder = await window.desktop.chooseFolder();
    const task = await window.desktop.createTask(folder.id, crypto.randomUUID());
    return task.session.id;
  });
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), secondWorkspace);
  await page.locator(`.session-row[data-session-id="${secondWorkspace}"]`).click();
  await waitConnected();
  await openDock();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), [['开始']]);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await waitConnected();
  await openDock();
  assert.deepEqual((await paneState()).map(pane => pane.tabs), beforeSwitch);
  const history = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
  assert.ok(JSON.stringify(history.messages ?? []).includes('SLOW_TURN'), 'closing views and switching sessions keeps the transcript');
  assert.deepEqual(errors, []);
  cases.workspace_layout_isolation = true;

  evidence.cases = cases;
  evidence.diagnostics = diagnostics;
  evidence.pageErrors = errors;
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.cases = cases;
  evidence.diagnostics = diagnostics;
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`).catch(() => {});
  throw error;
} finally {
  if (application) await application.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
