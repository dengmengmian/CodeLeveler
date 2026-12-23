// R2 Desktop window-close lifecycle: an in-flight browser test connection is
// cancelled and its isolated probe process/profile are cleaned when the
// Desktop window closes (the bridge process exits and drops its bridge).
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, chmod, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r2-close-'));
const home = path.join(temporary, 'home');
const profile = path.join(temporary, 'profile');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'output');
await mkdir(home, { recursive: true });
await mkdir(output, { recursive: true });
const server = createServer(async (request, response) => {
  for await (const _ of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r2close', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: 'OK' }, null)); response.write(frame({}, 'stop')); response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const configPath = path.join(home, 'config.toml');
await writeFile(configPath, `default_model="fixture/m"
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
`, { mode: 0o600 });
const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const evidence = { scope: 'Desktop window close cancels in-flight isolated browser verification' };
let app;
let page;
const pidFile = path.join(os.tmpdir(), `leveler-r2-close-child-${process.pid}.pid`);
try {
  const slowDir = path.join(temporary, 'Close Browser.app/Contents/MacOS');
  const slowExe = path.join(slowDir, 'Close Browser');
  await mkdir(slowDir, { recursive: true });
  await writeFile(slowExe, `#!/bin/sh\n/bin/sleep 60 &\necho $! > "${pidFile}"\nwait\n`);
  await chmod(slowExe, 0o755);
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(45000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  await page.locator('#settings-nav-list button').filter({ hasText: 'Agent 与技能' }).click();
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    if (!content) return false;
    if (content.innerText.includes('正在读取可驱动的浏览器')) return false;
    return content.innerText.includes('发现的浏览器') && document.querySelectorAll('.browser-discovery-item').length > 0;
  }, null, { timeout: 45000 });
  const added = await page.evaluate(pathValue => window.desktop.addCustomBrowser({ path: pathValue }), slowExe);
  assert.ok(added?.added?.id, 'custom add');
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Close Browser'), null, { timeout: 30000 });
  const row = page.locator(`.browser-discovery-item[data-candidate-id="${added.added.id}"]`).first();
  await row.locator('button', { hasText: '测试连接' }).click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('正在测试连接'), null, { timeout: 15000 });
  // Wait for the real probe child to start.
  let childPid = 0;
  for (let i = 0; i < 40 && !childPid; i++) {
    try { childPid = Number((await readFile(pidFile, 'utf8')).trim()); } catch { await page.waitForTimeout(100); }
  }
  assert.ok(childPid > 0, 'probe child started');
  evidence.child_pid = childPid;
  // Close the Desktop window and let Electron quit; the bridge stdin closes
  // and the bridge Drop cancels active tests (no manual cancellation IPC).
  await app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    if (win) win.close();
  });
  await app.close().catch(() => {});
  let alive = true;
  for (let i = 0; i < 60; i++) {
    try { process.kill(childPid, 0); } catch { alive = false; break; }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  if (alive) { try { process.kill(childPid, 'SIGKILL'); } catch { /* test cleanup */ } }
  evidence.child_alive_after_close = alive;
  assert.equal(alive, false, `probe child ${childPid} survived window close`);
  // The temporary verification profile directory must be empty/missing.
  const verifyRoot = path.join(home, 'cache/browser-verification-profile/verification');
  const { readdir } = await import('node:fs/promises');
  const leftovers = await readdir(verifyRoot).catch(() => []);
  evidence.profile_leftovers = leftovers;
  assert.deepEqual(leftovers, [], 'verification profile must be cleaned');
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  console.error(JSON.stringify({ ...evidence, passed: false, error: error.message }, null, 2));
  process.exitCode = 1;
} finally {
  try { await Promise.race([app?.evaluate(({ app }) => app.exit(0)), new Promise(resolve => setTimeout(resolve, 3000))]); } catch { /* best effort */ }
  await new Promise(resolve => server.close(resolve));
  await rm(pidFile, { force: true }).catch(() => {});
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}