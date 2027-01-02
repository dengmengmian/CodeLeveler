// Windowed transcript performance and interaction acceptance with the synthetic bridge.
// Test-only evidence: no Runtime, provider, or real execution is claimed.
import { expandTurnProcess, inspectTool } from './tool-inspector.mjs';
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, chmod } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';
import { performance } from 'node:perf_hooks';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-transcript-perf-'));
const home = path.join(temporary, 'home');
await mkdir(home, { recursive: true });
const wrapper = path.join(temporary, 'bridge');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/transcript-performance.cjs'))} "$@"\n`);
await chmod(wrapper, 0o700);

const thresholds = { hugeOpenMs: 1000, domNodes: 20000, scrollP95Ms: 34, listenersPer1000Messages: 1000, heapDriftPct: 5, interactionMs: 3000 };
const timings = {}, perf = {}, errors = [];
const failures = [];
const report = {
  scope: 'test-only synthetic JSONL bridge; not real Runtime or provider dogfood',
  thresholds, perf, timings_ms: timings, checks: {}, items: {}, stages: {}, diagnostics: {}, failures,
  page_errors: errors, passed: false,
};
let application, page, cdp;
let currentStage = 'setup';

const COPY_NEEDLE = '第 1250 轮请求：检查并继续。';
// Mirrors the synthetic bridge's deterministic huge-session live turn.
const HUGE_STREAM = Object.freeze({
  userId: 'u-huge-live-1',
  messageId: 'a-huge-live-1',
  userText: '第 2501 轮请求：继续检查大会话流式输出。',
  count: 120,
  intervalMs: 100,
  delta: index => `流式片段${String(index).padStart(3, '0')}：继续检查进度；`,
});
const HUGE_STREAM_FULL_TEXT = Array.from({ length: HUGE_STREAM.count }, (_, index) => HUGE_STREAM.delta(index)).join('');
const READ_INSPECTOR_SELECTOR = '.tool-read-pre .tool-read-text';
const READ_CARD_SELECTOR = '.tool-details .tool-read-card';
const READ_FILE = 'file-0.ts';
const READ_PREVIEW = 'export const value = 0;';
const sessionTitles = { huge: '5000 条消息', big: '1000 条消息', mid: '200 条消息' };

function recordFailure(scope, reason, stage = currentStage) {
  failures.push({ stage, scope, reason: String(reason) });
  console.error(`[fail] ${stage}/${scope}: ${reason}`);
}

function check(scope, condition, message) {
  const passed = Boolean(condition);
  report.items[scope] = passed;
  if (!passed) recordFailure(scope, message);
  return passed;
}

async function runStage(name, fn) {
  currentStage = name;
  const started = performance.now();
  try {
    await fn();
    const failed = failures.filter(failure => failure.stage === name);
    report.stages[name] = failed.length
      ? { passed: false, duration_ms: Math.round(performance.now() - started), failures: failed.map(failure => failure.reason) }
      : { passed: true, duration_ms: Math.round(performance.now() - started) };
    if (failed.length && page && !page.isClosed()) {
      await page.screenshot({ path: path.join(output, `transcript-performance-failure-${name}.png`) }).catch(() => {});
      report.diagnostics[name] = await transcriptSnapshot().catch(error => ({ error: error.message }));
    }
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    report.stages[name] = { passed: false, duration_ms: Math.round(performance.now() - started), error: reason };
    recordFailure(`stage:${name}`, reason, name);
    if (page && !page.isClosed()) {
      await page.screenshot({ path: path.join(output, `transcript-performance-failure-${name}.png`) }).catch(() => {});
      report.diagnostics[name] = await transcriptSnapshot().catch(() => null);
    }
  }
}

async function timed(name, fn, budget = thresholds.interactionMs) {
  const start = performance.now();
  const result = await fn();
  const elapsed = Math.round(performance.now() - start);
  timings[name] = elapsed;
  check(`timing.${name}`, elapsed <= budget, `${name} took ${elapsed}ms; budget ${budget}ms`);
  return result;
}

function waitVisibleText(text, timeout = 15000) {
  return page.waitForFunction(needle => {
    const scroll = document.querySelector('#conversation-scroll');
    if (!scroll) return false;
    const box = scroll.getBoundingClientRect();
    return [...document.querySelectorAll('.message')].some(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.bottom > box.top + 1 && r.top < box.bottom - 1 && (el.textContent || '').includes(needle);
    });
  }, text, { timeout });
}

function waitFirstScreen(timeout = 5000, polling = 'raf') {
  return page.waitForFunction(() => {
    const scroll = document.querySelector('#conversation-scroll');
    if (!scroll) return false;
    const box = scroll.getBoundingClientRect();
    return [...document.querySelectorAll('.message')].some(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.bottom > box.top + 1 && r.top < box.bottom - 1 && /\S/.test(el.textContent || '');
    });
  }, null, { timeout, polling });
}

const scrollEdge = edge => page.evaluate(async which => {
  const list = document.querySelector('#conversation-scroll');
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
  if (which === 'top') { list.scrollTop = 0; await frame(); await frame(); return; }
  for (let i = 0; i < 6; i += 1) {
    list.scrollTop = list.scrollHeight;
    await frame(); await frame();
    if (list.scrollTop + list.clientHeight >= list.scrollHeight - 2) break;
  }
}, edge);

async function scrollToSelector(selector) {
  await page.evaluate(async sel => {
    const list = document.querySelector('#conversation-scroll');
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
    const start = list.scrollTop;
    for (let y = start; y <= start + 4000; y += 250) {
      list.scrollTop = y;
      await frame(); await frame();
      const el = document.querySelector(sel);
      if (!el) continue;
      const r = el.getBoundingClientRect(), b = list.getBoundingClientRect();
      if (r.width > 0 && r.height > 0 && r.bottom > b.top + 1 && r.top < b.bottom - 1) return;
    }
    throw new Error(`selector not visible after scrolling: ${sel}`);
  }, selector);
}

async function tailVisible(text) {
  await scrollEdge('bottom');
  return page.evaluate(needle => {
    const scroll = document.querySelector('#conversation-scroll');
    if (!scroll) return false;
    const box = scroll.getBoundingClientRect();
    return [...document.querySelectorAll('.message')].some(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.bottom > box.top + 1 && r.top < box.bottom - 1 && (el.textContent || '').includes(needle);
    });
  }, text);
}

async function waitTail(text, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await tailVisible(text)) return;
    await page.waitForTimeout(150);
  }
  throw new Error(`tail message not visible after ${timeout}ms: ${text}`);
}

async function transcriptSnapshot() {
  return page.evaluate(() => {
    const list = document.querySelector('#conversation-scroll');
    if (!list) return { present: false };
    const box = list.getBoundingClientRect();
    const intersects = rect => rect.width > 0 && rect.height > 0 && rect.bottom > box.top + 1 && rect.top < box.bottom - 1;
    const messages = [...document.querySelectorAll('.message')].map(el => {
      const rect = el.getBoundingClientRect();
      return {
        id: el.getAttribute('data-message-id'),
        top: Math.round(rect.top),
        bottom: Math.round(rect.bottom),
        height: Math.round(rect.height),
        visible: intersects(rect),
        text: (el.textContent || '').trim().slice(0, 80),
      };
    });
    const visible = messages.filter(message => message.visible);
    const children = [...document.querySelectorAll('#conversation > *')].map(el => {
      const rect = el.getBoundingClientRect();
      return {
        className: typeof el.className === 'string' ? el.className : '',
        height: Math.round(rect.height),
        messages: el.querySelectorAll('.message').length,
        text: (el.textContent || '').trim().slice(0, 40),
      };
    });
    return {
      scrollTop: Math.round(list.scrollTop),
      scrollHeight: list.scrollHeight,
      clientHeight: list.clientHeight,
      range: list.scrollHeight - list.clientHeight,
      viewport: { top: Math.round(box.top), bottom: Math.round(box.bottom), height: Math.round(box.height) },
      renderedMessages: messages.length,
      visibleCount: visible.length,
      visible: visible.slice(0, 8),
      firstRendered: messages[0] ?? null,
      lastRendered: messages[messages.length - 1] ?? null,
      spacerChildren: children.filter(child => child.messages === 0).slice(0, 8),
      childCount: children.length,
      activeElement: document.activeElement?.id || document.activeElement?.tagName || null,
      selectionText: (window.getSelection()?.toString() ?? '').slice(0, 200),
    };
  });
}

