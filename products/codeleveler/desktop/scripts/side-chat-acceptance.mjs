// Side-chat acceptance script.
// Real Electron + Runtime + local loopback scripted provider; isolated
// home/workspace. Proves the side question is carried by an existing right
// workspace tab, the persistent body iframe keeps drafts across tab switches,
// forwarding steers the parent, and closing the tab restores side history
// from the "+" menu.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const shotDir = process.env.LEVELER_ACCEPTANCE_OUTPUT;
const output = shotDir || path.join(root, '..', '..', '..', 'test-output', 'desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-side-chat-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home);
await mkdir(workspace);
await writeFile(path.join(workspace, 'a.txt'), 'a\n');
execFileSync('git', ['init', '-q'], { cwd: workspace });
execFileSync('git', ['add', '-A'], { cwd: workspace });
execFileSync('git', ['-c', 'user.email=a@b.c', '-c', 'user.name=accept', 'commit', '-qm', 'seed'], { cwd: workspace });

const requests = [];
let held = null;
let sideHold;
let sideCancel;
const sideHoldReady = new Promise(resolve => { sideHold = resolve; });
const sideCancelReady = new Promise(resolve => { sideCancel = resolve; });
let sideResponse;
let heldReady;
const heldPromise = new Promise(resolve => { heldReady = resolve; });
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* ignore probes */ }
  const textOf = message => typeof message?.content === 'string' ? message.content : JSON.stringify(message?.content ?? '');
  const userTexts = (body.messages ?? []).filter(message => message.role === 'user').map(textOf);
  const tools = (body.tools ?? []).map(tool => tool.function?.name);
  const last = userTexts.at(-1) ?? '';
  requests.push({ userTexts, last, hasTools: tools.length > 0 });
  if (!tools.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  const chunk = (delta, finish) => JSON.stringify({ choices: [{ index: 0, delta, finish_reason: finish }] });
  const write = value => { try { response.write(value); return true; } catch { return false; } };
  const finish = value => {
    if (!write(`data: ${chunk({ role: 'assistant', content: value }, null)}\n\n`)) return;
    write(`data: ${chunk({}, 'stop')}\n\n`);
    write('data: [DONE]\n\n');
    response.end();
  };
  response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
  // Side follow-ups win over forwarded text so context carried in the side
  // prompt cannot hijack the scripted reply; parent forwarding runs before the
  // broad side-probe fallback.
  if (last.endsWith('side-hold')) {
    sideResponse = response;
    write(`data: ${chunk({ role: 'assistant', content: 'SIDE-BEGIN ' }, null)}\n\n`);
    sideHold(() => finish('SIDE-RESUMED'));
    return;
  }
  if (last.endsWith('side-cancel')) {
    sideResponse = response;
    write(`data: ${chunk({ role: 'assistant', content: 'SIDE-PENDING' }, null)}\n\n`);
    sideCancel({ closed: new Promise(resolve => response.once('close', resolve)) });
    return;
  }
  if (last.endsWith('side-recover')) { finish('SIDE-RECOVERED'); return; }
  if (last.endsWith('progress-probe')) { finish('SIDE-PROGRESS-OK'); return; }
  if (last.includes('写个 hello')) { finish('PARENT-HELLO-OK'); return; }
  if (last.includes('SIDE-FORWARD-EDIT')) { finish('PARENT-FORWARD-OK'); return; }
  if (last.endsWith('side-probe')) { finish('SIDE-REPLY-OK'); return; }
  if (last.includes('hold-parent')) {
    held = response;
    heldReady();
    return;
  }
  if (last.includes('MAIN-FIRST')) { finish('MAIN-FIRST-OK'); return; }
  finish('UNEXPECTED');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const providerConfig = [
  'default_model = "fixture/m"',
  '[providers.fixture]',
  'protocol = "openai_chat"',
  `base_url = "http://127.0.0.1:${server.address().port}"`,
  'api_key = "test-only"',
  '[models.m]',
  'provider = "fixture"',
  'model_id = "fixture-model"',
  'context_window = 131072',
  'parallel_tool_calls = false',
  'vision = true',
  '',
].join('\n');
await writeFile(path.join(home, 'config.toml'), providerConfig, { mode: 0o600 });

const evidence = { scope: 'real Electron + Runtime + loopback scripted provider; isolated home/workspace', cases: {} };
let app;
let page;
let mainSessionBefore = '';
const send = async text => {
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  await page.waitForSelector('.session-row[aria-selected="true"]');
};
const waitSideOutcome = async (frame, marker = 'SIDE-REPLY-OK') => {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    const texts = await frame.locator('#conversation .message.assistant').allInnerTexts().catch(() => []);
    if (texts.some(text => text.includes(marker))) return { ok: true };
    const banner = frame.locator('#error-banner');
    if (await banner.isVisible().catch(() => false)) {
      const error = (await banner.innerText().catch(() => '')).trim();
      if (error) return { ok: false, error };
    }
    await page.waitForTimeout(150);
  }
  return { ok: false, error: 'side chat answer did not finish' };
};
const waitSideReady = async frame => {
  await frame.locator('html[data-side-chat="true"]').waitFor();
  await frame.locator('body:not(.home)').waitFor();
  await frame.locator('#message').waitFor({ state: 'visible' });
  await frame.locator('.conversation-loading').waitFor({ state: 'detached' });
};
const visibleSideFrame = () => page.locator('iframe.side-chat-frame:visible');
const sideFrameAt = () => page.frameLocator('iframe.side-chat-frame:visible');
const waitSelectedTitle = async expected => {
  await page.waitForFunction(title => {
    const current = document.querySelector('#right-panes .pane-tab[aria-selected="true"] .tab-title')?.textContent?.trim() ?? '';
    return current === title;
  }, expected);
};
const paneTabs = () => page.evaluate(() => [...document.querySelectorAll('#right-panes .pane-tab')].map(node => ({
  id: node.dataset.tabId ?? '',
  title: (node.querySelector('.tab-title')?.textContent ?? node.textContent ?? '').trim(),
  selected: node.getAttribute('aria-selected') === 'true',
})));
const layoutState = () => page.evaluate(sessionId => {
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem('codeleveler.rightbar.v1') || '{}'); } catch { return null; }
  const layout = saved?.bySession?.[sessionId];
  if (!layout) return null;
  const tabs = Object.values(layout.tabs ?? {});
  return {
    tabs,
    sideTabs: tabs.filter(tab => (tab.kind ?? tab.type) === 'side-question'),
    panes: (layout.panes ?? []).map(pane => ({ id: pane.id, tabs: [...(pane.tabs ?? [])], activeId: pane.activeId ?? null })),
  };
}, mainSessionBefore);
const waitLayout = async ({ sideCount, sideId, nonEmptySideId, sideTitle } = {}) => {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const layout = await layoutState().catch(() => null);
    if (layout) {
      const side = layout.sideTabs;
      if (sideCount !== undefined && side.length !== sideCount) { await page.waitForTimeout(100); continue; }
      if (nonEmptySideId && !side.some(tab => typeof tab.sideId === 'string' && tab.sideId.length > 0)) { await page.waitForTimeout(100); continue; }
      if (sideId && !side.some(tab => tab.sideId === sideId)) { await page.waitForTimeout(100); continue; }
      if (sideTitle && !side.some(tab => tab.title === sideTitle)) { await page.waitForTimeout(100); continue; }
      return layout;
    }
    await page.waitForTimeout(100);
  }
  throw new Error('rightbar layout did not reach the expected side-question state');
};
const openDock = async () => {
  if (await page.evaluate(() => document.querySelector('#rightbar')?.hidden)) {
    await page.locator('#header-right-toggle:visible, #floating-right-toggle:visible').first().click();
    await page.waitForFunction(() => !document.querySelector('#rightbar')?.hidden);
  }
  await page.waitForSelector('#right-panes .pane-tab');
};
const sideHistoryShown = async (frame, timeout) => {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const count = await frame.locator('#conversation').filter({ hasText: 'SIDE-REPLY-OK' }).filter({ hasText: 'side-probe' }).count().catch(() => 0);
    if (count > 0) return true;
    await page.waitForTimeout(150);
  }
  return false;
};
const env = {
  ...process.env,
  LEVELER_HOME: home,
  LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '..', '..', '..', 'target', 'debug', 'leveler'),
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
};
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env,
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  await app.evaluate(({ dialog }) => { dialog.showMessageBox = async () => ({ response: 0 }); });
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } });
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));

  await send('MAIN-FIRST');
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('MAIN-FIRST-OK')));
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');

  await send('hold-parent turn');
  let holdTimer;
  try {
    await Promise.race([
      heldPromise,
      new Promise((_, reject) => { holdTimer = setTimeout(() => reject(new Error('provider never received hold-parent')), 30000); }),
    ]);
  } finally { clearTimeout(holdTimer); }
  assert.ok(held, 'provider holds the main request');
  assert.equal(held.writableEnded, false);
  await page.waitForFunction(() => document.querySelector('#stop') && !document.querySelector('#stop').hidden);
  await page.locator('#message').fill('MAIN-DRAFT-KEEP');

  mainSessionBefore = sessionId;
  await openDock();
  const baselineTabs = await paneTabs();
  assert.ok(baselineTabs.length > 0, 'the right workspace has existing tabs before opening a side question');
  assert.equal(baselineTabs.some(tab => tab.title === '侧边聊天'), false, 'no side-question tab exists before opening');

  assert.equal(await page.locator('#conversation-header #header-side-question, #conversation-header #header-terminal').count(), 0);
  await page.locator('#right-panes .start-card').filter({ hasText: '侧边聊天' }).click();
  await page.waitForFunction(() => !document.querySelector('#rightbar')?.hidden);
  await waitSelectedTitle('侧边聊天');
  assert.equal((await page.locator('#right-panes .pane-tab[aria-selected="true"] .tab-title').innerText()).trim(), '侧边聊天', 'a fresh side chat starts as unnumbered 侧边聊天');
  assert.equal(await page.locator('#right-panes .side-chat-panel').count(), 1, 'the side-question tab mounts one .side-chat-panel placeholder');
  assert.equal(await page.locator('#right-panes .side-chat-panel iframe').count(), 0, 'the placeholder never hosts the iframe');
  const frameNode = visibleSideFrame();
  await frameNode.waitFor({ state: 'visible' });
  assert.equal(await visibleSideFrame().count(), 1, 'exactly one visible iframe.side-chat-frame is mounted in body');
  assert.equal(await frameNode.evaluate(node => Boolean(node.closest('#right-panes, #rightbar'))), false, 'the iframe lives in body, outside the right workspace panes');
  const frameSrc = await frameNode.getAttribute('src');
  assert.match(frameSrc, /index\.html\?side-chat=1$/);
  const sameOrigin = await frameNode.evaluate((node, mainHref) => new URL(node.src).origin === new URL(mainHref).origin, page.url());
  assert.ok(sameOrigin, 'side chat iframe shares the main chat origin');
  assert.equal(await page.locator('#side-chat-split:visible').count(), 0, 'the old independent split surface is not used');
  assert.equal((await app.windows()).length, 1, 'side chat stays in the current window');
  assert.equal(await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'), mainSessionBefore, 'main session stays selected');
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft is preserved when the side tab opens');
  assert.equal(await page.locator('#conversation .message.assistant .markdown').filter({ hasText: 'MAIN-FIRST-OK' }).count() > 0, true, 'main conversation stays visible in the left chat');

  const side = sideFrameAt();
  await waitSideReady(side);
  await waitSelectedTitle('侧边聊天');
  await waitLayout({ sideCount: 1, nonEmptySideId: true });
  const layoutOpen = await layoutState();
  assert.ok(layoutOpen, 'rightbar layout is persisted for the main session');
  assert.equal(layoutOpen.sideTabs.length, 1, 'the side question adds exactly one side-question tab');
  const sideTabRecord = layoutOpen.sideTabs[0];
  assert.equal(sideTabRecord.title, '侧边聊天', 'the initial side tab title is the unnumbered 侧边聊天');
  assert.equal(sideTabRecord.ownerSessionId ?? sideTabRecord.parentId, mainSessionBefore, 'the side tab belongs to the main session');
  assert.ok(Object.prototype.hasOwnProperty.call(sideTabRecord, 'ownerSource') || Object.prototype.hasOwnProperty.call(sideTabRecord, 'sourceId'), 'the side tab carries its source');
  assert.equal(sideTabRecord.draft, undefined, 'transient draft text never enters the rightbar layout');
  assert.equal(sideTabRecord.body, undefined, 'transient body text never enters the rightbar layout');
  assert.equal(new Set(layoutOpen.tabs.map(tab => tab.id)).size, layoutOpen.tabs.length, 'all rightbar tab ids stay unique');
  const openTabs = await paneTabs();
  const selectedSideTab = openTabs.find(tab => tab.selected);
  assert.ok(selectedSideTab && selectedSideTab.id === sideTabRecord.id, 'the new side tab is selected');
  assert.deepEqual(
    openTabs.map(({ id, title }) => ({ id, title })),
    [{ id: baselineTabs[0].id, title: sideTabRecord.title }],
    'opening side chat replaces the active default start blank in place',
  );
  assert.equal(openTabs.some(tab => tab.title === '开始'), false, 'no pinned start page remains beside the side chat');
  Object.assign(evidence.cases, { workspace_tab_layout: true, iframe_in_body: true, placeholder_panel: true, main_session_kept: true, default_start_replaced: true });
  await side.locator('#message').fill('SIDE-DRAFT-KEEP');
  const sideTab = page.locator(`#right-panes .pane-tab[data-tab-id="${sideTabRecord.id}"]`);
  await page.locator('#right-panes .add-tab:visible').first().click();
  await page.waitForFunction(() => (document.querySelector('#right-panes .pane-tab[aria-selected="true"] .tab-title')?.textContent ?? '').trim() === '新标签页');
  const switchBlank = await page.locator('#right-panes .pane-tab[aria-selected="true"]').getAttribute('data-tab-id');
  const tabsWithBlank = await paneTabs();
  assert.equal(tabsWithBlank.filter(tab => tab.title === '新标签页').length, 1, '+ opens exactly one 新标签页 blank');
  assert.equal(tabsWithBlank.some(tab => tab.title === '开始'), false, 'the replaced default start does not come back');
  assert.ok(tabsWithBlank.some(tab => tab.id === sideTabRecord.id && tab.title === sideTabRecord.title && !tab.selected), 'the side tab stays untouched while the blank is active');
  await page.locator('iframe.side-chat-frame:visible').waitFor({ state: 'hidden' });
  await page.locator('.side-chat-panel:visible').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft is preserved while the side tab is inactive');
  await sideTab.click();
  await waitSelectedTitle('侧边聊天');
  await visibleSideFrame().waitFor({ state: 'visible' });
  await side.locator('#message').waitFor({ state: 'visible' });
  assert.equal(await side.locator('#message').inputValue(), 'SIDE-DRAFT-KEEP', 'switching workspace tabs preserves the side-chat draft');
  Object.assign(evidence.cases, { draft_preserved_across_tab_switch: true });

  await side.locator('#message').fill('side-probe');
  await side.locator('#send').click();
  const sideOutcome = await waitSideOutcome(side);
  if (!sideOutcome.ok) throw new Error(`side chat send rejected: ${sideOutcome.error}`);
  assert.match(await side.locator('#conversation .message.assistant').last().innerText(), /SIDE-REPLY-OK/);
  await waitSelectedTitle('side-probe');
  assert.equal((await page.locator(`#right-panes .pane-tab[data-tab-id="${sideTabRecord.id}"] .tab-title`).innerText()).trim(), 'side-probe', 'the first side question names the tab');
  await waitLayout({ sideCount: 1, sideTitle: 'side-probe' });
  const layoutNamed = await layoutState();
  assert.equal(layoutNamed.sideTabs[0].title, 'side-probe', 'the first-question title is persisted for the side tab');
  const sideRequest = requests.find(item => item.hasTools && item.last.includes('side-probe'));
  assert.ok(sideRequest, 'provider receives the side question');
  assert.match(sideRequest.last, /MAIN-FIRST-OK/, 'side question carries the latest main progress');
  assert.match(sideRequest.last, /主会话/, 'side question carries the main context bundle');
  assert.match(sideRequest.last, /side-probe/, 'side question carries the first question text');
  assert.equal(held.writableEnded, false, 'main request must stay alive during the side answer');
  assert.equal(held.destroyed, false);
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft is preserved');
  await page.screenshot({ path: path.join(output, 'side-chat-held.png') });
  Object.assign(evidence.cases, { independent_side_answer: true, main_held: true, main_draft_preserved: true, first_question_title: true });

  const sideReply = side.locator('#conversation .message.assistant').filter({ hasText: 'SIDE-REPLY-OK' }).last();
  await sideReply.hover();
  await sideReply.locator('.side-chat-to-parent').click();
  await side.locator('.side-chat-parent-preview:not([hidden])').waitFor();
  assert.equal(await side.locator('.side-chat-parent-preview-input').inputValue(), 'SIDE-REPLY-OK');
  await side.locator('.side-chat-parent-preview-input').fill('SIDE-FORWARD-EDIT');
  await side.locator('.side-chat-parent-preview-confirm').click();
  const forwardOutcome = await (async () => {
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
      const state = await side.locator('body').evaluate(() => {
        const preview = document.querySelector('.side-chat-parent-preview');
        const error = document.querySelector('.side-chat-parent-preview-error');
        const closed = !preview || preview.hidden || getComputedStyle(preview).display === 'none' || getComputedStyle(preview).visibility === 'hidden' || preview.getClientRects().length === 0;
        return { closed, error: error ? (error.textContent ?? '').trim() : '' };
      }).catch(() => null);
      if (state?.error) return { ok: false, error: state.error };
      if (state?.closed) return { ok: true };
      await page.waitForTimeout(150);
    }
    return { ok: false, error: 'forward preview did not close' };
  })();
  if (!forwardOutcome.ok) throw new Error(`forwarding to parent rejected: ${forwardOutcome.error}`);
  assert.equal(held.writableEnded, false, 'the in-flight request survives steering');
  assert.equal(held.destroyed, false);
  assert.equal(requests.filter(item => item.last.includes('SIDE-FORWARD-EDIT')).length, 0, 'forward is queued until the held response completes');

  held.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { role: 'assistant', content: 'HOLD-REPLY-OK' }, finish_reason: null }] })}\n\n`);
  held.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  held.write('data: [DONE]\n\n');
  held.end();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('PARENT-FORWARD-OK')));
  await page.waitForFunction(() => !document.querySelector('#stop') || document.querySelector('#stop').hidden);
  const forwardRequests = requests.filter(item => item.hasTools && item.userTexts.some(text => text.includes('SIDE-FORWARD-EDIT')));
  assert.equal(forwardRequests.length, 1, 'forward reaches the model exactly once');
  const forwardSource = '来自侧边聊天 · side-probe';
  assert.ok(forwardRequests[0].userTexts.some(text => text.includes(forwardSource)), `next model call carries ${forwardSource}`);
  await page.waitForFunction(source => [...document.querySelectorAll('.message.user')].some(node => node.innerText.includes(source)), forwardSource);
  const forwardedRows = page.locator('.message.user').filter({ hasText: forwardSource });
  assert.equal(await forwardedRows.count(), 1, `main transcript shows ${forwardSource} exactly once`);
  assert.match(await forwardedRows.first().innerText(), /SIDE-FORWARD-EDIT/);
  await page.screenshot({ path: path.join(output, 'side-chat-forwarded.png') });
  Object.assign(evidence.cases, { forward_preview_edit_confirm: true, forwarded_once: true });

  const firstSideId = sideTabRecord.sideId;
  const firstTabId = sideTabRecord.id;
  const closedTab = page.locator(`#right-panes .pane-tab[data-tab-id="${firstTabId}"]`);
  await closedTab.locator('.tab-close').click();
  await page.waitForFunction(tabId => ![...document.querySelectorAll('#right-panes .pane-tab')].some(tab => tab.dataset.tabId === tabId), firstTabId);
  await page.locator('iframe.side-chat-frame:visible').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('.side-chat-panel').count(), 0, 'closing the tab removes the side-chat placeholder');
  await waitLayout({ sideCount: 0 });
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft survives closing the side tab');
  assert.equal(await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'), mainSessionBefore, 'main session stays selected after closing the side tab');
  assert.equal(await page.locator('#conversation .message.assistant .markdown').filter({ hasText: 'MAIN-FIRST-OK' }).count() > 0, true, 'main conversation is intact after closing the side tab');
  const closedTabs = await paneTabs();
  assert.deepEqual(
    closedTabs.map(({ id, title }) => ({ id, title })),
    [{ id: switchBlank, title: '新标签页' }],
    'closing the side tab leaves the blank created while switching',
  );
  assert.equal(closedTabs.some(tab => tab.title === '开始'), false, 'closing the side tab does not resurrect a pinned start');
  Object.assign(evidence.cases, { close_restores_workspace: true, rightbar_tabs_untouched: true });

  // Open workspace content from that blank so side history reopens beside it.
  await page.waitForSelector('#right-panes .start-card');
  await page.locator('#right-panes .workspace-files').click();
  await page.locator('#right-panes .files-view').waitFor();
  const contentTabsBeforeReopen = await paneTabs();
  assert.deepEqual(
    contentTabsBeforeReopen.map(({ title }) => title),
    ['文件'],
    'opening workspace files replaces the active blank page in place',
  );

  await page.locator('#right-panes .add-tab-menu:visible').first().click();
  await page.waitForSelector('.menu');
  const menu = page.locator('.menu');
  assert.ok(await menu.locator('.menu-item').filter({ hasText: '新建侧边聊天' }).count() >= 1, '+ menu offers 新建侧边聊天');
  assert.equal(await menu.locator('.menu-heading').filter({ hasText: '侧边聊天历史' }).count(), 1, '+ menu shows the 侧边聊天历史 heading');
  const historyItem = menu.locator('.menu-item').filter({ hasText: /^side-probe$/ }).first();
  await historyItem.waitFor();
  await historyItem.click();
  await waitSelectedTitle('side-probe');
  const reopenedFrame = visibleSideFrame();
  await reopenedFrame.waitFor({ state: 'visible' });
  assert.equal(await reopenedFrame.evaluate(node => Boolean(node.closest('#right-panes, #rightbar'))), false, 'reopened iframe stays in body');
  const reopened = sideFrameAt();
  await waitSideReady(reopened);
  await waitSelectedTitle('side-probe');
  await waitLayout({ sideCount: 1, sideId: firstSideId, sideTitle: 'side-probe' });
  const layoutReopened = await layoutState();
  const reopenedTab = layoutReopened.sideTabs[0];
  assert.notEqual(reopenedTab.id, firstTabId, 'the reopened tab has a fresh unique id');
  assert.equal(reopenedTab.sideId, firstSideId, 'the restored tab keeps the sideId history');
  assert.equal(reopenedTab.title, 'side-probe', 'the restored tab reuses the first-question title');
  const historyRestored = await sideHistoryShown(reopened, 15000);
  assert.ok(historyRestored, 'reopened side chat restores the side-probe history');
  assert.equal(await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'), mainSessionBefore, 'main session remains the same after side history reopen');
  assert.equal(await page.locator('#conversation .message.assistant .markdown').filter({ hasText: 'MAIN-FIRST-OK' }).count() > 0, true, 'main conversation is intact after side history reopen');
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft is preserved after side history reopen');
  const reopenedTabs = await paneTabs();
  assert.deepEqual(
    reopenedTabs.filter(tab => tab.id !== reopenedTab.id).map(({ id, title }) => ({ id, title })),
    contentTabsBeforeReopen.map(({ id, title }) => ({ id, title })),
    'reopening side history leaves the existing workspace content untouched',
  );
  await page.screenshot({ path: path.join(output, 'side-chat-reopened.png') });
  Object.assign(evidence.cases, { history_preserved: true, reopened_from_add_menu: true });

  const tabsBeforeNewPage = await paneTabs();
  await page.locator('#right-panes .add-tab:visible').first().click();
  await page.waitForFunction(() => (document.querySelector('#right-panes .pane-tab[aria-selected="true"] .tab-title')?.textContent ?? '').trim() === '新标签页');
  const newTabNode = page.locator('#right-panes .pane-tab[aria-selected="true"]');
  const newTabId = await newTabNode.getAttribute('data-tab-id');
  assert.ok(newTabId, '+ directly opens a new tab page');
  assert.equal(await newTabNode.locator('.tab-close').count(), 1, 'the new tab page is closable');
  const tabsAfterNewPage = await paneTabs();
  assert.equal(tabsAfterNewPage.filter(tab => tab.title === '新标签页').length, 1, '+ opens exactly one new tab page');
  assert.equal(tabsAfterNewPage.some(tab => tab.title === '开始'), false, 'the default 开始 page was consumed and does not linger');
  assert.ok(tabsAfterNewPage.some(tab => tab.title === '文件'), 'existing workspace content stays beside the new tab');
  for (const tab of tabsBeforeNewPage) {
    assert.ok(tabsAfterNewPage.some(item => item.id === tab.id && item.title === tab.title && !item.selected), `existing tab ${tab.title} stays untouched`);
  }
  const layoutNewPage = await layoutState();
  const newPageRecord = layoutNewPage?.tabs.find(tab => tab.id === newTabId);
  assert.ok(newPageRecord, 'the new tab page is persisted in the rightbar layout');
  assert.equal(newPageRecord.title, '新标签页', 'the new tab page is titled 新标签页');
  const newPageCards = page.locator('#right-panes .start-cards .start-card');
  await newPageCards.first().waitFor({ state: 'visible' });
  assert.match(await newPageCards.first().innerText(), /侧边聊天/, 'the first start card is 侧边聊天');
  for (const label of ['变更', '终端', '页面']) {
    assert.ok(await page.locator('#right-panes .start-card').filter({ hasText: label }).count() >= 1, `start keeps the ${label} card`);
  }

  await newPageCards.first().click();
  await waitSelectedTitle('侧边聊天');
  const transformedTab = page.locator(`#right-panes .pane-tab[data-tab-id="${newTabId}"]`);
  assert.equal(await transformedTab.count(), 1, 'the new tab page turns into a side chat in place');
  assert.equal((await transformedTab.locator('.tab-title').innerText()).trim(), '侧边聊天', 'the transformed tab keeps its id and starts as 侧边聊天');
  assert.equal(await page.locator(`#right-panes .pane-tab[data-tab-id="${reopenedTab.id}"] .tab-title`).innerText(), 'side-probe', 'the original first side tab keeps its first-question title');
  await waitLayout({ sideCount: 2 });
  const deadlineTwoSides = Date.now() + 15000;
  let layoutTwoSides = null;
  while (Date.now() < deadlineTwoSides) {
    const layout = await layoutState().catch(() => null);
    const sides = layout?.sideTabs ?? [];
    if (sides.length === 2 && sides.every(tab => typeof tab.sideId === 'string' && tab.sideId.length > 0)
      && sides.some(tab => tab.id === reopenedTab.id && tab.title === 'side-probe')
      && sides.some(tab => tab.id === newTabId && tab.title === '侧边聊天')) {
      layoutTwoSides = layout;
      break;
    }
    await page.waitForTimeout(100);
  }
  assert.ok(layoutTwoSides, 'both side tabs receive their own side session ids');
  const secondSideRecord = layoutTwoSides.sideTabs.find(tab => tab.id === newTabId);
  const firstSideRecord = layoutTwoSides.sideTabs.find(tab => tab.id === reopenedTab.id);
  assert.ok(secondSideRecord, 'the new tab id becomes the second side tab');
  assert.equal(secondSideRecord.title, '侧边聊天', 'the unasked second side tab stays 侧边聊天');
  assert.equal(secondSideRecord.ownerSessionId ?? secondSideRecord.parentId, mainSessionBefore, 'the second side tab belongs to the main session');
  assert.ok(Object.prototype.hasOwnProperty.call(secondSideRecord, 'ownerSource') || Object.prototype.hasOwnProperty.call(secondSideRecord, 'sourceId'), 'the second side tab carries its source');
  assert.notEqual(secondSideRecord.sideId, firstSideId, 'the second side tab has an independent side session');
  assert.ok(firstSideRecord && firstSideRecord.sideId === firstSideId, 'the first side tab keeps its original side session');
  assert.equal(firstSideRecord.title, 'side-probe', 'the first side tab keeps its first-question title');
  assert.ok(await visibleSideFrame().count() === 1, 'each side tab keeps its own iframe in body, only the active one is visible');
  const secondSide = sideFrameAt();
  await waitSideReady(secondSide);
  await waitSelectedTitle('侧边聊天');
  assert.equal(await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'), mainSessionBefore, 'main session stays selected after opening the second side tab');
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft survives opening the second side tab');
  assert.equal(await page.locator('#conversation .message.assistant .markdown').filter({ hasText: 'MAIN-FIRST-OK' }).count() > 0, true, 'main conversation stays visible beside the second side tab');

  const selectSideTab = async (tabId, title) => {
    await page.locator(`#right-panes .pane-tab[data-tab-id="${tabId}"]`).click();
    await waitSelectedTitle(title);
    await visibleSideFrame().waitFor({ state: 'visible' });
    assert.equal(await visibleSideFrame().count(), 1, 'only the active side tab iframe is visible');
    return sideFrameAt();
  };
  await secondSide.locator('#message').fill('SIDE-DRAFT-2');
  const firstSide = await selectSideTab(reopenedTab.id, 'side-probe');
  assert.equal((await page.locator(`#right-panes .pane-tab[data-tab-id="${reopenedTab.id}"] .tab-title`).innerText()).trim(), 'side-probe', 'switching back to the first side tab keeps its first-question title');
  await firstSide.locator('#message').fill('SIDE-DRAFT-1');
  const secondSideAgain = await selectSideTab(newTabId, '侧边聊天');
  assert.equal(await secondSideAgain.locator('#message').inputValue(), 'SIDE-DRAFT-2', 'the second side tab keeps its own draft across tab switches');
  const firstSideAgain = await selectSideTab(reopenedTab.id, 'side-probe');
  assert.equal(await firstSideAgain.locator('#message').inputValue(), 'SIDE-DRAFT-1', 'the first side tab keeps its own draft across tab switches');
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP', 'main draft stays untouched while switching side drafts');
  await page.screenshot({ path: path.join(output, 'side-chat-new-tab-side2.png') });
  Object.assign(evidence.cases, { add_tab_opens_new_page: true, start_card_side_chat_in_place: true, second_side_tab_kept: true, side_drafts_independent: true });

  // Clear the first side draft and submit directly to the parent without the
  // forward preview; the main reply then has to reach the next side turn.
  const helloSource = '来自侧边聊天 · side-probe';
  await firstSideAgain.locator('#message').fill('让主对话写个 hello');
  await firstSideAgain.locator('#side-parent-line').filter({ hasText: '将发送给主对话' }).waitFor();
  assert.equal(await firstSideAgain.locator('.side-chat-parent-preview:not([hidden])').count(), 0, 'direct side send opens no manual forward preview');
  await firstSideAgain.locator('#send').click();
  await page.waitForFunction(source => [...document.querySelectorAll('.message.user')].some(node => node.innerText.includes(source) && node.innerText.includes('写个 hello')), helloSource);
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('PARENT-HELLO-OK')));
  const helloReceipt = firstSideAgain.locator('.side-parent-receipt');
  await helloReceipt.waitFor({ state: 'visible' });
  assert.match(await helloReceipt.innerText(), /主对话已接收 · 等待执行结果/, 'the side composer shows the forward receipt');
  assert.match(await helloReceipt.innerText(), /写个 hello/, 'the forward receipt previews the stripped body');
  assert.equal(await firstSideAgain.locator('#message').inputValue(), '', 'only a confirmed forward clears the side draft');
  const helloRows = page.locator('.message.user').filter({ hasText: helloSource }).filter({ hasText: '写个 hello' });
  assert.equal(await helloRows.count(), 1, `main transcript shows the ${helloSource} instruction exactly once`);
  assert.ok(await helloRows.first().isVisible(), 'the forwarded side instruction is visible in the main transcript');
  const helloRowText = await helloRows.first().innerText();
  assert.ok(helloRowText.includes(helloSource), `main instruction keeps ${helloSource}`);
  assert.ok(helloRowText.includes('写个 hello'), 'main instruction keeps its stripped body text');
  assert.equal(helloRowText.includes('让主对话'), false, 'main instruction strips the side address');
  const helloRequests = requests.filter(item => item.hasTools && item.userTexts.some(text => text.includes(helloSource) && text.includes('写个 hello')));
  assert.equal(helloRequests.length, 1, 'the main conversation receives the direct side instruction exactly once');
  assert.ok(helloRequests[0].userTexts.some(text => text.includes(helloSource) && text.includes('写个 hello') && !text.includes('让主对话')), 'the main request carries the source-tagged stripped instruction');
  assert.equal(await page.locator('#conversation .message.assistant').filter({ hasText: 'PARENT-HELLO-OK' }).count(), 1, 'the main conversation shows PARENT-HELLO-OK exactly once');
  assert.equal(await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'), mainSessionBefore, 'main session stays selected after the direct side submission');
  assert.equal((await page.locator(`#right-panes .pane-tab[data-tab-id="${reopenedTab.id}"] .tab-title`).innerText()).trim(), 'side-probe', 'direct submission keeps the side title at side-probe');

  await firstSideAgain.locator('#message').fill('progress-probe');
  await firstSideAgain.locator('#send').click();
  const progressOutcome = await waitSideOutcome(firstSideAgain, 'SIDE-PROGRESS-OK');
  if (!progressOutcome.ok) throw new Error(`side follow-up rejected: ${progressOutcome.error}`);
  assert.match(await firstSideAgain.locator('#conversation .message.assistant').last().innerText(), /SIDE-PROGRESS-OK/, 'progress-probe keeps the side reply independent from forwarded main text');
  const progressRequests = requests.filter(item => item.hasTools && item.last.endsWith('progress-probe'));
  assert.equal(progressRequests.length, 1, 'the side follow-up reaches the provider exactly once');
  assert.match(progressRequests[0].last, /PARENT-HELLO-OK/, 'the side follow-up user message carries the main reply PARENT-HELLO-OK');
  assert.equal((await page.locator(`#right-panes .pane-tab[data-tab-id="${reopenedTab.id}"] .tab-title`).innerText()).trim(), 'side-probe', 'a follow-up side question keeps the first-question title');
  await page.screenshot({ path: path.join(output, 'side-chat-progress-context.png') });
  Object.assign(evidence.cases, { direct_parent_submit: true, main_hello_once: true, side_followup_carries_main_progress: true });

  const sideSend = async text => {
    // The last streamed text can paint before the Runtime settles its turn.
    await firstSideAgain.locator('#stop').waitFor({ state: 'hidden' });
    await firstSideAgain.locator('#message').fill(text);
    await firstSideAgain.locator('#send').click();
  };
  const bounded = async promise => {
    let timer;
    try {
      return await Promise.race([promise, new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error('Side stream did not settle')), 15000);
      })]);
    } finally { clearTimeout(timer); }
  };
  await sideSend('side-hold');
  const finishSide = await bounded(sideHoldReady);
  await firstSideAgain.getByText('SIDE-BEGIN').first().waitFor();
  await page.locator('#header-summary-toggle').click();
  await page.waitForSelector('#summary-panel.summary-float');
  await page.screenshot({ path: path.join(output, 'side-chat-stream-summary.png') });
  await page.keyboard.press('Escape');
  await page.locator('#rightbar [aria-label="收起右侧边栏"]').click();
  await page.locator('#rightbar').waitFor({ state: 'hidden' });
  assert.equal(sideResponse.destroyed, false);
  finishSide();
  await openDock();
  await firstSideAgain.getByText('SIDE-BEGIN SIDE-RESUMED').first().waitFor();
  assert.equal(requests.filter(item => item.hasTools && item.last.endsWith('side-hold')).length, 1);
  evidence.cases.side_stream_survives_overlay_and_collapse = true;
  await sideSend('side-cancel');
  const { closed } = await bounded(sideCancelReady);
  await firstSideAgain.locator('#stop').click();
  await bounded(closed);
  await firstSideAgain.locator('#stop').waitFor({ state: 'hidden' });
  await sideSend('side-recover');
  await firstSideAgain.getByText('SIDE-RECOVERED').first().waitFor();
  assert.equal(await page.locator('#message').inputValue(), 'MAIN-DRAFT-KEEP');
  evidence.cases.side_cancel_and_next_turn = true;

  Object.assign(evidence, { passed: true, sessionId });
  await writeFile(path.join(output, 'side-chat-acceptance.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'side-chat-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'side-chat-acceptance.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (held && !held.destroyed) held.destroy();
  sideResponse?.destroy();
  await new Promise(resolve => server.close(resolve));
}
