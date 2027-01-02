// Background task acceptance: real Runtime process lifecycle driven through the
// Desktop composer and the header jobs popover.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-background-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
const server = createServer(async (request, response) => {
  let text = '';
  for await (const chunk of request) text += chunk;
  let body = {};
  try { body = JSON.parse(text); } catch {}
  const names = (body.tools ?? []).map(tool => tool.function?.name);
  if (!names.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'mem', choices: [{ index: 0, message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  const messages = body.messages ?? [];
  // A finished background job injects a continuation turn as a user message;
  // the fixture must answer the original BG_ request, not the continuation.
  const userText = message => typeof message?.content === 'string' ? message.content : JSON.stringify(message?.content ?? '');
  const userEntries = messages
    .map((message, index) => ({ message, index }))
    .filter(entry => entry.message.role === 'user');
  const bgRequest = [...userEntries].reverse().find(entry => /(^|\s)(BG_|SEED)/.test(userText(entry.message)));
  const lastUser = bgRequest?.message ?? [...userEntries].reverse()[0]?.message;
  const lastText = userText(lastUser);
  const requestIndex = bgRequest?.index ?? messages.findLastIndex(message => message.role === 'user');
  // Count only what follows the BG_ request: a continuation notice adds a new
  // user message after the tool result, and reusing the last user message as
  // the window would look like an unstarted request and start a second task.
  const toolResults = messages.slice(requestIndex + 1).filter(message => message.role === 'tool').length;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const chunk = (delta, finish) => JSON.stringify({ id: 'bg', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason: finish }] });
  if (lastText.startsWith('SEED')) {
    response.write(`data: ${chunk({ role: 'assistant', content: 'BG_SEED_OK' }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'stop')}\n\n`);
    response.end('data: [DONE]\n\n');
    return;
  }
  if (!toolResults) {
    const command = lastText.includes('BG_COMPLETE') ? 'echo complete-ok'
      : lastText.includes('BG_FAIL') ? 'echo failing-line; exit 7'
        : 'i=0; while true; do i=$((i+1)); echo tick-$i; sleep 1; done';
    const args = { command, background: true, background_lifetime: 'runtime' };
    response.write(`data: ${chunk({ role: 'assistant', tool_calls: [{ index: 0, id: `bg-${Date.now()}`, type: 'function', function: { name: 'command', arguments: JSON.stringify(args) } }] }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'tool_calls')}\n\n`);
  } else {
    response.write(`data: ${chunk({ role: 'assistant', content: `BG_DONE_${lastText.includes('BG_FAIL') ? 'FAIL' : lastText.includes('BG_COMPLETE') ? 'COMPLETE' : 'RUN'}` }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'stop')}\n\n`);
  }
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });
const evidence = { scope: 'real Runtime background process lifecycle; test-only provider; full access session' };
const errors = [];
let app;
let page;
const tickPids = () => {
  try { return execFileSync('pgrep', ['-f', 'tick-'], { encoding: 'utf8' }).trim().split(/\s+/).filter(Boolean); }
  catch { return []; }
};
const waitBgExit = ok => page.waitForFunction(expected => globalThis.__bgEvents.some(event => event.type === 'background_task_exited' && event.ok === expected), ok, { timeout: 15000 });
const openJobs = async () => {
  if (await page.locator('#summary-panel').evaluate(node => node.hidden)) {
    await page.locator('#header-summary-toggle').click();
  }
  await page.waitForFunction(() => !document.querySelector('#summary-panel').hidden);
  const link = page.locator('#summary-panel .summary-section-link').filter({ hasText: '后台进程' }).first();
  await link.waitFor();
  await link.click();
  await page.waitForFunction(() => !document.querySelector('#rightbar').hidden
    && !!document.querySelector('.background-tasks-view'));
  return page.locator('.background-tasks-view');
};
const send = async text => {
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  await page.waitForFunction(marker => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes(marker)), `BG_DONE_${text.includes('FAIL') ? 'FAIL' : text.includes('COMPLETE') ? 'COMPLETE' : 'RUN'}`, { timeout: 60000 });
};
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.evaluate(() => { globalThis.__bgEvents = []; window.desktop.onEvent(frame => { if (frame.event === 'runtime' && String(frame.data?.type).startsWith('background_')) globalThis.__bgEvents.push(frame.data); }); });
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  // Create the workspace session with a plain answer first, then switch to
  // full access before any command tool is requested.
  await page.locator('#message').fill('SEED workspace session');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('BG_SEED_OK'));
  await page.locator('#permission-picker').click();
  await page.waitForSelector('.menu .menu-item');
  await page.locator('.menu .menu-item').filter({ hasText: '完全访问' }).click();
  await page.waitForFunction(async id => (await window.desktop.snapshot(id)).mode === 'full_access', await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id'));
  await send('BG_COMPLETE');
  await waitBgExit(true);
  let view = await openJobs();
  assert.match(await view.innerText(), /已完成/);
  assert.match(await view.innerText(), /echo complete-ok/);
  evidence.completed_job_visible = true;
  await send('BG_FAIL');
  await waitBgExit(false);
  view = await openJobs();
  assert.match(await view.innerText(), /已失败/);
  assert.match(await view.innerText(), /exit 7/);
  evidence.failed_job_visible = true;
  await page.evaluate(() => { globalThis.__bgEvents = []; });
  await send('BG_RUN');
  await page.waitForFunction(() => globalThis.__bgEvents.some(event =>
    event.type === 'background_task_started' && event.args?.some(arg => arg.includes('tick-'))), null, { timeout: 15000 });
  // The header is a window drag region; the controls must opt out or macOS
  // consumes their real mouse events before the page sees them.
  assert.equal(
    await page.locator('#conversation-header .header-actions').evaluate(node => getComputedStyle(node).webkitAppRegion),
    'no-drag',
  );
  view = await openJobs();
  assert.match(await view.innerText(), /进行中/);
  assert.match(await view.innerText(), /运行中/);
  await page.waitForTimeout(3000);
  // Selecting a task opens its real Runtime output detail.
  await view.locator('.job-row').first().click();
  await view.locator('.job-output').waitFor({ timeout: 5000 });
  assert.match(await view.locator('.job-output').innerText(), /\[stdout\] tick-/);
  await page.screenshot({ path: path.join(output, 'background-tasks-live-output.png') });
  const pids = tickPids();
  assert.ok(pids.length > 0, 'the Runtime background process is alive before stop');
  // The stop control confirms on a second press; the first press only arms it.
  await view.locator('.job-stop').first().click();
  assert.match(await view.locator('.job-stop').first().innerText(), /确认停止/);
  await page.screenshot({ path: path.join(output, 'background-tasks-stop-armed.png') });
  await page.waitForTimeout(200);
  assert.ok(tickPids().length > 0, 'the armed first press must not stop the process');
  await view.locator('.job-stop').first().click();
  await page.waitForFunction(() => document.querySelector('.background-detail-status')?.textContent?.includes('已停止'), null, { timeout: 15000 });
  assert.match(await view.innerText(), /已停止/);
  for (let index = 0; index < 40 && tickPids().length; index += 1) await page.waitForTimeout(100);
  assert.deepEqual(tickPids(), []);
  evidence.stop_killed_process = { before: pids, after: [] };
  // Back returns to the list without losing other tasks.
  await view.locator('.background-detail-back').click();
  await view.locator('.background-task-list').waitFor();
  evidence.detail_back = true;
  const snapshotId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const snapshot = await page.evaluate(id => window.desktop.snapshot(id), snapshotId);
  assert.deepEqual(snapshot.active_background_tasks ?? [], []);
  evidence.snapshot_has_no_active_task = true;
  // A background result enters model context under the user transport role.
  // Its persisted origin, not its text, must keep it out of the user's turns.
  const authored = ['SEED workspace session', 'BG_COMPLETE', 'BG_FAIL', 'BG_RUN'];
  const userRows = () => page.locator('#conversation .message.user .bubble').allTextContents();
  const notices = snapshot.messages.filter(row => row.kind === 'runtime_notice');
  evidence.background_context_rows = notices.length;
  assert.ok(notices.length >= 2, 'the successful and failed jobs both delivered context');
  assert.deepEqual(snapshot.messages.filter(row => row.role === 'user' && row.kind !== 'runtime_notice').map(row => row.text), authored);
  assert.deepEqual(await userRows(), authored);
  await page.screenshot({ path: path.join(output, 'background-tasks.png') });
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'background-tasks-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors, live_processes: tickPids() });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'background-tasks-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'background-tasks-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  for (const pid of tickPids()) { try { process.kill(Number(pid)); } catch {} }
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