async function sampleFrameTimes(frames = 8) {
  return page.evaluate(async count => {
    const times = [];
    let previous = performance.now();
    for (let i = 0; i < count; i += 1) {
      await new Promise(resolve => requestAnimationFrame(resolve));
      const now = performance.now();
      times.push(Math.round((now - previous) * 10) / 10);
      previous = now;
    }
    return times;
  }, frames);
}

function frameTiming(times) {
  const sorted = [...times].sort((a, b) => a - b);
  return {
    samples: sorted.length,
    p50: sorted.length ? sorted[Math.floor(sorted.length * 0.5)] : null,
    p95: sorted.length ? sorted[Math.ceil(sorted.length * 0.95) - 1] : null,
    max: sorted.length ? sorted[sorted.length - 1] : null,
  };
}

function hugeStreamQuery() {
  return page.evaluate(({ userId, messageId }) => {
    const list = document.querySelector('#conversation-scroll');
    const box = list?.getBoundingClientRect() ?? null;
    const node = document.querySelector(`[data-message-id="${messageId}"]`);
    const markdown = node?.querySelector('.markdown') ?? null;
    const rect = node?.getBoundingClientRect() ?? null;
    const user = document.querySelector(`[data-message-id="${userId}"]`);
    const userRect = user?.getBoundingClientRect() ?? null;
    const visible = value => !!value && value.width > 0 && value.height > 0
      && !!box && value.bottom > box.top + 1 && value.top < box.bottom - 1;
    return {
      mounted: !!node,
      userMounted: !!user,
      visible: visible(rect),
      userVisible: visible(userRect),
      className: node ? node.className : null,
      text: markdown ? (markdown.textContent ?? '') : '',
      length: markdown ? (markdown.textContent ?? '').length : 0,
      userText: user ? (user.textContent ?? '').trim() : null,
      atBottom: !!list && list.scrollTop + list.clientHeight >= list.scrollHeight - 2,
      scrollTop: list ? Math.round(list.scrollTop) : null,
      scrollHeight: list ? list.scrollHeight : null,
      clientHeight: list ? list.clientHeight : null,
    };
  }, { userId: HUGE_STREAM.userId, messageId: HUGE_STREAM.messageId });
}

function waitHugeStreamNode(timeout = 5000) {
  return page.waitForFunction(({ messageId }) => {
    const list = document.querySelector('#conversation-scroll');
    const box = list?.getBoundingClientRect();
    if (!box) return false;
    const node = document.querySelector(`[data-message-id="${messageId}"]`);
    const markdown = node?.querySelector('.markdown');
    const rect = node?.getBoundingClientRect();
    if (!markdown || !rect || !(rect.width > 0 && rect.height > 0)) return false;
    if (!(rect.bottom > box.top + 1 && rect.top < box.bottom - 1)) return false;
    return (markdown.textContent ?? '').length > 0;
  }, { messageId: HUGE_STREAM.messageId }, { timeout, polling: 'raf' });
}

function waitHugeStreamUnmounted(timeout = 4000) {
  return page.waitForFunction(({ userId, messageId }) => (
    !document.querySelector(`[data-message-id="${messageId}"]`)
    && !document.querySelector(`[data-message-id="${userId}"]`)
  ), { userId: HUGE_STREAM.userId, messageId: HUGE_STREAM.messageId }, { timeout, polling: 'raf' });
}

async function findSnapshot() {
  return page.evaluate(() => {
    const input = document.querySelector('#find-input');
    const bar = document.querySelector('#find-bar');
    const list = document.querySelector('#conversation-scroll');
    const box = list?.getBoundingClientRect();
    const visible = box ? [...document.querySelectorAll('.message')].map(el => {
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0 || rect.bottom <= box.top + 1 || rect.top >= box.bottom - 1) return null;
      return {
        id: el.getAttribute('data-message-id'),
        top: Math.round(rect.top),
        bottom: Math.round(rect.bottom),
        text: (el.textContent || '').trim().slice(0, 60),
      };
    }).filter(Boolean) : [];
    return {
      findVisible: !!bar && !bar.hidden && getComputedStyle(bar).display !== 'none',
      findValue: input?.value ?? null,
      findCount: document.querySelector('#find-count')?.textContent?.trim() ?? null,
      scrollTop: list ? Math.round(list.scrollTop) : null,
      anchor: visible[0] ?? null,
      visibleMessages: visible.slice(0, 6),
      activeElement: document.activeElement?.id || document.activeElement?.tagName || null,
      selectionText: (window.getSelection()?.toString() ?? '').slice(0, 200),
      selectionRanges: window.getSelection()?.rangeCount ?? 0,
    };
  });
}

async function visibleMessageLocator(needle) {
  const messages = page.locator('.message').filter({ hasText: needle });
  const count = await messages.count();
  for (let i = 0; i < count; i += 1) {
    const candidate = messages.nth(i);
    const visible = await candidate.evaluate(el => {
      const scroll = document.querySelector('#conversation-scroll');
      if (!scroll) return false;
      const rect = el.getBoundingClientRect();
      const box = scroll.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && rect.bottom > box.top + 1 && rect.top < box.bottom - 1;
    }).catch(() => false);
    if (visible) return candidate;
  }
  return count > 0 ? messages.first() : null;
}

async function messageNeedleRect(message, needle) {
  return message.evaluate((element, text) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    const nodes = [];
    let combined = '';
    while (walker.nextNode()) {
      const node = walker.currentNode;
      nodes.push({ node, start: combined.length });
      combined += node.data;
    }
    const index = combined.indexOf(text);
    if (index < 0) return null;
    const locate = offset => {
      for (let i = nodes.length - 1; i >= 0; i -= 1) {
        if (offset >= nodes[i].start) return { node: nodes[i].node, offset: offset - nodes[i].start };
      }
      return null;
    };
    const start = locate(index);
    const end = locate(index + text.length);
    if (!start || !end) return null;
    const range = document.createRange();
    range.setStart(start.node, start.offset);
    range.setEnd(end.node, end.offset);
    const rects = [...range.getClientRects()].filter(rect => rect.width > 0 && rect.height > 0);
    if (!rects.length) return null;
    const first = rects[0];
    const last = rects[rects.length - 1];
    return {
      start: { x: first.left, y: first.top + first.height / 2 },
      end: { x: last.right, y: last.bottom - last.height / 2 },
      rects: rects.length,
    };
  }, needle);
}

