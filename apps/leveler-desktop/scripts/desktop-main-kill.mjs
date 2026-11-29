// Kill the installed Desktop main process during a real Runtime turn.
//
// The Runtime is a separate daemon; killing Desktop Main must not cancel the
// turn or re-execute its tool. The harness starts a 12s shell command, kills
// only the window-owning Desktop main, waits for the command to finish, then
// restarts Desktop and proves one user turn, one tool card, one final answer,
// one command execution and the same Runtime identity.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const exe = process.env.LEVELER_DESKTOP_EXE;
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (!exe || !output) throw new Error('LEVELER_DESKTOP_EXE and LEVELER_ACCEPTANCE_OUTPUT are required');
await mkdir(output, { recursive: true });
const scratch = await mkdtemp(path.join(process.env.TEMP ?? '/tmp', 'leveler-main-kill-'));
const home = path.join(scratch, 'home');
const workspace = path.join(scratch, 'workspace');
const profile = path.join(scratch, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
const runsFile = path.join(workspace, 'runs.txt');
const commandArgs = ['-NoProfile', '-Command', 'Add-Content -LiteralPath runs.txt -Value RUN; Start-Sleep -Seconds 12'];
const requests = [];
let sawToolResult = false;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  const body = JSON.parse(raw || '{}');
  requests.push({ toolResult: JSON.stringify(body.messages ?? []).includes('tool_call_id') });
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const chunk = (delta, finish) => JSON.stringify({ id: 'kill', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason: finish }] });
  const hasToolResult = (body.messages ?? []).some(message => message.role === 'tool');
  if (!hasToolResult) {
    const args = JSON.stringify({ program: 'powershell.exe', args: commandArgs });
    response.write(`data: ${chunk({ tool_calls: [{ index: 0, id: 'call_kill_1', type: 'function', function: { name: 'run_command', arguments: args } }] }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'tool_calls')}\n\ndata: [DONE]\n\n`);
  } else {
    sawToolResult = true;
    response.write(`data: ${chunk({ content: 'RECOVERY_DONE' }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'stop')}\n\ndata: [DONE]\n\n`);
  }
  response.end();
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'installed Desktop, real Runtime daemon, mock provider; Desktop main killed during a running turn', steps: {} };
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
let app;
let page;
async function launch() {
  app = await electron.launch({
    executablePath: path.resolve(exe),
    args: [`--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120' },
    timeout: 60000,
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(90000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 60000 });
}
const processList = () => execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
  'Get-CimInstance Win32_Process | ForEach-Object { "$($_.ProcessId)|$($_.ParentProcessId)|$($_.Name)|$($_.CommandLine)" }'], { encoding: 'utf8' }).split(/\r?\n/).filter(Boolean);
function desktopMainPid() {
  const rows = processList().map(line => { const [pid, parent, name, ...rest] = line.split('|'); return { pid: Number(pid), parent: Number(parent), name, command: rest.join('|') }; });
  const byPid = new Map(rows.map(row => [row.pid, row]));
  let cursor = app.process().pid;
  const chain = new Set([cursor]);
  for (let depth = 0; depth < 4; depth += 1) {
    const children = rows.filter(row => row.parent === cursor);
    for (const child of children) chain.add(child.pid);
    const next = children.find(child => child.name === 'CodeLeveler.exe' && child.command.includes('--user-data-dir'));
    if (next) cursor = next.pid; else break;
  }
  const candidate = rows.find(row => chain.has(row.pid) && row.name === 'CodeLeveler.exe'
    && row.command.includes(path.resolve(exe)) && row.command.includes(`--user-data-dir=${profile}`));
  return candidate?.pid ?? null;
}
function runtimePidFor(workspacePath) {
  const line = processList().find(item => item.includes('leveler.exe') && item.includes(' serve') && item.includes(workspacePath));
  return line ? Number(line.split('|')[0]) : null;
}
try {
  await launch();
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => (document.querySelector('#workspace-picker')?.textContent ?? '').includes(name), path.basename(workspace));
  // Full access is selected while the workspace is still pending; the new
  // session adopts it, so the shell tool has no approval pause in the window.
  await page.waitForFunction(() => !document.querySelector('#permission-picker')?.disabled);
  await page.locator('#permission-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: '完全权限' }).first().click();
  await page.locator('#message').fill('运行恢复任务');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  await page.waitForFunction(async id => (await window.desktop.snapshot(id)).mode === 'full_access', sessionId);
  const runtimeBefore = await page.evaluate(() => window.desktop.runtimeInfo());
  await page.waitForFunction(() => [...document.querySelectorAll('.tool-row')].some(row => /运行|执行/.test(row.innerText)), null, { timeout: 60000 });
  await page.waitForFunction(() => window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId).then(s => s.task_status === 'running'), null, { timeout: 60000 });
  await page.waitForFunction(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return false;
    const snapshot = await window.desktop.snapshot(id);
    return snapshot.active_tools?.some(tool => tool.name === 'run_command');
  }, null, { timeout: 60000 });
  await page.waitForFunction(() => window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId).then(s => s.active_tools?.some(tool => tool.name === 'run_command')), null, { timeout: 60000 });
  for (let attempt = 0; attempt < 40 && !existsSync(runsFile); attempt += 1) await delay(250);
  assert.ok(existsSync(runsFile), 'the long command must have started before the kill');
  await page.screenshot({ path: path.join(output, 'mainkill-01-running.png') });
  const mainPid = desktopMainPid();
  assert.ok(mainPid, 'the window-owning Desktop main process must be identifiable');
  const runtimePid = runtimePidFor(workspace);
  assert.ok(runtimePid, 'the workspace Runtime daemon must be identifiable');
  assert.notEqual(runtimePid, mainPid, 'the Runtime must not be the Desktop main process');
  evidence.steps.identities = { desktop_main: mainPid, runtime_pid: runtimePid, launched_root: app.process().pid, runtime_before: runtimeBefore, session: sessionId };
  // Kill only this test's Desktop main. The Runtime daemon has its own pid.
  execFileSync('taskkill.exe', ['/PID', String(mainPid), '/F'], { encoding: 'utf8' });
  await delay(1000);
  assert.ok(runtimePidFor(workspace) === runtimePid, 'killing Desktop Main must not stop the Runtime daemon');
  try { await page.screenshot({ path: path.join(output, 'mainkill-02-after-kill.png') }); } catch { /* the page died with Main */ }
  // The in-flight command belongs to the Runtime and continues to completion.
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (existsSync(runsFile) && (await readFile(runsFile, 'utf8')).split(/\r?\n/).filter(Boolean).length >= 1) break;
    await delay(500);
  }
  await delay(12000);
  const runsAfterKill = existsSync(runsFile) ? (await readFile(runsFile, 'utf8')).split(/\r?\n/).filter(Boolean) : [];
  assert.equal(runsAfterKill.length, 1, `the command must execute exactly once: ${runsAfterKill.length}`);
  assert.ok(runtimePidFor(workspace) === runtimePid, 'Runtime must remain alive after the command');
  evidence.steps.during_kill = { runs: runsAfterKill.length, runtime_alive: true };

  // Restart Desktop; the same Runtime and session must come back, and the
  // completed turn must not be duplicated or re-executed.
  app = null;
  page = null;
  await launch();
  await page.waitForSelector(`.session-row[data-session-id="${sessionId}"]`);
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await page.waitForFunction(() => !['连接 Runtime…', '运行中', '等待你处理'].includes(document.querySelector('#conversation-status')?.textContent ?? ''), null, { timeout: 180000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('RECOVERY_DONE')), null, { timeout: 180000 });
  const restored = await page.evaluate(() => ({
    users: document.querySelectorAll('.message.user').length,
    finals: [...document.querySelectorAll('.message.assistant .markdown')].filter(node => node.textContent.includes('RECOVERY_DONE')).length,
    tools: [...document.querySelectorAll('.tool-row')].map(row => row.dataset.toolId ?? row.innerText.slice(0, 40)),
    running: document.querySelectorAll('.running-row').length,
    stopVisible: !document.querySelector('#stop')?.hidden,
  }));
  const runtimeAfter = await page.evaluate(() => window.desktop.runtimeInfo());
  const runsFinal = (await readFile(runsFile, 'utf8')).split(/\r?\n/).filter(Boolean);
  assert.equal(restored.users, 1, 'the turn must appear exactly once');
  assert.equal(restored.finals, 1, 'the final answer must appear exactly once');
  assert.equal(restored.tools.length, 1, 'the tool card must appear exactly once');
  assert.equal(new Set(restored.tools).size, restored.tools.length, 'tool ids must be unique');
  assert.equal(restored.running, 0, 'no phantom running row after restart');
  assert.equal(restored.stopVisible, false, 'no loading control after restart');
  assert.equal(runsFinal.length, 1, 'the command must never execute twice');
  assert.equal(runtimeAfter.runtime_id, runtimeBefore.runtime_id, 'restart must adopt the same Runtime identity');
  assert.equal(runtimeAfter.pid, runtimeBefore.pid, 'restart must reconnect to the same Runtime pid');
  await page.screenshot({ path: path.join(output, 'mainkill-03-restored.png') });
  evidence.steps.recovery = {
    users: restored.users, finals: restored.finals, tools: restored.tools.length, runs: runsFinal.length,
    same_runtime: true, runtime_before: runtimeBefore, runtime_after: runtimeAfter, saw_tool_result: sawToolResult,
  };
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'mainkill-failure.png') }).catch(() => {});
  console.error(JSON.stringify(evidence, null, 2));
} finally {
  if (app) { try { app.process().kill(); } catch { /* gone */ } }
  await new Promise(resolve => server.close(resolve));
  await writeFile(path.join(output, 'desktop-main-kill-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
}
process.exit(evidence.passed ? 0 : 1);
