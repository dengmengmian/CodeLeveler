// R4 real Electron + final candidate runtime + real provider Desktop browser task,
// browser-exit recovery, UI window close during an active task, reopen, runtime
// identity, and best-effort settings load measurement. Isolated home/profile;
// local synthetic HTTP fixture; no real user data.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, rm, readFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../../..');
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r4-task-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const output = process.env.R4_DESKTOP_OUT || path.join(temporary, 'output');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(path.join(workspace, '.leveler'), { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, '.leveler', 'config.yaml'), '{}\n');
const leveler = process.env.LEVELER_BINARY;
if (!leveler) throw new Error('LEVELER_BINARY is required');
const binarySha = createHash('sha256').update(await readFile(leveler)).digest('hex');

const saves = [];
const mutations = {};
const requests = [];
const page = body => `<!doctype html><html><head><title>R4 Desktop Fixture</title></head><body>${body}</body></html>`;
const form = name => `<h1>R4 DESKTOP ${name.toUpperCase()}</h1><label for="name">Name</label><input id="name"><button id="save" onclick="save()">Save</button><div id="status">idle</div><script>function save(){document.getElementById('status').textContent='saving';fetch('/api/save',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({value:document.getElementById('name').value})}).then(r=>r.text()).then(t=>document.getElementById('status').textContent='SAVED '+t);}</script>`;
const pageB = `<h1>PAGE B</h1><label for="field">Field B</label><input id="field"><button id="save" onclick="save()">Save B</button><div id="status">idle</div><script>function save(){document.getElementById('status').textContent='saving';fetch('/api/save',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({kind:'page-b',value:document.getElementById('field').value})}).then(r=>r.text()).then(t=>document.getElementById('status').textContent='SAVED '+t);}</script>`;
const slow = tag => `<h1>SLOW ${tag}</h1><button id="submit" onclick="submitOnce()">Submit Once</button><div id="status">idle</div><script>function submitOnce(){document.getElementById('status').textContent='PENDING';fetch('/api/mutate-slow?tag=${tag}',{method:'POST',headers:{'content-type':'application/json'},body:'{}'}).then(r=>r.text()).then(t=>document.getElementById('status').textContent='DONE '+t);}</script>`;
const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const body = Buffer.concat(chunks).toString();
  const u = new URL(req.url, 'http://127.0.0.1');
  requests.push({ method: req.method, path: u.pathname, query: u.search });
  if (u.pathname === '/form') { res.writeHead(200, {'content-type':'text/html'}); res.end(page(form('form'))); return; }
  if (u.pathname === '/page-b') { res.writeHead(200, {'content-type':'text/html'}); res.end(page(pageB)); return; }
  if (u.pathname === '/slow') { const tag = u.searchParams.get('tag') || 'm'; res.writeHead(200, {'content-type':'text/html'}); res.end(page(slow(tag))); return; }
  if (u.pathname === '/api/save' && req.method === 'POST') {
    let parsed = {}; try { parsed = JSON.parse(body); } catch {}
    saves.push({ ...parsed, ua: req.headers['user-agent'] || '' });
    res.writeHead(200, {'content-type':'text/plain'}); res.end(JSON.stringify(parsed)); return;
  }
  if (u.pathname === '/api/mutate-slow' && req.method === 'POST') {
    const tag = u.searchParams.get('tag') || 'm';
    mutations[tag] = (mutations[tag] || 0) + 1;
    await new Promise(r => setTimeout(r, 3000));
    res.writeHead(200, {'content-type':'text/plain'}); res.end(`mutated ${tag}`); return;
  }
  if (u.pathname === '/favicon.ico') { res.writeHead(204); res.end(); return; }
  res.writeHead(404); res.end('not found');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const base = `http://127.0.0.1:${server.address().port}`;
const config = `default_model = "taotoken/glm-5.3-taotoken"
lang = "en"
[providers.taotoken]
base_url = "https://taotoken.net/api/v1"
api_key_env = "TAOTOKEN_API_KEY"
timeouts = { connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 120 }
[models."glm-5.3-taotoken"]
provider = "taotoken"
model_id = "glm-5.3"
context_window = 1000000
reliable_context = 786432
max_output_tokens = 128000
parallel_tool_calls = false
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
vision = false
`;
await writeFile(path.join(home, 'config.toml'), config, { mode: 0o600 });

