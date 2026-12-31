// Exercise late, missing and failed measurements through a test-only bridge.
import assert from 'node:assert/strict';
import { mkdtemp, writeFile, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { desktopLaunchOptions } from './desktop-launch.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const temp = await mkdtemp(path.join(os.tmpdir(), 'context-meter-'));
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const wrapper = path.join(temp, 'peer');
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/context-meter.cjs'))} "$@"\n`, {mode:0o700});
const waitForExit = (child, timeoutMs) => {
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve(true);
  return new Promise(resolve => {
    const timer = setTimeout(() => { child.off('exit', onExit); resolve(false); }, timeoutMs);
    const onExit = () => { clearTimeout(timer); resolve(true); };
    child.once('exit', onExit);
  });
};
const closeApp = async application => {
  if (!application) return;
  const child = application.process();
  const exited = waitForExit(child, 15000);
  try {
    await Promise.race([
      application.evaluate(({ app: electron }) => electron.exit(0)),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
  } catch { /* the process may exit before answering */ }
  await exited;
  await Promise.race([
    Promise.resolve().then(() => application.close()).catch(() => {}),
    new Promise(resolve => setTimeout(resolve, 5000)),
  ]);
  if (child && child.exitCode === null && child.signalCode === null) {
    throw new Error('Electron process is still running after app.exit(0)');
  }
};
const cleanupTemp = async directory => {
  const deadline = Date.now() + 10000;
  let attempts = 0;
  let lastError;
  while (Date.now() < deadline) {
    attempts += 1;
    try {
      await rm(directory, { recursive: true, force: true });
      return attempts;
    } catch (error) {
      lastError = error;
      if (error.code !== 'ENOTEMPTY' && error.code !== 'EBUSY' && error.code !== 'EPERM') throw error;
      await new Promise(resolve => setTimeout(resolve, Math.min(25 * attempts, 250)));
    }
  }
  throw lastError ?? new Error('Temporary directory cleanup timed out');
};
let app;
let primaryError;
let cleanupError;
try {
  app = await electron.launch(desktopLaunchOptions({root, profile:path.join(temp,'profile'),
    env:{...process.env, ELECTRON_RUN_AS_NODE:undefined, LEVELER_BINARY:wrapper, LEVELER_HOME:temp}}));
  const page = await app.firstWindow();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(8000);
  const meter = page.locator('#context-occupancy');
  const open = async id => {
    await page.locator(`.session-row[data-session-id="${id}"]`).click();
    await page.locator(`.session-row[data-session-id="${id}"][aria-selected="true"]`).waitFor();
  };
  const expectReading = async text => {
    await page.waitForFunction(value => document.querySelector('.context-compact')?.textContent === value, text,
      {timeout:3000}).catch(async error => { assert.equal(await meter.innerText(), text); throw error; });
    console.log(text);
  };
  await open('small');
  await expectReading('<1%');
  await meter.click();
  assert.match(await page.locator('#context-overview').innerText(), /<1%/);
  await page.keyboard.press('Escape');
  await open('zero');
  await expectReading('0%');
  await open('late');
  await expectReading('32%');
  await open('failure');
  await expectReading('统计失败');
  await meter.click();
  const panel = page.locator('#token-stats-panel');
  assert.doesNotMatch(await panel.innerText(), /PRIVATE_FAILURE/);
  await panel.getByRole('button', {name:'重试'}).click();
  await expectReading('42%');
  await page.keyboard.press('Escape');
  await open('compact');
  await expectReading('待统计');
  await meter.click();
  assert.match(await panel.innerText(), /压缩/);
  const refresh = panel.getByRole('button', {name:'刷新统计'});
  await page.evaluate(() => {
    const unsubscribe = window.desktop.onEvent(frame => {
      if (frame.session_id === 'compact' && frame.data?.type === 'context_loaded') {
        window.compactionRefresh = frame.data.accounting;
        unsubscribe();
      }
    });
  });
  await refresh.click();
  await page.waitForFunction(() => window.compactionRefresh === null);
  await expectReading('待统计');
  assert.ok(await refresh.isEnabled());
  assert.match(await panel.innerText(), /下一次模型请求/);
  console.log('compact refresh returned no measurement and retained the explanation');
  await page.keyboard.press('Escape');
  await open('late');
  await expectReading('32%');
  await page.evaluate(() => {
    window.desktop.onEvent(frame => {
      if (frame.session_id === 'late' && frame.data?.type === 'context_loaded' && frame.data.accounting === null) {
        window.contextReread = true;
      }
    });
  });
  await app.evaluate(({BrowserWindow}) => {
    const view = BrowserWindow.getAllWindows()[0].webContents;
    view.send('desktop:event',{event:'session_syncing',session_id:'late'});
    const session = {id:'late',goal:'late',task_status:'running',messages:[{id:'u',role:'user',text:'test'}]};
    view.send('desktop:event',{event:'snapshot',session_id:'late',data:session});
    view.send('desktop:event',{event:'runtime',session_id:'late',data:{type:'agent_activity',label:'long activity '.repeat(80)}});
  });
  await page.waitForFunction(() => window.contextReread === true);
  await expectReading('上下文未统计');
  assert.equal(await page.locator('#conversation-status').innerText(), '运行中');
  await app.evaluate(({dialog}, folder) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, temp);
  await page.locator('#add-workspace').click();
  await page.locator('.session-row[data-session-id="late"][aria-selected="false"][data-status="running"]').waitFor();
  assert.deepEqual(errors, []);
} catch (error) {
  primaryError = error;
} finally {
  const cleanupErrors = [];
  try {
    await closeApp(app);
  } catch (error) {
    cleanupErrors.push(error);
  }
  try {
    await cleanupTemp(temp);
  } catch (error) {
    cleanupErrors.push(error);
  }
  // Never throw from finally: the primary failure wins, and a cleanup failure
  // is rethrown after the block only when the run itself succeeded.
  if (primaryError) {
    for (const error of cleanupErrors) console.error('CLEANUP_ERROR', error.message);
  } else if (cleanupErrors.length) {
    cleanupError = cleanupErrors[0];
  }
}
if (primaryError) throw primaryError;
if (cleanupError) throw cleanupError;
