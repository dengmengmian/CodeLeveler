// Two Desktop instances, one Runtime. Windows must not start a second host
// for the same home, and closing one window must not take the shared Runtime
// away from the other.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-multi-desktop-'));
const home = path.join(temporary, 'home');
await mkdir(home, { recursive: true });
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:9"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });
const evidence = { scope: 'two real Desktop processes sharing one isolated home and Runtime; test-only config, no model call', steps: {} };
const launches = [];
const start = async label => {
  const app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, `profile-${label}`)}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, `../../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20' },
  });
  const page = await app.firstWindow();
  page.setDefaultTimeout(60000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'), null, { timeout: 60000 });
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status').textContent !== '连接 Runtime…', null, { timeout: 60000 });
  launches.push({ label, app, page });
  return { app, page, info: await page.evaluate(() => window.desktop.runtimeInfo()) };
};
try {
  const first = await start('a');
  const second = await start('b');
  evidence.steps.identities = {
    a: { runtime_id: first.info.runtime_id, pid: first.info.pid, build: first.info.build },
    b: { runtime_id: second.info.runtime_id, pid: second.info.pid, build: second.info.build },
  };
  assert.equal(second.info.runtime_id, first.info.runtime_id, 'the second Desktop must adopt the same Runtime identity');
  assert.equal(second.info.pid, first.info.pid, 'the second Desktop must not start a second serving process');

  // Closing the second window leaves the first connected to the same Runtime.
  const secondProcess = second.app.process();
  const secondExited = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('the second Desktop did not exit')), 30000);
    secondProcess.once('exit', () => { clearTimeout(timer); resolve(); });
  });
  await second.page.evaluate(() => window.close());
  await secondExited;
  launches.splice(1, 1);
  await first.page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  const after = await first.page.evaluate(() => window.desktop.runtimeInfo());
  evidence.steps.after_second_close = { runtime_id: after.runtime_id, pid: after.pid, still_connected: true };
  assert.equal(after.runtime_id, first.info.runtime_id);
  assert.equal(after.pid, first.info.pid);
  await first.page.screenshot({ path: path.join(output, 'multi-desktop-survivor.png') });
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  throw error;
} finally {
  const { writeFileSync, mkdirSync } = await import('node:fs');
  mkdirSync(output, { recursive: true });
  writeFileSync(path.join(output, 'multi-desktop-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  for (const { app } of launches) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
}