const evidence = { scope: 'real Electron + final candidate runtime + real provider Desktop browser task; isolated home; local fixture', binary: { path: leveler, sha256: binarySha } };
let app; let pageHandle; let errors = [];
const sleep = ms => new Promise(r => setTimeout(r, ms));
const processOutput = () => { try { return execFileSync('ps', ['-Axo', 'pid=,args='], { encoding: 'utf8' }); } catch { return ''; } };
const browserProcesses = () => processOutput().split('\n').filter(l => l.includes(aureliaHome()) && l.includes('--user-data-dir=') && !l.includes('--type='));
function aureliaHome() { return home; }
const runtimeProcesses = () => processOutput().split('\n').filter(l => l.includes(leveler) && (l.includes('desktop-bridge') || l.includes('serve') || l.includes('desktop')));
async function fetchJson(pathname) { const r = await fetch(base + pathname); return r.json(); }
const launch = async (label) => {
  errors = [];
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, HOME: home, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  pageHandle = await app.firstWindow();
  pageHandle.setDefaultTimeout(60000);
  pageHandle.on('pageerror', e => errors.push(e.message));
  await pageHandle.waitForFunction(() => window.desktop && document.querySelector('#add-workspace') && document.querySelector('#message'), null, { timeout: 120000 });
  // dialog overrides must happen in the main process
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  if (await pageHandle.locator('#add-workspace').isVisible()) {
    await pageHandle.locator('#add-workspace').click();
    await pageHandle.waitForFunction(name => document.querySelector('#workspace-picker')?.textContent.includes(name), path.basename(workspace), { timeout: 60000 });
  }
  await pageHandle.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
  return pageHandle;
};
const pageSnapshot = async () => pageHandle.evaluate(() => [...document.querySelectorAll('.message')].map(n => ({ role: n.classList.contains('user') ? 'user' : n.classList.contains('assistant') ? 'assistant' : 'other', text: (n.querySelector('.markdown') ?? n).textContent.trim() })));
const busy = async () => pageHandle.evaluate(() => { const s = document.querySelector('#stop'); return !!s && !s.hidden; });
const send = async (text) => {
  await pageHandle.locator('#message').fill(text);
  await pageHandle.waitForFunction(() => { const s = document.querySelector('#send'); const c = document.querySelector('#message'); return !!s && !s.disabled && !s.hidden && !!c && !c.disabled; });
  await pageHandle.locator('#send').click();
  await pageHandle.waitForFunction(() => (document.querySelector('#message')?.value ?? '') === '', null, { timeout: 30000 });
};
const waitText = async (needle, timeout = 180000) => {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    const snap = await pageSnapshot();
    if (snap.some(m => m.role === 'assistant' && m.text.includes(needle))) return snap;
    await sleep(500);
  }
  throw new Error('assistant text never contained ' + needle + ': ' + JSON.stringify(await pageSnapshot()));
};
const waitFor = async (pred, timeout = 60000) => { const end = Date.now() + timeout; while (Date.now() < end) { const v = await pred(); if (v) return v; await sleep(250); } throw new Error('condition timeout'); };

