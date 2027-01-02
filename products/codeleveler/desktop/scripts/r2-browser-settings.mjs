// R2 real Electron/Runtime acceptance for browser settings:
// discovery, isolated test connection + cancel, manual add/remove, default
// switching, bilingual labels, keyboard, narrow layout, and empty state.
// Isolated LEVELER_HOME with a test-only SSE provider; real macOS discovery.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile, chmod, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r2-browser-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'output');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });

const server = createServer(async (request, response) => {
  for await (const _ of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r2', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: 'OK' }, null));
  response.write(frame({}, 'stop'));
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const configPath = path.join(home, 'config.toml');
const baseConfig = `default_model="fixture/m"
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${server.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
vision=true
reasoning=true
reasoning_style="openai_effort"
supported_efforts=["minimal","low","medium","high"]
reasoning_effort="medium"
`;
await writeFile(configPath, baseConfig, { mode: 0o600 });

const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const evidence = { scope: 'real Electron/Runtime/DesktopBridge/browser R2; isolated test home; test-only SSE provider' };
let step = 'init';
const errors = [];
let app;
let page;
const processCount = () => {
  const out = execFileSync('ps', ['-Ao', 'comm='], { encoding: 'utf8' });
  const markers = ['Google Chrome for Testing', 'safaridriver', 'Slow Browser'];
  if (process.env.R2_MANUAL_BROWSER_APP) markers.push(path.basename(process.env.R2_MANUAL_BROWSER_APP).replace(/\.app$/, ''));
  return out.split('\n').filter(line => markers.some(marker => line.includes(marker))).length;
};
const launch = async () => {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(45000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
};
const openBrowser = async () => {
  if (!(await page.locator('#settings-dialog').getAttribute('open'))) {
    await page.keyboard.press(shortcut(','));
    await page.waitForSelector('#settings-dialog[open]');
  }
  await page.locator('#settings-nav-list button').filter({ hasText: /Agent 与技能|Agent & skills/ }).click();
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    return content && [...content.querySelectorAll('h3')].some(node => /Agent 浏览器|Agent browser/.test(node.textContent));
  }, null, { timeout: 30000 });
  await waitReady();
};
const waitReady = async () => {
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    if (!content) return false;
    if (content.innerText.includes('正在读取可驱动的浏览器') || content.innerText.includes('Reading available browsers')) return false;
    return /发现的浏览器|Discovered browsers/.test(content.innerText) && document.querySelectorAll('.browser-discovery-item').length > 0;
  }, null, { timeout: 45000 });
};
const rowFor = label => page.locator('.browser-discovery-item').filter({ has: page.locator('.browser-discovery-name', { hasText: label }) }).first();