const row = id => page.locator(`.session-row[data-session-id="${id}"]`);
async function selectedSessionId() {
  return page.evaluate(() => document.querySelector('.session-row[aria-selected="true"]')?.getAttribute('data-session-id') ?? null);
}
async function waitSession(id) {
  const title = sessionTitles[id];
  await page.waitForFunction(({ id, title }) => {
    const selected = document.querySelector('.session-row[aria-selected="true"]');
    if (!selected || selected.getAttribute('data-session-id') !== id) return false;
    const rowTitle = selected.querySelector('.session-title')?.textContent?.trim() ?? '';
    return !title || rowTitle.includes(title);
  }, { id, title }, { timeout: 10000 });
  assert.equal(await selectedSessionId(), id, `active session must be ${id}`);
}
async function openSession(id) {
  if (await selectedSessionId() !== id) {
    if (await row(id).first().isVisible()) {
      await row(id).first().click();
    } else {
      await page.locator('#session-search').click();
      await page.locator('.sidebar-search-input').fill(sessionTitles[id]);
      await page.waitForTimeout(300);
      await row(id).first().click();
    }
  }
  await waitSession(id);
}

async function metrics() {
  const names = ['JSHeapUsedSize', 'Nodes', 'Documents', 'JSEventListeners', 'TaskDuration'];
  const raw = await cdp.send('Performance.getMetrics');
  return Object.fromEntries(raw.metrics.filter(m => names.includes(m.name)).map(m => [m.name, m.value]));
}
async function collectGarbage() {
  await cdp.send('HeapProfiler.collectGarbage');
  await page.waitForTimeout(150);
}
async function measureListeners(label, messages) {
  const beforeGc = await metrics();
  await collectGarbage();
  const afterGc = await metrics();
  const ratio = Math.round((afterGc.JSEventListeners / messages) * 1000);
  const result = {
    messages,
    listenersBeforeGc: beforeGc.JSEventListeners,
    listenersAfterGc: afterGc.JSEventListeners,
    per1000MessagesAfterGc: ratio,
    metricsBeforeGc: beforeGc,
    metricsAfterGc: afterGc,
  };
  perf[`${label}ListenerMetrics`] = result;
  perf[`${label}MetricsBeforeGc`] = beforeGc;
  perf[`${label}Metrics`] = afterGc;
  perf[`${label}ListenersPer1000Messages`] = ratio;
  return result;
}
function checkListeners(label, result) {
  return check(`${label}.listeners`, result.per1000MessagesAfterGc <= thresholds.listenersPer1000Messages,
    `${label} JSEventListeners ${result.listenersAfterGc} after GC gives ${result.per1000MessagesAfterGc} per 1000 messages; limit ${thresholds.listenersPer1000Messages} (before GC: ${result.listenersBeforeGc})`);
}

async function findBarVisible() {
  return page.evaluate(() => {
    const input = document.querySelector('#find-input');
    if (!input) return false;
    const bar = input.closest('#find-bar');
    if (bar && (bar.hidden || getComputedStyle(bar).display === 'none')) return false;
    const rect = input.getBoundingClientRect();
    const style = getComputedStyle(input);
    return rect.width > 0 && rect.height > 0 && style.display !== 'none' && style.visibility !== 'hidden';
  });
}
async function openFind() {
  if (!(await findBarVisible())) {
    await page.keyboard.press(shortcut('F'));
    await page.waitForTimeout(250);
  }
  if (!(await findBarVisible())) {
    await page.keyboard.press('Control+F');
    await page.waitForTimeout(250);
  }
  if (!(await findBarVisible())) {
    const opener = page.locator('button[aria-label*="搜索对话内容"], button[aria-label*="查找"], [role="button"][aria-label*="搜索对话内容"]').first();
    if (await opener.count()) { await opener.click(); await page.waitForTimeout(250); }
  }
  assert.ok(await findBarVisible(), 'conversation find bar #find-input did not become visible');
  await page.locator('#find-input').click();
  return '#find-input';
}

async function revealToolRow(toolRow) {
  const summary = toolRow.locator('summary').first();
  if (await summary.isVisible()) return;
  const first = page.locator('#conversation button.turn-process-toggle').first();
  if (await first.isVisible()) await expandTurnProcess(page, first);
  if (await summary.isVisible()) return;
  await page.waitForFunction(() => document.querySelector('.execution-group') || document.querySelector('.tool-row[data-tool-id="tool-0"]'), null, { timeout: 5000 });
  await scrollToSelector('.execution-group');
  const groupSummary = page.locator('.execution-group').first().locator('summary').first();
  if (await groupSummary.isVisible()) await groupSummary.click();
  await summary.waitFor({ state: 'visible', timeout: 5000 });
}

async function readToolState(toolRow) {
  return toolRow.evaluate((row, cardSelector) => {
    const card = row.querySelector(cardSelector);
    const details = row.matches('details') ? row : (row.querySelector('details') ?? card?.closest('details') ?? row.closest('details'));
    const inspector = row.querySelector('.tool-inspect');
    const shown = node => {
      if (!node) return false;
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node);
      return rect.width > 0 && rect.height > 0 && style.display !== 'none' && style.visibility !== 'hidden';
    };
    return {
      detailsOpen: details ? details.open : null,
      cardVisible: shown(card),
      cardText: card ? (card.textContent || '').trim() : null,
      inspectVisible: shown(inspector),
    };
  }, READ_CARD_SELECTOR);
}

async function waitReadDetailsOpen(toolRow, timeout = 5000) {
  const deadline = Date.now() + timeout;
  let state = await readToolState(toolRow);
  while (!(state.detailsOpen === true && state.cardVisible) && Date.now() < deadline) {
    await page.waitForTimeout(50);
    state = await readToolState(toolRow);
  }
  return state;
}

async function inspectReadTool(toolRow) {
  return inspectTool(page, toolRow, async dialog => {
    const output = dialog.locator(READ_INSPECTOR_SELECTOR).first();
    await output.waitFor({ state: 'visible', timeout: 5000 });
    const dialogText = await dialog.innerText();
    const outputText = (await output.innerText()).trim();
    assert.ok(dialogText.includes('文件输出'), 'read tool inspector must show the 文件输出 section');
    assert.ok(outputText.includes(READ_PREVIEW), `inspector read tool output mismatch: ${JSON.stringify(outputText.slice(0, 120))}`);
    return outputText;
  });
}