try {
  await launch('main');
  evidence.identity = await pageHandle.evaluate(async () => ({
    brand: document.querySelector('#brand-version')?.textContent ?? null,
    connection: await window.desktop.connectionStatus().catch(() => null),
  }));
  evidence.runtime_processes = runtimeProcesses().map(l => l.trim()).slice(0, 4);
  assert.ok(evidence.runtime_processes.some(l => l.includes(leveler)), 'Desktop must run the provided final candidate binary');
  assert.ok(evidence.identity.brand && /^v1\.0\.30/.test(evidence.identity.brand), 'brand version must show 1.0.30');
  await pageHandle.screenshot({ path: path.join(output, 'r4-desktop-ready.png') });

  // Best-effort Desktop settings load timing (profile list from real discovery).
  const t0 = Date.now();
  await pageHandle.keyboard.press(shortcut(','));
  await pageHandle.waitForSelector('#settings-dialog[open]', { timeout: 15000 });
  await pageHandle.locator('#settings-nav-list button').filter({ hasText: /Agent 与技能|Agent & skills/ }).click();
  await pageHandle.waitForFunction(() => document.querySelector('#browser-profiles-section'), null, { timeout: 30000 });
  evidence.desktop_settings = { open_ms: Date.now() - t0 };
  await pageHandle.locator('#settings-close').click().catch(() => {});
  await pageHandle.waitForFunction(() => !document.querySelector('#settings-dialog[open]'), null, { timeout: 10000 }).catch(() => {});

  // 1. Real provider browser task through the real Desktop UI.
  await send(`Use the browser to open ${base}/form, fill the Name field with 'desktop-r4', click Save, confirm the page shows SAVED, and report the final status.`);
  const formSnap = await waitText('SAVED');
  evidence.task1 = { final_messages: formSnap.filter(m => m.role === 'assistant').slice(-2), saves: saves.slice(), browser_pids: browserProcesses().map(l => l.split(/\s+/)[0]) };
  assert.equal(saves.filter(s => s.value === 'desktop-r4').length, 1, 'Desktop provider task must save exactly once');
  assert.equal(browserProcesses().length, 1, 'one browser instance after first task');
  await pageHandle.screenshot({ path: path.join(output, 'r4-desktop-task-saved.png') });

  // 2. Browser exits while the Desktop stays open; next turn must recover in a new instance.
  const oldPids = browserProcesses().map(l => Number(l.trim().split(/\s+/)[0]));
  for (const pid of oldPids) { try { process.kill(pid, 'SIGKILL'); } catch {} }
  await waitFor(() => browserProcesses().length === 0, 10000);
  await send(`Continue in the browser: open ${base}/page-b, fill Field B with 'desktop-recover', click Save B, confirm SAVED, and report the final status.`);
  const recoverSnap = await waitText('desktop-recover');
  const newPids = browserProcesses().map(l => Number(l.trim().split(/\s+/)[0]));
  evidence.browser_exit_recovery = { old_pids: oldPids, new_pids: newPids, recovered_save: saves.filter(s => s.value === 'desktop-recover').length, final_messages: recoverSnap.filter(m => m.role === 'assistant').slice(-1) };
  assert.equal(saves.filter(s => s.value === 'desktop-recover').length, 1, 'recovered browser save count');
  assert.ok(newPids.length === 1 && !oldPids.includes(newPids[0]), 'new browser instance must serve recovery');
  await pageHandle.screenshot({ path: path.join(output, 'r4-desktop-browser-recovered.png') });

  // 3. Close the UI window during a slow active task; background task must continue; reopen and observe.
  const tag = 'desktop-close';
  await send(`Use the browser to open ${base}/slow?tag=${tag}, click Submit Once exactly once, wait until the page shows DONE, and report the final status. Do not click more than once.`);
  await waitFor(async () => {
    const s = await pageHandle.evaluate(() => [...document.querySelectorAll('.message.assistant')].map(n => n.textContent).join('\n')).catch(() => '');
    return s.includes('Submit') || mutations[tag] >= 1 || (await busy());
  }, 60000);
  await waitFor(() => mutations[tag] >= 1, 30000);
  const runtimeBeforeClose = runtimeProcesses();
  let closeError = null;
  try {
    await app.evaluate(({ dialog }) => {
      globalThis.__r4QuitPrompt = null;
      dialog.showMessageBox = async (...args) => { globalThis.__r4QuitPrompt = args; return { response: 1 }; };
    });
    await app.evaluate(({ BrowserWindow }) => { const w = BrowserWindow.getAllWindows()[0]; if (w) w.close(); });
  } catch (e) { closeError = String(e); }
  let quitPrompt = null;
  try { quitPrompt = await app.evaluate(() => globalThis.__r4QuitPrompt); } catch {}
  await sleep(1200);
  const appAliveAfterClose = (() => { try { return app.process().exitCode === null; } catch { return false; } })();
  evidence.ui_close_during_task = { tag, mutations_at_close: mutations[tag], browser_pids_at_close: browserProcesses().map(l => l.split(/\s+/)[0]), runtime_before_close: runtimeBeforeClose.slice(0, 3), app_alive_after_close: appAliveAfterClose, close_error: closeError, quit_prompt: quitPrompt, quit_prompt_choice: 'cancel(1)' };
  // Background work should finish on the daemon (or already be running on it).
  await sleep(500);
  if (!appAliveAfterClose) {
    // app may have exited with its window; reopen the same profile below.
  }
  // Let the background turn progress while the UI window is closed.
  await sleep(12000);
  const daemonAfterClose = runtimeProcesses();
  evidence.ui_close_during_task.daemon_alive_after_close = daemonAfterClose.some(l => l.includes(leveler));
  evidence.ui_close_during_task.daemon_after_close = daemonAfterClose.slice(0, 3);
  evidence.ui_close_during_task.mutations_after_wait = mutations[tag] || 0;
  // End the now-windowless Electron process for this test profile before relaunch.
  try { await Promise.race([app.evaluate(({ app: a }) => a.exit(0)), sleep(3000)]); } catch {}
  await sleep(1500);
  // Reopen Desktop on the same isolated home/profile/workspace.
  await launch('reopen');
  await pageHandle.waitForFunction(() => document.querySelectorAll('.session-row[data-session-id]').length > 0, null, { timeout: 120000 });
  const rows = await pageHandle.evaluate(() => [...document.querySelectorAll('.session-row[data-session-id]')].map(r => ({ id: r.dataset.sessionId, text: r.textContent.trim() })));
  // Open the session containing the slow task message if visible, otherwise the first row.
  let openedId = null;
  for (const r of rows) {
    const snap = await pageHandle.evaluate(async id => { try { return await window.desktop.snapshot(id); } catch { return null; } }, r.id);
    const blob = JSON.stringify(snap ?? {});
    if (blob.includes('Submit Once')) { openedId = r.id; break; }
  }
  if (!openedId && rows[0]) openedId = rows[0].id;
  if (openedId) {
    await pageHandle.locator(`.session-row[data-session-id="${openedId}"]`).click();
    await openSessionWait(openedId);
    try { await waitText('DONE mutated ' + tag, 30000); } catch {}
  }
  evidence.ui_close_during_task.reopened_session_id = openedId;
  evidence.ui_close_during_task.reopened_snapshot_messages = (await pageSnapshot()).filter(m => m.role === 'assistant').slice(-2);
  evidence.ui_close_during_task.mutations_final = mutations[tag] || 0;
  await pageHandle.screenshot({ path: path.join(output, 'r4-desktop-ui-reopened.png') });
  assert.ok(mutations[tag] === 1, 'slow submit must reach the server exactly once even after UI close');
  assert.ok(evidence.ui_close_during_task.mutations_final === 1);
  evidence.page_errors = errors;
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  evidence.errors = errors;
  if (pageHandle && !pageHandle.isClosed()) await pageHandle.screenshot({ path: path.join(output, 'r4-desktop-task-failure.png') }).catch(() => {});
  console.error(JSON.stringify(evidence, null, 2));
  process.exitCode = 1;
} finally {
  try { await Promise.race([app?.evaluate(({ app: a }) => a.exit(0)), sleep(4000)]); } catch {}
  try { server.closeAllConnections?.(); } catch {}
  await Promise.race([new Promise(resolve => server.close(resolve)), sleep(2000)]);
  try { execFileSync('/usr/bin/pkill', ['-f', temporary]); } catch {}
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
async function openSessionWait(id) {
  await pageHandle.waitForFunction(id => document.querySelector(`.session-row[data-session-id="${id}"]`)?.classList.contains('active'), id, { timeout: 30000 }).catch(() => {});
  await pageHandle.waitForSelector('#message', { timeout: 30000 }).catch(() => {});
}
