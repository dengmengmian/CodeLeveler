// R1-B real Electron/Runtime acceptance for browser discovery settings.
// Isolated LEVELER_HOME with a test-only SSE provider; real macOS Launch Services discovery.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r1b-browser-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'output');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });

const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r1b', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: 'OK' }, null));
  response.write(frame({}, 'stop'));
  response.end('data: [DONE]\n\n');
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
const evidence = { scope: 'real Electron/Runtime/DesktopBridge/browser discovery; isolated test home; test-only SSE provider' };
const errors = [];
let app;
let page;
const chromeCount = () => {
  const out = execFileSync('ps', ['-Ao', 'comm='], { encoding: 'utf8' });
  return out.split('\n').filter(line => line.includes('Google Chrome for Testing') || line.includes('safaridriver')).length;
};
const launch = async () => {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
};
const openPresets = async () => {
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  await page.locator('#settings-nav-list button').filter({ hasText: 'Agent 与技能' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content h3')].some(node => node.textContent.includes('Agent 浏览器')), null, { timeout: 30000 });
};
const waitReady = async () => {
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    if (!content) return false;
    if (content.innerText.includes('正在读取可驱动的浏览器')) return false;
    return content.innerText.includes('发现的浏览器') && document.querySelectorAll('.browser-discovery-item').length > 0;
  }, null, { timeout: 30000 });
};
const selectControl = async (label, optionText) => {
  await page.locator(`.select-button[aria-label="${label}"]`).click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: optionText }).first().click();
};

try {
  const before = chromeCount();
  await launch();
  await openPresets();
  await waitReady();
  const content = page.locator('#settings-content');
  const text = await content.innerText();
  assert.match(text, /发现的浏览器/);
  assert.match(text, /只读扫描系统注册/);
  assert.match(text, /自动（当前：Google Chrome for Testing）/);
  const rows = page.locator('.browser-discovery-item');
  const count = await rows.count();
  assert.ok(count >= 2, `expected several real candidates, got ${count}`);
  const rowText = async label => {
    const n = await rows.count();
    for (let i = 0; i < n; i++) {
      const t = await rows.nth(i).innerText();
      if (t.split('\n')[0].trim() === label) return t;
    }
    return '';
  };
  const cft = await rowText('Google Chrome for Testing');
  assert.match(cft, /待首次启动验证/);
  assert.match(cft, /系统注册（Launch Services）/);
  assert.match(cft, /版本 159\.0\.8154\.112/);
  const safari = await rowText('Safari');
  assert.match(safari, /系统默认/);
  assert.match(safari, /允许远程自动化/);
  const ego = await rowText('ego lite');
  assert.match(ego, /当前原生不支持/);
  assert.match(ego, /Skill/);
  const firefox = await rowText('Firefox');
  assert.match(firefox, /当前原生不支持/);
  for (const hidden of ['iTerm', 'Downie', 'ima.copilot', 'cmux', 'DoubaoWork']) {
    assert.doesNotMatch(text, new RegExp(`\\b${hidden.replace('.', '\\.')}\\b`), `${hidden} must not be listed`);
  }
  const pathClosed = await page.locator('.browser-discovery-details').first().getAttribute('open');
  assert.equal(pathClosed, null, 'technical path is collapsed by default');
  // Expand one long path and verify wrapping / no horizontal overflow on narrow window.
  await page.locator('.browser-discovery-details summary').first().click();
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
  await page.setViewportSize({ width: 1080, height: 800 });
  await page.locator('.browser-discovery-details summary').first().click();
  // Keyboard focus and rescan action.
  const rescan = page.locator('button[aria-label="重新扫描浏览器"]');
  await rescan.focus();
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')), '重新扫描浏览器');
  await rescan.press('Enter');
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Agent 浏览器'));
  await waitReady();
  assert.ok((await page.locator('.browser-discovery-item').count()) >= count, 'rescan keeps real candidates');
  const afterScan = chromeCount();
  assert.equal(afterScan, before, 'settings/rescan must not start a browser process');
  await page.locator('.browser-discovery-list').scrollIntoViewIfNeeded();
  await page.waitForTimeout(150);
  await page.screenshot({ path: path.join(output, 'r1b-browser-discovery.png') });
  await content.evaluate(el => el.scrollTo({ top: 0 }));

  // Save default, reopen settings, then restore auto.
  await selectControl('Agent 默认浏览器', /^Google Chrome/);
  await page.locator('#settings-content button', { hasText: '保存浏览器默认' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('浏览器默认已保存')), null, { timeout: 30000 });
  assert.match(await readFile(configPath, 'utf8'), /\[browser\]\s*\ndefault = "chrome"/);
  // R2: browser configuration is hot-applied without restarting Runtime.
  assert.match(await content.innerText(), /无需重启 Runtime/);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
  await openPresets();
  await waitReady();
  assert.match(await page.locator('.select-button[aria-label="Agent 默认浏览器"]').innerText(), /^Google Chrome/);
  await selectControl('Agent 默认浏览器', /^自动/);
  await page.locator('#settings-content button', { hasText: '保存浏览器默认' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes('浏览器默认已保存')), null, { timeout: 30000 });
  const autoConfig = await readFile(configPath, 'utf8');
  assert.doesNotMatch(autoConfig, /\[browser\]/);
  // Empty-state rendering with an explicit empty IPC payload (UI branch; real
  // OS discovery is exercised above). This does not replace real discovery facts.
  await app.evaluate(({ ipcMain }) => {
    ipcMain.removeHandler('desktop:browser-settings');
    ipcMain.handle('desktop:browser-settings', () => ({
      configured: null,
      effective: null,
      options: [
        { id: 'safari', label: 'Safari', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'chrome', label: 'Google Chrome', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'edge', label: 'Microsoft Edge', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
        { id: 'chromium', label: 'Chromium', available: false, state: 'unavailable', launch_verified: false, note: '未检测到可执行文件' },
      ],
      discovered: [],
      restart_required: ['browser'],
    }));
  });
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('没有发现浏览器候选'), null, { timeout: 30000 });
  evidence.empty_state = 'rendered from empty IPC payload (UI branch)';
  await page.screenshot({ path: path.join(output, 'r1b-browser-discovery-empty.png') });

  evidence.discovered_count = count;
  evidence.chrome_for_testing = 'candidate / Launch Services / 待首次启动验证';
  evidence.safari = 'os default / remote automation caveat';
  evidence.unsupported = 'ego lite + Firefox visible; non-browser handlers filtered';
  evidence.rescan = 're-scanned with keyboard, no browser process';
  evidence.save_restart = 'saved chrome, reopened, restored auto';
  evidence.overflow = overflow;
  assert.deepEqual(errors, []);
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r1b-browser-discovery-failure.png') }).catch(() => {});
  console.error(JSON.stringify({ ...evidence, passed: false, error: error.message, errors }, null, 2));
  process.exitCode = 1;
} finally {
  try {
    await Promise.race([
      app?.evaluate(({ app }) => app.exit(0)),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
  } catch { /* the test owns the app */ }
  await new Promise(resolve => server.close(resolve));
}
