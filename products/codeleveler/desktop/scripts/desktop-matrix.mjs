// S4 desktop acceptance matrix: real Playwright Electron on a loopback model
// fixture. Covers 24 cells (content width 800/1024/1440/2560 x light/dark x
// webContents.setZoomFactor 1/1.5/2) with per-cell metrics, screenshots,
// fail-continue aggregation, and a read-only business entry smoke.
//
// Everything runs in an isolated temporary HOME/profile/LEVELER_HOME/workspace
// against 127.0.0.1 only. No git, no personal config, no external network.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { chmod, mkdtemp, mkdir, realpath, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { shortcut } from './shortcut.mjs';
import path from 'node:path';
import os from 'node:os';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../test-output/desktop');
// An explicit operator pause skips only the MindSpace entry step. It is
// recorded as paused and unverified, never as a pass.
const skipMindspace = process.env.LEVELER_SKIP_MINDSPACE === '1';
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-matrix-'));
const home = path.join(temporary, 'home');
const userHome = path.join(temporary, 'user-home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const matrixDir = path.join(output, 'matrix');
const smokeDir = path.join(output, 'smoke');
await mkdir(home, { recursive: true });
await mkdir(userHome, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(matrixDir, { recursive: true });
await mkdir(smokeDir, { recursive: true });
const canonicalWorkspace = await realpath(workspace);

const WIDTHS = [800, 1024, 1440, 2560];
const HEIGHT = 900;
const THEMES = ['light', 'dark'];
const ZOOMS = [1, 1.5, 2];
const CELL_MIN_TARGET = 24;
// The product accessible name of the composer send button (#send aria-label).
const SEND_ACCESSIBLE_NAME = '发送消息';

const LONG_ANSWER = [
  '# Matrix 长内容',
  '',
  '```js',
  `const matrixLongLine = "${'x'.repeat(260)}";`,
  '```',
  '',
  '| 名称 | 一 | 二 | 三 | 四 | 五 | 六 | 七 |',
  '|---|---|---|---|---|---|---|---|',
  '| 实测 | alpha | beta | gamma | delta | epsilon | zeta | eta |',
  '',
  ...Array.from({ length: 60 }, (_, index) => `段落 ${index}：真实 loopback 响应验证滚动。`),
  '',
  'MATRIX_WARMUP_OK',
].join('\n');

let providerCalls = 0;
const providerLog = [];
const provider = createServer(async (request, response) => {
  try {
    if (request.method !== 'POST') {
      response.writeHead(405);
      response.end();
      return;
    }
    let raw = '';
    for await (const chunk of request) raw += chunk;
    let body = {};
    try { body = JSON.parse(raw); } catch { /* the fixture answers with a validation error */ }
    const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name).filter(Boolean);
    if (!tools.length) {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    const messages = body.messages ?? [];
    const lastUser = [...messages].reverse().find(message => message.role === 'user');
    const text = typeof lastUser?.content === 'string' ? lastUser.content : JSON.stringify(lastUser?.content ?? '');
    const token = text.match(/MATRIX_[A-Z0-9_]+/)?.[0] ?? 'MATRIX_UNKNOWN';
    providerCalls += 1;
    providerLog.push({ token, tools: tools.length });
    const content = token === 'MATRIX_WARMUP_LONG' ? LONG_ANSWER : `MATRIX_REPLY ${token}`;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    response.write(`data: ${JSON.stringify({ id: 'matrix', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: { role: 'assistant', content }, finish_reason: null }] })}\n\n`);
    response.write(`data: ${JSON.stringify({ id: 'matrix', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
    response.end('data: [DONE]\n\n');
  } catch (error) {
    response.writeHead(500, { 'content-type': 'text/plain' });
    response.end(`matrix fixture failed: ${error.message}`);
  }
});
await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve));
const baseUrl = `http://127.0.0.1:${provider.address().port}`;
await writeFile(path.join(home, 'config.toml'), [
  'default_model="fixture/m"', '[providers.fixture]', 'protocol="openai_chat"',
  `base_url="${baseUrl}"`, 'api_key="test-only"', '[models.m]',
  'provider="fixture"', 'model_id="fixture"', 'context_window=131072',
].join('\n'), { mode: 0o600 });

const errors = [];
let app;
let page;
const evidence = {
  scope: 'S4 real Electron matrix on an isolated HOME/profile with a loopback model fixture; no git or personal config',
  platform: process.platform,
  platform_release: `${process.platform} ${os.release()}`,
  arch: process.arch,
  leveler_binary: binary,
  leveler_home: home,
  isolated_home: userHome,
  workspace: canonicalWorkspace,
  output,
  requested_cells: WIDTHS.length * THEMES.length * ZOOMS.length,
  cells: [],
  uncovered: [],
  failures: [],
  composer_admission_jitter: [],
};
const smoke = {
  scope: 'read-only business entry smoke: real UI entry visibility, keyboard reachability and reached-page screenshots; no external actions and no screen capture',
  entries: {},
  failures: [],
};
const captureMain = async file => {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const base64 = await app.evaluate(async ({ BrowserWindow }) => {
    const image = await BrowserWindow.getAllWindows()[0].capturePage();
    return image.toPNG().toString('base64');
  });
  await writeFile(file, Buffer.from(base64, 'base64'));
  return path.relative(output, file);
};

const readWindowState = () => app.evaluate(({ BrowserWindow, screen }) => {
  const win = BrowserWindow.getAllWindows()[0];
  const display = screen.getPrimaryDisplay();
  return {
    content_size: win.getContentSize(),
    bounds: win.getBounds(),
    zoom_factor: win.webContents.getZoomFactor(),
    work_area: display.workAreaSize,
    screen_size: display.size,
    scale_factor: display.scaleFactor,
    platform: process.platform,
  };
});

const readPageState = () => page.evaluate(() => ({
  innerWidth,
  innerHeight,
  devicePixelRatio,
  theme: document.documentElement.dataset.theme ?? null,
  body_class: document.body.className,
  visual_viewport_scale: window.visualViewport?.scale ?? null,
}));

const waitStable = async () => {
  let previous = null;
  for (let attempt = 0; attempt < 80; attempt += 1) {
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const state = { page: await readPageState(), window: await readWindowState() };
    if (previous
      && previous.page.innerWidth === state.page.innerWidth
      && previous.page.innerHeight === state.page.innerHeight
      && previous.window.content_size[0] === state.window.content_size[0]
      && previous.window.content_size[1] === state.window.content_size[1]
      && Math.abs(previous.window.zoom_factor - state.window.zoom_factor) < 0.001
      && previous.page.theme === state.page.theme) return state;
    previous = state;
    await page.waitForTimeout(50);
  }
  return previous;
};

const applyCellViewport = async (width, height, zoom) => {
  const attempts = [];
  const first = await app.evaluate(({ BrowserWindow }, { width, height, zoom }) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.setResizable(true);
    win.webContents.setZoomFactor(zoom);
    win.setContentSize(width, height);
    return { content: win.getContentSize(), zoom: win.webContents.getZoomFactor() };
  }, { width, height, zoom });
  attempts.push({ method: 'setContentSize', achieved_content: first.content, requested_zoom: zoom, achieved_zoom: first.zoom });
  if (first.content[0] < width - 1) {
    const second = await app.evaluate(({ BrowserWindow }, { width, height }) => {
      const win = BrowserWindow.getAllWindows()[0];
      const record = { runtime_setter: typeof win.setEnableLargerThanScreen === 'function' };
      if (record.runtime_setter) {
        try { win.setEnableLargerThanScreen(true); record.enabled = true; } catch (error) { record.enable_error = error.message; }
      }
      const bounds = win.getBounds();
      const contentBounds = typeof win.getContentBounds === 'function' ? win.getContentBounds() : null;
      const extraWidth = contentBounds ? bounds.width - contentBounds.width : 0;
      const extraHeight = contentBounds ? bounds.height - contentBounds.height : 0;
      try {
        win.setBounds({ x: bounds.x, y: bounds.y, width: width + extraWidth, height: height + extraHeight });
        record.bounds_set = true;
      } catch (error) { record.bounds_error = error.message; }
      try {
        win.setContentSize(width, height);
        record.content_set = true;
      } catch (error) { record.content_error = error.message; }
      return { ...record, content: win.getContentSize() };
    }, { width, height });
    attempts.push({ method: 'setEnableLargerThanScreen/setBounds', ...second });
  }
  await page.waitForTimeout(120);
  const stable = await waitStable();
  return { attempts, stable };
};

// Theme is selected through the real settings control using keyboard focus
// and activation, so the interaction is independent of zoom coordinates.
const setTheme = async mode => {
  const label = mode === 'light' ? '浅色' : '深色';
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]', { timeout: 12000 });
  const dialogRect = await page.locator('#settings-dialog').evaluate(node => {
    const rect = node.getBoundingClientRect();
    return {
      left: +rect.left.toFixed(1), top: +rect.top.toFixed(1), right: +rect.right.toFixed(1), bottom: +rect.bottom.toFixed(1),
      width: +rect.width.toFixed(1), height: +rect.height.toFixed(1),
      viewport: { width: innerWidth, height: innerHeight },
    };
  });
  const card = page.locator('#settings-dialog[open] .theme-card').filter({ hasText: label }).first();
  await card.focus();
  const focusedCard = await page.evaluate(expected => {
    const node = document.activeElement;
    return node?.classList?.contains('theme-card') && (node.textContent ?? '').includes(expected);
  }, label);
  let activation = 'Enter';
  await page.keyboard.press('Enter');
  try {
    await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode, { timeout: 1500 });
  } catch {
    activation = 'Space';
    await card.focus();
    await page.keyboard.press('Space');
    await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode, { timeout: 8000 });
  }
  const applied = await page.evaluate(() => ({
    theme: document.documentElement.dataset.theme ?? null,
    body_background: getComputedStyle(document.body).backgroundColor,
    checked: document.querySelector('.theme-card[aria-checked="true"]')?.innerText?.trim() ?? null,
  }));
  let escapeClosed = true;
  await page.keyboard.press('Escape');
  try {
    await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'), null, { timeout: 2000 });
  } catch {
    escapeClosed = false;
    await page.locator('#settings-close').focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'), null, { timeout: 5000 }).catch(() => {});
  }
  const focusAfter = await page.evaluate(() => {
    const node = document.activeElement;
    const rect = node?.getBoundingClientRect?.();
    return { tag: node?.tagName ?? null, id: node?.id ?? '', visible: !!rect && rect.width > 0 && rect.height > 0 };
  });
  return { label, focused_card: focusedCard, activation, applied, dialog_rect: dialogRect, escape_closed: escapeClosed, focus_after: focusAfter };
};
const readComposerState = () => page.evaluate(() => {
  const node = id => document.getElementById(id);
  const active = document.activeElement;
  return {
    focus: active?.id || active?.tagName || '',
    status: node('conversation-status')?.textContent ?? '',
    message_value: node('message')?.value ?? '',
    message_disabled: !!node('message')?.disabled,
    attachment_disabled: !!node('attachment-add')?.disabled,
    send_disabled: !!node('send')?.disabled,
    send_name: (node('send')?.getAttribute('aria-label') || node('send')?.innerText || '').trim(),
    stop_visible: !!node('stop') && !node('stop').hidden && node('stop').getClientRects().length > 0,
    running_row: !!document.querySelector('.running-row'),
    composer_error: (() => { const error = node('composer-error'); return error && !error.hidden ? error.textContent : null; })(),
  };
});

// A page evaluate has no built-in timeout; bound every sample so a wedged
// renderer still fails within the admission deadline instead of hanging.
const evaluateWithDeadline = (fn, arg, deadline, label) => new Promise((resolve, reject) => {
  const remaining = Math.max(1000, deadline - Date.now());
  const timer = setTimeout(() => reject(new Error(`page sample timed out (${label})`)), remaining);
  page.evaluate(fn, arg).then(
    value => { clearTimeout(timer); resolve(value); },
    error => { clearTimeout(timer); reject(error); },
  );
});

// The composer admits a new turn only after the previous runtime turn has
// really settled: the action lock (attachment/history work) released, the
// stop control hidden, no running row, and the terminal status painted. A
// snapshot refresh briefly re-locks the composer, so stay within the same
// total deadline until consecutive animation-frame samples agree and are all
// admitted. Jitter is recorded as diagnostics; a persistently unstable
// composer still fails hard.
const awaitComposerAdmission = async (label, timeout = 25000) => {
  const started = Date.now();
  const deadline = started + timeout;
  const REQUIRED_STABLE_SAMPLES = 2;
  let frames = 0;
  let jitterCount = 0;
  const jitter = [];
  let previous = null;
  let stable = 0;
  for (;;) {
    const sample = await evaluateWithDeadline(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const node = id => document.getElementById(id);
      const stop = node('stop');
      const attach = node('attachment-add');
      const message = node('message');
      const status = node('conversation-status')?.textContent?.trim() ?? '';
      const state = {
        nodes_present: !!stop && !!attach && !!message,
        status,
        message_disabled: !!message?.disabled,
        attachment_disabled: !!attach?.disabled,
        stop_visible: !!stop && !stop.hidden && stop.getClientRects().length > 0,
        running_row: !!document.querySelector('.running-row'),
      };
      const reasons = [];
      if (!state.nodes_present) reasons.push('missing composer nodes');
      if (state.message_disabled) reasons.push('message disabled');
      if (state.attachment_disabled) reasons.push('attachment disabled');
      if (state.stop_visible) reasons.push('stop visible');
      if (state.running_row) reasons.push('running row');
      if (!['已回答', '已完成'].includes(state.status)) reasons.push(`status=${state.status}`);
      return { state, admitted: reasons.length === 0, reasons };
    }, undefined, deadline, label);
    frames += 1;
    if (previous === null) {
      stable = sample.admitted ? 1 : 0;
      if (!sample.admitted) {
        jitterCount += 1;
        jitter.push({ frame: frames, elapsed_ms: Date.now() - started, reasons: sample.reasons, state: sample.state });
      }
    } else if (sample.admitted && previous.admitted && JSON.stringify(previous.state) === JSON.stringify(sample.state)) {
      stable += 1;
    } else {
      stable = sample.admitted ? 1 : 0;
      jitterCount += 1;
      if (jitter.length < 12) {
        jitter.push({
          frame: frames,
          elapsed_ms: Date.now() - started,
          from: previous.state,
          to: sample.state,
          reasons: sample.reasons,
        });
      }
    }
    previous = sample;
    if (stable >= REQUIRED_STABLE_SAMPLES) {
      const result = { admitted: true, frames, jitter_count: jitterCount, jitter, state: sample.state };
      if (jitterCount > 0) evidence.composer_admission_jitter.push({ label, frames, jitter_count: jitterCount, jitter });
      return result;
    }
    if (Date.now() >= deadline) {
      throw new Error(`composer admission was not stable (${label}): ${JSON.stringify({ frames, jitter_count: jitterCount, jitter, last: sample, state: await readComposerState() })}`);
    }
  }
};

const keyboardSend = async token => {
  // The previous cell's turn must have settled before this cell can type;
  // the message box stays empty and focus lands on it only after admission.
  const admissionBefore = await awaitComposerAdmission(`before ${token}`);
  await page.locator('#message').focus();
  await page.locator('#message').fill('');
  await page.keyboard.type(token);
  const focusAfterType = await page.evaluate(() => document.activeElement?.id ?? '');
  const inputValue = await page.locator('#message').inputValue();
  // The send action must be enabled for this exact text and stay enabled
  // while the keyboard walks to it.
  await page.waitForFunction(expected => {
    const message = document.getElementById('message');
    const send = document.getElementById('send');
    const attach = document.getElementById('attachment-add');
    return message?.value === expected && !!send && !send.disabled && !!attach && !attach.disabled;
  }, token, { timeout: 15000 });
  const tabTrace = [];
  let reachedSend = false;
  for (let index = 0; index < 14; index += 1) {
    await page.keyboard.press('Tab');
    const focused = await page.evaluate(() => {
      const node = document.activeElement;
      if (!node) return null;
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node);
      return {
        tag: node.tagName,
        id: node.id || '',
        name: (node.getAttribute('aria-label') || node.innerText || '').trim().slice(0, 40),
        disabled: !!node.disabled,
        visible: rect.width > 0 && rect.height > 0 && style.display !== 'none' && style.visibility !== 'hidden'
          && rect.right > 0 && rect.left < innerWidth && rect.bottom > 0 && rect.top < innerHeight,
      };
    });
    tabTrace.push(focused);
    if (focused?.id === 'send') { reachedSend = true; break; }
  }
  // Check the focus and enabled state at the moment of activation: after two
  // animation frames the real active element must still be the enabled send
  // button for this exact draft. A focus that drifted away is reported as a
  // failure instead of pressing Enter or re-sending blindly.
  const activation = await page.evaluate(async expected => {
    const settle = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    await settle();
    const send = document.getElementById('send');
    const active = document.activeElement;
    const name = (send?.getAttribute('aria-label') || send?.innerText || '').trim();
    return {
      focused_id: active?.id ?? '',
      focused_is_send: !!send && active === send,
      send_disabled: !!send?.disabled,
      send_visible: !!send && send.getClientRects().length > 0,
      send_name: name,
      name_matches: name === expected,
      input_value: document.getElementById('message')?.value ?? '',
      stop_hidden: !!document.getElementById('stop')?.hidden,
    };
  }, SEND_ACCESSIBLE_NAME);
  const activeBeforeSend = activation.focused_id;
  if (!reachedSend || !activation.focused_is_send || activation.send_disabled || !activation.send_visible) {
    throw new Error(`send button was not the stable, enabled keyboard focus before Enter: ${JSON.stringify({ reachedSend, activation, state: await readComposerState(), tabTrace })}`);
  }
  if (activation.input_value !== token) {
    throw new Error(`message draft changed before activation: ${JSON.stringify({ token, activation })}`);
  }
  await page.keyboard.press('Enter');
  // Verify the activation really sent this draft: the user message appears in
  // the transcript. No blind retry is attempted on failure.
  try {
    await page.waitForFunction(expected => {
      const users = [...document.querySelectorAll('.message.user')];
      return users.some(node => (node.textContent ?? '').includes(expected));
    }, token, { timeout: 15000 });
  } catch (error) {
    throw new Error(`Enter on the focused send button did not send the message: ${JSON.stringify({ token, state: await readComposerState() })}`, { cause: error });
  }
  return { focusAfterType, inputValue, tabTrace, reachedSend, activeBeforeSend, activation, admission_before: admissionBefore, activation_key: 'Enter on the focused send button' };
};

