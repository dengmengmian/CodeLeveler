// Real Desktop acceptance for the container-responsive composer.
// The same 1200px window is measured with the right pane closed and open:
// only the composer's own width changes, so a window-width media query cannot
// produce this result. A real Runtime turn supplies the Context Accounting.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-composer-narrow-'));
const workspace = path.join(temporary, 'workspace');
const home = path.join(temporary, 'home');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT ?? path.join(root, '../../../test-output/desktop');
await mkdir(workspace); await mkdir(home); await mkdir(output, { recursive: true });
const requests = [];
const server = createServer(async (req, res) => {
  let raw = '';
  for await (const part of req) raw += part;
  const body = JSON.parse(raw);
  requests.push(body);
  if (!(body.tools ?? []).length) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: 'NARROW_ACCEPTED' }, finish_reason: 'stop' }], usage: { prompt_tokens: 1200, completion_tokens: 80, total_tokens: 1280 } }));
    return;
  }
  const latestMessage = body.messages?.findLast(message => message.role === 'user');
  const second = JSON.stringify(latestMessage?.content ?? '').includes('second token sample');
  const usage = {
    prompt_tokens: second ? 2345 : 1200,
    completion_tokens: 80,
    prompt_tokens_details: { cached_tokens: 240 },
    ...(second ? {} : { completion_tokens_details: { reasoning_tokens: 25 } }),
  };
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  const streamText = content => res.write(`data: ${JSON.stringify({ id: 'narrow', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: { content }, finish_reason: null }] })}\n\n`);
  streamText(second ? 'LATEST_USAGE_' : 'NARROW_');
  await new Promise(resolve => setTimeout(resolve, 220));
  streamText('ACCEPTED');
  res.write(`data: ${JSON.stringify({ id: 'narrow', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage })}\n\n`);
  res.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const longModel = 'first-model-with-a-deliberately-long-selection-name';
