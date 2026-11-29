// Windows model-picker lifecycle extras (P11/P12) against the installed app.
//
// Two models let the test distinguish a real per-session model switch from a
// UI-only label, and a second Desktop process proves it adopts the same Runtime
// and creates exactly one session on its first send.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdir, writeFile, rm } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const exe = process.env.LEVELER_DESKTOP_EXE;
const home = process.env.LEVELER_HOME;
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (!exe || !home || !output) throw new Error('LEVELER_DESKTOP_EXE, LEVELER_HOME and LEVELER_ACCEPTANCE_OUTPUT are required');
await mkdir(output, { recursive: true });
await mkdir(home, { recursive: true });
const requests = [];
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  let body = {};
  try { body = JSON.parse(raw || '{}'); } catch { body = {}; }
  const lastUser = [...(body.messages ?? [])].reverse().find(message => message.role === 'user');
  const lastText = typeof lastUser?.content === 'string' ? lastUser.content : JSON.stringify(lastUser?.content ?? '');
  requests.push({ model: body.model ?? null, text: lastText.slice(0, 400), memory: lastText.startsWith('session_id=') || lastText.includes('durable_conversation_json:') });
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const send = (delta, finish) => JSON.stringify({ id: 'pick', object: 'chat.completion.chunk', created: 1, model: body.model ?? 'm1', choices: [{ index: 0, delta, finish_reason: finish }] });
  response.write(`data: ${send({ content: 'OK' }, null)}\n\ndata: ${send({}, 'stop')}\n\ndata: [DONE]\n\n`);
  response.end();
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fx/m1"\n[providers.fx]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}/v1"\napi_key="test-only"\n[models.m1]\nprovider="fx"\nmodel_id="m1"\ncontext_window=131072\n[models.m2]\nprovider="fx"\nmodel_id="m2"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'installed Desktop, two-model fixture, two Desktop processes sharing one Runtime', steps: {} };
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
let app;
let page;
const stop = async () => {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => { if (child.exitCode !== null) { resolve(); return; } child.once('exit', resolve); setTimeout(resolve, 20000); });
  await Promise.race([app.evaluate(({ app: electronApp }) => { setTimeout(() => electronApp.exit(0), 100); return 'scheduled'; }).catch(() => {}), delay(3000)]);
  await exited;
  if (child.exitCode === null) { try { child.kill(); } catch { /* gone */ } }
  await Promise.race([app.close().catch(() => {}), delay(5000)]);
  app = null;
};
async function launch(profile) {
  app = await electron.launch({
    executablePath: path.resolve(exe),
    args: [`--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '45' },
    timeout: 60000,
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(60000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 60000 });
}
const taskCount = async () => (await page.evaluate(() => window.desktop.listTasks({ include_archived: false }))).tasks?.length ?? 0;
const selectedId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
const snapshot = id => page.evaluate(value => window.desktop.snapshot(value), id);
async function picker(label) {
  await page.locator('#model-picker').click();
  await page.waitForSelector('.menu');
  const item = page.locator('.menu .menu-item').filter({ hasText: label }).first();
  await item.click();
  await page.waitForFunction(() => !document.querySelector('.menu'));
}
async function send(text, marker) {
  const before = await page.locator('.message.assistant .markdown').count();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  await page.waitForFunction(({ before }) => document.querySelectorAll('.message.assistant .markdown').length > before
    && !['运行中', '等待你处理'].includes(document.querySelector('#conversation-status')?.textContent ?? ''), { before }, { timeout: 120000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled);
}
try {
  // P11: per-session model state is the Runtime's, not a shared UI label.
  await launch(process.env.LEVELER_USER_DATA_A);
  assert.equal(await taskCount(), 0);
  await send('A 会话', 'OK');
  const sessionA = await selectedId();
  const modelA = (await snapshot(sessionA)).model;
  assert.deepEqual(modelA, { provider: 'fx', model: 'm1' });
  await page.locator('#new-session').click();
  await page.waitForFunction(() => !document.querySelector('.session-row[aria-selected="true"]'));
  await send('B 会话', 'OK');
  const sessionB = await selectedId();
  assert.notEqual(sessionB, sessionA);
  const afterCreate = await taskCount();
  assert.equal(afterCreate, 2);
  await picker('m2');
  const modelB = (await snapshot(sessionB)).model;
  assert.deepEqual(modelB, { provider: 'fx', model: 'm2' });
  assert.equal(await taskCount(), afterCreate, 'switching a model in B must not create a session');
  await send('B 使用 m2', 'OK');
  const bRequest = requests.filter(item => !item.memory && item.text.includes('B 使用 m2')).at(-1);
  assert.ok(bRequest, 'B request missing');
  assert.equal(bRequest.model, 'm2');
  // Back to A: its model and Runtime identity are unchanged.
  await page.locator(`.session-row[data-session-id="${sessionA}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  assert.deepEqual((await snapshot(sessionA)).model, { provider: 'fx', model: 'm1' });
  assert.equal(await taskCount(), afterCreate);
  await send('A 仍是 m1', 'OK');
  const aRequest = requests.filter(item => !item.memory && item.text.includes('A 仍是 m1')).at(-1);
  assert.equal(aRequest.model, 'm1');
  evidence.steps.p11 = { state: 'PASS', session_a: sessionA, session_b: sessionB, a_model: 'm1', b_model: 'm2', separate_requests: true };

  // P12: a second Desktop adopts the same Runtime and creates exactly one
  // session on its first send.
  const firstInfo = await page.evaluate(() => window.desktop.runtimeInfo());
  const firstProcess = app.process().pid;
  await stop();
  await launch(process.env.LEVELER_USER_DATA_B);
  const baseline = await taskCount();
  assert.equal(baseline, 2);
  await page.locator('#model-picker').click();
  await page.waitForSelector('.menu');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu'));
  assert.equal(await taskCount(), baseline, 'browsing the picker in a second Desktop must not create a session');
  await send('第二实例 会话', 'OK');
  assert.equal(await taskCount(), baseline + 1, 'the second Desktop creates exactly one session on send');
  const secondInfo = await page.evaluate(() => window.desktop.runtimeInfo());
  assert.equal(secondInfo.runtime_id, firstInfo.runtime_id);
  assert.equal(secondInfo.pid, firstInfo.pid);
  evidence.steps.p12 = {
    state: 'PASS',
    baseline,
    after: await taskCount(),
    same_runtime: true,
    runtime_pid: secondInfo.pid,
    first_desktop_pid: firstProcess,
    second_desktop_pid: app.process().pid,
  };
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  console.error(JSON.stringify(evidence, null, 2));
} finally {
  await stop();
  await new Promise(resolve => server.close(resolve));
  if (process.env.LEVELER_KEEP_ACCEPTANCE_HOME !== '1') await rm(home, { recursive: true, force: true }).catch(() => {});
  await writeFile(path.join(output, 'model-picker-lifecycle-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
}
process.exit(evidence.passed ? 0 : 1);