const awaitCellReply = async (token, timeout = 30000) => {
  await page.waitForFunction(expected => {
    return [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes(`MATRIX_REPLY ${expected}`));
  }, token, { timeout });
  await page.waitForFunction(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return false;
    const snapshot = await window.desktop.snapshot(id);
    return !['running', 'waiting_user'].includes(snapshot.task_status);
  }, null, { timeout: 60000 });
  // The reply must also reach the composer: wait for the real admission
  // state before the next cell starts typing.
  return await awaitComposerAdmission(`after ${token}`);
};

const measureOverflow = () => page.evaluate(() => {
  const root = document.documentElement;
  const body = document.body;
  const contained = node => {
    for (let parent = node.parentElement; parent && parent !== body; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      if (/(auto|scroll|hidden|clip)/.test(style.overflowX)) {
        const rect = parent.getBoundingClientRect();
        if (rect.right <= innerWidth + 1 && rect.left >= -1) return true;
      }
    }
    return false;
  };
  const main = document.querySelector('#main');
  const offenders = [];
  if (main) {
    for (const node of main.querySelectorAll('*')) {
      if (node.closest('.turn-rail-preview')) continue;
      const style = getComputedStyle(node);
      if (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity) === 0) continue;
      const rect = node.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) continue;
      if (rect.right <= innerWidth + 1.5 && rect.left >= -1.5) continue;
      if (contained(node)) continue;
      offenders.push({
        tag: node.tagName.toLowerCase(), id: node.id || '',
        className: String(node.className ?? '').slice(0, 80),
        left: Math.round(rect.left), right: Math.round(rect.right),
      });
      if (offenders.length >= 12) break;
    }
  }
  const region = selector => {
    const node = document.querySelector(selector);
    if (!node) return null;
    const style = getComputedStyle(node);
    const rect = node.getBoundingClientRect();
    return {
      visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0,
      left: +rect.left.toFixed(1), top: +rect.top.toFixed(1), right: +rect.right.toFixed(1), bottom: +rect.bottom.toFixed(1),
      width: +rect.width.toFixed(1), height: +rect.height.toFixed(1),
    };
  };
  const scrollers = [];
  for (const selector of ['.message.assistant pre', '.message.assistant .markdown-table', '.message.assistant table']) {
    const node = document.querySelector(selector);
    if (!node) continue;
    const style = getComputedStyle(node);
    scrollers.push({
      selector,
      overflowX: style.overflowX,
      scrollWidth: node.scrollWidth,
      clientWidth: node.clientWidth,
      scrolls: node.scrollWidth > node.clientWidth + 1,
      width: +node.getBoundingClientRect().width.toFixed(1),
    });
  }
  return {
    document_scroll_width: root.scrollWidth,
    body_scroll_width: body.scrollWidth,
    viewport_width: innerWidth,
    viewport_height: innerHeight,
    overflow_x: root.scrollWidth > innerWidth + 1 || body.scrollWidth > innerWidth + 1,
    offenders,
    regions: {
      composer_seat: region('#composer-seat'),
      composer_card: region('#composer-card'),
      message: region('#message'),
      send: region('#send'),
      conversation_viewport: region('#conversation-viewport'),
      conversation_header: region('#conversation-header'),
      entry_page: region('#entry-page'),
    },
    scrollers,
  };
});

