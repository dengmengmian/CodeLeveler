// Real Electron UI with the existing scripted bridge. All sessions, tool
// results and approvals in this test are synthetic and local to the fixture.
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const dir = await mkdtemp(path.join(os.tmpdir(), 'leveler-turn-process-'));
const peer = path.join(root, 'test/fixtures/conversation-architecture.cjs');
const wrapper = path.join(dir, 'bridge');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
let app;
try {
  await writeFile(wrapper, '#!/bin/sh\nexec ' + quote(process.execPath) + ' ' + quote(peer) + '\n', { mode: 0o700 });
  app = await electron.launch({
    args: [root, '--user-data-dir=' + path.join(dir, 'profile')],
    env: { HOME: dir, PATH: process.env.PATH, TMPDIR: dir, LEVELER_HOME: dir, LEVELER_BINARY: wrapper },
  });
  const page = await app.firstWindow();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(10000);
  const open = () => page.locator('.session-row[data-session-id="architecture"]').click();
  const toggles = page.locator('#conversation button.turn-process-toggle[aria-expanded]');
  const final = text => page.locator('.message.assistant.final').filter({ hasText: text });
  const tool = id => page.locator('.tool-row[data-tool-id="' + id + '"]');
  async function send(text) {
    await page.locator('#attachment-add:enabled').waitFor();
    await page.locator('#message').fill(text);
    await page.locator('#send:enabled').click();
  }
  async function shot(name) {
    if (!output) return;
    await mkdir(output, { recursive: true });
    await page.screenshot({ path: path.join(output, 'turn-process-' + name + '.png'), scale: 'css' });
  }

  await open();
  // The scripted bridge does not implement unrelated startup services.
  if (output) await page.locator('.toast').first().waitFor({ state: 'hidden' });
  await send('运行中');
  const command = tool('run-1');
  await command.locator('.tool-summary').waitFor();
  assert.equal(await command.getAttribute('data-status'), 'running');
  assert.equal(await toggles.count(), 0);
  await shot('running');
  const answer = final('命令执行完成');
  await answer.waitFor();
  await page.locator('.turn-receipt[data-status="answered"]').waitFor({ state: 'attached' });
  assert.equal(await toggles.count(), 1, 'the settled command must have a process disclosure');
  const first = toggles.first();
  assert.equal(await first.getAttribute('aria-expanded'), 'false');
  assert.equal(await command.isVisible(), false);
  await shot('collapsed');
  await first.press('Enter');
  await command.waitFor();
  assert.equal(await first.getAttribute('aria-expanded'), 'true');
  assert.equal(await answer.isVisible(), true);
  await first.press('Space');
  await command.waitFor({ state: 'hidden' });
  assert.equal(await answer.isVisible(), true);

  await send('调查配置和测试');
  const result = final('已定位问题');
  await result.waitFor();
  const second = toggles.nth(1);
  await second.waitFor();
  assert.equal(await second.getAttribute('aria-expanded'), 'false');
  assert.match(await second.innerText(), /1\s*[项条]?失败/);
  const narration = page.locator('.message.narration').filter({ hasText: '我先检查配置和测试' });
  assert.equal(await narration.isVisible(), false);
  await second.scrollIntoViewIfNeeded();
  const anchor = await second.boundingBox();
  await second.click();
  await narration.waitFor();
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.ok(Math.abs((await second.boundingBox()).y - anchor.y) <= 2, 'expansion shifted the clicked disclosure');
  assert.equal(await command.isVisible(), false, 'expanding one turn must not expand another');
  assert.equal(await result.isVisible(), true);
  await page.locator('.execution-tools > .execution-summary').click();
  await tool('c2').waitFor();
  assert.match(await tool('c2').innerText(), /退出码 1/);
  await shot('expanded');

  await send('审批写入');
  await page.locator('#takeover .approval-card').waitFor();
  const writing = tool('w1');
  await writing.waitFor();
  assert.equal(await writing.getAttribute('data-status'), 'waiting');
  assert.equal(await toggles.count(), 2);
  assert.equal(await tool('c2').isVisible(), true, 'subsequent updates must preserve an expanded turn');
  await writing.locator('.tool-summary').click();
  await writing.locator('.tool-details').waitFor();
  await page.getByRole('button', { name: '拒绝', exact: true }).click();
  await final('已取消写入').waitFor();
  assert.equal(await writing.locator('.tool-details').isVisible(), true, 'settlement closed actively inspected details');
  assert.equal(await writing.getAttribute('data-status'), 'failed');
  await shot('inspected');

  await send('失败重载');
  await page.locator('.turn-error-row').waitFor();
  assert.match(await page.locator('.turn-error-row').innerText(), /模型服务暂时不可用/);
  await shot('failure');

  await page.reload();
  await open();
  await result.waitFor();
  await page.locator('.turn-error-row').waitFor();
  assert.equal(await second.getAttribute('aria-expanded'), 'false');
  assert.match(await first.innerText(), /用时/);
  assert.equal(await narration.isVisible(), false);
  await page.keyboard.press(shortcut('f'));
  await page.locator('#find-input').fill('我先检查配置和测试');
  await narration.waitFor();
  assert.equal(await second.getAttribute('aria-expanded'), 'true');
  assert.equal(await answer.isVisible(), true);
  assert.deepEqual(errors, []);
} finally {
  if (app) {
    const child = app.process();
    // Let Playwright detach its debugger and wait for the process before removing the profile.
    await app.close();
    assert.equal(child.exitCode, 0, 'Electron must exit cleanly before removing the profile');
  }
  await rm(dir, { recursive: true, force: true, maxRetries: 5 });
}
console.log('Turn process disclosure passed: live, settled, keyboard, drill-down, approval, failure, history and search.');
