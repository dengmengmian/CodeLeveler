// Real Electron recovery acceptance: kill the Runtime while user shells run,
// let the Desktop bridge revive it, and prove no ghost Running or re-execute.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { execFile } from 'node:child_process';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-user-shell-recovery-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home); await mkdir(workspace); await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), 'recovery acceptance\n');
const requests = [];
const server = createServer(async (req, res) => {
  let raw = '';
  for await (const part of req) raw += part;
  requests.push(raw);
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  res.write('data: ' + JSON.stringify({ id: 'r', object: 'chat.completion.chunk', created: 1, model: 'f', choices: [{ index: 0, delta: { content: 'OK' }, finish_reason: null }] }) + '\n\n');
  res.write('data: ' + JSON.stringify({ id: 'r', object: 'chat.completion.chunk', created: 1, model: 'f', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }) + '\n\n');
  res.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model = "f/m"
[providers.f]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"
[models.m]
provider = "f"
model_id = "m"
context_window = 131072
`);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const ps = () => new Promise((resolve, reject) => execFile('ps', ['-axo', 'pid=,ppid=,pgid=,command='], (error, stdout) => error ? reject(error) : resolve(stdout.split('\n').map(line => {
  const match = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line);
  return match ? { pid: +match[1], ppid: +match[2], pgid: +match[3], command: match[4] } : null;
}).filter(Boolean))));
const waitFor = async (predicate, message, timeout = 60000) => {
  const started = Date.now();
  while (Date.now() - started < timeout) { const value = await predicate(); if (value) return value; await sleep(150); }
  throw new Error(message);
};
const rows = page => page.evaluate(() => [...document.querySelectorAll('.user-shell-row')].map(node => ({
  key: node.dataset.key, status: node.dataset.status,
  command: node.querySelector('.user-shell-command')?.textContent ?? '',
  state: node.querySelector('.user-shell-status')?.textContent ?? '',
})));

const report = { scope: 'real Electron + real Runtime restart; plain and interactive user shells', provider_requests: 0 };
let app;
try {
  app = await electron.launch({ args: [root, '--user-data-dir=' + path.join(temporary, 'profile')], env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5' } });
  const page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(base => document.querySelector('#workspace-picker')?.textContent.includes(base), path.basename(workspace));
  await page.locator('#message').fill('create');
  await page.locator('#message').press('Enter');
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  await sleep(800);
  report.provider_requests = requests.length;

  // Plain execution: the non-PTY child is the case macOS cannot reap by
  // itself, so the orphan guard must end it when the runtime dies.
  await page.locator('#message').fill('!sleep 120');
  await page.locator('#message').press('Enter');
  const plain = await waitFor(async () => (await ps()).find(row => row.command === 'sleep 120') ?? null, 'plain child never started');
  report.plain = { pid: plain.pid, runtime: plain.ppid };
  process.kill(plain.ppid, 'SIGKILL');
  await waitFor(async () => !(await ps()).find(row => row.pid === plain.pid) || null, 'orphan guard did not end the plain child', 15000);
  report.plain_orphan_reaped = true;
  const plainRow = await waitFor(async () => (await rows(page)).find(row => row.command === 'sleep 120' && !['running', 'background'].includes(row.status)) ?? null, 'plain row stayed running after runtime death', 90000);
  report.plain_row = plainRow;
  if (plainRow.status !== 'unknown') throw new Error(`a lost plain execution must project unknown, got ${plainRow.status}`);

  // The revived runtime must accept the same session for the next command.
  await page.locator('#message').fill('!pwd');
  await page.locator('#message').press('Enter');
  const pwd = await waitFor(async () => (await rows(page)).find(row => row.command === 'pwd' && row.status === 'success') ?? null, 'the revived runtime did not run a new plain shell', 90000);
  report.after_revival_plain = pwd;

  // Interactive execution: its PTY dies with the runtime and the tab must not
  // keep claiming it is live.
  await page.locator('#message').fill('!python3 -i');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await page.waitForFunction(() => document.querySelector('.terminal-view.user-shell-view')?.dataset.status === 'running');
  const runtime = await waitFor(async () => (await ps()).find(row => row.command.includes(workspace) && row.command.includes(' serve')) ?? null, 'revived runtime not observable');
  const repl = await waitFor(async () => (await ps()).find(row => row.ppid === runtime.pid && !row.command.includes('leveler-orphan-guard')) ?? null, 'interactive child never started');
  report.interactive = { pid: repl.pid, runtime: repl.ppid };
  process.kill(repl.ppid, 'SIGKILL');
  await waitFor(async () => !(await ps()).find(row => row.pid === repl.pid) || null, 'interactive child survived the runtime', 15000);
  const interactiveTab = await waitFor(async () => {
    const status = await page.evaluate(() => document.querySelector('.terminal-view.user-shell-view')?.dataset.status ?? null);
    return status && status !== 'running' && status !== 'starting' ? status : null;
  }, 'interactive tab still claims to be running', 90000);
  report.interactive_tab_status = interactiveTab;
  if (interactiveTab !== 'unknown') throw new Error(`the lost interactive execution must project unknown, got ${interactiveTab}`);
  const interactiveRow = await waitFor(async () => (await rows(page)).find(row => row.command === 'python3 -i' && row.status === 'unknown') ?? null, 'interactive row did not project unknown');
  report.interactive_row = interactiveRow;

  // No command was replayed by the restart.
  const finalRows = await rows(page);
  report.final_rows = finalRows;
  if (finalRows.filter(row => row.command === 'sleep 120').length !== 1) throw new Error('the plain command was executed more than once');
  if (finalRows.filter(row => row.command === 'python3 -i').length !== 1) throw new Error('the interactive command was executed more than once');
  if (finalRows.some(row => ['running', 'background'].includes(row.status))) throw new Error('a ghost Running row survived the restart');
  report.passed = true;
} catch (error) {
  report.passed = false;
  report.error = error.message;
  throw error;
} finally {
  const leftovers = (await ps()).filter(row => row.command === 'sleep 120' || row.command.includes('python3 -i'));
  report.cleanup = leftovers;
  for (const row of leftovers) { try { process.kill(-row.pgid, 'SIGKILL'); } catch { try { process.kill(row.pid, 'SIGKILL'); } catch { /* gone */ } } }
  await writeFile(path.join(output, 'user-shell-recovery.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify(report, null, 2));
  if (app) {
    await Promise.race([app.close(), sleep(5000).then(() => app.evaluate(({ app: host }) => host.exit(0)).catch(() => {}))]);
    try { app.process()?.kill('SIGKILL'); } catch { /* already gone */ }
  }
  await new Promise(resolve => server.close(resolve));
}