try {
  const before = processCount();
  step = 'launch';
  await launch();
  step = 'openBrowser-first';
  await openBrowser();
  const content = page.locator('#settings-content');
  const text = await content.innerText();
  assert.match(text, /发现的浏览器/);
  assert.match(text, /只读扫描系统注册/);
  const cftRow = rowFor('Google Chrome for Testing');
  const cftText = await cftRow.innerText();
  assert.match(cftText, /待首次启动验证/);
  assert.match(cftText, /系统注册（Launch Services）/);
  assert.match(cftText, /版本 \d+\./);
  for (const hidden of ['iTerm', 'Downie', 'ima.copilot', 'cmux', 'DoubaoWork']) {
    assert.doesNotMatch(text, new RegExp(`\\b${hidden.replace('.', '\\.')}\\b`), `${hidden} must not be listed`);
  }

  // Test connection on a real browser candidate (Chrome for Testing).
  step = 'test-connection-cft';
  await cftRow.locator('button', { hasText: '测试连接' }).click();
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    return content && [...content.querySelectorAll('.browser-discovery-item')].some(row =>
      row.textContent.includes('Google Chrome for Testing') && /已验证|验证失败|不支持/.test(row.textContent));
  }, null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('#settings-content')?.innerText.includes('正在测试连接'), null, { timeout: 60000 });
  const verifiedRow = rowFor('Google Chrome for Testing');
  const verifiedText = await verifiedRow.innerText();
  assert.match(verifiedText, /已验证 · (可使用|部分可用)/, verifiedText);
  evidence.test_connection_success = 'CFT verified through isolated temp profile';
  // Expand technical details and check negotiated protocol/capabilities.
  await verifiedRow.locator('details summary').click();
  const detailsText = await verifiedRow.locator('details').innerText();
  assert.match(detailsText, /协议 cdp/);
  assert.match(detailsText, /能力 /);
  evidence.capabilities_shown = true;
  await page.waitForTimeout(300);
  assert.equal(processCount(), before, 'test connection must clean up its browser process');

  // Manual add of a controlled slow executable (cancellation + remove flow).
  step = 'manual-add-slow';
  const slowDir = path.join(temporary, 'Slow Browser.app/Contents/MacOS');
  const slowExe = path.join(slowDir, 'Slow Browser');
  await mkdir(slowDir, { recursive: true });
  await writeFile(slowExe, '#!/bin/sh\n/bin/sleep 60 &\necho $! > "$TMPDIR/leveler-r2-slow-child.pid"\nwait\n');
  await chmod(slowExe, 0o755);
  const added = await page.evaluate(pathValue => window.desktop.addCustomBrowser({ path: pathValue }), slowExe);
  assert.ok(added && added.added, 'manual add must succeed');
  evidence.manual_added = added.added;
  // Adding the same application/executable again is rejected with an explicit error.
  const duplicateError = await page.evaluate(pathValue => window.desktop.addCustomBrowser({ path: pathValue }).then(() => null, error => error.message), slowExe);
  assert.ok(duplicateError && /已手动添加|已被自动发现/.test(duplicateError), `duplicate add must be rejected: ${duplicateError}`);
  evidence.duplicate_add_rejected = true;
  assert.match(await readFile(configPath, 'utf8'), /\[\[browser\.custom\]\]/);
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await waitReady();
  const slowRow = rowFor('Slow Browser');
  assert.match(await slowRow.innerText(), /待首次启动验证/);
  // Start test connection, then cancel while it is launching/sleeping.
  step = 'test-cancel-slow';
  await slowRow.locator('button', { hasText: '测试连接' }).click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('正在测试连接'), null, { timeout: 15000 });
  await slowRow.locator('button', { hasText: '取消测试' }).click();
  await page.waitForFunction(() => {
    const row = [...document.querySelectorAll('.browser-discovery-item')].find(r => r.textContent.includes('Slow Browser'));
    return row && (/测试已取消|验证失败|\[cancelled\]|cancelled/i.test(row.textContent));
  }, null, { timeout: 30000 });
  // A late result must not show as verified; backend classification is cancelled.
  const cancelledSlow = await rowFor('Slow Browser').innerText();
  assert.match(cancelledSlow, /测试已取消|验证.*cancelled|验证失败|\[cancelled\]/i, cancelledSlow);
  assert.doesNotMatch(cancelledSlow, /已验证 · (可使用|部分可用)/, cancelledSlow);
  await page.waitForTimeout(500);
  assert.equal(processCount(), before, 'cancelled verification must clean up its process');
  const pidFile = path.join(os.tmpdir(), 'leveler-r2-slow-child.pid');
  try {
    const childPid = Number((await readFile(pidFile, 'utf8')).trim());
    if (childPid > 0) {
      let alive = true;
      try { process.kill(childPid, 0); } catch { alive = false; }
      try { process.kill(childPid, 'SIGKILL'); } catch { /* already gone */ }
      assert.equal(alive, false, `cancelled probe child ${childPid} survived`);
    }
    await rm(pidFile, { force: true });
  } catch (error) {
    if (error && error.code !== 'ENOENT') throw error;
  }
  evidence.test_connection_cancel = 'cancelled slow test connection, no process left';

  // Set the manual browser as default via its row action, confirm hot config.
  step = 'set-default-slow';
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await waitReady();
  await rowFor('Slow Browser').locator('button', { hasText: '设为默认' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('浏览器默认已保存')), null, { timeout: 30000 });
  assert.match(await readFile(configPath, 'utf8'), /\[browser\][\s\S]*default = "custom-slow-browser"/);
  assert.match(await content.innerText(), /无需重启 Runtime/);
  assert.ok(!(await content.innerText()).includes('正在保存'), 'save completed');

  // Reopen settings to verify persistence.
  step = 'reopen-settings';
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
  await openBrowser();
  assert.match(await page.locator('.select-button[aria-label="Agent 默认浏览器"]').innerText(), /Slow Browser/);
  evidence.default_persisted = 'custom-slow-browser';

  // Restore auto via menu, then remove the manual entry; the exe stays.
  step = 'restore-auto-remove';
  await page.locator('.select-button[aria-label="Agent 默认浏览器"]').click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: /^自动/ }).first().click();
  await page.locator('#settings-content button', { hasText: '保存浏览器默认' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('浏览器默认已保存')), null, { timeout: 30000 });
  assert.doesNotMatch(await readFile(configPath, 'utf8'), /\n\[browser\]\ndefault/);
  await rowFor('Slow Browser').locator('button', { hasText: '移除' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('已移除手动浏览器')), null, { timeout: 30000 });
  const afterRemove = await readFile(configPath, 'utf8');
  assert.doesNotMatch(afterRemove, /custom-slow-browser/);
  assert.ok(afterRemove.includes('default_model'));
  await page.waitForFunction(() => !document.querySelector('#settings-content')?.innerText.includes('Slow Browser'));
  evidence.manual_remove = 'removed config only';
  // Exe must still exist.
  await readFile(slowExe).then(() => { evidence.app_preserved = true; });

  // Optional real manual browser (e.g. Brave in an isolated path).
  step = 'optional-real-manual';
  if (process.env.R2_MANUAL_BROWSER_APP) {
    const realAdd = await page.evaluate(pathValue => window.desktop.addCustomBrowser({ path: pathValue }), process.env.R2_MANUAL_BROWSER_APP);
    assert.ok(realAdd?.added?.id, 'real manual browser add');
    await page.locator('button[aria-label="重新扫描浏览器"]').click();
    await waitReady();
    const realRow = page.locator(`.browser-discovery-item[data-candidate-id="${realAdd.added.id}"]`).first();
    await realRow.locator('button', { hasText: '测试连接' }).click();
    await page.waitForFunction(id => {
      const row = document.querySelector(`.browser-discovery-item[data-candidate-id="${id}"]`);
      return row && !row.textContent.includes('正在测试连接') && /已验证 · (可使用|部分可用)/.test(row.textContent);
    }, realAdd.added.id, { timeout: 60000 });
    await realRow.locator('details summary').click();
    const realDetails = await realRow.locator('details').innerText();
    assert.match(realDetails, /协议 cdp/);
    evidence.real_manual_details = realDetails.replace(/\s+/g, ' ').slice(0, 600);
    await realRow.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(output, 'r2-real-manual-browser.png') });
    evidence.real_manual_browser = { id: realAdd.added.id, name: realAdd.added.name };
    await realRow.locator('button', { hasText: '移除' }).click();
    await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('已移除手动浏览器')), null, { timeout: 30000 });
  }

  // Long text + narrow layout overflow and keyboard focus.
  step = 'layout-keyboard';
  await page.locator('.browser-discovery-item .browser-discovery-details summary').first().click();
  await page.setViewportSize({ width: 640, height: 720 });
  await page.waitForFunction(() => !document.querySelector('#settings-dialog')?.hasAttribute('hidden'));
  const overflow = await page.evaluate(() => {
    const content = document.querySelector('#settings-content');
    const dialog = document.querySelector('#settings-dialog');
    return {
      doc: document.documentElement.scrollWidth - window.innerWidth,
      content: content ? content.scrollWidth - content.clientWidth : 0,
      dialog: dialog ? dialog.scrollWidth - dialog.clientWidth : 0,
    };
  });
  assert.ok(overflow.doc <= 1 && overflow.content <= 1 && overflow.dialog <= 1, `layout overflow: ${JSON.stringify(overflow)}`);
  evidence.overflow = overflow;
  await page.setViewportSize({ width: 1080, height: 800 });
  const rescan = page.locator('button[aria-label="重新扫描浏览器"]');
  await rescan.focus();
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')), '重新扫描浏览器');
  await rescan.press('Enter');
  await waitReady();
  const afterScan = processCount();
  assert.equal(afterScan, before, 'settings/rescan must not start a browser process');
  await content.evaluate(el => el.scrollTo({ top: 0 }));
  await page.screenshot({ path: path.join(output, 'r2-browser-settings-zh.png') });

  // Bilingual labels driven by configured lang = "en".
  step = 'bilingual';
  await writeFile(configPath, `lang="en"\n${baseConfig}`, { mode: 0o600 });
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Agent browser'), null, { timeout: 30000 });
  const enText = await content.innerText();
  assert.match(enText, /Discovered browsers/);
  assert.match(enText, /Test connection/);
  assert.match(enText, /Add browser/);
  assert.match(enText, /Set as default/);
  evidence.bilingual = 'zh + en browser settings labels rendered';
  await content.evaluate(el => el.scrollTo({ top: 0 }));
  await page.screenshot({ path: path.join(output, 'r2-browser-settings-en.png') });
  await writeFile(configPath, baseConfig, { mode: 0o600 });

  // Empty state from an explicit empty IPC payload (UI branch; real discovery above).
  step = 'empty-state';
  await app.evaluate(({ ipcMain }) => {
    ipcMain.removeHandler('desktop:browser-settings');
    ipcMain.handle('desktop:browser-settings', () => ({
      configured: null, configured_label: null, effective: null, effective_label: null, effective_candidate: null,
      options: [
        { id: 'safari', label: 'Safari', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'chrome', label: 'Google Chrome', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'edge', label: 'Microsoft Edge', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'chromium', label: 'Chromium', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
      ],
      discovered: [], restart_required: [], language: null,
    }));
  });
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('没有发现浏览器候选'), null, { timeout: 30000 });
  evidence.empty_state = 'rendered from empty IPC payload';
  await page.screenshot({ path: path.join(output, 'r2-browser-settings-empty.png') });

  assert.deepEqual(errors, []);
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r2-browser-settings-failure.png') }).catch(() => {});
  const debugRows = page && !page.isClosed() ? await page.evaluate(() => [...document.querySelectorAll('.browser-discovery-item')].map(r => r.innerText)).catch(() => []) : [];
  const debugNote = page && !page.isClosed() ? await page.evaluate(() => document.querySelector('.search-save-note')?.textContent ?? '').catch(() => '') : '';
  console.error(JSON.stringify({ ...evidence, passed: false, step, error: error.message, errors, debugRows, debugNote }, null, 2));
  process.exitCode = 1;
} finally {
  try {
    await Promise.race([
      app?.evaluate(({ app }) => app.exit(0)),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
  } catch { /* the test owns the app */ }
  await new Promise(resolve => server.close(resolve));
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}