// R3 CLI + Desktop cross-process profile conflict acceptance.
// The Desktop UI opens a persistent profile; a separate CLI process must get
// ProfileBusy without closing the Desktop-owned browser, and after Desktop
// closes it the CLI may acquire it. Isolated LEVELER_HOME; no real profile.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawnSync, execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r3-conflict-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });

const server = createServer(async (request, response) => {
  for await (const _ of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: 'OK' }, null));
  response.write(frame({}, 'stop'));
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const configPath = path.join(home, 'config.toml');
await writeFile(configPath, `lang="zh"
default_model="fixture/m"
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
const env = { ...process.env, HOME: home, LEVELER_HOME: home };
const cli = args => spawnSync(leveler, args, { cwd: workspace, env, encoding: 'utf8', timeout: 90000 });
const created = cli(['browser', 'profiles', 'create', '--name', 'Shared', '--browser', 'chrome', '--mode', 'headless', '--kind', 'persistent', '--json']);
assert.equal(created.status, 0, created.stderr || created.stdout);
const shared = JSON.parse(created.stdout);
const profilesPath = path.join(home, 'browser', 'profiles.toml');
const dataDir = path.join(home, 'browser', 'profiles', shared.id, 'data');
const browserPids = () => {
  try {
    return execFileSync('ps', ['-Ao', 'pid=,args='], { encoding: 'utf8' }).split('\n')
      .filter(line => line.includes(dataDir) && !line.includes('--type=') && line.includes('--user-data-dir='));
  } catch { return []; }
};
const evidence = { scope: 'real Electron + CLI cross-process shared persistent Profile conflict', profile_id: shared.id };
const waitFor = async predicate => {
  const deadline = Date.now() + 45000;
  for (;;) {
    const value = await predicate();
    if (value) return value;
    if (Date.now() >= deadline) throw new Error('condition timeout');
    await new Promise(resolve => setTimeout(resolve, 100));
  }
};

let app;
let page;
const errors = [];
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(45000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  await page.locator('#settings-nav-list button').filter({ hasText: 'Agent 与技能' }).click();
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    return content && content.querySelector('#browser-profiles-section') &&
      [...content.querySelectorAll('.browser-profile-item')].some(row => row.textContent.includes('Shared')) &&
      !content.innerText.includes('正在读取浏览器环境');
  }, null, { timeout: 45000 });
  const row = () => page.locator('.browser-profile-item').filter({ has: page.locator('.browser-discovery-name', { hasText: 'Shared' }) }).first();
  await row().locator('button', { hasText: '打开（无界面）' }).click();
  await page.waitForFunction(() => document.querySelector('#browser-profiles-section .search-save-note')?.textContent.includes('环境已以无界面模式打开'), null, { timeout: 45000 });
  await waitFor(() => browserPids().length > 0);
  const firstPids = browserPids();
  evidence.desktop_open = { pids: firstPids, note: await page.locator('#browser-profiles-section .search-save-note').innerText() };

  const conflict = cli(['browser', 'profiles', 'open', shared.id, '--headless']);
  evidence.cli_conflict = { exit: conflict.status, stdout: conflict.stdout.slice(0, 500), stderr: conflict.stderr.slice(0, 500) };
  assert.equal(conflict.status, 75, `expected ProfileBusy exit 75, got ${conflict.status}: ${conflict.stderr}`);
  assert.match(conflict.stderr, /busy|占用/i);
  const stillPids = browserPids();
  evidence.after_conflict_pids = stillPids;
  assert.ok(stillPids.length > 0, 'CLI conflict must not close the Desktop-owned browser');
  assert.match(await row().locator('.browser-discovery-badges').innerText(), /使用中|in use/);

  await row().locator('button', { hasText: '关闭浏览器' }).click();
  await waitFor(() => browserPids().length === 0);
  await page.waitForFunction(() => {
    const row = [...document.querySelectorAll('.browser-profile-item')].find(item => item.querySelector('.browser-discovery-name')?.textContent.includes('Shared'));
    return row && /未打开|Closed/.test(row.querySelector('.browser-discovery-badges')?.textContent ?? '');
  }, null, { timeout: 45000 });

  const after = cli(['browser', 'profiles', 'open', shared.id, '--headless']);
  evidence.cli_after_release = { exit: after.status, stdout: after.stdout.slice(0, 500), stderr: after.stderr.slice(0, 500) };
  assert.equal(after.status, 0, after.stderr || after.stdout);
  assert.match(after.stdout, /opened and closed cleanly/);
  assert.equal(browserPids().length, 0);
  assert.deepEqual(errors, []);
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  console.error(JSON.stringify({ ...evidence, passed: false, error: error.message, errors }, null, 2));
  process.exitCode = 1;
} finally {
  try { await Promise.race([app?.evaluate(({ app }) => app.exit(0)), new Promise(resolve => setTimeout(resolve, 5000))]); } catch {}
  await new Promise(resolve => server.close(resolve));
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
