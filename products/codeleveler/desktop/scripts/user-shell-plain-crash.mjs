// Probe: does a plain (`RunUserShell`, no PTY) child survive a SIGKILL of the
// runtime that owns it? This is observation evidence, not an acceptance.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { execFile } from 'node:child_process';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-plain-crash-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home); await mkdir(workspace); await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), 'plain crash probe\n');
const server = createServer(async (req, res) => {
  for await (const _ of req) { /* drain */ }
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  res.write('data: ' + JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'f', choices: [{ index: 0, delta: { content: 'OK' }, finish_reason: null }] }) + '\n\n');
  res.write('data: ' + JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'f', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }) + '\n\n');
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
function ps() {
  return new Promise((resolve, reject) => execFile('ps', ['-axo', 'pid=,ppid=,pgid=,command='], (error, stdout) => error ? reject(error) : resolve(stdout.split('\n').map(line => {
    const match = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line);
    return match ? { pid: +match[1], ppid: +match[2], pgid: +match[3], command: match[4] } : null;
  }).filter(Boolean))));
}
const report = { scope: 'real Electron + real Runtime; plain RunUserShell; isolated HOME/workspace', probe: 'kill runtime while a non-PTY user shell runs' };
let app;
try {
  app = await electron.launch({ args: [root, '--user-data-dir=' + path.join(temporary, 'profile')], env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' } });
  const page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(base => document.querySelector('#workspace-picker')?.textContent.includes(base), path.basename(workspace));
  await page.locator('#message').fill('create');
  await page.locator('#message').press('Enter');
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  await sleep(1000);
  await page.locator('#message').fill('!sleep 120');
  await page.locator('#message').press('Enter');
  let child = null;
  for (let attempt = 0; attempt < 100 && !child; attempt += 1) {
    child = (await ps()).find(row => row.command === 'sleep 120') ?? null;
    if (!child) await sleep(100);
  }
  report.child_before_kill = child;
  if (!child) throw new Error('no sleep 120 child observed');
  report.runtime_pid = child.ppid;
  process.kill(child.ppid, 'SIGKILL');
  await sleep(2500);
  report.child_after_runtime_sigkill = (await ps()).find(row => row.command === 'sleep 120') ?? null;
  report.orphan_survived = !!report.child_after_runtime_sigkill;
} catch (error) {
  report.error = error.message;
} finally {
  const leftovers = (await ps()).filter(row => row.command === 'sleep 120');
  report.cleanup = leftovers;
  for (const row of leftovers) { try { process.kill(-row.pgid, 'SIGKILL'); } catch { try { process.kill(row.pid, 'SIGKILL'); } catch { /* gone */ } } }
  await writeFile(path.join(output, 'plain-crash-probe.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify(report, null, 2));
  if (app) {
    await Promise.race([app.close(), sleep(4000).then(() => app.evaluate(({ app: host }) => host.exit(0)).catch(() => {}))]);
    try { app.process()?.kill('SIGKILL'); } catch { /* already gone */ }
  }
  await new Promise(resolve => server.close(resolve));
}
