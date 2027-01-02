// Real Electron renderer + synthetic runtime peer: duplicate rendering and
// repeated send gestures.
//
// The peer is a fixture (no provider/tool execution is claimed); the renderer,
// reducer, merge and DOM are the real ones. This is the visual companion to
// the deterministic reducer tests: one final answer, one turn error after the
// terminal-time history reload.
import { expandTurnProcess } from './tool-inspector.mjs';
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, readFile, writeFile, chmod } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-r6a-duplicates-'));
// The repository fixture stays untouched. A temporary copy adds the two turn
// kinds this visual regression needs (a compaction notice and a structured
// failure with actions) while the renderer, reducer and DOM remain the real
// product code.
const fixtureSourcePath = path.join(root, 'test/fixtures/conversation-architecture.cjs');
const fixturePath = path.join(temporary, 'conversation-architecture.cjs');
{
  const source = await readFile(fixtureSourcePath, 'utf8');
  const dispatch = "      else if (text.includes('排版验收')) typographyTurn();";
  if (!source.includes(dispatch)) throw new Error('conversation fixture dispatch changed; cannot extend the temporary copy');
  const extended = `${source.replace(
    dispatch,
    `${dispatch}\n      else if (text.includes('压缩验收')) compactionTurn(session);\n      else if (text.includes('结构化失败')) structuredFailureTurn(session);`,
  )}
// Test-only additions for the r6a render regression in this temporary copy.
function compactionTurn(session) {
  record(session, {
    type: 'user_message_added',
    message: {
      id: 'compaction-1',
      role: 'user',
      kind: 'runtime_notice',
      noticeKind: 'compaction',
      text: '上下文已压缩 6 → 4 条',
      from: 6,
      to: 4,
      summary: '压缩摘要：保留关键约束与验收结论。\\n第二行用于检查窄窗下的摘要换行，不溢出容器。',
      time: '2026-12-31T00:30:00',
    },
  });
  assistant('compaction-answer', '压缩标记之后的新回答。');
  finish();
}
function structuredFailureTurn(session) {
  status = 'failed';
  record(session, {
    type: 'turn_failed',
    error: 'synthetic provider exploded',
    category: 'network',
    retryability: 'safe',
    delivery: { kind: 'not_sent' },
    failure: {
      summary: '模型服务暂时不可用。',
      detail: 'Fixture diagnostic: provider returned HTTP 503.',
      category: 'network',
      retryability: 'safe',
      delivery: { kind: 'not_sent' },
    },
  });
  sequence += 1;
  event(sessionId, { type: 'session_updated', session: snapshot() });
}
`;
  await writeFile(fixturePath, extended);
}
let wrapper;
if (process.platform === 'win32') {
  // Windows cannot spawn the shebang peer. Compile a tiny stdio pump so the
  // product's fixed `spawn(binary, ['desktop-bridge'])` still reaches the same
  // fixture through an executable, exactly as it would reach the real bridge.
  const source = path.join(temporary, 'bridge.cs');
  wrapper = path.join(temporary, 'bridge.exe');
  const literal = value => JSON.stringify(value);
  await writeFile(source, `using System;
using System.Diagnostics;
using System.Threading;
class Pump {
  static int Main(string[] args) {
    var psi = new ProcessStartInfo(${literal(process.execPath)}, ${literal('"' + fixturePath.replaceAll('"', '\\"') + '"')});
    psi.UseShellExecute = false;
    psi.RedirectStandardInput = true;
    psi.RedirectStandardOutput = true;
    psi.RedirectStandardError = true;
    psi.WorkingDirectory = ${literal(temporary)};
    var child = Process.Start(psi);
    var input = new Thread(() => { try { var stdin = Console.OpenStandardInput(); var buffer = new byte[4096]; int n; while ((n = stdin.Read(buffer, 0, buffer.Length)) > 0) { child.StandardInput.BaseStream.Write(buffer, 0, n); child.StandardInput.BaseStream.Flush(); } } catch {} finally { try { child.StandardInput.Close(); } catch {} } });
    input.IsBackground = true; input.Start();
    var output = new Thread(() => { try { var stdout = Console.OpenStandardOutput(); var buffer = new byte[4096]; int n; while ((n = child.StandardOutput.BaseStream.Read(buffer, 0, buffer.Length)) > 0) { stdout.Write(buffer, 0, n); stdout.Flush(); } } catch {} });
    var error = new Thread(() => { try { var stderr = Console.OpenStandardError(); var buffer = new byte[4096]; int n; while ((n = child.StandardError.BaseStream.Read(buffer, 0, buffer.Length)) > 0) { stderr.Write(buffer, 0, n); stderr.Flush(); } } catch {} });
    output.Start(); error.Start();
    child.WaitForExit();
    output.Join(); error.Join();
    return child.ExitCode;
  }
}
`);
  execFileSync('C:/Windows/Microsoft.NET/Framework64/v4.0.30319/csc.exe', ['/nologo', `/out:${wrapper}`, source], { encoding: 'utf8' });
} else {
  wrapper = path.join(temporary, 'bridge');
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixturePath)}\n`);
  await chmod(wrapper, 0o700);
}
const evidence = { scope: 'test-only synthetic JSONL bridge; real Electron renderer + real reducers', results: [] };
let application;
let page;
const errors = [];
async function shot(name) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.screenshot({ path: path.join(output, `r6a-${name}.png`) });
  evidence.results.push({ screenshot: `r6a-${name}.png` });
}
async function send(text) {
  await page.locator('#message').fill(text);
  await page.locator('#message').press('Enter');
}
async function settled() {
  await page.waitForFunction(() => ['已回答', '已完成', '已失败'].includes(document.querySelector('#conversation-status')?.textContent), null, { timeout: 30000 });
}
try {
  application = await electron.launch(desktopLaunchOptions({
    root,
    profile: path.join(temporary, 'profile'),
    env: { ...process.env, LEVELER_BINARY: wrapper },
  }));
  application.process().stderr?.on('data', chunk => console.error('APP STDERR', chunk.toString()));
  page = await application.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.stack ?? error.message));
  await page.waitForFunction(() => document.querySelector('.session-row[data-session-id="architecture"]'));
  await page.locator('.session-row[data-session-id="architecture"]').click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent === '就绪');

  await send('重复答案');
  await settled();
  await page.waitForTimeout(1500); // let the terminal-time history reload land
  await expandTurnProcess(page);
  const answer = await page.evaluate(() => ({
    finals: [...document.querySelectorAll('#conversation .message.assistant.final')].map(node => node.innerText),
    narrations: [...document.querySelectorAll('#conversation .message.assistant.narration')].map(node => node.innerText),
    assistants: document.querySelectorAll('#conversation .message.assistant').length,
  }));
  evidence.duplicate_answer = answer;
  await shot('duplicates-final-answer');
  assert.equal(answer.finals.length, 1, 'exactly one final answer');
  assert.match(answer.finals[0], /唯一的最终答案/);
  assert.equal(answer.narrations.length, 1, 'the earlier block is narration');

  await page.evaluate(() => {
    const conversation = document.querySelector('#conversation');
    const observer = new MutationObserver(() => {
      if (!conversation.querySelector('.turn-error-heading[role="alert"]')) return;
      conversation.dataset.liveFailureAnnounced = 'true';
      observer.disconnect();
    });
    observer.observe(conversation, { childList: true, subtree: true });
  });
  await send('失败重载');
  const failureRow = page.locator('#conversation .turn-error-row');
  const failedReceipt = page.locator('#conversation .turn-receipt[data-status="failed"]');
  await failureRow.waitFor();
  await failedReceipt.waitFor({ state: 'attached' });
  assert.equal(await page.locator('#conversation').getAttribute('data-live-failure-announced'), 'true', 'the live failure was never exposed as an alert');
  assert.equal(await failedReceipt.isVisible(), false, 'the failed receipt repeats the inline failure');
  assert.equal(await page.locator('#error-banner').isVisible(), false, 'the turn failure occupies the global error banner');
  const toggle = failureRow.getByText('查看脱敏详情', { exact: true });
  const diagnostic = failureRow.locator('.turn-error-diagnostic');
  assert.equal(await diagnostic.isVisible(), false);
  assert.equal(await failureRow.locator('.turn-error-title').textContent(), '本轮执行失败');
  assert.equal(await failureRow.locator('.turn-error-text').textContent(), '模型服务暂时不可用。');
  assert.doesNotMatch(await failureRow.innerText(), /synthetic provider exploded|HTTP 503/);
  await shot('duplicates-turn-error');
  await toggle.focus();
  await page.keyboard.press('Enter');
  await diagnostic.waitFor();
  assert.match(await diagnostic.innerText(), /provider returned HTTP 503/);
  evidence.turn_error = await failureRow.innerText();
  await page.keyboard.press('Space');
  await diagnostic.waitFor({ state: 'hidden' });
  await page.reload();
  await page.locator('.session-row[data-session-id="architecture"]').click();
  await failureRow.waitFor();
  assert.equal(await failureRow.count(), 1, 'the same durable failure appears once after reload');
  assert.equal(await failureRow.locator('[role="alert"]').count(), 0, 'a historical failure announces itself as new');
  assert.equal(await failedReceipt.isVisible(), false);
  await toggle.press('Enter');
  await diagnostic.waitFor();
  assert.match(await diagnostic.innerText(), /provider returned HTTP 503/);

  // ── Compaction marker and failure action group: real DOM, real styles ──
  await send('压缩验收');
  await settled();
  const compaction = page.locator('#conversation .compaction-marker');
  await compaction.first().waitFor();
  assert.equal(await compaction.count(), 1, 'one compaction marker for one notice');
  const compactionInfo = await compaction.first().evaluate(node => {
    const rects = selector => {
      const target = node.querySelector(selector);
      if (!target || target.hidden) return null;
      const rect = target.getBoundingClientRect();
      return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width, height: rect.height };
    };
    const style = selector => {
      const target = node.querySelector(selector);
      return target ? getComputedStyle(target) : null;
    };
    return {
      pillText: node.querySelector('.compaction-pill')?.textContent ?? '',
      textText: node.querySelector('.compaction-text')?.textContent ?? '',
      timeText: node.querySelector('.compaction-time')?.textContent ?? '',
      timeHidden: node.querySelector('.compaction-time')?.hidden ?? true,
      summaryHidden: node.querySelector('.compaction-summary')?.hidden ?? true,
      markerDisplay: getComputedStyle(node).display,
      markerGap: getComputedStyle(node).rowGap,
      pill: rects('.compaction-pill'),
      text: rects('.compaction-text'),
      time: rects('.compaction-time'),
      pillBackground: style('.compaction-pill')?.backgroundColor ?? '',
      pillWhiteSpace: style('.compaction-pill')?.whiteSpace ?? '',
      overflow: node.scrollWidth - node.clientWidth,
    };
  });
  evidence.compaction_marker = compactionInfo;
  assert.equal(compactionInfo.pillText, '上下文压缩');
  assert.equal(compactionInfo.textText, '6 → 4 条', 'the marker uses structured from/to instead of repeating the notice sentence');
  assert.ok(!compactionInfo.textText.includes('上下文已压缩'), 'the pill label is not duplicated in the body');
  assert.match(compactionInfo.timeText, /12月31日\s+(?:00|24):30/);
  assert.equal(compactionInfo.timeHidden, false);
  assert.equal(compactionInfo.summaryHidden, false);
  assert.equal(compactionInfo.markerDisplay, 'flex');
  assert.ok(parseFloat(compactionInfo.markerGap) > 0, 'marker parts have a real gap instead of gluing together');
  assert.ok(compactionInfo.pill && compactionInfo.text && compactionInfo.time, 'all marker parts are laid out');
  assert.notEqual(compactionInfo.pillBackground, 'rgba(0, 0, 0, 0)', 'the pill has a real background');
  assert.equal(compactionInfo.pillWhiteSpace, 'nowrap');
  const overlaps = (a, b) => Boolean(a && b && a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 1 && b.top < a.bottom - 1);
  assert.equal(overlaps(compactionInfo.pill, compactionInfo.text), false, 'pill and body never overlap');
  assert.equal(overlaps(compactionInfo.text, compactionInfo.time), false, 'body and time never overlap');
  assert.equal(overlaps(compactionInfo.pill, compactionInfo.time), false, 'pill and time never overlap');
  assert.ok(compactionInfo.overflow <= 1, 'the marker does not overflow horizontally');
  const summaryToggle = compaction.first().locator('.compaction-summary > summary');
  assert.equal(await summaryToggle.textContent(), '摘要');
  await summaryToggle.click();
  const summaryBox = compaction.first().locator('.compaction-summary-body');
  await summaryBox.waitFor({ state: 'visible' });
  const summaryInfo = await summaryBox.evaluate(node => ({
    text: node.textContent ?? '',
    whiteSpace: getComputedStyle(node).whiteSpace,
    overflow: node.scrollWidth - node.clientWidth,
    height: node.getBoundingClientRect().height,
  }));
  evidence.compaction_summary = summaryInfo;
  assert.match(summaryInfo.text, /压缩摘要：保留关键约束与验收结论/);
  assert.equal(summaryInfo.whiteSpace, 'pre-wrap');
  assert.ok(summaryInfo.overflow <= 1, 'the expanded summary wraps inside its box');
  assert.ok(summaryInfo.height > 20, 'the expanded summary has visible content');
  await shot('compaction-marker');

  await send('结构化失败');
  const structuredRow = page.locator('#conversation .turn-error-row').filter({ has: page.locator('.turn-error-action') }).last();
  await structuredRow.waitFor({ timeout: 30000 });
  const errorInfo = await structuredRow.evaluate(node => {
    const actions = node.querySelector('.turn-error-actions');
    const guidance = node.querySelector('.turn-error-guidance');
    const rect = actions.getBoundingClientRect();
    return {
      title: node.querySelector('.turn-error-title')?.textContent ?? '',
      text: node.querySelector('.turn-error-text')?.textContent ?? '',
      guidance: guidance?.textContent ?? '',
      guidanceHidden: guidance?.hidden ?? true,
      guidanceDisplay: guidance ? getComputedStyle(guidance).display : '',
      actionsHidden: actions.hidden,
      actionsDisplay: getComputedStyle(actions).display,
      actionsWrap: getComputedStyle(actions).flexWrap,
      actionsGap: getComputedStyle(actions).columnGap,
      buttons: [...node.querySelectorAll('.turn-error-action')].map(button => {
        const box = button.getBoundingClientRect();
        return { text: button.textContent ?? '', left: box.left, right: box.right, top: box.top, bottom: box.bottom, visible: box.width > 0 && box.height > 0 };
      }),
      actionsRect: { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom },
      overflow: node.scrollWidth - node.clientWidth,
    };
  });
  evidence.turn_error_actions = errorInfo;
  assert.equal(errorInfo.actionsHidden, false);
  assert.equal(errorInfo.actionsDisplay, 'flex');
  assert.equal(errorInfo.actionsWrap, 'wrap');
  assert.ok(parseFloat(errorInfo.actionsGap) > 0, 'failure actions have a real gap');
  assert.deepEqual(errorInfo.buttons.map(button => button.text), ['重新连接', '切换模型', '重试']);
  assert.ok(errorInfo.buttons.every(button => button.visible), 'failure actions are laid out');
  for (let i = 0; i < errorInfo.buttons.length; i += 1) {
    for (let j = i + 1; j < errorInfo.buttons.length; j += 1) {
      assert.equal(overlaps(errorInfo.buttons[i], errorInfo.buttons[j]), false, 'failure action buttons never overlap');
    }
  }
  assert.equal(errorInfo.guidanceHidden, false);
  assert.notEqual(errorInfo.guidanceDisplay, 'none', 'visible guidance is not suppressed by a hidden rule');
  assert.match(errorInfo.guidance, /检查网络或代理连接后重新连接/);
  assert.ok(errorInfo.overflow <= 1, 'the failure row does not overflow horizontally');
  await shot('structured-failure-actions');

  // ── Test-only synthetic category: structured safe failure retry ──
  // The JSONL peer above is a fixture (no provider call, no personal data).
  // Clicking 重试 must only restore the original prompt into an empty draft;
  // a non-empty draft is never replaced and the click itself sends or replays
  // nothing. The real renderer/reducer/DOM are exercised.
  await application.evaluate(({ ipcMain }) => {
    const deliverChannel = 'desktop:deliver';
    const deliver = ipcMain._invokeHandlers.get(deliverChannel);
    if (typeof deliver !== 'function') throw new Error('desktop:deliver handler missing');
    const state = { submits: 0, selectModels: 0 };
    state.restore = () => {
      ipcMain.removeHandler(deliverChannel);
      ipcMain.handle(deliverChannel, deliver);
    };
    globalThis.__structuredRetryProbe = state;
    ipcMain.removeHandler(deliverChannel);
    ipcMain.handle(deliverChannel, (event, envelope) => {
      const type = envelope?.command?.type;
      if (type === 'submit_message') state.submits += 1;
      if (type === 'select_model') state.selectModels += 1;
      return deliver(event, envelope);
    });
  });
  try {
    const retryButton = structuredRow.locator('.turn-error-action').filter({ hasText: '重试' });
    const probe = () => application.evaluate(() => ({
      submits: globalThis.__structuredRetryProbe.submits,
      selectModels: globalThis.__structuredRetryProbe.selectModels,
    }));
    const turnFacts = () => page.evaluate(() => ({
      composer: document.querySelector('#message')?.value ?? '',
      users: document.querySelectorAll('.message.user').length,
      assistants: document.querySelectorAll('.message.assistant').length,
      errorRows: document.querySelectorAll('#conversation .turn-error-row').length,
      status: document.querySelector('#conversation-status')?.textContent ?? '',
      sendDisabled: !!document.querySelector('#send')?.disabled,
      retryVisible: [...document.querySelectorAll('#conversation .turn-error-row .turn-error-action')]
        .some(button => (button.textContent ?? '').trim() === '重试' && button.getClientRects().length > 0),
    }));
    await page.waitForTimeout(300); // let any terminal-time history reload land before measuring
    const baseline = await turnFacts();
    const baselineProbe = await probe();
    evidence.structured_retry = {
      category: 'test-only synthetic structured safe failure (JSONL fixture; no provider, no personal data)',
    };
    assert.equal(baseline.composer, '', 'structured failure leaves the composer empty before retry');
    assert.equal(await retryButton.count(), 1, 'the structured failure exposes exactly one retry action');
    assert.equal(baseline.retryVisible, true);

    // 1) Empty draft: retry restores the original prompt text only.
    await retryButton.click();
    await page.waitForFunction(() => document.querySelector('#message')?.value === '结构化失败', null, { timeout: 5000 });
    await page.waitForTimeout(600);
    const restored = await turnFacts();
    const probeAfterRestore = await probe();
    assert.equal(restored.composer, '结构化失败', 'retry restores the original prompt into an empty draft');
    assert.equal(restored.users, baseline.users, 'retry click adds no user message');
    assert.equal(restored.assistants, baseline.assistants, 'retry click adds no assistant turn');
    assert.equal(restored.errorRows, baseline.errorRows, 'retry click adds no failure row');
    assert.equal(restored.status, baseline.status, 'retry click does not replay the turn');
    assert.equal(probeAfterRestore.submits, baselineProbe.submits, 'retry click sends no submit_message');
    assert.equal(probeAfterRestore.selectModels, baselineProbe.selectModels, 'retry click switches no model');
    evidence.structured_retry.emptyDraftRestore = {
      category: 'test-only-synthetic-structured-safe-failure',
      restoredChars: restored.composer.length,
      restoredIsOriginalPrompt: restored.composer === '结构化失败',
      userMessageDelta: restored.users - baseline.users,
      assistantDelta: restored.assistants - baseline.assistants,
      submitDelta: probeAfterRestore.submits - baselineProbe.submits,
      status: restored.status,
    };

    // 2) Non-empty draft: retry never replaces the person's draft or sends.
    const keptDraft = '正在写的非空草稿';
    await page.locator('#message').fill(keptDraft);
    assert.equal(await page.locator('#message').inputValue(), keptDraft);
    await retryButton.click();
    await page.waitForTimeout(600);
    const blocked = await turnFacts();
    const probeAfterBlocked = await probe();
    assert.equal(blocked.composer, keptDraft, 'retry never replaces a non-empty draft');
    assert.equal(blocked.users, baseline.users, 'blocked retry adds no user message');
    assert.equal(blocked.assistants, baseline.assistants, 'blocked retry adds no assistant turn');
    assert.equal(blocked.status, baseline.status, 'blocked retry does not replay the turn');
    assert.equal(probeAfterBlocked.submits, baselineProbe.submits, 'blocked retry sends no submit_message');
    assert.equal(probeAfterBlocked.selectModels, baselineProbe.selectModels, 'blocked retry switches no model');
    evidence.structured_retry.nonEmptyDraftBlocked = {
      draftPreserved: blocked.composer === keptDraft,
      userMessageDelta: blocked.users - baseline.users,
      assistantDelta: blocked.assistants - baseline.assistants,
      submitDelta: probeAfterBlocked.submits - baselineProbe.submits,
      status: blocked.status,
    };

    // 3) Clear the draft: retry continues to restore the original prompt and
    //    leaves the restored draft ready for a manual send (never auto-sent).
    await page.locator('#message').fill('');
    assert.equal(await page.locator('#message').inputValue(), '');
    await retryButton.click();
    await page.waitForFunction(() => document.querySelector('#message')?.value === '结构化失败', null, { timeout: 5000 });
    await page.waitForTimeout(600);
    const resumed = await turnFacts();
    const probeAfterResume = await probe();
    assert.equal(resumed.composer, '结构化失败', 'retry restores again after clearing the non-empty draft');
    assert.equal(resumed.sendDisabled, false, 'the restored draft is ready for the person to send manually');
    assert.equal(resumed.users, baseline.users, 'resumed retry click adds no user message');
    assert.equal(resumed.assistants, baseline.assistants, 'resumed retry click adds no assistant turn');
    assert.equal(resumed.status, baseline.status, 'resumed retry click does not auto replay');
    assert.equal(probeAfterResume.submits, baselineProbe.submits, 'resumed retry click sends no submit_message');
    evidence.structured_retry.clearedDraftContinues = {
      restoredChars: resumed.composer.length,
      restoredIsOriginalPrompt: resumed.composer === '结构化失败',
      sendEnabled: !resumed.sendDisabled,
      userMessageDelta: resumed.users - baseline.users,
      assistantDelta: resumed.assistants - baseline.assistants,
      submitDelta: probeAfterResume.submits - baselineProbe.submits,
      statusUnchanged: resumed.status === baseline.status,
    };
    evidence.structured_retry.no_auto_send_or_replay = {
      submitDelta: probeAfterResume.submits - baselineProbe.submits,
      userMessageDelta: resumed.users - baseline.users,
      assistantDelta: resumed.assistants - baseline.assistants,
      statusUnchanged: resumed.status === baseline.status,
    };
    // Restore an empty composer before the later layout and composer checks.
    await page.locator('#message').fill('');
    assert.equal(await page.locator('#message').inputValue(), '');
  } finally {
    await application.evaluate(() => {
      globalThis.__structuredRetryProbe.restore();
      delete globalThis.__structuredRetryProbe;
    });
  }

  // The legacy failure without structured actions keeps its action group hidden.
  const legacyActions = await page.locator('#conversation .turn-error-row').filter({ hasText: '本轮执行失败' }).first()
    .locator('.turn-error-actions').evaluate(node => ({ hidden: node.hidden, display: getComputedStyle(node).display }));
  assert.equal(legacyActions.hidden, true);
  assert.equal(legacyActions.display, 'none', 'a hidden action group takes no space');

  // Narrow window and dark theme: the marker, its expanded summary and the
  // failure action group wrap inside the transcript instead of overflowing.
  const previousTheme = await page.evaluate(() => document.documentElement.dataset.theme ?? null);
  const previousWindow = await application.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    const [minWidth, minHeight] = win.getMinimumSize();
    const [width, height] = win.getSize();
    win.setMinimumSize(360, 480);
    win.setSize(480, 760);
    return { minWidth, minHeight, width, height };
  });
  await page.waitForTimeout(450);
  const narrow = await page.evaluate(() => {
    const measure = node => {
      const box = node.getBoundingClientRect();
      return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, overflow: node.scrollWidth - node.clientWidth };
    };
    const scroll = document.querySelector('#conversation-scroll');
    const marker = document.querySelector('#conversation .compaction-marker');
    const error = [...document.querySelectorAll('#conversation .turn-error-row')].find(node => node.querySelector('.turn-error-action'));
    const actions = error?.querySelector('.turn-error-actions');
    const guidance = error?.querySelector('.turn-error-guidance');
    const body = marker?.querySelector('.compaction-summary-body');
    return {
      width: window.innerWidth,
      scrollRight: scroll ? scroll.getBoundingClientRect().right : null,
      marker: marker ? measure(marker) : null,
      markerBody: body && body.offsetParent ? measure(body) : null,
      error: error ? measure(error) : null,
      actions: actions ? measure(actions) : null,
      guidance: guidance ? measure(guidance) : null,
      buttonRows: error ? new Set([...error.querySelectorAll('.turn-error-action')].map(button => Math.round(button.getBoundingClientRect().top))).size : 0,
    };
  });
  evidence.narrow = narrow;
  assert.ok(narrow.width <= 560, `narrow window applied: ${narrow.width}`);
  for (const [name, part] of [['marker', narrow.marker], ['markerBody', narrow.markerBody], ['error', narrow.error], ['actions', narrow.actions], ['guidance', narrow.guidance]]) {
    if (!part) continue;
    assert.ok(part.overflow <= 1, `${name} does not overflow horizontally at narrow width`);
    if (narrow.scrollRight != null) assert.ok(part.right <= narrow.scrollRight + 1, `${name} stays inside the transcript at narrow width`);
  }
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.waitForTimeout(150);
  const dark = await page.evaluate(() => {
    const marker = document.querySelector('#conversation .compaction-marker');
    const error = [...document.querySelectorAll('#conversation .turn-error-row')].find(node => node.querySelector('.turn-error-action'));
    const style = node => (node ? getComputedStyle(node) : null);
    return {
      theme: document.documentElement.dataset.theme,
      tokenBg: getComputedStyle(document.documentElement).getPropertyValue('--bg-module').trim(),
      pillBackground: style(marker?.querySelector('.compaction-pill'))?.backgroundColor ?? '',
      pillColor: style(marker?.querySelector('.compaction-pill'))?.color ?? '',
      bodyBackground: style(marker?.querySelector('.compaction-summary-body'))?.backgroundColor ?? '',
      bodyColor: style(marker?.querySelector('.compaction-summary-body'))?.color ?? '',
      actionsDisplay: style(error?.querySelector('.turn-error-actions'))?.display ?? '',
    };
  });
  evidence.dark = dark;
  assert.equal(dark.theme, 'dark');
  assert.notEqual(dark.tokenBg, '', 'dark theme tokens resolve');
  assert.notEqual(dark.pillBackground, 'rgba(0, 0, 0, 0)', 'the pill keeps a token background in dark mode');
  assert.notEqual(dark.bodyBackground, 'rgba(0, 0, 0, 0)', 'the summary keeps a token background in dark mode');
  assert.equal(dark.actionsDisplay, 'flex');
  await shot('compaction-dark-narrow');
  await page.evaluate(value => {
    if (value == null) delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = value;
  }, previousTheme);
  await application.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.setSize(size.width, size.height);
    win.setMinimumSize(size.minWidth, size.minHeight);
  }, previousWindow);
  await page.waitForTimeout(250);

  // Delay the scan reply while recording submit IPC attempts.
  const repeatedDraft = '纯聊天发送反馈';
  const rejectedDraft = '纯聊天发送失败后重试';
  await application.evaluate(({ ipcMain }, { repeatedDraft, rejectedDraft }) => {
    const scanChannel = 'desktop:secret-scan';
    const deliverChannel = 'desktop:deliver';
    const scan = ipcMain._invokeHandlers.get(scanChannel);
    const deliver = ipcMain._invokeHandlers.get(deliverChannel);
    const state = { sends: 0, rejectOnce: true };
    const waiting = new Promise(resolve => { state.release = resolve; });
    state.restore = () => {
      state.release();
      for (const [channel, handler] of [[scanChannel, scan], [deliverChannel, deliver]]) {
        ipcMain.removeHandler(channel);
        ipcMain.handle(channel, handler);
      }
    };
    globalThis.__composerTestSend = state;
    ipcMain.removeHandler(scanChannel);
    ipcMain.removeHandler(deliverChannel);
    ipcMain.handle(scanChannel, async (_, content) => {
      if (content === repeatedDraft) await waiting;
      return { findings: [] };
    });
    ipcMain.handle(deliverChannel, (event, envelope) => {
      const command = envelope.command;
      if (command.type === 'submit_message') {
        if (command.content === repeatedDraft) state.sends += 1;
        if (command.content === rejectedDraft && state.rejectOnce) {
          state.rejectOnce = false;
          return { ok: false, error: { kind: 'rejected', message: '发送测试拒绝' } };
        }
      }
      return deliver(event, envelope);
    });
  }, { repeatedDraft, rejectedDraft });
  try {
    await page.locator('#message').fill(repeatedDraft);
    const pending = await page.locator('#message').evaluate(input => {
      const enter = () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
      enter();
      enter();
      const send = document.querySelector('#send');
      send.click();
      const status = document.querySelector('#composer-send-status');
      return { text: status?.textContent ?? '', visible: Boolean(status?.getClientRects().length), disabled: send.disabled };
    });
    if (pending.visible) await shot('send-pending');
    await application.evaluate(() => globalThis.__composerTestSend.release());
    await page.locator('.message.user').filter({ hasText: repeatedDraft }).first().waitFor();
    await settled();
    const sends = await application.evaluate(() => globalThis.__composerTestSend.sends);
    assert.equal(sends, 1, 'repeated Enter or click during the scan must send exactly one command');
    assert.deepEqual(pending, { text: '正在发送…', visible: true, disabled: true });
    assert.equal(await page.locator('#message').inputValue(), '');
    await page.locator('#composer-send-status').waitFor({ state: 'hidden' });
    evidence.single_send_and_immediate_feedback = true;

    await send(rejectedDraft);
    await page.getByRole('alert').filter({ hasText: '发送测试拒绝' }).waitFor();
    assert.equal(await page.locator('#message').inputValue(), rejectedDraft);
    assert.equal(await page.locator('.message.user').filter({ hasText: rejectedDraft }).count(), 0);
    await page.locator('#send').click();
    await page.locator('.message.user').filter({ hasText: rejectedDraft }).waitFor();
    await settled();
    assert.equal(await page.locator('#message').inputValue(), '');
    evidence.rejected_send_keeps_draft_and_can_retry = true;
  } finally {
    await application.evaluate(() => {
      globalThis.__composerTestSend.restore();
      delete globalThis.__composerTestSend;
    });
  }

  evidence.passed = errors.length === 0;
} catch (error) {
  evidence.error = error.stack ?? error.message;
  evidence.passed = false;
  if (page && !page.isClosed()) await shot('duplicates-failure').catch(() => {});
} finally {
  if (application) await application.close().catch(() => {});
  console.log(JSON.stringify(evidence, null, 2));
  process.exit(evidence.passed ? 0 : 1);
}