const measureTargets = () => page.evaluate(minSize => {
  const accessibleName = node => {
    const aria = (node.getAttribute('aria-label') || '').trim();
    if (aria) return aria;
    const labelled = (node.getAttribute('aria-labelledby') || '').split(/\s+/).filter(Boolean)
      .map(id => document.getElementById(id)?.textContent?.trim() ?? '').join(' ').trim();
    if (labelled) return labelled;
    const text = (node.innerText || node.textContent || '').trim();
    if (text) return text.slice(0, 100);
    return (node.getAttribute('title') || node.getAttribute('alt') || '').trim();
  };
  const visible = node => {
    if (node.closest('[hidden]')) return false;
    const style = getComputedStyle(node);
    if (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity) === 0 || style.pointerEvents === 'none') return false;
    const rect = node.getBoundingClientRect();
    if (rect.width <= 0.5 || rect.height <= 0.5) return false;
    return rect.right > 0 && rect.left < innerWidth && rect.bottom > 0 && rect.top < innerHeight;
  };
  const selector = 'button, [role="button"], [role="tab"], [role="radio"], [role="menuitemradio"], a[href], select, textarea, input:not([type="hidden"])';
  const records = [];
  const violations = [];
  for (const node of document.querySelectorAll(selector)) {
    if (!visible(node)) continue;
    if (node.disabled || node.getAttribute('aria-disabled') === 'true') continue;
    const rect = node.getBoundingClientRect();
    const name = accessibleName(node);
    const record = {
      tag: node.tagName.toLowerCase(),
      id: node.id || '',
      className: String(node.className ?? '').split(/\s+/).slice(0, 2).join('.'),
      name: name.slice(0, 60),
      width: +rect.width.toFixed(1),
      height: +rect.height.toFixed(1),
    };
    records.push(record);
    if (!name) violations.push({ reason: 'missing-accessible-name', ...record });
    const inlineProseLink = node.tagName === 'A' && node.closest('.markdown');
    if (!inlineProseLink && (rect.width < minSize - 0.5 || rect.height < minSize - 0.5)) {
      violations.push({ reason: 'below-min-target-size', ...record });
    }
  }
  const composer = {};
  for (const [key, id] of Object.entries({ message: 'message', send: 'send', attachment: 'attachment-add', mode: 'mode-picker', permission: 'permission-picker', review: 'review-entry', model: 'model-picker' })) {
    const node = document.getElementById(id);
    if (!node) { composer[key] = null; continue; }
    const style = getComputedStyle(node);
    const rect = node.getBoundingClientRect();
    composer[key] = {
      visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0,
      width: +rect.width.toFixed(1), height: +rect.height.toFixed(1),
      left: +rect.left.toFixed(1), right: +rect.right.toFixed(1),
      name: accessibleName(node),
      disabled: !!node.disabled,
      tabIndex: node.tabIndex,
    };
  }
  return {
    count: records.length,
    min_width: records.length ? Math.min(...records.map(item => item.width)) : null,
    min_height: records.length ? Math.min(...records.map(item => item.height)) : null,
    violations,
    composer,
  };
}, CELL_MIN_TARGET);