await writeFile(path.join(home, 'config.toml'), `default_model = "fixture/${longModel}"\n[providers.fixture]\nprotocol = "openai_chat"\nbase_url = "http://127.0.0.1:${server.address().port}"\napi_key = "test-only"\n[models."${longModel}"]\nprovider = "fixture"\nmodel_id = "first-model"\ncontext_window = 131072\n`, { mode: 0o600 });
let app, page;
const evidence = { scope: 'real Runtime turn with a local fixture provider; same window width, right pane open vs closed', passed: false };
const measure = () => page.evaluate(() => {
  const box = selector => {
    const node = document.querySelector(selector);
    if (!node) return null;
    const rect = node.getBoundingClientRect();
    const style = getComputedStyle(node);
    return { x: rect.x, y: rect.y, width: rect.width, height: rect.height, right: rect.right, bottom: rect.bottom, clientWidth: node.clientWidth, scrollWidth: node.scrollWidth, display: style.display, text: node.innerText };
  };
  return {
    innerWidth,
    pageOverflow: document.documentElement.scrollWidth > innerWidth,
    main: box('.main'), card: box('#composer-card'), row: box('.composer-row'),
    tools: box('.composer-tools'), trailing: box('.composer-trailing'),
    permission: box('#permission-picker'), permissionLabel: box('#permission-picker .trigger-label'),
    model: box('#model-picker'), modelLabel: box('#model-picker .trigger-label'),
    send: box('#send'), stats: box('#context-stats'), usage: box('.usage-pill'),
    compact: box('.context-compact'),
    accountings: globalThis.__narrowContext?.map(entry => entry.accounting) ?? [],
    usages: globalThis.__narrowUsage ?? [],
    sessionUsage: globalThis.__narrowSessionUsage ?? [],
    heights: globalThis.__narrowHeights ?? [],
  };
});
function assertNoOverflow(state, label) {
  assert.equal(state.pageOverflow, false, `page overflows horizontally (${label})`);
  assert.ok(state.card.scrollWidth <= state.card.clientWidth + 1, `composer card content overflows (${label}): ${JSON.stringify(state.card)}`);
  assert.ok(state.row.scrollWidth <= state.row.clientWidth + 1, `composer row content overflows (${label}): ${JSON.stringify(state.row)}`);
  assert.ok(state.send.right <= state.card.right + 1, `send button escapes the card (${label})`);
  assert.deepEqual([state.send.width, state.send.height], [30, 30], `send keeps its full hit area (${label})`);
  assert.equal(state.stats.height, 26, `context stats keep a stable row (${label})`);
  assert.ok(state.permission.height <= 29, `permission trigger wrapped (${label}): ${state.permission.height}`);
  assert.ok(state.model.height <= 29, `model trigger wrapped (${label}): ${state.model.height}`);
  const sameLine = state.tools.y < state.trailing.bottom - 1 && state.trailing.y < state.tools.bottom - 1;
  if (sameLine) assert.ok(state.tools.right <= state.trailing.x + 1, `control groups overlap (${label})`);
  else assert.ok(state.trailing.y >= state.tools.bottom - 1, `wrapped groups overlap (${label})`);
}
function expectedPercent(accounting) {
  const used = accounting?.used_tokens;
  const total = [accounting.input_capacity_tokens, accounting.context_window_tokens].find(value => Number.isFinite(value) && value > 0);
  return Number.isFinite(used) && total !== undefined ? Math.min(100, Math.floor(used * 100 / total)) : null;
}
try {
  app = await electron.launch({ args: [root, `--user-data-dir=${temporary}/electron`], env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' } });
  page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  const pageErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  const id = await page.evaluate(async () => { const folder = await window.desktop.chooseFolder(); return (await window.desktop.createTask(folder.id, crypto.randomUUID())).session.id; });
  await page.reload();
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected');
  await page.locator(`.session-row[data-session-id="${id}"]`).click();
  await page.waitForFunction(sessionId => document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId === sessionId, id);
  await page.evaluate(() => {
    globalThis.__narrowContext = []; globalThis.__narrowUsage = []; globalThis.__narrowSessionUsage = []; globalThis.__narrowHeights = [];
    window.desktop.onEvent(frame => {
      const type = frame.data?.type;
      if (type === 'context_usage' || type === 'context_loaded') {
        if (frame.data.accounting) globalThis.__narrowContext.push({ accounting: frame.data.accounting, type });
        globalThis.__narrowHeights.push(document.querySelector('#composer-card')?.getBoundingClientRect().height ?? null);
      }
      if (type === 'token_usage') {
        globalThis.__narrowUsage.push(frame.data);
        globalThis.__narrowHeights.push(document.querySelector('#composer-card')?.getBoundingClientRect().height ?? null);
      }
      if (type === 'usage_loaded' && frame.data.report?.scope === 'session') globalThis.__narrowSessionUsage.push(frame.data.report);
    });
  });
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.locator('#message').fill('narrow composer acceptance');
  await page.waitForFunction(() => !document.querySelector('#send')?.disabled, null, { timeout: 15000 }).catch(async error => {
    const state = await page.evaluate(async () => ({
      status: document.querySelector('#conversation-status')?.textContent,
      error: document.querySelector('#composer-error')?.textContent,
      value: document.querySelector('#message')?.value,
      connection: await window.desktop.connectionStatus(),
    }));
    throw new Error(`send stayed disabled: ${JSON.stringify({ ...state, pageErrors })}`, { cause: error });
  });
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('NARROW_ACCEPTED') && ['已回答', '已完成'].includes(document.querySelector('#conversation-status')?.textContent), null, { timeout: 60000 });
  await page.waitForFunction(() => (globalThis.__narrowContext?.length ?? 0) > 0 && !document.querySelector('#context-stats')?.hidden, null, { timeout: 20000 });
  await page.waitForFunction(() => globalThis.__narrowSessionUsage.some(report => report.input_tokens > 0)
    && document.querySelector('.usage-pill')?.textContent.includes('Token'));
  if (await page.evaluate(() => document.body.classList.contains('sidebar-collapsed'))) await page.locator('#sidebar-toggle').click();
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1200, 860));
  await page.waitForFunction(() => innerWidth === 1200);
  await page.waitForTimeout(250);
  // Same window: right pane closed.
  const wide = await measure();
  assert.ok(wide.card.width > 576, `the wide composer must exceed the 576px container breakpoint: ${wide.card.width}`);
  assert.notEqual(wide.permissionLabel.display, 'none', 'wide composer keeps the permission mode name');
  assert.ok(wide.permissionLabel.height <= 21, `wide permission label must stay on one line: ${wide.permissionLabel.height}`);
  assert.ok(wide.usage.width > 0, 'wide composer keeps the readable usage summary');
  assert.match(await page.locator('.activity-pill').innerText(), /1 轮 1 步 · ≈\d+ tok\/s/);
  assert.match(wide.usage.text, /缓存命中 20%/);
  assert.deepEqual(await page.locator('#context-stats > *').evaluateAll(nodes => nodes.map(node =>
    ['activity-pill', 'usage-pill', 'context-occupancy'].find(name => node.classList.contains(name)))),
  ['activity-pill', 'usage-pill', 'context-occupancy']);
  await page.screenshot({ path: path.join(output, 'composer-telemetry.png') });
  assert.ok(wide.compact.width > 0, 'wide composer shows the compact context reading');
  assert.ok(wide.modelLabel.scrollWidth <= wide.modelLabel.clientWidth + 1, 'wide composer shows the full model name');
  assertNoOverflow(wide, 'wide');
  // Same window, right pane open with the default adaptive width: the docked
  // pane keeps the conversation column at 584px (1200px window, 280px sidebar
  // and 16px sheet margins => 320px pane) instead of collapsing it to 400px.
  await page.locator('#header-right-toggle:visible').click();
  await page.waitForFunction(() => document.body.classList.contains('rightbar-open'));
  await page.waitForFunction(() => {
    const main = document.querySelector('.main')?.clientWidth ?? 0;
    const bar = document.querySelector('#rightbar')?.getBoundingClientRect().width ?? 0;
    return main >= 580 && main <= 588 && bar >= 316 && bar <= 324;
  }, null, { timeout: 10000 });
  await page.waitForTimeout(250);
  const adaptive = await measure();
  assert.equal(adaptive.innerWidth, wide.innerWidth, 'the window width must not change between the two layouts');
  assert.ok(Math.abs(adaptive.main.width - 584) <= 2, `default adaptive right pane keeps the 584px main column: ${adaptive.main.width}`);
  assert.ok(adaptive.card.width > 476, `default adaptive width keeps the composer above its compact breakpoint: ${adaptive.card.width}`);
  assert.notEqual(adaptive.permissionLabel.display, 'none', 'default adaptive width keeps the permission mode name');
  assert.ok(adaptive.permissionLabel.height <= 21, `adaptive permission label must stay on one line: ${adaptive.permissionLabel.height}`);
  assert.ok(adaptive.modelLabel.scrollWidth <= adaptive.modelLabel.clientWidth + 1, 'adaptive composer shows the full model name');
  assertNoOverflow(adaptive, 'adaptive');
  // Drag the real separator handle left: an explicit resize may compress the
  // main column to 400px, the original compact-composer condition.
  const handle = page.locator('#right-resize');
  await handle.scrollIntoViewIfNeeded();
  const handleBox = await handle.boundingBox();
  assert.ok(handleBox && handleBox.width > 0 && handleBox.height > 0, 'right pane resize handle must be visible');
  const dragY = handleBox.y + handleBox.height / 2;
  const dragStartX = handleBox.x + handleBox.width / 2;
  await page.mouse.move(dragStartX, dragY);
  await page.mouse.down();
  const dragTargetX = Math.max(12, dragStartX - 420);
  for (let step = 1; step <= 12; step += 1) {
    await page.mouse.move(dragStartX + (dragTargetX - dragStartX) * step / 12, dragY);
    await page.waitForTimeout(25);
  }
  await page.mouse.up();
  await page.waitForFunction(() => document.querySelector('.main')?.clientWidth <= 400, null, { timeout: 10000 });
  await page.waitForTimeout(250);
  const narrow = await measure();
  assert.equal(narrow.innerWidth, wide.innerWidth, 'the window width must not change between the two layouts');
  assert.ok(narrow.main.width <= 400, `the right pane must compress the conversation: ${narrow.main.width}`);
  assert.ok(narrow.main.width >= 398, `an explicit resize must stop at the 400px main column floor: ${narrow.main.width}`);
  assert.ok(narrow.card.width < 576, `the composer must be in its narrow container mode: ${narrow.card.width}`);
  assert.equal(narrow.permissionLabel.display, 'none', 'narrow composer collapses the permission mode to its icon');
  assert.ok(narrow.permission.width <= 48, `permission trigger must be icon-only: ${narrow.permission.width}`);
  assert.match(await page.getAttribute('#permission-picker', 'data-tooltip'), /替我审批/, 'the collapsed permission trigger keeps its mode in the tooltip');
  assert.match(await page.getAttribute('#permission-picker', 'aria-label'), /替我审批/, 'the collapsed permission trigger keeps its mode in the accessible name');
  assert.ok(narrow.model.width <= 132.5, `model trigger must enter its compact width: ${narrow.model.width}`);
  assert.ok(narrow.modelLabel.scrollWidth > narrow.modelLabel.clientWidth, 'a long model name must truncate, not wrap');
  assert.equal(await page.getAttribute('#model-picker', 'aria-label'), `选择模型，当前：${longModel}`, 'the full selection stays in the accessible name');
  assert.match(await page.getAttribute('#model-picker', 'data-tooltip'), new RegExp(longModel), 'the full selection stays in the tooltip');
  await page.locator('#message').fill('narrow target check');
  await page.locator('#send').click({ trial: true });
  await page.locator('#message').fill('');
  assert.ok(narrow.usage.width > 0, 'narrow composer keeps the cumulative usage reading');
  assert.ok(narrow.usage.y >= narrow.card.bottom && narrow.usage.right <= narrow.stats.right + 1, 'usage stays below the composer without escaping its width');
  assert.ok(narrow.compact.width > 0, 'narrow composer keeps the compact reading');
  const accounting = narrow.accountings.at(-1);
  const percent = expectedPercent(accounting);
  assert.notEqual(percent, null, 'the Runtime must have reported Context Accounting');
  assert.equal(narrow.compact.text.trim(), `${percent}%`, 'the compact reading must come from Context Accounting');
  // The compact reading comes from accounting: the fixture's
  // prompt_tokens are small while the real request is large.
  const usage = narrow.usages.at(-1);
  evidence.context = { accounting, latest_request_usage: usage ?? null, percent, compact_text: narrow.compact.text.trim() };
  assertNoOverflow(narrow, 'narrow');
  // A statistics refresh must not resize the composer. Ask the Runtime for a
  // fresh accounting snapshot and compare the card's box before and after.
  const heightBefore = await page.evaluate(() => document.querySelector('#composer-card').getBoundingClientRect().height);
  const contextCount = await page.evaluate(() => globalThis.__narrowContext.length);
  const delivered = await page.evaluate(sessionId => window.desktop.deliver({ command_id: crypto.randomUUID(), session_id: sessionId, expected_version: null, issued_at: new Date().toISOString(), command: { type: 'query_context', session_id: sessionId, query_id: crypto.randomUUID() } }), id);
  assert.equal(delivered?.ok, true, `context refresh was not delivered: ${JSON.stringify(delivered)}`);
  await page.waitForFunction(count => (globalThis.__narrowContext?.length ?? 0) > count, contextCount, { timeout: 10000 });
  await page.waitForTimeout(100);
  const heightAfter = await page.evaluate(() => document.querySelector('#composer-card').getBoundingClientRect().height);
  assert.equal(heightAfter, heightBefore, `composer height changed while statistics updated: ${heightBefore} -> ${heightAfter}`);
  evidence.statistics_refresh = { height_before: heightBefore, height_after: heightAfter };
  const occupancy = page.locator('#context-occupancy');
  const overview = page.locator('#context-overview');
  await occupancy.click();
  await overview.waitFor();
  assert.match(await overview.innerText(), new RegExp(`上下文已用 ${percent}%`));
  for (const category of accounting.categories ?? []) {
    assert.equal(await overview.locator(`dl [data-category="${category.name}"] dd`).innerText(), category.tokens.toLocaleString('en-US'));
  }
  const panelBox = await overview.boundingBox();
  const triggerBox = await occupancy.boundingBox();
  assert.ok(panelBox.y + panelBox.height <= triggerBox.y);
  assert.ok(panelBox.x <= triggerBox.x && Math.abs(triggerBox.x + triggerBox.width - panelBox.x - panelBox.width) <= 1);
  assert.equal(await occupancy.getAttribute('aria-expanded'), 'true');
  await page.screenshot({ path: path.join(output, 'context-occupancy-popover.png') });
  await page.keyboard.press('Escape');
  assert.equal(await occupancy.getAttribute('aria-expanded'), 'false');
  assert.equal(await occupancy.evaluate(node => node === document.activeElement), true);
  await occupancy.click();
  await page.locator('#view-tabs [data-view="chat"]').click();
  await overview.waitFor({state: 'detached'});
  await occupancy.click();
  await overview.getByRole('button', { name: '完整统计' }).click();
  const stats = page.locator('#token-stats-dialog');
  const activeTab = () => stats.getByRole('tab', { selected: true });
  const detail = () => stats.locator('[role="tabpanel"]:visible');
  await stats.waitFor({ timeout: 4000 });
  assert.match(await activeTab().innerText(), /上下文/);
  const contextSummary = await detail().innerText();
  assert.match(contextSummary, new RegExp(`${percent}%`));
  assert.match(contextSummary, /有效输入容量/);
  assert.match(contextSummary, /已用输入/);
  assert.match(contextSummary, /模型窗口/);
  const geometry = await stats.evaluate(dialog => {
    const title = dialog.querySelector('h2').getBoundingClientRect();
    const close = dialog.querySelector('.token-stats-head button').getBoundingClientRect();
    return { aligned: title.right <= close.left && title.y < close.bottom && close.y < title.bottom, width: dialog.getBoundingClientRect().width };
  });
  assert.equal(geometry.aligned, true, 'close should align with the title');
  assert.ok(geometry.width <= 440, 'statistics use a compact width');
  await page.screenshot({ path: path.join(output, 'token-context-dialog.png') });
  await stats.getByRole('tab', { name: 'Token 用量' }).click();
  const requestSummary = await detail().innerText();
  const report = narrow.sessionUsage.at(-1);
  assert.match(requestSummary, /会话累计/);
  assert.ok(requestSummary.includes((report.input_tokens + report.output_tokens).toLocaleString('en-US')));
  assert.match(requestSummary, /最近一次模型请求/);
  assert.match(requestSummary, /1,200/);
  assert.match(requestSummary, /240/);
  assert.match(requestSummary, /推理（计入输出）\s+25/);
  await page.screenshot({ path: path.join(output, 'token-usage-dialog.png') });
  await page.keyboard.press('Escape');
  await stats.waitFor({ state: 'detached' });
  await page.locator('#message').fill('/context');
  await page.locator('#message').press('Enter');
  assert.match(await activeTab().innerText(), /上下文/);
  assert.equal(await detail().innerText(), contextSummary);
  evidence.context_detail = { popover_and_slash: true, ...geometry };
  await page.keyboard.press('Escape');
  await stats.waitFor({ state: 'detached' });
  // Summary linkage: at the compressed main column the summary floats beside
  // the docked pane and its offset tracks the same computed right width.
  const summaryMainBefore = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? null);
  await page.locator('#header-summary-toggle').click();
  await page.waitForSelector('#summary-panel:not([hidden])', { timeout: 5000 });
  await page.waitForTimeout(150);
  const summaryLink = await page.evaluate(() => {
    const panel = document.querySelector('#summary-panel');
    const bar = document.querySelector('#rightbar');
    const rect = panel.getBoundingClientRect();
    return {
      mode: panel.classList.contains('summary-float') ? 'float' : panel.classList.contains('summary-dock') ? 'dock' : 'none',
      right: +rect.right.toFixed(1),
      rightbar_left: +bar.getBoundingClientRect().left.toFixed(1),
      main: document.querySelector('.main')?.clientWidth ?? null,
      right_width: getComputedStyle(document.documentElement).getPropertyValue('--right-width').trim(),
    };
  });
  assert.equal(summaryLink.mode, 'float', 'the summary floats when the docked pane leaves no room to dock it');
  assert.ok(summaryLink.main <= summaryMainBefore + 1, 'the floating summary must not compress the main column further');
  assert.ok(Math.abs(summaryLink.right - (summaryLink.rightbar_left - 12)) <= 1.5,
    `the floating summary must follow the computed right width: ${JSON.stringify(summaryLink)}`);
  await page.locator('#summary-panel .summary-head button').click();
  await page.waitForFunction(() => document.querySelector('#summary-panel')?.hidden === true, null, { timeout: 5000 });
  // Drag the handle to a mid width so keyboard steps have headroom in both
  // directions (about a 450px pane, leaving the main column near 454px).
  const midBox = await handle.boundingBox();
  assert.ok(midBox && midBox.width > 0 && midBox.height > 0, 'right pane resize handle must stay visible');
  const midY = midBox.y + midBox.height / 2;
  const midStartX = midBox.x + midBox.width / 2;
  await page.mouse.move(midStartX, midY);
  await page.mouse.down();
  let midPointerX = midStartX;
  let midMain = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? 0);
  for (let attempt = 0; attempt < 10; attempt += 1) {
    const delta = 454 - midMain;
    if (Math.abs(delta) <= 2) break;
    midPointerX += Math.max(-80, Math.min(80, delta));
    await page.mouse.move(midPointerX, midY);
    await page.waitForTimeout(70);
    midMain = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? 0);
  }
  await page.mouse.up();
  await page.waitForTimeout(200);
  midMain = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? 0);
  assert.ok(Math.abs(midMain - 454) <= 3, `dragging the handle to a mid width sets the shared width: ${midMain}`);
  // Keyboard resize on the separator feeds the same width computation: one
  // arrow step moves the shared width and the opposite key restores it, then
  // narrowing the pane restores the default adaptive 584px main column.
  await page.locator('#right-resize').focus();
  const keyboardBefore = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? null);
  await page.keyboard.press('ArrowLeft');
  await page.waitForTimeout(150);
  const afterLeft = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? null);
  await page.keyboard.press('ArrowRight');
  await page.waitForTimeout(150);
  const afterRight = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? null);
  assert.notEqual(afterLeft, keyboardBefore, 'an arrow key on the separator must move the shared width');
  assert.ok(Math.abs(afterRight - keyboardBefore) <= 1.5, `keyboard resize must be reversible: ${keyboardBefore} -> ${afterLeft} -> ${afterRight}`);
  const growMainKey = afterLeft > keyboardBefore ? 'ArrowLeft' : 'ArrowRight';
  for (let press = 0; press < 80; press += 1) {
    const width = await page.evaluate(() => document.querySelector('.main')?.clientWidth ?? 0);
    if (width >= 580) break;
    await page.keyboard.press(growMainKey);
    await page.waitForTimeout(55);
  }
  await page.waitForTimeout(200);
  const restoredWidth = await measure();
  assert.ok(Math.abs(restoredWidth.main.width - 584) <= 2, `keyboard resizing restores the 584px main column: ${restoredWidth.main.width}`);
  assert.ok(Math.abs(restoredWidth.card.width - adaptive.card.width) <= 1, `restored width restores the composer geometry: ${restoredWidth.card.width} vs ${adaptive.card.width}`);
  assert.notEqual(restoredWidth.permissionLabel.display, 'none', 'restored width keeps the permission mode name');
  assertNoOverflow(restoredWidth, 'restored width');
  evidence.width_linkage = {
    adaptive: { main: adaptive.main.width, card: adaptive.card.width },
    drag: { main: narrow.main.width, card: narrow.card.width },
    mid: midMain,
    summary: summaryLink,
    keyboard: { before: keyboardBefore, after_left: afterLeft, after_right: afterRight, grow_key: growMainKey, restored_main: restoredWidth.main.width },
    restored: { main: restoredWidth.main.width, card: restoredWidth.card.width },
  };
  // Back to the same window with the pane closed: the full layout returns.
  await page.locator('#header-right-toggle:visible').click();
  await page.waitForFunction(() => !document.body.classList.contains('rightbar-open'));
  await page.waitForTimeout(250);
  const restored = await measure();
  assert.equal(restored.innerWidth, wide.innerWidth);
  assert.ok(restored.card.width > 576);
  assert.notEqual(restored.permissionLabel.display, 'none');
  assert.ok(restored.usage.width > 0);
  assertNoOverflow(restored, 'restored');
  await page.locator('.usage-pill').click();
  assert.equal(await activeTab().innerText(), 'Token 用量');
  assert.equal(await detail().innerText(), requestSummary);
  await page.keyboard.press('Escape');
  await stats.waitFor({ state: 'detached' });

  // The next provider request omits reasoning. That unknown must not inherit 25.
  await page.locator('#message').fill('second token sample');
  await page.locator('#send').click();
  await page.waitForFunction(() => globalThis.__narrowUsage?.at(-1)?.input_tokens === 2345);
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent.includes('LATEST_USAGE_ACCEPTED')
    && ['已回答', '已完成'].includes(document.querySelector('#conversation-status')?.textContent));
  await page.locator('#message').fill('/usage');
  await page.locator('#message').press('Enter');
  assert.equal(await activeTab().innerText(), 'Token 用量');
  const latestRequest = await detail().innerText();
  assert.match(latestRequest, /2,345/);
  assert.match(latestRequest, /推理（计入输出）\s+未上报/);
  evidence.usage_detail = { click_and_slash: true, omitted_reasoning: true };
  await page.keyboard.press('Escape');
  Object.assign(evidence, { window_width: wide.innerWidth, wide, adaptive, narrow, restored, page_errors: pageErrors, provider_requests: requests.length, passed: pageErrors.length === 0 });
  assert.deepEqual(pageErrors, []);
} catch (error) {
  evidence.error = error.message;
  if (page && !page.isClosed()) {
    evidence.last = await measure().catch(() => null);
    await app.evaluate(async ({ BrowserWindow }) => (await BrowserWindow.getAllWindows()[0].capturePage()).toPNG().toString('base64')).then(bytes => writeFile(path.join(output, 'composer-narrow-failure.png'), Buffer.from(bytes, 'base64'))).catch(() => {});
  }
  throw error;
} finally {
  await writeFile(path.join(output, 'composer-narrow-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify({ passed: evidence.passed, context: evidence.context, wide: evidence.wide && { main: evidence.wide.main.width, card: evidence.wide.card.width, permission_label: evidence.wide.permissionLabel.display, usage: evidence.wide.usage.display }, adaptive: evidence.adaptive && { main: evidence.adaptive.main.width, card: evidence.adaptive.card.width, permission_label: evidence.adaptive.permissionLabel.display }, width_linkage: evidence.width_linkage ?? null, narrow: evidence.narrow && { main: evidence.narrow.main.width, card: evidence.narrow.card.width, permission_label: evidence.narrow.permissionLabel.display, model: evidence.narrow.model.width, compact: evidence.narrow.compact.text, heights: evidence.narrow.heights }, restored: evidence.restored && { card: evidence.restored.card.width, label: evidence.restored.permissionLabel.display }, error: evidence.error }, null, 2));
  if (app) await app.close();
  await new Promise(resolve => server.close(resolve));
}
