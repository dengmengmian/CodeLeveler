import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { access, mkdir, mkdtemp, readFile, realpath, rm, utimes, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const appRoot = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-managed-workspaces-'));
const home = path.join(temporary, 'home');
const documents = path.join(temporary, 'Documents');
const base = path.join(documents, 'Leveler');
const binary = process.env.LEVELER_BINARY
  ?? path.resolve(appRoot, `../../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const env = { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '2' };
const providerTools = [];
const opened = [];
let app;
let runtimePid;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw);
  const messages = body.messages ?? [];
  const userIndex = messages.findLastIndex(message => message.role === 'user');
  const user = JSON.stringify(messages[userIndex]?.content ?? '');
  const runs = messages.slice(userIndex + 1).filter(message => message.role === 'tool');
  const tools = (body.tools ?? []).map(tool => tool.function?.name);
  if (!tools.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  providerTools.push(tools);
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const send = (delta, finish_reason) => response.write(`data: ${JSON.stringify({
    id: 'managed-output', object: 'chat.completion.chunk', created: 1, model: 'm',
    choices: [{ index: 0, delta, finish_reason }],
  })}\n\n`);
  let tool;
  if (!runs.length && user.includes('WORKSPACE_REPORT')) {
    tool = { name: 'write', arguments: JSON.stringify({ path: 'outputs/report.txt', content: 'MANAGED_REPORT\n' }) };
  } else if (!runs.length && user.includes('WORKSPACE_FOLLOWUP')) {
    const command = process.platform === 'win32' ? 'type outputs\\report.txt' : 'cat outputs/report.txt';
    tool = { name: 'command', arguments: JSON.stringify({ command }) };
  }
  if (tool) {
    send({ role: 'assistant', tool_calls: [{ index: 0, id: `tool-${providerTools.length}`, type: 'function', function: tool }] }, null);
    send({}, 'tool_calls');
  } else {
    const sawFile = runs.some(message => JSON.stringify(message.content).includes('MANAGED_REPORT'));
    send({ content: user.includes('WORKSPACE_FOLLOWUP') ? (sawFile ? 'RESUMED_REPORT_OK' : 'RESUMED_REPORT_MISSING') : 'REPORT_DONE' }, null);
    send({}, 'stop');
  }
  response.end('data: [DONE]\n\n');
});

async function launch() {
  app = await electron.launch({ args: [appRoot, `--user-data-dir=${path.join(temporary, 'profile')}`], env });
  await app.evaluate(({ app }, directory) => app.setPath('documents', directory), documents);
  const page = await app.firstWindow();
  page.setDefaultTimeout(30_000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  return page;
}

async function send(page, message) {
  await page.locator('#message').fill(message);
  await page.locator('#send').click();
}

async function closeAppAndWaitForRuntime() {
  if (app) await app.close();
  app = null;
  if (!runtimePid) return;
  const deadline = Date.now() + 25_000;
  while (Date.now() < deadline) {
    try {
      process.kill(runtimePid, 0);
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
      runtimePid = null;
      return;
    }
    await delay(100);
  }
  throw new Error('Isolated Runtime did not retire after Desktop closed');
}

try {
  await Promise.all([mkdir(home), mkdir(documents)]);
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${server.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
`, { mode: 0o600 });

  let page = await launch();
  assert.deepEqual(await page.evaluate(() => window.desktop.getManagedWorkspaceBase()), { path: base, custom: false });
  await page.locator('#new-session').click();
  const selected = page.locator('.session-row[aria-selected="true"]');
  await selected.waitFor();
  const id = await selected.getAttribute('data-session-id');
  assert.ok(id);
  runtimePid = (await page.evaluate(() => window.desktop.runtimeInfo())).pid;
  const empty = await page.evaluate(id => window.desktop.snapshot(id), id);
  assert.equal(empty.repository, null);
  assert.ok(!empty.execution_workspace);
  await assert.rejects(access(base), { code: 'ENOENT' });

  await send(page, 'WORKSPACE_REPORT 请生成报告');
  await page.getByText('REPORT_DONE', { exact: true }).waitFor();
  assert.ok(providerTools.some(tools => tools.includes('write')), 'the provider received the write tool');
  const snapshot = await page.evaluate(id => window.desktop.snapshot(id), id);
  assert.equal(snapshot.repository, null);
  const workspace = await realpath(snapshot.execution_workspace);
  assert.equal(path.dirname(path.dirname(workspace)), await realpath(base));
  assert.match(path.basename(path.dirname(workspace)), /^\d{4}-\d{2}-\d{2}$/);
  assert.equal(path.basename(workspace), `chat-${id}`);
  const output = path.join(workspace, 'outputs');
  assert.equal(await readFile(path.join(output, 'report.txt'), 'utf8'), 'MANAGED_REPORT\n');
  const entries = await page.evaluate(id => window.desktop.filesList({ sessionId: id, path: 'outputs' }), id);
  assert.ok(entries.entries.some(entry => entry.path === 'outputs/report.txt'));

  await app.evaluate(({ shell }) => {
    globalThis.__levelerOpenedOutputs = [];
    shell.openPath = async target => { globalThis.__levelerOpenedOutputs.push(target); return ''; };
  });
  await page.getByRole('button', { name: '打开输出文件夹', exact: true }).first().click();
  opened.push(...await app.evaluate(() => globalThis.__levelerOpenedOutputs));
  assert.deepEqual(opened, [output]);

  const previousPid = runtimePid;
  await closeAppAndWaitForRuntime();
  const artifacts = path.join(home, 'state', 'no-workspace', 'artifacts');
  const content = 'Previously unreferenced output';
  const orphan = path.join(artifacts, `${createHash('sha256').update(content).digest('hex')}.txt`);
  await mkdir(artifacts, { recursive: true });
  await writeFile(orphan, content);
  const old = new Date(Date.now() - 3 * 24 * 60 * 60 * 1000);
  await utimes(orphan, old, old);
  page = await launch();
  await page.locator(`.session-row[data-session-id="${id}"]`).click();
  await page.getByText('REPORT_DONE', { exact: true }).waitFor();
  runtimePid = (await page.evaluate(() => window.desktop.runtimeInfo())).pid;
  assert.notEqual(runtimePid, previousPid);
  assert.equal(await realpath((await page.evaluate(id => window.desktop.snapshot(id), id)).execution_workspace), workspace);
  await send(page, 'WORKSPACE_FOLLOWUP 用命令读取原报告');
  await page.getByText('RESUMED_REPORT_OK', { exact: true }).waitFor();
  const cleanupDeadline = Date.now() + 5000;
  while (Date.now() < cleanupDeadline && await access(orphan).then(() => true, () => false)) await delay(50);
  await assert.rejects(access(orphan), { code: 'ENOENT' });

  await page.locator(`.session-row[data-session-id="${id}"] .session-more`).click();
  await page.getByRole('menuitem', { name: '归档', exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: '归档', exact: true }).click();
  await page.locator(`.session-row[data-session-id="${id}"]`).waitFor({ state: 'detached' });
  assert.equal(await readFile(path.join(output, 'report.txt'), 'utf8'), 'MANAGED_REPORT\n');
  console.log('Managed workspace verified across creation, real tools, Runtime restart, and archive.');
} finally {
  await closeAppAndWaitForRuntime();
  await new Promise(resolve => server.close(resolve));
  await rm(temporary, { recursive: true, force: true, maxRetries: 5 });
}