const checkShortcutsDialog = async () => {
  await page.locator('#message').focus();
  await page.keyboard.press(shortcut('/'));
  const dialog = page.locator('.shortcuts-dialog, .menu').filter({ hasText: '快捷键列表' }).first();
  await dialog.waitFor({ state: 'visible', timeout: 10000 });
  const geometry = await dialog.evaluate(node => {
    const rect = node.getBoundingClientRect();
    return {
      left: +rect.left.toFixed(1), top: +rect.top.toFixed(1), right: +rect.right.toFixed(1), bottom: +rect.bottom.toFixed(1),
      width: +rect.width.toFixed(1), height: +rect.height.toFixed(1),
      viewport: { width: innerWidth, height: innerHeight },
      kbd: node.querySelectorAll('kbd').length,
      visible: rect.left >= -0.5 && rect.top >= -0.5 && rect.right <= innerWidth + 0.5 && rect.bottom <= innerHeight + 0.5,
    };
  });
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached', timeout: 5000 });
  const focus = await page.evaluate(() => {
    const node = document.activeElement;
    const rect = node?.getBoundingClientRect?.();
    return { tag: node?.tagName ?? null, id: node?.id ?? '', visible: !!rect && rect.width > 0 && rect.height > 0 };
  });
  return { geometry, focus };
};
const launch = async () => {
  app = await electron.launch(desktopLaunchOptions({
    root,
    profile,
    env: {
      ...process.env,
      HOME: userHome,
      USERPROFILE: userHome,
      LEVELER_HOME: home,
      LEVELER_CONFIG_DIR: undefined,
      LEVELER_BINARY: binary,
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
      ELECTRON_RUN_AS_NODE: undefined,
    },
  }));
  page = await app.firstWindow();
  page.setDefaultTimeout(25000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && !!document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus())?.state === 'connected', null, { timeout: 60000 });
};

const waitWarmupReply = async () => {
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('MATRIX_WARMUP_OK')), null, { timeout: 60000 });
  await page.waitForFunction(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return false;
    const snapshot = await window.desktop.snapshot(id);
    return !['running', 'waiting_user'].includes(snapshot.task_status);
  }, null, { timeout: 60000 });
};

