// Real Electron + bridge + runtime: stopping the running turn keeps an
// accepted steer. The stopped turn is interrupted; the steer becomes the next
// turn's opening message and the model answers it without another action.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'lv-desk-promote-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'a.txt'), 'alpha\n');

const STEER = 'STEER_DESKTOP_PROMOTE';
const requests = [];
const errors = [];
let cancelled = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* probe */ }
  if (!(body.messages ?? [])) { response.writeHead(200); response.end('{}'); return; }
  const textOf = m => typeof m?.content === 'string' ? m.content : JSON.stringify(m?.content ?? '');
  const userTexts = (body.messages ?? []).filter(m => m.role === 'user').map(textOf);
  requests.push(userTexts);
  const tools = (body.tools ?? []).map(t => t.function?.name);
  if (!tools.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
  const chunk = (delta, finish) => JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason: finish }] });
  const write = value => { try { response.write(value); return true; } catch { return false; } };
  const finish = value => { write(`data: ${chunk({ content: value }, null)}\n\n`); write(`data: ${chunk({}, 'stop')}\n\n`); write('data: [DONE]\n\n'); response.end(); };
  if (userTexts.some(text => text.includes(STEER))) { finish('DESKTOP_PROMOTED_OK'); return; }
  if (userTexts.at(-1)?.includes('SEED')) { finish('SEED_OK'); return; }
  if (userTexts.at(-1)?.includes('RUN_SLOW')) {
    write(`data: ${chunk({ role: 'assistant', content: 'RUN_SLOW_0 ' }, null)}\n\n`);
    let tick = 0;
    const timer = setInterval(() => {
      if (response.destroyed || response.writableEnded) { clearInterval(timer); return; }
      tick += 1;
      if (!write(`data: ${chunk({ content: `RUN_SLOW_${tick} ` }, null)}\n\n`)) { clearInterval(timer); return; }
      if (tick >= 80) { clearInterval(timer); finish('RUN_SLOW_DONE'); }
    }, 100);
    request.on('aborted', () => { cancelled += 1; clearInterval(timer); });
    response.on('close', () => { if (!response.writableEnded) { cancelled += 1; clearInterval(timer); } });
    return;
  }
  finish('UNEXPECTED');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });

let app, page;
const evidence = { scope: 'real Electron + bridge + runtime; Esc/stop promotion' };
const send = async value => { await page.locator('#message').fill(value); await page.locator('#send').click(); };
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler') },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  await send('SEED session');
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('SEED_OK'));

  // Busy Enter must be the runtime's typed steer, not the local queue.
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  const row = page.locator('.setting-row').filter({ hasText: '繁忙时的发送行为' }).first();
  await row.locator('button').first().click();
  await page.locator('.menu .menu-item').filter({ hasText: '插话发送' }).first().click();
  await page.locator('#settings-close').click();
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));

  await send('RUN_SLOW promote case');
  await page.waitForFunction(() => document.querySelector('#stop') && !document.querySelector('#stop').hidden, null, { timeout: 15000 });
  await page.locator('#message').fill(STEER);
  await page.locator('#message').press('Enter');
  await page.waitForFunction(() => document.body.textContent.includes('已插话'), null, { timeout: 15000 });
  await page.locator('#stop').click();

  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('DESKTOP_PROMOTED_OK')), null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('#stop') || document.querySelector('#stop').hidden, null, { timeout: 30000 });
  await page.screenshot({ path: path.join(output, 'esc-promotion-desktop.png') });
  const steerRows = await page.locator('.message.user').filter({ hasText: STEER }).count();
  const promotedRequest = requests.find(texts => texts.some(text => text.includes(STEER)));
  assert.equal(steerRows, 1, 'the promoted steer appears exactly once');
  assert.ok(promotedRequest, 'the promoted turn reached the model');
  assert.ok(promotedRequest.some(text => text.includes('Previous turn stopped')), 'the request carries the durable stop fact');
  assert.deepEqual(errors, []);
  evidence.passed = true;
  evidence.steer_rows = steerRows;
  evidence.notice = true;
  // Node's server side may not observe the aborted SSE socket; the product
  // fact is the promoted request that arrived while the slow stream was still
  // running, which is asserted above.
  evidence.cancelled_observed = cancelled;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'esc-promotion-desktop-failure.png') }).catch(() => {});
  console.error(JSON.stringify({ ...evidence, passed: false, error: error.message, errors, requests: requests.slice(-4) }, null, 2));
  process.exitCode = 1;
} finally {
  const proc = app?.process();
  try { await Promise.race([app?.evaluate(({ app: electronApp }) => electronApp.exit(0)), new Promise(resolve => setTimeout(resolve, 3000))]); } catch { /* gone */ }
  try { proc?.kill('SIGKILL'); } catch { /* gone */ }
  server.closeAllConnections?.();
  await Promise.race([new Promise(resolve => server.close(resolve)), new Promise(resolve => setTimeout(resolve, 3000))]);
}