const watchdog = setTimeout(() => { console.error('transcript-performance watchdog timeout'); process.exit(1); }, 240000);
watchdog.unref?.();
try {
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'electron-profile')}`],
    env: { ...process.env, HOME: home, XDG_CONFIG_HOME: path.join(home, '.config'), LEVELER_BINARY: wrapper },
  });
  application.process().stderr.on('data', data => process.stderr.write(data));
  page = await application.firstWindow();
  page.on('console', message => { if (message.type() === 'error') console.error(message.text()); });
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(15000);
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1280, 860));
  await page.waitForFunction(() => document.querySelectorAll('.session-row').length > 0 && !document.body.innerText.includes('正在加载分区和会话'));
  cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  await cdp.send('HeapProfiler.enable');
  perf.sidebar = { rows: await page.locator('.session-row').count(), domNodes: await page.evaluate(() => document.querySelectorAll('*').length), ...(await metrics()) };

  // 5000-message windowed transcript: real click to visible first screen.
  await runStage('huge_open', async () => {
    const hugeStart = performance.now();
    await openSession('huge');
    await waitFirstScreen(5000);
    perf.hugeOpenMs = Math.round(performance.now() - hugeStart);
    timings.huge_open_first_screen = perf.hugeOpenMs;
    check('huge.first_screen', perf.hugeOpenMs <= thresholds.hugeOpenMs, `huge click-to-first-screen ${perf.hugeOpenMs}ms exceeds ${thresholds.hugeOpenMs}ms`);
    perf.hugeDomNodes = await page.evaluate(() => document.querySelectorAll('*').length);
    check('huge.dom', perf.hugeDomNodes <= thresholds.domNodes, `huge DOM ${perf.hugeDomNodes} exceeds ${thresholds.domNodes}`);
    const hugeListeners = await measureListeners('huge', 5000);
    checkListeners('huge', hugeListeners);
    await page.screenshot({ path: path.join(output, 'transcript-performance-huge.png') });
  });

  await runStage('huge_head_tail', async () => {
    await openSession('huge');
    await timed('huge_head_tail', async () => {
      await waitTail('第 2500 轮回答', 3000);
      await scrollEdge('top');
      await waitVisibleText('第 1 轮请求', 3000);
    });
  });

  // Expand a folded read tool, force unmount, return, and verify expanded content survives remount.
  // Plain-text read bodies only live in the inspector (.tool-read-pre .tool-read-text);
  // inline details show only the file-path card plus the inspect button.
  await runStage('expand_remount', async () => {
    await timed('huge_expand_remount', async () => {
      await openSession('huge');
      await scrollEdge('top');
      await waitVisibleText('第 1 轮请求', 3000);
      const toolRow = page.locator('.tool-row[data-tool-id="tool-0"]');
      await revealToolRow(toolRow);
      const folded = await readToolState(toolRow);
      perf.expandRemount = { foldedBeforeExpand: folded };
      check('expand_remount.folded_before', folded.detailsOpen === false && !folded.cardVisible,
        `read tool must start folded (details.open=${folded.detailsOpen}, cardVisible=${folded.cardVisible})`);
      await toolRow.locator('summary').first().click();
      const expanded = await waitReadDetailsOpen(toolRow);
      check('expand_remount.details_open', expanded.detailsOpen === true, `read tool details must report open=true after expansion, got ${expanded.detailsOpen}`);
      check('expand_remount.inline_path', expanded.cardVisible && (expanded.cardText ?? '').includes(READ_FILE),
        `inline read card must show the real file path ${READ_FILE}, got ${JSON.stringify(expanded.cardText)}`);
      check('expand_remount.inline_inspect', expanded.inspectVisible, 'inline read card must expose .tool-inspect after expansion');
      const dialogOutputBefore = await inspectReadTool(toolRow);
      check('expand_remount.inspector_output', dialogOutputBefore.includes(READ_PREVIEW), `inspector read output mismatch: ${JSON.stringify(dialogOutputBefore.slice(0, 120))}`);

      await scrollEdge('bottom');
      await waitTail('第 2500 轮回答', 3000);
      await page.waitForFunction(() => !document.querySelector('.tool-row[data-tool-id="tool-0"]'), null, { timeout: 5000 });
      const unmountedAtBottom = await page.evaluate(() => !document.querySelector('.tool-row[data-tool-id="tool-0"]'));
      check('expand_remount.unmounted', unmountedAtBottom, 'tool-0 must be unmounted at the bottom of the huge transcript');

      await scrollEdge('top');
      await waitVisibleText('第 1 轮请求', 3000);
      await revealToolRow(toolRow);
      const remounted = await waitReadDetailsOpen(toolRow);
      check('expand_remount.expanded_after_remount', remounted.detailsOpen === true && remounted.cardVisible && (remounted.cardText ?? '').includes(READ_FILE),
        `read tool must stay expanded with the real file path after remount without re-expansion (details.open=${remounted.detailsOpen}, card=${JSON.stringify(remounted.cardText)})`);
      const dialogOutputAfter = await inspectReadTool(toolRow);
      check('expand_remount.inspector_output_after_remount', dialogOutputAfter.includes(READ_PREVIEW),
        `inspector read output after remount mismatch: ${JSON.stringify(dialogOutputAfter.slice(0, 120))}`);
      Object.assign(perf.expandRemount, {
        expandedBeforeUnmount: expanded,
        inlinePath: expanded.cardText,
        dialogOutputBefore,
        unmountedAtBottom,
        remountedAtTop: true,
        afterRemount: remounted,
        dialogOutputAfter,
      });
    });
  });

  // Consecutive multi-frame scroll across the whole 5000-message transcript.
  await runStage('scroll_frames', async () => {
    await openSession('huge');
    await scrollEdge('top');
    await waitVisibleText('第 1 轮请求', 3000);
    const scrollStart = performance.now();
    const frames = await page.evaluate(async () => {
      const list = document.querySelector('#conversation-scroll');
      const raf = () => new Promise(resolve => requestAnimationFrame(resolve));
      list.scrollTop = 0;
      await raf(); await raf();
      const range = list.scrollHeight - list.clientHeight;
      if (range <= 0) return { range, times: [], endScrollTop: 0 };
      const times = [];
      let last = await new Promise(resolve => requestAnimationFrame(resolve));
      for (let i = 1; i <= 120; i += 1) {
        list.scrollTop = Math.round((range * i) / 120);
        const now = await new Promise(resolve => requestAnimationFrame(resolve));
        times.push(now - last);
        last = now;
      }
      return { range, times, endScrollTop: list.scrollTop };
    });
    timings.scroll_session = Math.round(performance.now() - scrollStart);
    const sorted = [...frames.times].sort((a, b) => a - b);
    // Let the windowed render settle after the last jump before asserting the
    // visible first screen; the frame samples also double as a main-thread barrier.
    const settleFrames = await sampleFrameTimes(8);
    const afterScroll = await transcriptSnapshot();
    perf.scrollFrames = frames.times.length > 0
      ? { samples: sorted.length, p50: sorted[Math.floor(sorted.length * 0.5)], p95: sorted[Math.ceil(sorted.length * 0.95) - 1], max: sorted[sorted.length - 1], rangePx: frames.range, endScrollTop: frames.endScrollTop, frameTimes: frames.times, settleFrames, afterScroll }
      : { samples: 0, p50: null, p95: null, max: null, rangePx: frames.range, endScrollTop: frames.endScrollTop, frameTimes: frames.times, settleFrames, afterScroll };
    check('scroll.frames_samples', frames.times.length >= 100, `scroll frame sample too small: ${frames.times.length}`);
    check('scroll.frames_p95', perf.scrollFrames.p95 !== null && perf.scrollFrames.p95 <= thresholds.scrollP95Ms, `scroll frame P95 ${perf.scrollFrames.p95}ms exceeds ${thresholds.scrollP95Ms}ms`);
    const firstScreenAfter = await waitFirstScreen(3000, 100).then(() => true, () => false);
    if (!firstScreenAfter) {
      perf.scrollFrames.settleFailure = await transcriptSnapshot();
      await page.screenshot({ path: path.join(output, 'transcript-performance-failure-scroll-settle.png') }).catch(() => {});
    }
    check('scroll.first_screen_after', firstScreenAfter,
      `no visible message within 3000ms after the 120-frame scroll (scrollTop=${afterScroll.scrollTop}/${afterScroll.range}, rendered=${afterScroll.renderedMessages}, visible=${afterScroll.visibleCount}, settleFrames=${JSON.stringify(settleFrames)})`);
  });

  // Offscreen find jumps to an unmounted message in the middle of the 5000-message transcript.
  await runStage('find_locate', async () => {
    await openSession('huge');
    await timed('huge_find_locate', async () => {
      const inputSelector = await openFind();
      assert.equal(inputSelector, '#find-input', 'find must use the real #find-input control');
      const input = page.locator('#find-input');
      await input.fill('第 1250 轮请求');
      await input.press('Enter');
      await waitVisibleText('第 1250 轮请求', 5000);
      const beforeClose = await findSnapshot();
      await page.keyboard.press('Escape');
      await page.waitForTimeout(150);
      const afterClose = await findSnapshot();
      perf.find = { needle: '第 1250 轮请求', beforeClose, afterClose };
    });
  });

  // Select and copy the located message. Focus must leave the find input first,
  // and the selection is a real Playwright mouse drag over the message body.
  await runStage('select_copy', async () => {
    await timed('huge_select_copy', async () => {
      perf.selectCopy = { before: await findSnapshot() };
      await page.waitForFunction(needle => [...document.querySelectorAll('.message')].some(el => (el.textContent || '').includes(needle)), COPY_NEEDLE, { timeout: 5000 });
      const target = await visibleMessageLocator(COPY_NEEDLE);
      assert.ok(target, 'located message is not mounted before selection');
      await target.scrollIntoViewIfNeeded();
      const focus = await page.evaluate(() => {
        const active = document.activeElement;
        if (active instanceof HTMLElement && active !== document.body) active.blur();
        const now = document.activeElement;
        return {
          cleared: !now || now === document.body || !(now instanceof HTMLElement) || !now.matches('input, textarea, [contenteditable="true"]'),
          activeElement: now?.id || now?.tagName || null,
        };
      });
      assert.ok(focus.cleared, `focus must leave the find input before selecting; active=${focus.activeElement}`);
      perf.selectCopy.focusBeforeSelect = focus;
      const needleRect = await messageNeedleRect(target, COPY_NEEDLE);
      assert.ok(needleRect, 'copy needle text is not present in the target message body');
      perf.selectCopy.needleRect = needleRect;
      await page.mouse.move(needleRect.start.x + 1, needleRect.start.y);
      await page.mouse.down();
      await page.mouse.move(needleRect.end.x - 1, needleRect.end.y, { steps: 16 });
      await page.mouse.up();
      const dragSelection = await page.evaluate(() => (window.getSelection()?.toString() ?? '').trim());
      assert.ok(dragSelection.includes(COPY_NEEDLE), `Playwright drag selection did not cover the message body: ${JSON.stringify(dragSelection.slice(0, 120))}`);
      perf.selectCopy.selectionAfterDrag = dragSelection;
      // Isolated copy seam: a capture-phase `copy` listener records the
      // selection and prevents the browser from writing the machine clipboard;
      // a shadowed navigator.clipboard.writeText keeps renderer-side copies in
      // the same page-local seam as defense in depth.
      const copySeam = await page.evaluate(() => {
        const state = { events: [], writes: [], guard: false, prevented: false };
        state.onCopy = event => {
          state.events.push(window.getSelection?.()?.toString?.() ?? '');
          event.preventDefault();
          state.prevented = true;
        };
        document.addEventListener('copy', state.onCopy, true);
        const clip = navigator.clipboard;
        if (clip) {
          try {
            const original = clip.writeText;
            state.original = original;
            state.hadOwnWriteText = Object.prototype.hasOwnProperty.call(clip, 'writeText');
            Object.defineProperty(clip, 'writeText', {
              configurable: true,
              value: text => { state.writes.push(String(text)); return Promise.resolve(); },
            });
            state.guard = clip.writeText !== original;
          } catch {
            state.guard = false;
          }
        }
        window.__transcriptPerfCopySeam = state;
        return { guard: state.guard };
      });
      await page.keyboard.press(shortcut('C'));
      let copied = '';
      const copyDeadline = Date.now() + 900;
      while (Date.now() < copyDeadline) {
        const observed = await page.evaluate(() => ({
          events: window.__transcriptPerfCopySeam?.events ?? [],
          writes: window.__transcriptPerfCopySeam?.writes ?? [],
        }));
        const candidates = [...observed.events, ...observed.writes];
        copied = candidates.find(text => typeof text === 'string' && text.includes(COPY_NEEDLE))
          ?? candidates[candidates.length - 1] ?? '';
        if (copied.includes(COPY_NEEDLE)) break;
        await page.waitForTimeout(100);
      }
      const seamResult = await page.evaluate(() => {
        const state = window.__transcriptPerfCopySeam;
        if (state?.onCopy) document.removeEventListener('copy', state.onCopy, true);
        const clip = navigator.clipboard;
        const restore = { writeTextRestored: false, error: null };
        if (clip && state?.original) {
          try {
            if (state.hadOwnWriteText) {
              Object.defineProperty(clip, 'writeText', { configurable: true, writable: true, value: state.original });
            } else {
              delete clip.writeText;
            }
            restore.writeTextRestored = true;
          } catch (error) {
            restore.error = error instanceof Error ? error.message : String(error);
          }
        }
        if (state) delete window.__transcriptPerfCopySeam;
        return {
          events: state?.events ?? [],
          writes: state?.writes ?? [],
          guard: !!state?.guard,
          prevented: !!state?.prevented,
          restore,
        };
      });
      const matches = typeof copied === 'string' && copied.includes(COPY_NEEDLE);
      const copyIsolated = (seamResult.events.length > 0 && seamResult.prevented)
        || (seamResult.writes.length > 0 && seamResult.guard);
      const afterCopy = await findSnapshot();
      Object.assign(perf.selectCopy, {
        afterCopy: {
          activeElement: afterCopy.activeElement,
          selectionText: afterCopy.selectionText,
          selectionRanges: afterCopy.selectionRanges,
          scrollTop: afterCopy.scrollTop,
        },
        clipboardMatched: matches,
        copySeam: {
          guard: copySeam.guard && seamResult.guard,
          events: seamResult.events.length,
          writes: seamResult.writes.length,
          prevented: seamResult.prevented,
          isolated: copyIsolated,
          restored: seamResult.restore.writeTextRestored,
          restoreError: seamResult.restore.error,
        },
      });
      check('select_copy.focus_cleared', focus.cleared, `focus stayed in ${focus.activeElement} before selection`);
      check('select_copy.drag_selection', dragSelection.includes(COPY_NEEDLE), `drag selection did not include the message body (${dragSelection.length} chars)`);
      check('copy.clipboard', matches, 'copy mismatch: the isolated seam did not capture the located test message');
      check('copy.isolated_seam', copyIsolated,
        `copy must stay inside the isolated seam without touching the system clipboard (events=${seamResult.events.length}, prevented=${seamResult.prevented}, writes=${seamResult.writes.length}, guard=${seamResult.guard})`);
    });
  });

  // Switch away and back: the mid-transcript position must be restored, then return to bottom.
  await runStage('switch_restore', async () => {
    await timed('huge_switch_restore', async () => {
      await openSession('mid');
      await waitTail('第 100 轮回答', 3000);
      await openSession('huge');
      await waitVisibleText('第 1250 轮请求', 5000);
    });
  });

  await runStage('return_bottom', async () => {
    await openSession('huge');
    const button = page.locator('#scroll-bottom');
    if (!(await button.isVisible())) {
      await scrollEdge('top');
      await waitVisibleText('第 1 轮请求', 3000);
    }
    await button.waitFor({ state: 'visible', timeout: 3000 });
    await timed('huge_return_bottom', async () => {
      await button.click();
      await waitVisibleText('第 2500 轮回答', 3000);
      await page.waitForFunction(() => {
        const list = document.querySelector('#conversation-scroll');
        return !!list && list.scrollTop + list.clientHeight >= list.scrollHeight - 2;
      }, null, { timeout: 3000 });
    });
  });

  // 1000-message transcript: DOM and listener budget.
  await runStage('big_open', async () => {
    await timed('big_open', async () => {
      await openSession('big');
      await waitTail('第 500 轮回答', 3000);
    });
    perf.bigDomNodes = await page.evaluate(() => document.querySelectorAll('*').length);
    check('big.dom', perf.bigDomNodes <= thresholds.domNodes, `big DOM ${perf.bigDomNodes} exceeds ${thresholds.domNodes}`);
    const bigListeners = await measureListeners('big', 1000);
    checkListeners('big', bigListeners);
  });

  // Eight big/mid switches with forced GC: heap must stay within 5% of a baseline
  // captured in the exact same mid->big remount state.
  await runStage('heap_stability', async () => {
    await timed('warmup_mid', async () => {
      await openSession('mid');
      await waitTail('第 100 轮回答', 3000);
    });
    await timed('warmup_big', async () => {
      await openSession('big');
      await waitTail('第 500 轮回答', 3000);
    });
    const baselineBeforeGc = await metrics();
    await collectGarbage();
    const baselineAfterGc = await metrics();
    const baselineDom = await page.evaluate(() => document.querySelectorAll('*').length);
    const baseline = {
      ...baselineAfterGc,
      dom: baselineDom,
      listenersBeforeGc: baselineBeforeGc.JSEventListeners,
      listenersAfterGc: baselineAfterGc.JSEventListeners,
    };
    perf.heapBaselineBeforeGc = baselineBeforeGc;
    perf.heapBaseline = baseline;
    perf.heapBaselineState = { session: await selectedSessionId(), remount: 'mid->big after tail settle', gc: 'forced' };
    check('heap.baseline_dom', baselineDom <= thresholds.domNodes, `heap baseline DOM ${baselineDom} exceeds ${thresholds.domNodes}`);
    check('heap.baseline_state', perf.heapBaselineState.session === 'big', `heap baseline session must be big, got ${perf.heapBaselineState.session}`);

    const cycles = [];
    for (let i = 1; i <= 8; i += 1) {
      await timed(`cycle${i}_mid`, async () => {
        await openSession('mid');
        await waitTail('第 100 轮回答', 3000);
      });
      await timed(`cycle${i}_big`, async () => {
        await openSession('big');
        await waitTail('第 500 轮回答', 3000);
      });
      const beforeGc = await metrics();
      await collectGarbage();
      const measured = await metrics();
      const dom = await page.evaluate(() => document.querySelectorAll('*').length);
      const session = await selectedSessionId();
      const drift = Number((((measured.JSHeapUsedSize - baseline.JSHeapUsedSize) / baseline.JSHeapUsedSize) * 100).toFixed(2));
      cycles.push({
        cycle: i,
        ...measured,
        dom,
        session,
        heapDriftPct: drift,
        listenersBeforeGc: beforeGc.JSEventListeners,
        listenersAfterGc: measured.JSEventListeners,
      });
      check(`heap.cycle${i}.dom`, dom <= thresholds.domNodes, `cycle ${i} DOM ${dom} exceeds ${thresholds.domNodes}`);
      check(`heap.cycle${i}.session`, session === 'big', `cycle ${i} must finish in the big session, got ${session}`);
    }
    perf.heapCycles = cycles;
    perf.heapDriftPct = cycles.length ? Math.max(...cycles.map(c => c.heapDriftPct)) : null;
    check('heap.drift', perf.heapDriftPct !== null && perf.heapDriftPct < thresholds.heapDriftPct, `heap drift ${perf.heapDriftPct}% after 8 forced-GC switches exceeds ${thresholds.heapDriftPct}%`);
    const afterCycles = await measureListeners('bigAfterCycles', 1000);
    checkListeners('bigAfterCycles', afterCycles);
  });

  // Streaming interaction in the 200-message transcript under windowing.
  await runStage('streaming', async () => {
    await timed('mid_open_for_streaming', async () => {
      await openSession('mid');
      await waitTail('第 100 轮回答', 3000);
    });
    const liveMarkdown = (needle, timeout = 8000) => page.waitForFunction(text => {
      const scroll = document.querySelector('#conversation-scroll');
      if (!scroll) return false;
      const box = scroll.getBoundingClientRect();
      return [...document.querySelectorAll('[data-message-id="a99"] .markdown')].some(el => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && r.bottom > box.top + 1 && r.top < box.bottom - 1 && (el.textContent || '').includes(text);
      });
    }, needle, { timeout });
    const liveLength = () => page.evaluate(() => Math.max(0, ...[...document.querySelectorAll('[data-message-id="a99"] .markdown')].map(n => (n.textContent || '').length)));
    await timed('stream_start', async () => {
      await page.locator('#message').fill('synthetic streaming start');
      await page.locator('#send').click();
      await scrollEdge('bottom');
      await liveMarkdown('streaming', 8000);
    });
    const earlyLength = await liveLength();
    await timed('type_while_streaming', async () => {
      await page.locator('#message').fill('输入响应测试 during streaming');
      assert.equal(await page.locator('#message').inputValue(), '输入响应测试 during streaming');
    });
    await timed('scroll_during_streaming', async () => {
      await scrollEdge('top');
      await waitFirstScreen(3000);
      await scrollEdge('bottom');
    });
    await liveMarkdown('streaming 99', 8000);
    const finalLength = await liveLength();
    perf.streaming = { earlyLength, finalLength };
    check('streaming.growth', finalLength > earlyLength, `stream text did not grow (${earlyLength} -> ${finalLength})`);
    await page.screenshot({ path: path.join(output, 'transcript-performance-streaming.png') });
  });

  // 5000-message transcript: a genuinely new live turn (new user row, new
  // assistant id, started -> many deltas -> completed + answered) under
  // windowing. Scroll away so the tail unmounts mid-stream, then return to the
  // bottom and verify the real renderer reassembles the complete text.
  await runStage('huge_streaming', async () => {
    await timed('huge_open_for_streaming', async () => {
      await openSession('huge');
      await waitTail('第 2500 轮回答', 3000);
      await scrollEdge('bottom');
    });
    const baselineListeners = await measureListeners('hugeStreamingBaseline', 5000);
    perf.hugeStreaming = {
      userId: HUGE_STREAM.userId,
      messageId: HUGE_STREAM.messageId,
      userText: HUGE_STREAM.userText,
      expectedDeltas: HUGE_STREAM.count,
      expectedIntervalMs: HUGE_STREAM.intervalMs,
      expectedLength: HUGE_STREAM_FULL_TEXT.length,
    };
    const stream = perf.hugeStreaming;
    await timed('huge_stream_submit', async () => {
      await page.locator('#message').fill(HUGE_STREAM.userText);
      await page.locator('#send').click();
      await scrollEdge('bottom');
      await waitHugeStreamNode(8000);
    });
    const early = await hugeStreamQuery();
    stream.early = { length: early.length, className: early.className, visible: early.visible, userVisible: early.userVisible, userText: early.userText };
    check('huge_streaming.new_turn_visible',
      early.mounted && early.visible && early.userMounted && early.userVisible,
      `new huge streaming turn is not visible (mounted=${early.mounted}, visible=${early.visible}, userMounted=${early.userMounted}, userVisible=${early.userVisible})`);
    check('huge_streaming.new_ids',
      (early.userText ?? '').includes(HUGE_STREAM.userText),
      `new user row does not carry the new turn text: ${JSON.stringify(early.userText)}`);
    check('huge_streaming.first_delta_partial',
      early.length > 0 && early.length < HUGE_STREAM_FULL_TEXT.length,
      `first streaming delta must render a partial answer (length=${early.length}, expected total=${HUGE_STREAM_FULL_TEXT.length})`);
    check('huge_streaming.started_before_terminal',
      !(early.className ?? '').includes('final'),
      `streaming message must not be final before the terminal (class=${JSON.stringify(early.className)})`);

    const growth = [early.length];
    for (let sample = 0; sample < 3; sample += 1) {
      await page.waitForTimeout(160);
      growth.push((await hugeStreamQuery()).length);
    }
    stream.growthSamples = growth;
    check('huge_streaming.deltas_incremental',
      growth.every((value, at) => at === 0 || value >= growth[at - 1])
        && new Set(growth).size >= 2
        && growth[growth.length - 1] < HUGE_STREAM_FULL_TEXT.length,
      `streaming deltas must render incrementally before the terminal (samples=${JSON.stringify(growth)}, total=${HUGE_STREAM_FULL_TEXT.length})`);

    const domMid = await page.evaluate(() => document.querySelectorAll('*').length);
    stream.domNodesMid = domMid;
    check('huge_streaming.dom_mid', domMid <= thresholds.domNodes, `huge DOM during streaming ${domMid} exceeds ${thresholds.domNodes}`);
    const framesEarly = await sampleFrameTimes(20);

    await timed('huge_type_while_streaming', async () => {
      await page.locator('#message').fill('输入响应测试 huge streaming');
      assert.equal(await page.locator('#message').inputValue(), '输入响应测试 huge streaming');
    });

    await scrollEdge('top');
    await waitVisibleText('第 1 轮请求', 3000);
    await waitHugeStreamUnmounted(4000);
    const unmounted = await hugeStreamQuery();
    stream.unmounted = {
      mounted: unmounted.mounted,
      userMounted: unmounted.userMounted,
      scrollTop: unmounted.scrollTop,
      atBottom: unmounted.atBottom,
    };
    check('huge_streaming.tail_unmounted',
      !unmounted.mounted && !unmounted.userMounted,
      `streaming tail must unmount when scrolled away from bottom (mounted=${unmounted.mounted}, userMounted=${unmounted.userMounted})`);

    const anchorProbe = () => page.evaluate(() => {
      const scroller = document.querySelector('#conversation-scroll');
      const box = scroller?.getBoundingClientRect() ?? null;
      let first = null;
      let firstRect = null;
      // data-block-key lives on the message row itself, not on an ancestor.
      // Probe the topmost painted row that actually intersects the viewport.
      for (const row of document.querySelectorAll('#conversation .message[data-block-key]')) {
        const rect = row.getBoundingClientRect();
        if (!(rect.width > 0 && rect.height > 0)) continue;
        if (!box || rect.bottom <= box.top + 1 || rect.top >= box.bottom - 1) continue;
        if (!firstRect || rect.top < firstRect.top) { first = row; firstRect = rect; }
      }
      return {
        scrollTop: scroller ? Math.round(scroller.scrollTop * 10) / 10 : null,
        firstId: first?.getAttribute('data-message-id') ?? null,
        firstTop: firstRect ? Math.round(firstRect.top * 10) / 10 : null,
      };
    });
    const anchorBefore = await anchorProbe();
    await page.waitForTimeout(400);
    const anchorAfter = await anchorProbe();
    const anchorTail = await hugeStreamQuery();
    stream.anchor = { before: anchorBefore, after: anchorAfter, tailStillUnmounted: !anchorTail.mounted };
    check('huge_streaming.anchor_stable',
      anchorBefore.firstId !== null && anchorBefore.firstId === anchorAfter.firstId
        && Math.abs((anchorAfter.scrollTop ?? Infinity) - (anchorBefore.scrollTop ?? -Infinity)) <= 1
        && Math.abs((anchorAfter.firstTop ?? Infinity) - (anchorBefore.firstTop ?? -Infinity)) <= 1.5
        && !anchorTail.mounted,
      `scroll anchor drifted while deltas arrived offscreen (before=${JSON.stringify(anchorBefore)}, after=${JSON.stringify(anchorAfter)}, tailMounted=${anchorTail.mounted})`);

    const selectionBefore = await page.evaluate(() => {
      const row = document.querySelector('[data-message-id="u0"]');
      const body = row?.querySelector('.bubble') ?? row?.querySelector('.markdown');
      if (!body) return null;
      const range = document.createRange();
      range.selectNodeContents(body);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      return { text: selection.toString().trim(), rangeCount: selection.rangeCount };
    });
    await page.waitForTimeout(400);
    const selectionAfter = await page.evaluate(() => {
      const selection = window.getSelection();
      const node = selection?.anchorNode ?? null;
      const host = node ? (node.nodeType === 1 ? node : node.parentElement) : null;
      const scroll = document.querySelector('#conversation-scroll');
      const box = scroll?.getBoundingClientRect();
      const rect = host?.getBoundingClientRect?.();
      return {
        text: (selection?.toString() ?? '').trim(),
        rangeCount: selection?.rangeCount ?? 0,
        connected: !!host?.isConnected,
        visible: !!box && !!rect && rect.width > 0 && rect.height > 0 && rect.bottom > box.top + 1 && rect.top < box.bottom - 1,
      };
    });
    stream.selection = { before: selectionBefore, after: selectionAfter };
    check('huge_streaming.selection_stable',
      !!selectionBefore && selectionBefore.text.includes('第 1 轮请求')
        && selectionAfter.rangeCount >= 1 && selectionAfter.connected && selectionAfter.visible
        && selectionAfter.text.includes('第 1 轮请求'),
      `text selection did not survive streaming deltas (before=${JSON.stringify(selectionBefore)}, after=${JSON.stringify(selectionAfter)})`);
    await page.evaluate(() => window.getSelection()?.removeAllRanges());

    const streamToolRow = page.locator('.tool-row[data-tool-id="tool-0"]');
    await revealToolRow(streamToolRow);
    let expandedBefore = await readToolState(streamToolRow);
    if (!expandedBefore.detailsOpen) {
      await streamToolRow.locator('summary').first().click();
      expandedBefore = await waitReadDetailsOpen(streamToolRow);
    }
    await page.waitForTimeout(400);
    const expandedAfter = await readToolState(streamToolRow);
    const expandTail = await hugeStreamQuery();
    stream.expand = { before: expandedBefore, after: expandedAfter, tailStillUnmounted: !expandTail.mounted };
    check('huge_streaming.expand_stable',
      expandedBefore.detailsOpen === true && expandedBefore.cardVisible
        && expandedAfter.detailsOpen === true && expandedAfter.cardVisible
        && (expandedAfter.cardText ?? '').includes(READ_FILE),
      `expanded read tool did not stay expanded while streaming (before=${JSON.stringify(expandedBefore)}, after=${JSON.stringify(expandedAfter)})`);

    await scrollEdge('bottom');
    await waitHugeStreamNode(5000);
    const remounted = await hugeStreamQuery();
    stream.remounted = {
      mounted: remounted.mounted,
      visible: remounted.visible,
      userMounted: remounted.userMounted,
      length: remounted.length,
      className: remounted.className,
      atBottom: remounted.atBottom,
    };
    check('huge_streaming.tail_remounted',
      remounted.mounted && remounted.visible && remounted.userMounted,
      `streaming tail did not remount at the bottom (mounted=${remounted.mounted}, visible=${remounted.visible}, userMounted=${remounted.userMounted})`);
    check('huge_streaming.remount_accumulated',
      remounted.length > early.length
        && remounted.length < HUGE_STREAM_FULL_TEXT.length
        && !(remounted.className ?? '').includes('final'),
      `remount must resume an in-progress stream with accumulated text (early=${early.length}, remounted=${remounted.length}, total=${HUGE_STREAM_FULL_TEXT.length}, class=${JSON.stringify(remounted.className)})`);
    const framesRemount = await sampleFrameTimes(16);

    await page.waitForFunction(({ messageId, expected }) => {
      const node = document.querySelector(`[data-message-id="${messageId}"]`);
      const markdown = node?.querySelector('.markdown');
      return !!node && !!markdown && (markdown.textContent ?? '').trim() === expected;
    }, { messageId: HUGE_STREAM.messageId, expected: HUGE_STREAM_FULL_TEXT }, { timeout: 20000, polling: 'raf' });
    let terminalReached = true;
    await page.waitForFunction(({ messageId }) => {
      const node = document.querySelector(`[data-message-id="${messageId}"]`);
      return !!node && node.classList.contains('final') && !node.classList.contains('streaming');
    }, { messageId: HUGE_STREAM.messageId }, { timeout: 6000, polling: 'raf' }).catch(error => {
      terminalReached = false;
      stream.terminalWaitError = error instanceof Error ? error.message : String(error);
    });
    await page.waitForTimeout(150);
    const finalState = await hugeStreamQuery();
    stream.final = {
      length: finalState.length,
      className: finalState.className,
      visible: finalState.visible,
      atBottom: finalState.atBottom,
      scrollTop: finalState.scrollTop,
      scrollHeight: finalState.scrollHeight,
      clientHeight: finalState.clientHeight,
    };
    check('huge_streaming.final_text_complete',
      finalState.text.trim() === HUGE_STREAM_FULL_TEXT,
      `streamed answer is incomplete or corrupted (rendered ${finalState.text.length} chars, expected ${HUGE_STREAM_FULL_TEXT.length})`);
    check('huge_streaming.terminal_state',
      terminalReached && (finalState.className ?? '').includes('final') && !(finalState.className ?? '').includes('streaming'),
      `answered turn must settle to final without streaming (class=${JSON.stringify(finalState.className)}, waitError=${stream.terminalWaitError ?? 'none'})`);
    check('huge_streaming.follow_bottom',
      finalState.atBottom,
      `streaming tail must stay followed at the bottom (scrollTop=${finalState.scrollTop}, height=${finalState.scrollHeight}, client=${finalState.clientHeight})`);

    const historyTail = await page.evaluate(() => {
      const markdown = document.querySelector('[data-message-id="a2499"] .markdown');
      return markdown ? (markdown.textContent ?? '').trim() : null;
    });
    stream.historyTail = { messageId: 'a2499', text: historyTail };
    check('huge_streaming.history_tail_untouched',
      historyTail === '第 2500 轮回答：已完成检查并继续下一步。',
      `previous answered turn changed during live streaming: ${JSON.stringify(historyTail)}`);

    const domFinal = await page.evaluate(() => document.querySelectorAll('*').length);
    stream.domNodesFinal = domFinal;
    check('huge_streaming.dom_final', domFinal <= thresholds.domNodes, `huge DOM after streaming ${domFinal} exceeds ${thresholds.domNodes}`);

    const frameTimes = [...framesEarly, ...framesRemount];
    const frameStats = frameTiming(frameTimes);
    stream.frameTimes = frameTimes;
    stream.frameStats = frameStats;
    check('huge_streaming.frame_samples', frameStats.samples >= 24, `streaming frame sample too small: ${frameStats.samples}`);
    check('huge_streaming.frame_p95',
      frameStats.p95 !== null && frameStats.p95 <= thresholds.scrollP95Ms,
      `streaming frame P95 ${frameStats.p95}ms exceeds ${thresholds.scrollP95Ms}ms`);

    const streamListeners = await measureListeners('hugeStreaming', 5000);
    checkListeners('hugeStreaming', streamListeners);
    stream.listeners = {
      baselineAfterGc: baselineListeners.listenersAfterGc,
      afterGc: streamListeners.listenersAfterGc,
      beforeGc: streamListeners.listenersBeforeGc,
      growth: streamListeners.listenersAfterGc - baselineListeners.listenersAfterGc,
      per1000Messages: streamListeners.per1000MessagesAfterGc,
    };
    check('huge_streaming.listener_growth',
      stream.listeners.growth <= 200,
      `JSEventListeners grew by ${stream.listeners.growth} across one live turn (baseline ${stream.listeners.baselineAfterGc}, after ${stream.listeners.afterGc})`);

    await page.screenshot({ path: path.join(output, 'transcript-performance-huge-streaming.png') });
  });

  if (errors.length > 0) recordFailure('page_errors', errors.join('; '), 'page_errors');
} catch (error) {
  const reason = error instanceof Error ? error.message : String(error);
  recordFailure('fatal', reason, 'setup');
  report.error = reason;
  report.stack = error?.stack;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'transcript-performance-failure.png') }).catch(() => {});
} finally {
  clearTimeout(watchdog);
  const stageOk = name => report.stages[name]?.passed === true && !failures.some(f => f.stage === name);
  report.checks = {
    hugeClickToFirstScreen: typeof perf.hugeOpenMs === 'number' && perf.hugeOpenMs <= thresholds.hugeOpenMs,
    domWithinLimit: typeof perf.hugeDomNodes === 'number' && typeof perf.bigDomNodes === 'number' && perf.hugeDomNodes <= thresholds.domNodes && perf.bigDomNodes <= thresholds.domNodes,
    scrollFrameP95: perf.scrollFrames?.p95 !== null && perf.scrollFrames?.p95 !== undefined && perf.scrollFrames.p95 <= thresholds.scrollP95Ms,
    streamingFrameP95: perf.hugeStreaming?.frameStats?.p95 !== null && perf.hugeStreaming?.frameStats?.p95 !== undefined && perf.hugeStreaming.frameStats.p95 <= thresholds.scrollP95Ms,
    streamingFinalText: perf.hugeStreaming?.final?.length === perf.hugeStreaming?.expectedLength
      && perf.hugeStreaming?.final?.className?.includes('final') === true
      && perf.hugeStreaming?.final?.className?.includes('streaming') === false,
    listenersPer1000Messages: {
      huge: perf.hugeListenersPer1000Messages ?? null,
      big: perf.bigListenersPer1000Messages ?? null,
      bigAfterCycles: perf.bigAfterCyclesListenersPer1000Messages ?? null,
      hugeStreaming: perf.hugeStreamingListenersPer1000Messages ?? null,
    },
    hugeStreaming: perf.hugeStreaming
      ? {
          expectedLength: perf.hugeStreaming.expectedLength ?? null,
          finalLength: perf.hugeStreaming.final?.length ?? null,
          frameP95: perf.hugeStreaming.frameStats?.p95 ?? null,
          domMid: perf.hugeStreaming.domNodesMid ?? null,
          domFinal: perf.hugeStreaming.domNodesFinal ?? null,
          listenerGrowth: perf.hugeStreaming.listeners?.growth ?? null,
        }
      : null,
    heapDriftPct: perf.heapDriftPct ?? null,
    expandRemount: perf.expandRemount ?? null,
    functional: Object.fromEntries([
      ['first-screen', 'huge_open'],
      ['head-tail', 'huge_head_tail'],
      ['expand-remount', 'expand_remount'],
      ['scroll-frames', 'scroll_frames'],
      ['offscreen-find-locate', 'find_locate'],
      ['select-copy', 'select_copy'],
      ['switch-restore', 'switch_restore'],
      ['return-bottom', 'return_bottom'],
      ['big-open', 'big_open'],
      ['heap-stability', 'heap_stability'],
      ['streaming-interaction', 'streaming'],
      ['huge-streaming-interaction', 'huge_streaming'],
    ].map(([label, name]) => [label, stageOk(name)])),
  };
  report.passed = failures.length === 0 && errors.length === 0;
  let evidenceWritten = true;
  try {
    await writeFile(path.join(output, 'transcript-performance-evidence.json'), JSON.stringify(report, null, 2) + '\n');
  } catch (error) {
    evidenceWritten = false;
    console.error(`failed to write evidence: ${error.message}`);
  }
  if (!evidenceWritten) report.passed = false;
  if (application) await application.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (!report.passed) {
    console.error(`transcript-performance failed with ${failures.length} recorded failure(s)`);
    process.exitCode = 1;
  } else {
    console.log(JSON.stringify({ passed: true, perf, timings_ms: timings, thresholds }, null, 2));
  }
}
