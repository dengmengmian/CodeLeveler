// Real Electron renderer + synthetic runtime peer: duplicate rendering and
// repeated send gestures.
//
// The peer is a fixture (no provider/tool execution is claimed); the renderer,
// reducer, merge and DOM are the real ones. This is the visual companion to
// the deterministic reducer tests: one final answer, one turn error after the
// terminal-time history reload.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, chmod } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-r6a-duplicates-'));
let wrapper;
if (process.platform === 'win32') {
  // Windows cannot spawn the shebang peer. Compile a tiny stdio pump so the
  // product's fixed `spawn(binary, ['desktop-bridge'])` still reaches the same
  // fixture through an executable, exactly as it would reach the real bridge.
  const fixture = path.join(root, 'test/fixtures/conversation-architecture.cjs');
  const source = path.join(temporary, 'bridge.cs');
  wrapper = path.join(temporary, 'bridge.exe');
  const literal = value => JSON.stringify(value);
  await writeFile(source, `using System;
using System.Diagnostics;
using System.Threading;
class Pump {
  static int Main(string[] args) {
    var psi = new ProcessStartInfo(${literal(process.execPath)}, ${literal('"' + fixture.replaceAll('"', '\\"') + '"')});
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
  await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/conversation-architecture.cjs'))}\n`);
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
  const toggle = failureRow.getByText('查看详情', { exact: true });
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