let fatal = null;
try {
  await launch();
  evidence.electron = await app.evaluate(({ app: desktop }) => ({ name: desktop.getName(), version: desktop.getVersion(), platform: process.platform }));
  await app.evaluate(({ dialog }, folder) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, canonicalWorkspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(canonicalWorkspace));
  await page.locator('#message').fill('MATRIX_WARMUP_LONG');
  await page.waitForFunction(() => !document.querySelector('#send')?.disabled);
  await page.locator('#send').click();
  await page.waitForFunction(() => !!document.querySelector('.session-row[aria-selected="true"]'));
  await waitWarmupReply();

  let cellIndex = 0;
  for (const width of WIDTHS) {
    for (const theme of THEMES) {
      for (const zoom of ZOOMS) {
        cellIndex += 1;
        const key = `${width}-${theme}-z${String(zoom).replace('.', '_')}`;
        const failures = [];
        const record = {
          key,
          index: cellIndex,
          requested: { content_width: width, content_height: HEIGHT, theme, zoom },
          actual: null,
          resized: null,
          covered: null,
          checks: {},
          screenshot: null,
          passed: false,
          failures,
        };
        const captureCell = async () => {
          try {
            if (page && !page.isClosed()) record.screenshot = await captureMain(path.join(matrixDir, `${key}.png`));
          } catch (error) {
            failures.push(`screenshot failed: ${error.message}`);
          }
        };
        try {
          const { attempts, stable } = await applyCellViewport(width, HEIGHT, zoom);
          record.resized = attempts;
          const winState = stable.window;
          const pageState = stable.page;
          record.actual = {
            platform: winState.platform,
            content_width: winState.content_size[0],
            content_height: winState.content_size[1],
            css_width: pageState.innerWidth,
            css_height: pageState.innerHeight,
            expected_css_width: +(width / zoom).toFixed(2),
            zoom_factor: winState.zoom_factor,
            device_pixel_ratio: pageState.devicePixelRatio,
            theme: pageState.theme,
            work_area: winState.work_area,
            screen_size: winState.screen_size,
            display_scale_factor: winState.scale_factor,
          };
          const coveredWidth = Math.abs(winState.content_size[0] - width) <= 1;
          const coveredZoom = Math.abs(winState.zoom_factor - zoom) < 0.02;
          record.covered = coveredWidth && coveredZoom;
          if (!coveredWidth) {
            failures.push(`content width ${width} not achieved: window content is ${winState.content_size[0]}px (display work area ${winState.work_area.width}x${winState.work_area.height})`);
            evidence.uncovered.push({
              key,
              requested_width: width,
              achieved_content_width: winState.content_size[0],
              display_work_area: winState.work_area,
              reason: 'window manager clamped the BrowserWindow content width',
            });
          } else if (Math.abs(pageState.innerWidth - width / zoom) > 2.5) {
            failures.push(`effective CSS width ${pageState.innerWidth} does not match ${width}/${zoom}=${(width / zoom).toFixed(2)}`);
          }
          if (!coveredZoom) failures.push(`zoom factor ${zoom} not achieved: ${winState.zoom_factor}`);

          try {
            const themeResult = await setTheme(theme);
            record.checks.theme = themeResult;
            if (themeResult.applied.theme !== theme) failures.push(`theme ${theme} not applied: ${themeResult.applied.theme}`);
            if (!themeResult.escape_closed) failures.push('settings dialog did not close with Escape');
            if (themeResult.dialog_rect.left < -1 || themeResult.dialog_rect.right > themeResult.dialog_rect.viewport.width + 1) {
              failures.push('settings dialog overflows the viewport horizontally');
            }
          } catch (error) {
            failures.push(`theme/settings step failed: ${error.message}`);
          }

          const cellToken = `MATRIX_CELL_${String(cellIndex).padStart(2, '0')}_${theme.toUpperCase()}_Z${String(zoom).replace('.', '_')}`;
          try {
            const beforeAssistant = await page.locator('.message.assistant').count();
            const keyboard = await keyboardSend(cellToken);
            record.checks.keyboard = keyboard;
            if (keyboard.focusAfterType !== 'message') failures.push('message textarea did not keep keyboard focus');
            if (keyboard.inputValue !== cellToken) failures.push('keyboard typing did not reach the message input');
            if (!keyboard.reachedSend) failures.push('keyboard Tab did not reach the send button');
            if (keyboard.tabTrace.some(item => !item?.visible)) failures.push('keyboard Tab reached an invisible element');
            if (!keyboard.activation?.focused_is_send || keyboard.activeBeforeSend !== 'send') {
              failures.push(`send button did not really own focus at activation: "${keyboard.activeBeforeSend}"`);
            }
            if (keyboard.activation?.send_disabled) failures.push('send button was disabled at activation');
            record.checks.admission_after = await awaitCellReply(cellToken);
            const chat = await page.evaluate(({ token, before }) => {
              const replies = [...document.querySelectorAll('.message.assistant .markdown')].map(node => node.textContent);
              const composerError = document.querySelector('#composer-error');
              return {
                reply_received: replies.some(text => text.includes(`MATRIX_REPLY ${token}`)),
                warmup_long_present: replies.some(text => text.includes('MATRIX_WARMUP_OK')),
                assistant_count: document.querySelectorAll('.message.assistant').length,
                new_assistant: document.querySelectorAll('.message.assistant').length > before,
                status: document.querySelector('#conversation-status')?.textContent ?? '',
                composer_error: composerError && !composerError.hidden ? composerError.textContent : null,
              };
            }, { token: cellToken, before: beforeAssistant });
            record.checks.chat = chat;
            if (!chat.reply_received) failures.push('cell reply marker missing from the rendered chat');
            if (!chat.warmup_long_present) failures.push('long real chat content missing');
            if (!chat.new_assistant) failures.push('no new assistant message was rendered');
            if (chat.composer_error) failures.push(`composer error: ${chat.composer_error}`);
          } catch (error) {
            failures.push(`chat round-trip failed: ${error.message}`);
          }

          let overflow = null;
          try {
            overflow = await measureOverflow();
            record.checks.overflow = overflow;
            if (overflow.overflow_x) failures.push(`global horizontal overflow: document ${overflow.document_scroll_width}px > viewport ${overflow.viewport_width}px`);
            if (overflow.offenders.length) failures.push(`horizontal overflow offenders: ${overflow.offenders.map(item => `${item.tag}#${item.id}.${item.className}`).join(', ')}`);
            const { composer_seat: seat, composer_card: card, message, send, conversation_header: header } = overflow.regions;
            for (const [name, region] of [['composer-seat', seat], ['composer-card', card], ['message', message], ['send', send]]) {
              if (!region?.visible) { failures.push(`${name} is not visible`); continue; }
              if (region.left < -1 || region.right > overflow.viewport_width + 1) failures.push(`${name} leaves the viewport horizontally`);
            }
            if (message?.visible && message.width < 80) failures.push(`message input is too narrow: ${message.width}px`);
            if (seat?.visible && header?.visible && seat.top < header.bottom - 1) failures.push('composer overlaps the conversation header');
            const pre = overflow.scrollers.find(item => item.selector === '.message.assistant pre');
            const table = overflow.scrollers.find(item => item.selector === '.message.assistant .markdown-table')
              ?? overflow.scrollers.find(item => item.selector === '.message.assistant table');
            if (!pre) failures.push('assistant code block missing from chat');
            else if (!/(auto|scroll)/.test(pre.overflowX)) failures.push(`code block is not a local scroller: overflow-x ${pre.overflowX}`);
            if (!table) failures.push('assistant table missing from chat');
            else if (!/(auto|scroll)/.test(table.overflowX)) failures.push(`table is not a local scroller: overflow-x ${table.overflowX}`);
          } catch (error) {
            failures.push(`overflow measurement failed: ${error.message}`);
          }

          try {
            const targets = await measureTargets();
            record.checks.targets = targets;
            if (targets.violations.length) failures.push(`clickable target violations: ${JSON.stringify(targets.violations.slice(0, 6))}`);
            const { send: sendTarget, message: messageTarget } = targets.composer;
            if (!messageTarget?.visible) failures.push('composer message target missing');
            if (!sendTarget?.visible) failures.push('composer send target missing');
            else {
              if (sendTarget.name !== SEND_ACCESSIBLE_NAME) failures.push(`send accessible name is "${sendTarget.name}" (expected "${SEND_ACCESSIBLE_NAME}")`);
              if (sendTarget.width < CELL_MIN_TARGET - 0.5 || sendTarget.height < CELL_MIN_TARGET - 0.5) {
                failures.push(`send target ${sendTarget.width}x${sendTarget.height} below ${CELL_MIN_TARGET}px`);
              }
              if (overflow && (sendTarget.right > overflow.viewport_width + 1 || sendTarget.left < -1)) failures.push('send target leaves the viewport');
            }
            for (const [name, target] of Object.entries(targets.composer)) {
              if (target?.visible && !target.name) failures.push(`composer ${name} has no accessible name`);
            }
          } catch (error) {
            failures.push(`target measurement failed: ${error.message}`);
          }

          try {
            const shortcuts = await checkShortcutsDialog();
            record.checks.shortcuts_dialog = shortcuts;
            if (!shortcuts.geometry.visible) failures.push(`shortcuts dialog is clipped at ${shortcuts.geometry.viewport.width}x${shortcuts.geometry.viewport.height}`);
            if (shortcuts.geometry.kbd < 8) failures.push(`shortcuts dialog only shows ${shortcuts.geometry.kbd} key chords`);
            if (shortcuts.focus.id !== 'message' || !shortcuts.focus.visible) {
              failures.push(`focus after shortcut dialog Escape is "${shortcuts.focus.id}" (visible=${shortcuts.focus.visible})`);
            }
          } catch (error) {
            failures.push(`shortcuts dialog Escape/focus failed: ${error.message}`);
          }

          await captureCell();
        } catch (error) {
          failures.push(`cell exception: ${error.stack ?? error.message}`);
          await captureCell();
        }
        record.passed = failures.length === 0;
        if (!record.passed) evidence.failures.push({ key, failures: [...failures] });
        evidence.cells.push(record);
      }
    }
  }
    // Restore the normal desktop view before the read-only business smoke.
  try {
    await app.evaluate(({ BrowserWindow, screen }) => {
      const win = BrowserWindow.getAllWindows()[0];
      win.webContents.setZoomFactor(1);
      const area = screen.getPrimaryDisplay().workAreaSize;
      win.setContentSize(Math.min(1600, area.width), Math.min(1000, area.height));
    });
    await waitStable();
    if (await page.locator('dialog[open]').count()) await page.keyboard.press('Escape');
    if (await page.evaluate(() => document.body.classList.contains('sidebar-collapsed'))) {
      await page.keyboard.press(shortcut('b'));
      await page.waitForFunction(() => !document.body.classList.contains('sidebar-collapsed'), null, { timeout: 5000 }).catch(async () => {
        const toggle = page.locator('#leading-toggle');
        if (await toggle.count() && await toggle.isVisible()) await toggle.click();
      });
    }
    await page.waitForTimeout(200);
    try { await setTheme('light'); } catch (error) { smoke.theme_reset_error = error.message; }
  } catch (error) {
    smoke.setup_error = error.message;
  }

  const dismissOverlays = async () => {
    for (let attempt = 0; attempt < 3; attempt += 1) {
      if (!(await page.locator('dialog[open], .menu').count())) return;
      await page.keyboard.press('Escape');
      await page.waitForTimeout(150);
    }
  };

  const elementInfo = selector => page.evaluate(sel => {
    const node = document.querySelector(sel);
    if (!node) return { selector: sel, present: false };
    const style = getComputedStyle(node);
    const rect = node.getBoundingClientRect();
    const name = (node.getAttribute('aria-label') || node.innerText || node.getAttribute('title') || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    return {
      selector: sel,
      present: true,
      visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 1 && rect.height > 1,
      width: +rect.width.toFixed(1),
      height: +rect.height.toFixed(1),
      accessible_name: name,
      tabbable: !node.disabled && node.tabIndex >= 0,
      disabled: !!node.disabled,
    };
  }, selector);

  const tabWalk = async (startSelector, limit = 60) => {
    const trace = [];
    if (startSelector) await page.evaluate(selector => { document.querySelector(selector)?.focus(); }, startSelector);
    const startId = await page.evaluate(() => document.activeElement?.id ?? '');
    for (let index = 0; index < limit; index += 1) {
      await page.keyboard.press('Tab');
      const info = await page.evaluate(() => {
        const node = document.activeElement;
        if (!node || node === document.body) return null;
        const rect = node.getBoundingClientRect();
        return {
          id: node.id || '',
          tag: node.tagName,
          label: (node.getAttribute('aria-label') || node.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 40),
          visible: rect.width > 0 && rect.height > 0 && rect.right > 0 && rect.left < innerWidth && rect.bottom > 0 && rect.top < innerHeight,
        };
      });
      if (!info) break;
      trace.push(info);
      if (trace.length > 1 && startId && info.id === startId) break;
    }
    return trace;
  };

  // Natural keyboard reach from a nearby control: focus the start control,
  // then press Tab (or Shift+Tab) until the target id owns focus. The trace
  // is the real focus path, not a programmatic focus of the target.
  const keyboardReach = async (startSelector, targetId, { shift = false, limit = 8 } = {}) => {
    await page.evaluate(selector => { document.querySelector(selector)?.focus(); }, startSelector);
    const trace = [];
    for (let index = 0; index < limit; index += 1) {
      await page.keyboard.press(shift ? 'Shift+Tab' : 'Tab');
      const info = await page.evaluate(() => {
        const node = document.activeElement;
        if (!node || node === document.body) return null;
        const rect = node.getBoundingClientRect();
        return {
          id: node.id || '',
          tag: node.tagName,
          label: (node.getAttribute('aria-label') || node.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 40),
          visible: rect.width > 0 && rect.height > 0 && rect.right > 0 && rect.left < innerWidth && rect.bottom > 0 && rect.top < innerHeight,
        };
      });
      if (!info) break;
      trace.push(info);
      if (info.id === targetId) return { reached: true, start: startSelector, shift, steps: trace.length, trace };
    }
    return { reached: false, start: startSelector, shift, steps: trace.length, trace };
  };

  const expandSidebar = async () => {
    if (!(await page.evaluate(() => document.body.classList.contains('sidebar-collapsed')))) return;
    await page.keyboard.press(shortcut('b'));
    await page.waitForFunction(() => !document.body.classList.contains('sidebar-collapsed'), null, { timeout: 5000 }).catch(async () => {
      const toggle = page.locator('#leading-toggle');
      if (await toggle.count() && await toggle.isVisible()) await toggle.click();
    });
    await page.waitForTimeout(200);
  };

  const ensureSettingsOpen = async () => {
    if (!(await page.locator('#settings-dialog[open]').count())) {
      await page.keyboard.press(shortcut(','));
      await page.waitForSelector('#settings-dialog[open]', { timeout: 10000 });
    }
  };

  const smokeStep = async (name, fn) => {
    const entry = {};
    smoke.entries[name] = entry;
    try {
      await fn(entry);
    } catch (error) {
      entry.error = error.message;
      smoke.failures.push({ step: name, detail: error.stack ?? String(error) });
    }
  };

  await dismissOverlays();
  const tabOrder = await tabWalk('#new-session', 60);
  smoke.tab_order = tabOrder.map(item => ({ id: item.id, tag: item.tag, label: item.label, visible: item.visible }));

  await smokeStep('automation', async entry => {
    const nav = await elementInfo('#nav-automation');
    entry.entry = nav;
    assert.ok(nav.present && nav.visible, 'Automation entry must be visible');
    assert.ok(nav.accessible_name, 'Automation entry needs an accessible name');
    assert.equal(nav.tabbable, true, 'Automation entry must be keyboard focusable');
    entry.keyboard_reached = tabOrder.some(item => item.id === 'nav-automation');
    assert.equal(entry.keyboard_reached, true, 'Automation entry must be reachable with Tab');
    await page.locator('#nav-automation').click();
    await page.waitForSelector('#entry-page:not([hidden]) .schedule-status', { timeout: 15000 });
    await page.waitForFunction(() => !document.querySelector('.schedule-status')?.innerText.includes('正在读取后台调度状态'), null, { timeout: 15000 });
    entry.status_text = (await page.locator('.schedule-status').innerText()).replace(/\s+/g, ' ');
    entry.page_text = (await page.locator('#entry-page').innerText()).replace(/\s+/g, ' ').slice(0, 200);
    entry.screenshot = await captureMain(path.join(smokeDir, 'automation.png'));
    await page.locator('#nav-automation').click();
    await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true, null, { timeout: 10000 });
    entry.closed_after_second_click = true;
  });

  await smokeStep('bot', async entry => {
    const botInfo = await page.evaluate(() => {
      const describe = node => {
        const style = getComputedStyle(node);
        const rect = node.getBoundingClientRect();
        return {
          id: node.id || '',
          text: (node.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 60),
          aria: (node.getAttribute('aria-label') || '').trim(),
          tooltip: (node.getAttribute('data-tooltip') || '').trim(),
          visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 1 && rect.height > 1,
          tabbable: !node.disabled && node.tabIndex >= 0,
          disabled: !!node.disabled,
        };
      };
      const section = document.querySelector('.bot-sections');
      return {
        section_present: !!section,
        section_visible: !!section && !section.hidden && getComputedStyle(section).display !== 'none' && section.getBoundingClientRect().height > 0,
        buttons: [...document.querySelectorAll('#sidebar .bot-sections button, #sidebar #nav-bots')].map(describe),
      };
    });
    entry.entries = botInfo;
    const visibleButtons = botInfo.buttons.filter(item => item.visible);
    assert.ok(botInfo.section_present && botInfo.section_visible, 'Bot sidebar section must be visible');
    assert.ok(visibleButtons.length > 0, 'Bot section must expose at least one visible entry');
    const named = visibleButtons.find(item => /bot|智能体|机器人/i.test(`${item.aria} ${item.text} ${item.tooltip}`))
      ?? visibleButtons.find(item => (item.aria || item.text).trim());
    assert.ok(named, `Bot entry needs an accessible name: ${JSON.stringify(visibleButtons)}`);
    assert.ok((named.aria || named.text).trim(), 'Bot entry needs an accessible name');
    assert.ok(visibleButtons.some(item => item.tabbable), 'Bot entry must be keyboard focusable');
    entry.entry = named;
    entry.keyboard_reached = visibleButtons.some(item => item.id && tabOrder.some(tab => tab.id === item.id));
    assert.equal(entry.keyboard_reached, true, 'Bot entry must be reachable with Tab');
    let menuItems = [];
    let pageReached = false;
    const addButton = page.locator('#bot-add');
    if (await addButton.count() && await addButton.isVisible()) {
      await addButton.click();
      try {
        await page.locator('.menu').first().waitFor({ state: 'visible', timeout: 4000 });
        menuItems = await page.locator('.menu .menu-item').allInnerTexts();
        entry.menu_items = menuItems;
        entry.menu_screenshot = await captureMain(path.join(smokeDir, 'bot-entry-menu.png'));
        const manageText = menuItems.find(text => /管理|全部|查看|列表/i.test(text) && !/新建|创建|添加/.test(text));
        if (manageText) {
          await page.locator('.menu .menu-item').filter({ hasText: manageText }).first().click();
          await page.waitForTimeout(600);
          const reached = await page.evaluate(() => {
            const pageNode = document.querySelector('#entry-page');
            const dialog = document.querySelector('dialog[open]');
            return {
              entry_page: !!pageNode && !pageNode.hidden && pageNode.getBoundingClientRect().height > 0,
              dialog: !!dialog,
              text: (pageNode && !pageNode.hidden ? pageNode.innerText : dialog?.innerText ?? '').trim().replace(/\s+/g, ' ').slice(0, 200),
            };
          });
          pageReached = reached.entry_page || reached.dialog;
          entry.page = reached;
        }
      } catch (error) {
        entry.menu_error = error.message;
      }
    }
    entry.page_reached = pageReached;
    entry.screenshot = await captureMain(path.join(smokeDir, 'bot.png'));
    await dismissOverlays();
  });
  await dismissOverlays();
  await smokeStep('review', async entry => {
    if (await page.locator('#entry-page:not([hidden])').count()) {
      const selectedRow = page.locator('.session-row[aria-selected="true"]');
      if (await selectedRow.count()) await selectedRow.click();
      await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true, null, { timeout: 5000 }).catch(() => {});
    }
    const info = await elementInfo('#review-entry');
    entry.entry = info;
    assert.ok(info.present && info.visible, 'Review entry must be visible');
    assert.equal(info.accessible_name, '发起审查');
    assert.equal(info.tabbable, true, 'Review entry must be keyboard focusable');
    // The 60-step walk from #new-session ends inside the transcript (message
    // branch actions) before reaching the composer. Reach the review entry
    // with natural Tab / Shift+Tab from the nearby composer controls.
    const forward = await keyboardReach('#message', 'review-entry', { limit: 8 });
    const backward = await keyboardReach('#model-picker', 'review-entry', { shift: true, limit: 4 });
    entry.keyboard_reach = { forward, backward };
    assert.equal(forward.reached, true, `review entry must be reachable with Tab from #message: ${JSON.stringify(forward.trace)}`);
    assert.equal(backward.reached, true, `review entry must be reachable with Shift+Tab from #model-picker: ${JSON.stringify(backward.trace)}`);
    assert.ok(forward.trace.every(item => item.visible), 'the Tab path to the review entry stays visible');
    assert.ok(backward.trace.every(item => item.visible), 'the Shift+Tab path to the review entry stays visible');
    entry.keyboard_reached = forward.reached && backward.reached;
    await page.locator('#review-entry').click();
    await page.waitForSelector('#review-dialog', { timeout: 10000 });
    entry.dialog_title = await page.locator('#review-dialog h2').first().innerText();
    entry.screenshot = await captureMain(path.join(smokeDir, 'review.png'));
    const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
    const snapshot = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
    entry.submitted_reviews = (snapshot.reviews ?? []).length;
    assert.equal(entry.submitted_reviews, 0, 'opening the review dialog must not submit a review');
    await page.locator('#review-dialog button[aria-label="关闭审查对话框"]').click();
    await page.waitForFunction(() => !document.querySelector('#review-dialog'), null, { timeout: 10000 });
    entry.closed = true;
  });

  await dismissOverlays();
  await smokeStep('mcp', async entry => {
    await ensureSettingsOpen();
    const navButton = page.locator('#settings-nav-list button').filter({ hasText: 'MCP 服务' });
    entry.entry = await navButton.evaluate(node => {
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node);
      return {
        visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 1 && rect.height > 1,
        accessible_name: (node.getAttribute('aria-label') || node.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 80),
        tabbable: !node.disabled && node.tabIndex >= 0,
      };
    });
    assert.ok(entry.entry.visible, 'MCP settings entry must be visible');
    assert.match(entry.entry.accessible_name, /MCP/);
    assert.equal(entry.entry.tabbable, true);
    const settingsTabs = await tabWalk('#settings-nav-list [aria-current="page"]', 30);
    entry.keyboard_tabs = settingsTabs.map(item => item.label).filter(Boolean);
    assert.ok(settingsTabs.some(item => item.label.includes('MCP 服务')), 'MCP settings section must be keyboard reachable');
    assert.ok(settingsTabs.some(item => item.label.includes('Agent 与技能')), 'Skills settings section must be keyboard reachable');
    await navButton.click();
    await page.waitForSelector('#settings-content[data-section="mcp"]', { timeout: 10000 });
    await page.waitForTimeout(600);
    entry.section_text = (await page.locator('#settings-content').innerText()).replace(/\s+/g, ' ').slice(0, 300);
    entry.screenshot = await captureMain(path.join(smokeDir, 'mcp.png'));
  });

  await smokeStep('skills', async entry => {
    await ensureSettingsOpen();
    const presetsButton = page.locator('#settings-nav-list button').filter({ hasText: 'Agent 与技能' });
    entry.entry = await presetsButton.evaluate(node => {
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node);
      return {
        visible: !node.hidden && style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 1 && rect.height > 1,
        accessible_name: (node.getAttribute('aria-label') || node.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 80),
        tabbable: !node.disabled && node.tabIndex >= 0,
      };
    });
    assert.ok(entry.entry.visible, 'Skills settings entry must be visible');
    assert.equal(entry.entry.tabbable, true);
    await presetsButton.click();
    await page.waitForSelector('#settings-content[data-section="presets"]', { timeout: 10000 });
    await page.waitForTimeout(400);
    entry.tabs = await page.locator('#settings-content [role="tab"]').allInnerTexts();
    const readTabFocus = () => page.evaluate(() => {
      const node = document.activeElement;
      return {
        text: (node?.innerText || '').trim().replace(/\s+/g, ' '),
        role: node?.getAttribute?.('role') || '',
        selected: node?.getAttribute?.('aria-selected') === 'true',
        tabIndex: node?.tabIndex ?? null,
      };
    });
    // Roving tabindex: only the selected tab is in the tab sequence; an
    // unselected tab (including 技能 until it is activated) is -1 by design.
    const roving = await page.evaluate(() => [...document.querySelectorAll('#settings-content [role="tab"]')].map(node => ({
      text: (node.innerText || '').trim().replace(/\s+/g, ' '),
      selected: node.getAttribute('aria-selected') === 'true',
      tabIndex: node.tabIndex,
    })));
    entry.roving = roving;
    const selectedTabs = roving.filter(item => item.selected);
    assert.equal(selectedTabs.length, 1, `exactly one tab is selected: ${JSON.stringify(roving)}`);
    assert.equal(selectedTabs[0].tabIndex, 0, 'the selected tab is the single tab stop');
    assert.ok(roving.every(item => item.selected ? item.tabIndex === 0 : item.tabIndex === -1),
      `unselected tabs must use roving tabindex -1: ${JSON.stringify(roving)}`);
    const skillsIndex = roving.findIndex(item => item.text === '技能');
    assert.ok(skillsIndex >= 0, `Skills tab missing from ${JSON.stringify(roving)}`);
    entry.skills_tab = { accessible_name: roving[skillsIndex].text, tabIndex: roving[skillsIndex].tabIndex, selected: roving[skillsIndex].selected };
    // Activate 技能 with the arrow keys from the currently active tab and
    // verify both activation and focus.
    await page.locator('#settings-content [role="tab"][aria-selected="true"]').first().focus();
    const startIndex = roving.findIndex(item => item.selected);
    const presses = (skillsIndex - startIndex + roving.length) % roving.length;
    const arrowTrace = [];
    if (presses === 0) {
      await page.keyboard.press('ArrowRight');
      await page.waitForTimeout(180);
      arrowTrace.push(await readTabFocus());
      await page.keyboard.press('ArrowLeft');
      await page.waitForTimeout(180);
      arrowTrace.push(await readTabFocus());
    } else {
      for (let step = 0; step < presses; step += 1) {
        await page.keyboard.press('ArrowRight');
        await page.waitForTimeout(180);
        arrowTrace.push(await readTabFocus());
      }
    }
    entry.arrow_trace = arrowTrace;
    const focusedSkills = await readTabFocus();
    assert.equal(focusedSkills.text, '技能', `arrow keys must focus the Skills tab: ${JSON.stringify(arrowTrace)}`);
    assert.equal(focusedSkills.role, 'tab', 'the Skills tab owns keyboard focus');
    assert.equal(focusedSkills.selected, true, 'arrow keys must activate the focused Skills tab');
    assert.equal(focusedSkills.tabIndex, 0, 'the activated tab becomes the single roving tab stop');
    const afterRoving = await page.evaluate(() => [...document.querySelectorAll('#settings-content [role="tab"]')].map(node => ({
      text: (node.innerText || '').trim().replace(/\s+/g, ' '),
      selected: node.getAttribute('aria-selected') === 'true',
      tabIndex: node.tabIndex,
    })));
    entry.after_roving = afterRoving;
    assert.ok(afterRoving.every(item => item.selected ? item.tabIndex === 0 : item.tabIndex === -1),
      `roving tabindex must follow the activated Skills tab: ${JSON.stringify(afterRoving)}`);
    await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('技能'), null, { timeout: 10000 });
    await page.waitForTimeout(900);
    entry.skill_cards = await page.locator('.skill-card').count();
    entry.section_text = (await page.locator('#settings-content').innerText()).replace(/\s+/g, ' ').slice(0, 300);
    entry.screenshot = await captureMain(path.join(smokeDir, 'skills.png'));
  });

  await smokeStep('computer_use', async entry => {
    // Presentation acceptance only. Computer Use has no separate settings
    // page, so no entry is invented there. An isolated, targeted Electron
    // fixture (synthetic JSONL bridge, like conversation-architecture)
    // projects one computer_observe availability tool result into the real
    // renderer; the tool card and inspector are exercised with the keyboard.
    // The fixture never asks the OS for accessibility, screen recording,
    // personal apps or the user's screen, and no real interface changes.
    // Real Computer Use operation stays with E20.
    entry.scope = 'presentation acceptance of a projected computer_observe availability tool result in the real renderer through an isolated synthetic JSONL fixture; no OS control permissions, personal apps or screen content were requested; E20 real computer operation is separate';
    entry.presentation_only = true;
    entry.e20_real_operation = false;
    await dismissOverlays();
    const bridgeDir = path.join(temporary, 'computer-use-bridge');
    const bridgeProfile = path.join(temporary, 'computer-use-profile');
    const bridgeHome = path.join(temporary, 'computer-use-home');
    await mkdir(bridgeDir, { recursive: true });
    await mkdir(bridgeProfile, { recursive: true });
    await mkdir(bridgeHome, { recursive: true });
    const wrapper = path.join(bridgeDir, 'bridge');
    const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
    await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/computer-use-availability.cjs'))}\n`);
    await chmod(wrapper, 0o700);
    const cuApp = await electron.launch(desktopLaunchOptions({
      root,
      profile: bridgeProfile,
      env: {
        ...process.env,
        HOME: userHome,
        USERPROFILE: userHome,
        LEVELER_HOME: bridgeHome,
        LEVELER_CONFIG_DIR: undefined,
        LEVELER_BINARY: wrapper,
        LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
        ELECTRON_RUN_AS_NODE: undefined,
      },
    }));
    try {
      const cuPage = await cuApp.firstWindow();
      cuPage.setDefaultTimeout(20000);
      const cuErrors = [];
      cuPage.on('pageerror', error => cuErrors.push(error.message));
      await cuPage.waitForFunction(() => window.desktop && !!document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
      await cuPage.waitForFunction(async () => (await window.desktop.connectionStatus())?.state === 'connected', null, { timeout: 60000 });
      await cuApp.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1240, 900));
      await cuPage.waitForFunction(() => document.querySelector('.session-row[data-session-id="computer-use-availability"]'));
      await cuPage.locator('.session-row[data-session-id="computer-use-availability"]').click();
      const row = cuPage.locator('.tool-row[data-tool-id="cu-observe-1"]');
      const groupSummary = cuPage.locator('.execution-group .execution-summary').first();
      await cuPage.waitForFunction(() => {
        return !!document.querySelector('.tool-row[data-tool-id="cu-observe-1"]')
          || !!document.querySelector('.execution-group .execution-summary');
      }, null, { timeout: 15000 });
      if (!(await row.isVisible().catch(() => false)) && await groupSummary.count()) {
        await groupSummary.focus();
        await cuPage.keyboard.press('Enter');
      }
      await row.waitFor({ state: 'visible', timeout: 15000 });
      const summary = row.locator('summary.tool-summary');
      const details = row.locator('.tool-details');
      await summary.waitFor({ state: 'visible', timeout: 10000 });
      const summaryInfo = await summary.evaluate(node => ({
        text: (node.innerText || '').trim().replace(/\s+/g, ' '),
        aria: (node.getAttribute('aria-label') || '').trim(),
        height: +node.getBoundingClientRect().height.toFixed(1),
        clips: node.scrollWidth <= node.clientWidth + 1,
      }));
      entry.tool_summary = summaryInfo;
      assert.ok(summaryInfo.text.includes('检查电脑操作权限'), `computer_observe availability label missing: ${JSON.stringify(summaryInfo)}`);
      assert.equal(summaryInfo.clips, true, 'the tool summary clips its text without horizontal overflow');
      await summary.focus();
      assert.equal(await summary.evaluate(node => document.activeElement === node), true, 'the tool summary takes keyboard focus');
      await cuPage.keyboard.press('Enter');
      await details.waitFor({ state: 'visible', timeout: 5000 });
      entry.keyboard_expand = await row.evaluate(node => ({
        open: node.open,
        expanded: node.querySelector('summary.tool-summary')?.getAttribute('aria-expanded') ?? null,
        focus_stays: document.activeElement === node.querySelector('summary.tool-summary'),
      }));
      assert.equal(entry.keyboard_expand.open, true, 'Enter on the tool summary expands its details');
      const detailText = (await details.innerText()).replace(/\s+/g, ' ');
      entry.detail_text = detailText.slice(0, 300);
      assert.ok(!detailText.includes('COMPUTER_OBSERVE_AVAILABILITY_FIXTURE'), 'the non-JSON result must stay out of the inline tool details');
      const inspect = details.locator('.tool-inspect');
      await inspect.waitFor({ state: 'visible', timeout: 5000 });
      const inspectButton = await inspect.evaluate(node => {
        const aria = (node.getAttribute('aria-label') || '').trim();
        const title = (node.getAttribute('title') || '').trim();
        const text = (node.innerText || '').trim().replace(/\s+/g, ' ');
        return { tag: node.tagName.toLowerCase(), text, aria, title, name: aria || text || title };
      });
      entry.inspect_button = inspectButton;
      assert.equal(inspectButton.tag, 'button', 'viewing the output is offered by a real button');
      assert.ok(inspectButton.name.includes('查看输出与详情'), `the output/details button needs its visible name: ${JSON.stringify(inspectButton)}`);
      await inspect.focus();
      assert.equal(await inspect.evaluate(node => document.activeElement === node), true, 'the output/details button takes keyboard focus');
      await cuPage.keyboard.press('Enter');
      const inspector = cuPage.locator('dialog.tool-inspector');
      await inspector.waitFor({ state: 'visible', timeout: 5000 });
      entry.inspector = await inspector.evaluate(node => {
        const text = (node.innerText || '').replace(/\s+/g, ' ');
        let label = (node.getAttribute('aria-label') || '').trim();
        if (!label) {
          label = (node.getAttribute('aria-labelledby') || '').split(/\s+/).filter(Boolean)
            .map(id => document.getElementById(id)?.textContent?.trim() || '').filter(Boolean).join(' ');
        }
        if (!label) label = (node.querySelector('h1,h2,h3,h4')?.textContent || '').trim();
        return {
          tag: node.tagName.toLowerCase(),
          role: node.getAttribute('role') || (node.tagName.toLowerCase() === 'dialog' ? 'dialog' : ''),
          open: node.hasAttribute('open'),
          label: label.replace(/\s+/g, ' '),
          independent: !node.closest('details.tool-row'),
          focused_inside: node.contains(document.activeElement),
          text: text.slice(0, 600),
          has_tool_identity: text.includes('computer_observe'),
          has_call_id: text.includes('cu-observe-1'),
          has_action: text.includes('"action"') && text.includes('availability'),
          has_fixture_marker: text.includes('COMPUTER_OBSERVE_AVAILABILITY_FIXTURE'),
        };
      });
      assert.equal(entry.inspector.tag, 'dialog', 'the tool inspector is a dialog element');
      assert.equal(entry.inspector.role, 'dialog', 'the tool inspector exposes dialog semantics');
      assert.equal(entry.inspector.open, true, 'the tool inspector dialog is open');
      assert.ok(entry.inspector.label.length > 0, 'the tool inspector dialog has an accessible name');
      assert.equal(entry.inspector.independent, true, 'the tool inspector is an independent dialog');
      assert.equal(entry.inspector.focused_inside, true, 'the inspector dialog takes keyboard focus');
      assert.equal(entry.inspector.has_tool_identity, true, 'the inspector identifies the computer_observe tool');
      assert.equal(entry.inspector.has_call_id, true, 'the inspector keeps the real call ID cu-observe-1');
      assert.equal(entry.inspector.has_action, true, 'the inspector shows the computer_observe availability arguments');
      assert.equal(entry.inspector.has_fixture_marker, true, 'the inspector shows the projected availability result');
      const shot = path.join(smokeDir, 'computer-use-presentation.png');
      await cuPage.screenshot({ path: shot });
      entry.screenshot = path.relative(output, shot);
      await cuPage.keyboard.press('Escape');
      await inspector.waitFor({ state: 'hidden', timeout: 5000 });
      assert.equal(await inspect.evaluate(node => document.activeElement === node), true, 'Escape from the inspector returns focus to its trigger');
      await summary.focus();
      await cuPage.keyboard.press('Enter');
      entry.keyboard_collapse = await row.evaluate(node => ({
        open: node.open,
        expanded: node.querySelector('summary.tool-summary')?.getAttribute('aria-expanded') ?? null,
      }));
      assert.equal(entry.keyboard_collapse.open, false, 'Enter on the tool summary collapses its details again');
      entry.page_errors = cuErrors;
      assert.deepEqual(cuErrors, []);
    } finally {
      await Promise.race([
        cuApp.evaluate(({ app: desktop }) => desktop.exit(0)).catch(() => {}),
        new Promise(resolve => setTimeout(resolve, 5000)),
      ]);
      await cuApp.close().catch(() => {});
    }
  });

  await dismissOverlays();
  if (skipMindspace) {
    smoke.entries.mindspace = { paused: true, verified: false, reason: 'LEVELER_SKIP_MINDSPACE=1' };
  } else {
    await smokeStep('mindspace', async entry => {
      if (await page.locator('#settings-dialog[open]').count()) {
        await page.locator('#settings-close').click();
        await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'), null, { timeout: 5000 });
      }
      await expandSidebar();
      const nav = await elementInfo('#nav-knowledge');
      entry.entry = nav;
      assert.ok(nav.present && nav.visible, 'MindSpace entry must be visible');
      assert.ok(nav.accessible_name, 'MindSpace entry needs an accessible name');
      assert.equal(nav.tabbable, true, 'MindSpace entry must be keyboard focusable');
      entry.keyboard_reached = tabOrder.some(item => item.id === 'nav-knowledge');
      assert.equal(entry.keyboard_reached, true, 'MindSpace entry must be reachable with Tab');
      const opened = app.waitForEvent('window');
      opened.catch(() => {});
      await page.locator('#nav-knowledge').click();
      const mindspace = await opened;
      mindspace.setDefaultTimeout(15000);
      mindspace.on('pageerror', error => errors.push(`mindspace: ${error.message}`));
      await mindspace.waitForSelector('.ms-shell', { timeout: 15000 });
      await mindspace.waitForTimeout(600);
      entry.page_title = await mindspace.title();
      entry.page_state = await mindspace.evaluate(() => ({
        setup: !!document.querySelector('.ms-setup'),
        space_name: document.querySelector('.ms-space-name')?.textContent?.trim() ?? null,
        crumb: document.querySelector('.ms-crumb')?.textContent?.trim() ?? null,
      }));
      await mindspace.screenshot({ path: path.join(smokeDir, 'mindspace.png'), scale: 'css' });
      entry.screenshot = path.relative(output, path.join(smokeDir, 'mindspace.png'));
      await mindspace.close().catch(() => {});
    });
  }
} catch (error) {
  fatal = error.stack ?? String(error);
} finally {
  if (app) {
    await Promise.race([
      app.evaluate(({ app: desktop }) => desktop.exit(0)).catch(() => {}),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
    await app.close().catch(() => {});
  }
  await new Promise(resolve => provider.close(resolve));
}
evidence.fatal = fatal;
const failedCells = evidence.cells.filter(cell => !cell.passed).length;
evidence.summary = {
  requested_cells: WIDTHS.length * THEMES.length * ZOOMS.length,
  attempted_cells: evidence.cells.length,
  passed_cells: evidence.cells.length - failedCells,
  failed_cells: failedCells,
  uncovered_cells: evidence.uncovered.length,
  cell_failures: evidence.failures.length,
  smoke_failures: smoke.failures.length,
  provider_calls: providerCalls,
  page_errors: errors.length,
  fatal: fatal ? String(fatal).split('\n')[0] : null,
  partial: skipMindspace,
  passed: !fatal && failedCells === 0 && evidence.uncovered.length === 0 && smoke.failures.length === 0 && !smoke.setup_error && errors.length === 0 && !skipMindspace,
};
evidence.smoke = smoke;
evidence.page_errors = errors;
await writeFile(path.join(output, 'desktop-matrix-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
console.log(JSON.stringify({
  summary: evidence.summary,
  failures: evidence.failures,
  uncovered: evidence.uncovered,
  smoke_failures: smoke.failures,
  page_errors: errors.slice(0, 10),
}, null, 2));
process.exitCode = evidence.summary.passed ? 0 : 1;
