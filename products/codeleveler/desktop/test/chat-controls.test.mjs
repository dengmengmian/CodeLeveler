/* global window, document, innerWidth, innerHeight, requestAnimationFrame */
// Real Electron renderer with a synthetic JSONL peer. These assert observable
// layout and scroll behaviour for the shared conversation controls.
import test from 'node:test';
import assert from 'node:assert/strict';
import { _electron as electron } from 'playwright';
import { mkdtemp, writeFile, chmod, rm } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const fixture = path.resolve(fileURLToPath(new URL('./fixtures/chat-controls.cjs', import.meta.url)));

async function launch() {
  const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-chat-controls-'));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  const wrapper = path.join(temporary, process.platform === 'win32' ? 'bridge.cmd' : 'bridge');
  if (process.platform === 'win32') {
    await writeFile(wrapper, `@echo off\r\n"${process.execPath}" "${fixture}" %*\r\n`, { mode: 0o700 });
  } else {
    await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} "$@"\n`, { mode: 0o700 });
  }
  await chmod(wrapper, 0o700);
  const app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_BINARY: wrapper, LEVELER_HOME: temporary },
  });
  const page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForSelector('.session-row');
  const resize = async (width, height) => {
    // The window manager clamps a real BrowserWindow to the display's work
    // area. Resolve the achievable content size from the actual work area and
    // frame instead of assuming the request is always honored (a 900px request
    // on an 888px work area otherwise waits forever).
    const limits = await app.evaluate(({ BrowserWindow, screen }) => {
      const win = BrowserWindow.getAllWindows()[0];
      const area = screen.getPrimaryDisplay().workAreaSize;
      const bounds = win.getBounds();
      const content = win.getContentBounds();
      return {
        width: Math.max(1, area.width - (bounds.width - content.width)),
        height: Math.max(1, area.height - (bounds.height - content.height)),
      };
    });
    const target = { width: Math.min(width, limits.width), height: Math.min(height, limits.height) };
    await app.evaluate(({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0].setContentSize(size.width, size.height), target);
    await page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, target);
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    return target;
  };
  const open = async id => {
    await page.evaluate(id => document.querySelector(`.session-row[data-session-id="${id}"]`).click(), id);
    await page.waitForFunction(id => document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId === id, id);
    await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  };
  const close = async () => {
    try { await app.evaluate(({ app }) => app.exit(0)); } catch {}
    try { await app.close(); } catch {}
    await rm(temporary, { recursive: true, force: true });
  };
  return { app, page, errors, resize, open, close };
}

test('the cancelled turn divider never crosses the user message actions', { timeout: 30000 }, async () => {
  const session = await launch();
  try {
    await session.resize(1240, 900);
    await session.open('short-cancel');
    const boxes = await session.page.evaluate(() => {
      const rect = selector => {
        const node = document.querySelector(selector);
        if (!node) return null;
        const box = node.getBoundingClientRect();
        return { top: box.top, bottom: box.bottom, left: box.left, right: box.right };
      };
      return {
        bubble: rect('.message.user .bubble'),
        actions: rect('.message.user .message-actions'),
        receipt: rect('.message.user + .turn-receipt'),
      };
    });
    assert.ok(boxes.actions && boxes.receipt, 'user actions and cancelled receipt must render');
    assert.ok(boxes.bubble.bottom <= boxes.actions.top, 'actions sit below the bubble');
    assert.ok(boxes.actions.bottom <= boxes.receipt.top,
      `receipt top ${boxes.receipt.top} overlaps actions bottom ${boxes.actions.bottom}`);
    assert.deepEqual(session.errors, []);
  } finally {
    await session.close();
  }
});

test('the scroll-to-bottom control follows actual overflow across scroll, resize and click', { timeout: 30000 }, async () => {
  const session = await launch();
  const { page } = session;
  const state = () => page.evaluate(() => {
    const scroller = document.querySelector('#conversation-scroll');
    return {
      hidden: document.querySelector('#scroll-bottom').hidden,
      scrollTop: scroller.scrollTop,
      scrollHeight: scroller.scrollHeight,
      clientHeight: scroller.clientHeight,
      distance: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
    };
  });
  const waitForButton = hidden => page.waitForFunction(
    expected => document.querySelector('#scroll-bottom').hidden === expected, hidden, { timeout: 3000 });

  try {
    await session.resize(1240, 900);
    await session.open('medium');
    let current = await state();
    assert.equal(current.distance, 0, 'the fixture fits the tall window');
    assert.equal(current.hidden, true, 'a conversation whose content fits hides the control');

    await session.resize(1240, 520);
    await waitForButton(false);
    current = await state();
    assert.ok(current.scrollHeight > current.clientHeight, 'the same conversation overflows the short window');
    await page.evaluate(() => { document.querySelector('#conversation-scroll').scrollTop = 0; });
    await waitForButton(false);

    await session.resize(1240, 900);
    await waitForButton(true);
    current = await state();
    assert.equal(current.distance, 0, 'growing the window removes the overflow');

    await session.resize(1240, 520);
    await waitForButton(false);
    const maxScroll = (await state()).scrollHeight - (await state()).clientHeight;
    assert.ok(maxScroll > 160, `fixture must overflow beyond the 160px threshold (maxScroll ${maxScroll})`);
    const nearBottom = maxScroll - 100;
    await page.evaluate(top => { document.querySelector('#conversation-scroll').scrollTop = top; }, nearBottom);
    await page.waitForFunction(top => document.querySelector('#conversation-scroll').scrollTop === top, nearBottom);
    await waitForButton(true);
    current = await state();
    assert.equal(current.distance, 100);
    assert.equal(current.hidden, true, 'within 100px of the bottom hides the control');

    const farFromBottom = maxScroll - 200;
    await page.evaluate(top => { document.querySelector('#conversation-scroll').scrollTop = top; }, farFromBottom);
    await page.waitForFunction(top => document.querySelector('#conversation-scroll').scrollTop === top, farFromBottom);
    await waitForButton(false);
    current = await state();
    assert.equal(current.distance, 200);
    assert.equal(current.hidden, false, 'more than 160px from the bottom keeps the control visible');

    await page.locator('#scroll-bottom').click();
    await page.waitForFunction(() => {
      const scroller = document.querySelector('#conversation-scroll');
      return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 1;
    });
    await waitForButton(true);
    current = await state();
    assert.ok(current.distance <= 1, `clicking reaches the real bottom (distance ${current.distance})`);
    assert.equal(current.hidden, true, 'reaching the bottom hides the control');
    assert.deepEqual(session.errors, []);
  } finally {
    await session.close();
  }
});

test('the turn rail sits at the left edge, tracks the current turn on scroll and click without rebuilding', { timeout: 30000 }, async () => {
  const session = await launch();
  const { page } = session;
  try {
    await session.resize(1240, 900);
    await session.open('short-cancel');
    assert.equal(await page.locator('#turn-rail').getAttribute('hidden'), '', 'a single-turn session hides the rail');
    await session.open('rail');
    await page.waitForSelector('#turn-rail:not([hidden]) .turn-rail-dot');
    await page.waitForFunction(() => document.querySelectorAll('#turn-rail .turn-rail-dot').length === 3);
    await page.evaluate(() => { document.querySelector('#conversation-scroll').scrollTop = 0; });
    await page.waitForFunction(() => document.querySelectorAll('#turn-rail .turn-rail-dot')[0].getAttribute('aria-current') === 'true');
    await page.waitForFunction(() => {
      const dots = document.querySelectorAll('#turn-rail .turn-rail-dot');
      return parseFloat(window.getComputedStyle(dots[0], '::before').width)
        > parseFloat(window.getComputedStyle(dots[1], '::before').width);
    });
    const rail = await page.evaluate(() => {
      const rect = selector => {
        const node = document.querySelector(selector);
        if (!node) return null;
        const box = node.getBoundingClientRect();
        return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height };
      };
      const dots = [...document.querySelectorAll('#turn-rail .turn-rail-dot')];
      const line = node => {
        const style = window.getComputedStyle(node, '::before');
        return { width: parseFloat(style.width), height: parseFloat(style.height), background: style.backgroundColor };
      };
      return {
        rail: rect('#turn-rail'),
        viewport: rect('#conversation-viewport'),
        conversation: rect('#conversation'),
        active: dots.findIndex(dot => dot.getAttribute('aria-current') === 'true'),
        count: dots.length,
        activeLine: line(dots[0]),
        inactiveLine: line(dots[1]),
        preview: rect('#turn-rail .turn-rail-preview'),
      };
    });
    assert.ok(rail.rail && rail.viewport && rail.conversation, 'rail, viewport and conversation must render');
    assert.ok(rail.count === 3, 'the rail exposes one marker per user turn');
    const railCenter = (rail.rail.top + rail.rail.bottom) / 2;
    const viewportCenter = (rail.viewport.top + rail.viewport.bottom) / 2;
    assert.ok(Math.abs(railCenter - viewportCenter) <= 2, `rail is vertically centered (rail ${railCenter}, viewport ${viewportCenter})`);
    assert.ok(rail.rail.left >= rail.viewport.left && rail.rail.left - rail.viewport.left <= 32,
      `rail hugs the left edge of the conversation area (${rail.rail.left} vs ${rail.viewport.left})`);
    assert.ok(rail.rail.right <= rail.conversation.left + 0.5,
      `rail stays out of the conversation body (rail right ${rail.rail.right}, body left ${rail.conversation.left})`);
    assert.equal(rail.active, 0, 'the first turn starts as current');
    assert.ok(rail.activeLine.width > rail.inactiveLine.width, 'the current turn line is longer');
    assert.ok(rail.activeLine.height >= rail.inactiveLine.height, 'the current turn line is at least as thick');
    assert.notEqual(rail.activeLine.background, rail.inactiveLine.background, 'the current turn line is darker');

    await page.evaluate(() => {
      window.__railDot = document.querySelectorAll('#turn-rail .turn-rail-dot')[0];
      window.__railDot.dataset.probe = 'kept';
      const scroller = document.querySelector('#conversation-scroll');
      scroller.scrollTop = scroller.scrollHeight;
    });
    await page.waitForFunction(() => document.querySelectorAll('#turn-rail .turn-rail-dot')[2].getAttribute('aria-current') === 'true');
    const identity = await page.evaluate(() => ({
      kept: window.__railDot === document.querySelectorAll('#turn-rail .turn-rail-dot')[0],
      connected: window.__railDot.isConnected,
      probe: window.__railDot.dataset.probe,
    }));
    assert.deepEqual(identity, { kept: true, connected: true, probe: 'kept' }, 'scrolling updates the rail without rebuilding its DOM');

    await page.locator('#turn-rail .turn-rail-dot').nth(0).click();
    await page.waitForFunction(() => {
      const scroller = document.querySelector('#conversation-scroll');
      const first = document.querySelectorAll('#conversation .message.user[data-message-id]')[0];
      return document.querySelectorAll('#turn-rail .turn-rail-dot')[0].getAttribute('aria-current') === 'true'
        && scroller.scrollTop <= 40
        && first.getBoundingClientRect().top - scroller.getBoundingClientRect().top <= 80;
    });
    const afterFirst = await page.evaluate(() => ({
      scrollTop: document.querySelector('#conversation-scroll').scrollTop,
      top: document.querySelectorAll('#conversation .message.user[data-message-id]')[0].getBoundingClientRect().top
        - document.querySelector('#conversation-scroll').getBoundingClientRect().top,
    }));
    assert.ok(afterFirst.scrollTop <= 40 && afterFirst.top <= 80, `clicking the first marker jumps to the first turn (${JSON.stringify(afterFirst)})`);
    assert.deepEqual(session.errors, []);
  } finally {
    await session.close();
  }
});

test('turn rail hover and keyboard focus preview only that turn question and reply inside the viewport', { timeout: 30000 }, async () => {
  const session = await launch();
  const { page } = session;
  const previewState = () => page.evaluate(() => {
    const preview = document.querySelector('#turn-rail .turn-rail-preview');
    if (!preview) return null;
    const box = preview.getBoundingClientRect();
    const viewport = document.querySelector('#conversation-viewport').getBoundingClientRect();
    const dot = document.querySelector('#turn-rail .turn-rail-dot:hover, #turn-rail .turn-rail-dot:focus-visible')?.getBoundingClientRect();
    const style = window.getComputedStyle(preview);
    const question = preview.querySelector('.turn-rail-preview-question');
    const reply = preview.querySelector('.turn-rail-preview-reply');
    return {
      visible: style.visibility === 'visible' && Number(style.opacity) > 0.9,
      text: preview.textContent ?? '',
      question: question?.textContent ?? '',
      reply: reply?.textContent ?? '',
      box: { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, height: box.height },
      viewport: { left: viewport.left, right: viewport.right, top: viewport.top, bottom: viewport.bottom },
      dot: dot ? { left: dot.left, right: dot.right } : null,
      questionStyle: question ? {
        fontWeight: Number(window.getComputedStyle(question).fontWeight),
        whiteSpace: window.getComputedStyle(question).whiteSpace,
        overflow: window.getComputedStyle(question).overflow,
        textOverflow: window.getComputedStyle(question).textOverflow,
        color: window.getComputedStyle(question).color,
      } : null,
      replyStyle: reply ? {
        clamp: window.getComputedStyle(reply).webkitLineClamp,
        height: parseFloat(window.getComputedStyle(reply).height),
        lineHeight: parseFloat(window.getComputedStyle(reply).lineHeight),
        color: window.getComputedStyle(reply).color,
      } : null,
      buttons: preview.querySelectorAll('button, a, [role="button"]').length,
    };
  });
  const waitOpen = () => page.waitForFunction(() => {
    const preview = document.querySelector('#turn-rail .turn-rail-preview');
    return preview && window.getComputedStyle(preview).visibility === 'visible' && Number(window.getComputedStyle(preview).opacity) > 0.9;
  });
  const waitClosed = () => page.waitForFunction(() => {
    const preview = document.querySelector('#turn-rail .turn-rail-preview');
    return !preview || window.getComputedStyle(preview).visibility === 'hidden';
  });

  try {
    await session.resize(1240, 900);
    await session.open('rail');
    await page.waitForSelector('#turn-rail:not([hidden]) .turn-rail-dot');
    await page.locator('#turn-rail .turn-rail-dot').nth(0).hover();
    await waitOpen();
    const first = await previewState();
    assert.ok(first, 'the preview card renders on hover');
    assert.ok(first.visible);
    assert.equal(first.question, '检查构建日志，解释为什么界面上的轮次导航不显示。');
    assert.match(first.reply, /^第一轮回答/);
    assert.ok(!first.text.includes('INTERNAL-THOUGHT-SECRET'), 'internal thinking never leaks into the preview');
    assert.ok(!first.text.includes('TOOL-PATH-SECRET') && !first.text.includes('TOOL-OUTPUT-SECRET'), 'tool data never leaks into the preview');
    assert.ok(!first.text.includes('第二轮') && !first.text.includes('第三轮'), 'the preview stays within its own turn');
    assert.ok(first.box.left >= first.dot.right, 'the preview opens to the right of the marker');
    assert.ok(first.box.left >= first.viewport.left && first.box.right <= first.viewport.right
      && first.box.top >= first.viewport.top && first.box.bottom <= first.viewport.bottom, 'the preview stays inside the conversation viewport');
    assert.ok(first.questionStyle.fontWeight >= 600, 'the user question is bold');
    assert.equal(first.questionStyle.whiteSpace, 'nowrap');
    assert.equal(first.questionStyle.overflow, 'hidden');
    assert.equal(first.questionStyle.textOverflow, 'ellipsis');
    assert.equal(first.replyStyle.clamp, '2', 'the reply excerpt is limited to about two lines');
    assert.ok(first.replyStyle.height <= first.replyStyle.lineHeight * 2 + 2, 'the reply excerpt height is about two lines');
    assert.notEqual(first.replyStyle.color, first.questionStyle.color, 'the reply excerpt is lighter than the question');
    assert.equal(first.buttons, 0, 'the preview has no favorite or action controls');

    await page.locator('#turn-rail .turn-rail-dot').nth(1).hover();
    await page.waitForFunction(() => document.querySelector('#turn-rail .turn-rail-preview-question')?.textContent === '把预览卡改成粗体问题加浅色回复摘录。');
    const second = await previewState();
    assert.match(second.reply, /^第二轮回答/);
    assert.ok(!second.text.includes('第一轮') && !second.text.includes('第三轮'), 'hovering another marker swaps the preview to that turn only');
    assert.ok(!second.text.includes('SECRET'), 'no sensitive internal text appears in the second preview');

    await page.mouse.move(900, 300);
    await waitClosed();
    await page.keyboard.press('Tab');
    await page.locator('#turn-rail .turn-rail-dot').nth(1).focus();
    await waitOpen();
    const focused = await previewState();
    assert.equal(focused.question, '把预览卡改成粗体问题加浅色回复摘录。', 'keyboard focus opens the same preview');
    assert.match(focused.reply, /^第二轮回答/);
    await page.evaluate(() => document.activeElement?.blur());
    await waitClosed();

    await session.app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setMinimumSize(300, 400));
    await session.resize(320, 620);
    await page.locator('#turn-rail .turn-rail-dot').nth(2).hover();
    await waitOpen();
    const narrow = await previewState();
    assert.ok(narrow.box.left >= narrow.viewport.left && narrow.box.right <= narrow.viewport.right
      && narrow.box.top >= narrow.viewport.top && narrow.box.bottom <= narrow.viewport.bottom,
    `the narrow-window preview stays inside the viewport (${JSON.stringify(narrow.box)} vs ${JSON.stringify(narrow.viewport)})`);
    assert.ok(narrow.box.width <= narrow.viewport.right - narrow.viewport.left - 16, 'the narrow preview leaves a margin');
    assert.equal(narrow.questionStyle.whiteSpace, 'nowrap');
    assert.equal(narrow.replyStyle.clamp, '2');

    await session.open('short-cancel');
    assert.equal(await page.locator('#turn-rail').getAttribute('hidden'), '', 'switching sessions hides the rail');
    assert.equal(await page.locator('#turn-rail .turn-rail-dot').count(), 0, 'hiding the rail drops the previous session markers');
    assert.equal(await page.locator('#turn-rail .turn-rail-preview-question').textContent(), '', 'hiding the rail clears the previous question preview');
    assert.equal(await page.locator('#turn-rail .turn-rail-preview-reply').textContent(), '', 'hiding the rail clears the previous reply preview');
    assert.deepEqual(session.errors, []);
  } finally {
    await session.close();
  }
});

test('long conversations keep every turn marker reachable inside the viewport', { timeout: 30000 }, async () => {
  const session = await launch();
  const { page } = session;
  try {
    await session.resize(1200, 600);
    await session.open('rail-long');
    await page.waitForSelector('#turn-rail:not([hidden]) .turn-rail-dot');
    await page.waitForFunction(() => document.querySelectorAll('#turn-rail .turn-rail-dot').length === 48);
    const layout = await page.evaluate(() => {
      const rail = document.querySelector('#turn-rail');
      const list = rail.querySelector('.turn-rail-list');
      const viewport = document.querySelector('#conversation-viewport').getBoundingClientRect();
      const box = rail.getBoundingClientRect();
      return {
        top: box.top,
        bottom: box.bottom,
        viewport: { top: viewport.top, bottom: viewport.bottom },
        scrollHeight: list?.scrollHeight ?? 0,
        clientHeight: list?.clientHeight ?? 0,
      };
    });
    assert.ok(layout.scrollHeight > 0 && layout.scrollHeight > layout.clientHeight, 'a long session scrolls the rail list instead of growing past the viewport');
    assert.ok(layout.top >= layout.viewport.top && layout.bottom <= layout.viewport.bottom, 'the rail stays inside the viewport');

    const railState = () => page.evaluate(() => {
      const list = document.querySelector('#turn-rail .turn-rail-list');
      const dots = [...document.querySelectorAll('#turn-rail .turn-rail-dot')];
      const active = dots.findIndex(dot => dot.getAttribute('aria-current') === 'true');
      const activeDot = dots[active];
      if (!list || !activeDot) return null;
      const listBox = list.getBoundingClientRect();
      const dotBox = activeDot.getBoundingClientRect();
      return {
        active,
        scrollTop: list.scrollTop,
        visible: dotBox.top >= listBox.top - 0.5 && dotBox.bottom <= listBox.bottom + 0.5,
        dot: { top: dotBox.top, bottom: dotBox.bottom },
        list: { top: listBox.top, bottom: listBox.bottom },
      };
    });
    const atBottom = () => page.waitForFunction(() => {
      const dots = [...document.querySelectorAll('#turn-rail .turn-rail-dot')];
      const scroller = document.querySelector('#conversation-scroll');
      return dots.at(-1)?.getAttribute('aria-current') === 'true'
        && scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2;
    });
    await atBottom();
    const opened = await railState();
    assert.equal(opened.active, 47, 'opening a long session selects its last turn');
    assert.equal(opened.visible, true,
      `the current marker must be visible in the rail list when opened at the bottom (${JSON.stringify(opened)})`);

    await page.evaluate(() => { document.querySelector('#conversation-scroll').scrollTop = 0; });
    await page.waitForFunction(() => document.querySelector('#turn-rail .turn-rail-dot')?.getAttribute('aria-current') === 'true');
    const atTop = await railState();
    assert.equal(atTop.active, 0, 'scrolling to the top selects the first turn');
    assert.equal(atTop.visible, true,
      `the current marker must be visible in the rail list at the top (${JSON.stringify(atTop)})`);

    await page.evaluate(() => {
      const scroller = document.querySelector('#conversation-scroll');
      scroller.scrollTop = scroller.scrollHeight;
    });
    await atBottom();
    const backAtBottom = await railState();
    assert.equal(backAtBottom.active, 47, 'scrolling back to the bottom selects the last turn');
    assert.equal(backAtBottom.visible, true,
      `the current marker must be visible in the rail list after scrolling back to the bottom (${JSON.stringify(backAtBottom)})`);

    const last = page.locator('#turn-rail .turn-rail-dot').last();
    await last.hover();
    await page.waitForFunction(() => {
      const preview = document.querySelector('#turn-rail .turn-rail-preview');
      return preview && window.getComputedStyle(preview).visibility === 'visible'
        && preview.querySelector('.turn-rail-preview-question')?.textContent === '长会话第 48 轮问题';
    });
    const previewInside = await page.evaluate(() => {
      const preview = document.querySelector('#turn-rail .turn-rail-preview').getBoundingClientRect();
      const viewport = document.querySelector('#conversation-viewport').getBoundingClientRect();
      return preview.top >= viewport.top && preview.bottom <= viewport.bottom
        && preview.left >= viewport.left && preview.right <= viewport.right;
    });
    assert.equal(previewInside, true, 'the last turn preview stays inside the viewport');
    await last.click();
    await page.waitForFunction(() => {
      const dots = [...document.querySelectorAll('#turn-rail .turn-rail-dot')];
      const scroller = document.querySelector('#conversation-scroll');
      return dots.at(-1)?.getAttribute('aria-current') === 'true'
        && scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2;
    });
    const reached = await page.evaluate(() => {
      const lastMessage = [...document.querySelectorAll('#conversation .message.user[data-message-id]')].at(-1);
      const viewport = document.querySelector('#conversation-viewport').getBoundingClientRect();
      const box = lastMessage.getBoundingClientRect();
      return box.top >= viewport.top && box.bottom <= viewport.bottom;
    });
    assert.equal(reached, true, 'clicking the last long-session marker reaches the last turn');
    assert.deepEqual(session.errors, []);
  } finally {
    await session.close();
  }
});

test('live waiters take precedence over running even when the snapshot still says running', async () => {
  const session = await launch();
  const { page } = session;
  try {
    await session.open('awaiting');
    await page.locator('#takeover .approval-card').first().waitFor();
    assert.deepEqual(await page.locator('.approval-card').evaluateAll(nodes => nodes.map(n => n.dataset.requestId)), ['a', 'b']);
    assert.equal(await page.locator('#conversation-status').getAttribute('data-status'), 'waiting_user');
    assert.equal(await page.locator('.session-row[aria-selected=true]').getAttribute('data-status'), 'waiting_user');
    assert.equal(await page.locator('.running-row:visible').count(), 0);
    assert.deepEqual(session.errors, []);
  } finally { await session.close(); }
});

test('save with failed reload has one inline warning and no contradictory success', async () => {
  const session = await launch();
  const { page } = session;
  try {
    await session.open('medium');
    await page.locator('#message').fill('/settings');
    await page.locator('#send').click();
    await page.locator('#settings-nav-list [data-section=search]').click();
    await page.getByRole('button', { name: '保存搜索设置' }).click();
    await page.locator('.search-save-note.error').filter({hasText: 'reload unavailable'}).waitFor();
    assert.equal(await page.locator('.toast').filter({ hasText: '搜索设置已保存' }).count(), 0);
    assert.deepEqual(session.errors, []);
  } finally { await session.close(); }
});

test('memory dialog reports its own failed operation exactly once', async () => {
  const session = await launch();
  const { page } = session;
  try {
    await session.open('medium');
    await page.locator('#message').fill('/memory');
    await page.locator('#send').click();
    await page.getByRole('button', { name: '暂停本会话记忆' }).click();
    await page.locator('.memory-error').filter({hasText: 'toggle rejected'}).waitFor();
    assert.equal(await page.locator('.toast').filter({hasText: 'toggle rejected'}).count(), 0);
    assert.deepEqual(session.errors, []);
  } finally { await session.close(); }
});
