// R6 memory acceptance: the four cross-session memory commands reach the
// Runtime from the Desktop and every result is the Runtime's own.
//
// Real Electron + bridge + runtime on an isolated HOME/LEVELER_HOME/Vault; a
// test-only SSE provider. `/remember` persists a uniquely tagged Markdown
// note under the isolated Vault's 06-Memory, `/memory` lists and previews it,
// `/flush` relays both the configured-disabled outcome and a real capture
// drain, and `/dream` reports the store's real eligibility. Recall is checked
// against the Runtime's own prompt payload, and forget is verified through the
// Runtime's tombstone count and the next request's prompt, not only the file.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import path from 'node:path';
import os from 'node:os';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
// Not a system temp directory: a temp workspace has no workspace memory scope
// (by contract), and a path inside the CodeLeveler repository would borrow its
// git identity. These projects are plain directories under the real HOME. The
// run's HOME, LEVELER_HOME, Vault, Electron profile, config and output all
// live inside this one unique temporary directory and are removed at the end.
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r6-memory-'));
const userHome = path.join(temporary, 'user-home');
const levelerHome = path.join(temporary, 'leveler-home');
const workspace = path.join(temporary, 'workspace');
const secondWorkspace = path.join(temporary, 'workspace-b');
const profile = path.join(temporary, 'profile');
const output = path.join(temporary, 'output');
const configPath = path.join(levelerHome, 'config.toml');
// The explicit Vault lives in LEVELER_HOME; the default Vault would live under
// the isolated HOME. Both stay inside the run's temporary directory, so the
// test discovers which one the Runtime used without touching the real HOME.
const configuredVault = path.join(levelerHome, 'mindspace', 'vault');
const defaultVault = path.join(userHome, 'Documents', 'leveler-mindspace');
const statePath = path.join(levelerHome, 'mindspace', 'state');
await mkdir(userHome, { recursive: true });
await mkdir(levelerHome, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(secondWorkspace, { recursive: true });
await mkdir(output, { recursive: true });

const TOKEN = `R6_MEMORY_${Date.now()}`;
// Created through the CLI from workspace A; distinct from TOKEN so it cannot
// satisfy or disturb the global note's assertions.
const PROJ_TOKEN = `R6_PROJECT_${Date.now()}`;
assert.ok(!PROJ_TOKEN.includes(TOKEN), 'the project token is independent of the global token');
const NOTE = `R6 记忆验收 ${TOKEN}\n\n用户偏好：回答保持简洁；<img src=x onerror=alert(1)> 是文本，不是 HTML。`;
// The user texts this acceptance sends as real turns. The fixture answers each
// with its own marker and records only these turns' prompts, so an older
// answer in the transcript or a toolless auxiliary model call cannot stand in
// for a turn's recall evidence.
const TEST_TURNS = [
  'SLOW_TURN', 'MEMORY_SEED', 'MEMORY_PROMPT_PROBE', 'MEMORY_RESTART_PROBE',
  'MEMORY_SESSION_TWO', 'MEMORY_OTHER_PROJECT', 'MEMORY_FORGET_PROBE', 'MEMORY_CAPTURE_TURN',
];
const memoryConfig = captureEnabled => `default_model="fixture/m"
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${server.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
[memory]
rollout="active"
capture_enabled=${captureEnabled ? 'true' : 'false'}
automatic_dream_enabled=false
manual_dream_enabled=true
batch_dream_enabled=true
[mindspace]
vault_path="mindspace/vault"
state_path="mindspace/state"
auto_capture=${captureEnabled ? 'true' : 'false'}
auto_dream=false
`;

const requests = { total: 0, turns: 0, captures: 0, lastPrompt: '' };
// A test-controlled hold: the slow turn stays in flight until the driver has
// observed the Runtime's running state and checked the IdleOnly refusals.
// A wall-clock delay would make the check depend on machine speed.
let releaseSlowTurn;
const slowTurnGate = new Promise(resolve => { releaseSlowTurn = resolve; });
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  requests.total += 1;
  const body = JSON.parse(raw);
  const tools = (body.tools ?? []).map(tool => tool.function?.name).filter(Boolean);
  const forced = body.tool_choice?.type === 'function' ? body.tool_choice.function?.name : null;
  // Capture extraction must answer with the forced tool call. A noop keeps
  // this acceptance model-free beyond the call itself: no observations means
  // no Dream work and no file churn. Dream's consolidation tool is excluded so
  // a Dream call can never be counted as a capture call.
  const captureTool = tools.find(name => !/consolidat/i.test(name) && /record_memory_observations|^(record|capture|extract)_memory|_observations?$/i.test(name))
    ?? (forced && !/consolidat/i.test(forced) && /observ/i.test(forced) ? forced : null);
  if (captureTool) {
    requests.captures += 1;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: 'r6-capture', object: 'chat.completion', created: 1, model: 'm',
      choices: [{
        index: 0,
        message: {
          role: 'assistant', content: null,
          tool_calls: [{
            id: 'call_capture', type: 'function',
            function: { name: captureTool, arguments: JSON.stringify({ outcome: 'noop', observations: [] }) },
          }],
        },
        finish_reason: 'tool_calls',
      }],
      usage: { prompt_tokens: 8, completion_tokens: 4 },
    }));
    return;
  }
  requests.turns += 1;
  // A real agent turn carries the conversation after a user turn and the
  // agent's tool list; a toolless auxiliary call (such as a title request)
  // must not stand in for it.
  const messageText = message => typeof message.content === 'string'
    ? message.content
    : (Array.isArray(message.content) ? message.content.map(part => part?.text ?? '').join('\n') : '');
  const turnMessage = [...(body.messages ?? [])].reverse().find(message => message.role === 'user'
    && TEST_TURNS.some(marker => messageText(message).includes(marker)));
  const userText = turnMessage ? messageText(turnMessage) : '';
  const slowTurn = tools.length > 0 && userText.includes('SLOW_TURN');
  const testTurn = tools.length > 0 ? TEST_TURNS.find(marker => userText.includes(marker)) ?? null : null;
  // The runtime's own prompt payload is the evidence that memory recall
  // reaches the model; no model claim is involved. Only the test's own turns
  // are recorded, so an auxiliary model call cannot overwrite the last turn.
  if (testTurn) requests.lastPrompt = JSON.stringify(body.messages ?? []);
  // One held turn so the test can observe the IdleOnly policy while the
  // Runtime itself reports a running task.
  if (slowTurn) await slowTurnGate;
  const answer = slowTurn ? 'SLOW_OK' : testTurn ? `MEMORY_TURN_OK ${testTurn}` : 'MEMORY_TURN_OK';
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r6-memory', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: answer }, null));
  response.write(frame({}, 'stop'));
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(configPath, memoryConfig(false), { mode: 0o600 });

const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const evidence = {
  scope: 'real Electron/Runtime memory commands; isolated HOME/LEVELER_HOME/Vault/workspaces; test-only SSE provider',
  token: TOKEN,
  isolation: {
    temporary, home: userHome, leveler_home: levelerHome,
    configured_vault: configuredVault, default_vault: defaultVault,
    state_path: statePath, config_path: configPath, profile, output,
  },
  checks: [],
};
const errors = [];
let app;
let page;
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const check = (name, ok, detail = '') => {
  evidence.checks.push({ name, ok: !!ok, detail });
  assert.ok(ok, `${name}${detail ? ` — ${detail}` : ''}`);
};
const submit = async text => { await page.locator('#message').fill(text); await page.locator('#send').click(); };
// The fixture echoes the turn's own marker into its answer, so an older
// MEMORY_TURN_OK in the transcript cannot pass for this turn's completion,
// and the recorded prompt is this turn's rather than an auxiliary call's.
const submitTurn = async text => {
  await submit(text);
  await page.waitForFunction(marker => [...document.querySelectorAll('.message.assistant .markdown')]
    .some(node => node.textContent.includes(`MEMORY_TURN_OK ${marker}`)), text, { timeout: 90000 });
};
const settle = () => page.waitForFunction(async () => {
  const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
  if (!id) return false;
  // The host can settle before the renderer consumes the terminal event.
  // Wait for both sides before submitting an idle-only memory command.
  try {
    const value = await window.desktop.snapshot(id);
    return !['running', 'waiting_user'].includes(value.task_status ?? value.status)
      && document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId === id
      && document.querySelector('#stop')?.hidden === true
      && document.querySelector('#send')?.hidden === false;
  } catch { return false; }
}, null, { timeout: 90000 });
// The Runtime's own task state is the signal that the held turn is executing;
// button visibility or a fixture delay is not.
const waitRunning = () => page.waitForFunction(async () => {
  const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
  if (!id) return false;
  try { return (await window.desktop.snapshot(id)).task_status === 'running'; } catch { return false; }
}, null, { timeout: 60000 });
// The runtime's MemoryActionFinished result is the only outcome: the inline result or
// toast text is `${label}完成 · <message>` or `${label}失败 · <message>`.
const memoryOutcome = async (label, timeout = 60000) => {
  const result = await page.waitForFunction(value => {
    const dialog = document.querySelector('.memory-dialog[open]');
    const text = (dialog ? dialog.querySelector('.memory-body > :is(.memory-notice, .memory-error)')
      : document.querySelector('.toast-text'))?.textContent ?? '';
    return (text.startsWith(`${value}完成 ·`) || text.startsWith(`${value}失败 ·`)) && text;
  }, label, { timeout });
  const text = await result.jsonValue();
  const ok = text.startsWith(`${label}完成 ·`);
  const marker = text.indexOf(' · ');
  const message = marker >= 0 ? text.slice(marker + 3).trim() : '';
  return { text, ok, message };
};
const composerError = async text => page.waitForFunction(value => document.querySelector('#composer-error')?.textContent.includes(value) && !document.querySelector('#composer-error').hidden, text, { timeout: 30000 });
const composerValue = () => page.locator('#message').inputValue();
// The IdleOnly refusals are decided by the renderer's own session status, which
// can arrive a moment after the Host snapshot reports the turn running. The
// command menu entry for the exact command is disabled with the refusal reason
// only once the renderer knows the turn is running.
const waitComposerRefusal = async (commandId, reason, timeout = 20000) => {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    await page.locator('#message').fill(`/${commandId}`);
    const item = page.locator(`#command-popover [data-command-id="${commandId}"]`);
    let observed = false;
    try {
      if ((await item.count()) > 0) {
        observed = await item.isDisabled() && ((await item.getAttribute('title')) ?? '').includes(reason);
      }
    } catch { /* the menu re-rendered; retry on the next pass */ }
    // Only dismiss the palette that this pass opened; Escape with no palette
    // is left alone so it cannot reach another shortcut.
    if ((await page.locator('#command-popover').count()) > 0) await page.keyboard.press('Escape');
    await page.locator('#message').fill('');
    if (observed) return true;
    await sleep(100);
  }
  return false;
};

// The Vault is plain Markdown. Only 06-Memory notes are user memory; generated
// manifest/index files are excluded from the note count.
async function walkMarkdown(directory) {
  const found = [];
  const visit = async current => {
    let entries;
    try { entries = await readdir(current, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) await visit(full);
      else if (entry.isFile() && entry.name.endsWith('.md') && !entry.name.startsWith('.')) found.push(full);
    }
  };
  await visit(directory);
  return found.sort();
}
const relativeTo = (base, file) => path.relative(base, file).split(path.sep).join('/');
const isGeneratedIndex = relative => /(^|\/)(MEMORY|index|manifest)\.md$/i.test(relative);
async function tokenNotes(vault) {
  const found = [];
  for (const file of await walkMarkdown(path.join(vault, '06-Memory'))) {
    const relative = relativeTo(vault, file);
    if (isGeneratedIndex(relative)) continue;
    let text;
    try { text = await readFile(file, 'utf8'); } catch { continue; }
    if (text.includes(TOKEN)) found.push({ file, relative, text });
  }
  return found;
}
const fileExists = async file => {
  try { await readFile(file); return true; } catch { return false; }
};
const withinVault = (vaultRoot, text) => {
  if (!text) return false;
  const base = path.resolve(vaultRoot);
  const candidates = path.isAbsolute(text)
    ? [path.resolve(text)]
    : [path.resolve(base, text), path.resolve(levelerHome, text), path.resolve(userHome, text)];
  return candidates.some(value => value === base || value.startsWith(base + path.sep));
};
// The documented recall surfaces: the stable Long-term memory prefix block and
// the unified MindSpace recall summary.
const promptHasMemorySection = text => /## Long-term memory|Long-term memory|MindSpace memory and knowledge recall|Cross-session memory|跨会话记忆|长期记忆/.test(text);
// Evidence keeps only content-free facts about the model prompt: the prompt
// itself carries memory text and never belongs in evidence or test output.
const promptFacts = () => ({
  prompt_bytes: requests.lastPrompt.length,
  memory_section: promptHasMemorySection(requests.lastPrompt),
  token_present: requests.lastPrompt.includes(TOKEN),
});
// Host presents completed capture work through status.session; the counters
// live in the details block's 本会话 memory note.
const readSessionCapture = text => {
  const match = /本会话：已捕获\s*(\d+)\s*·\s*待处理\s*(\d+)\s*·\s*失败\s*(\d+)/.exec(text ?? '');
  return match ? { captured: Number(match[1]), pending: Number(match[2]), failed: Number(match[3]) } : null;
};

const appExited = child => !child || child.exitCode !== null || child.signalCode !== null;
// End exactly the Electron instance this test launched: its own child PID,
// never a process-name or directory-wide sweep.
const stopOwnApp = async () => {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => {
    if (appExited(child)) resolve();
    else child.once('exit', resolve);
  });
  try {
    await Promise.race([app.evaluate(({ app: electronApp }) => electronApp.exit(0)), sleep(5000)]);
  } catch { /* the app already exited */ }
  await Promise.race([exited, sleep(5000)]);
  if (!appExited(child)) {
    try { child.kill('SIGTERM'); } catch { /* gone */ }
    await Promise.race([exited, sleep(2000)]);
    if (!appExited(child)) {
      try { child.kill('SIGKILL'); } catch { /* gone */ }
      await Promise.race([exited, sleep(1000)]);
    }
  }
  app = null;
};
const restart = async () => {
  const child = app?.process();
  const exited = new Promise(resolve => {
    if (appExited(child)) resolve();
    else child.once('exit', resolve);
  });
  await page.evaluate(() => window.close()).catch(() => {});
  const closed = await Promise.race([exited.then(() => true), sleep(5000).then(() => false)]);
  if (closed) app = null;
  else await stopOwnApp();
  await launch();
};
// Processes belonging to this run's isolated Runtime only: the command line
// names this run's unique temporary directory and the same runtime binary the
// test launched. This is exact ownership, not a pattern match.
const ownRuntimePids = () => {
  if (process.platform === 'win32') return null;
  const listed = spawnSync('ps', ['-axww', '-o', 'pid=,command='], { encoding: 'utf8' });
  if (listed.error || listed.status !== 0) return null;
  const pids = [];
  for (const line of String(listed.stdout ?? '').split('\n')) {
    const match = /^\s*(\d+)\s+(.+)$/.exec(line);
    if (!match) continue;
    const pid = Number(match[1]);
    if (!Number.isInteger(pid) || pid === process.pid) continue;
    const command = match[2];
    if (!command.includes(temporary)) continue;
    const executable = command.split(/\s+/, 1)[0];
    // Exact absolute path match against the runtime binary this test launched.
    if (path.isAbsolute(executable) && path.resolve(executable) === path.resolve(leveler)) pids.push(pid);
  }
  return pids;
};
// Let the isolated Runtime reach its short idle timeout and exit on its own.
// Only if it is still present after that window are the verified PIDs
// signalled, one PID at a time.
const settleOwnRuntime = async () => {
  const idleWait = 16000;
  if (process.platform === 'win32') {
    // No `ps` here; wait the isolated idle window instead of sweeping by name.
    await sleep(idleWait);
    return { exited: null, owned: [], forced: false };
  }
  let owned = ownRuntimePids();
  if (owned === null) {
    await sleep(idleWait);
    return { exited: null, owned: [], forced: false };
  }
  const deadline = Date.now() + 25000;
  while (owned.length && Date.now() < deadline) {
    await sleep(500);
    owned = ownRuntimePids() ?? [];
  }
  if (!owned.length) return { exited: true, owned: [], forced: false };
  const verified = [...owned];
  for (const pid of verified) { try { process.kill(pid, 'SIGTERM'); } catch { /* exited */ } }
  for (let pass = 0; pass < 6; pass += 1) {
    await sleep(500);
    const remaining = ownRuntimePids() ?? [];
    if (!remaining.length) return { exited: true, owned: verified, forced: true };
    for (const pid of remaining) { try { process.kill(pid, pass < 2 ? 'SIGTERM' : 'SIGKILL'); } catch { /* exited */ } }
  }
  let last = ownRuntimePids() ?? [];
  for (const pid of last) { try { process.kill(pid, 'SIGKILL'); } catch { /* exited */ } }
  if (last.length) { await sleep(300); last = ownRuntimePids() ?? []; }
  return { exited: last.length === 0, owned: verified, forced: true };
};
// Every Leveler path for this run is isolated under its unique temporary
// directory; no real HOME, config, Vault or state is reachable.
const isolatedBaseEnv = () => ({
  HOME: userHome,
  USERPROFILE: userHome,
  XDG_CONFIG_HOME: path.join(userHome, '.config'),
  XDG_DATA_HOME: path.join(userHome, '.local', 'share'),
  XDG_CACHE_HOME: path.join(userHome, '.cache'),
  XDG_STATE_HOME: path.join(userHome, '.local', 'state'),
  LEVELER_HOME: levelerHome,
  LEVELER_BINARY: leveler,
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '15',
});
// The CLI gets only the isolated base variables plus the minimal process
// environment it needs to start; ambient Leveler settings are never passed.
const isolatedCliEnv = () => ({
  PATH: process.env.PATH ?? '/usr/bin:/bin:/usr/sbin:/sbin',
  TMPDIR: process.env.TMPDIR ?? os.tmpdir(),
  LANG: process.env.LANG ?? 'en_US.UTF-8',
  ...isolatedBaseEnv(),
});
async function launch() {
  const env = { ...process.env, ...isolatedBaseEnv() };
  delete env.LEVELER_CONFIG_DIR;
  delete env.ELECTRON_RUN_AS_NODE;
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
}
async function openWorkspace(folder) {
  await app.evaluate(({ dialog }, target) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [target] }); }, folder);
  await page.locator('#add-workspace').click();
  // The picker's tooltip is the selected directory's exact path; the visible
  // label is only its basename.
  await page.waitForFunction(target => document.querySelector('#workspace-picker')?.dataset.tooltip === target, folder, { timeout: 30000 });
}
async function openMemory() {
  await submit('/memory');
  await page.waitForSelector('dialog.memory-dialog[open]', { timeout: 30000 });
  await page.waitForFunction(() => !!document.querySelector('.memory-dialog .memory-rollout')
    && document.querySelectorAll('.memory-dialog .memory-scope').length >= 2, null, { timeout: 30000 });
}
async function selectMemoryNote(expectedRelative) {
  // Select by the token the preview must contain, never by a guessed file name.
  await page.waitForFunction(() => document.querySelectorAll('.memory-dialog .memory-file').length > 0, null, { timeout: 30000 }).catch(() => {});
  const rows = page.locator('.memory-dialog .memory-file');
  const count = await rows.count();
  const readPreview = async (row, listed) => {
    if ((await row.getAttribute('aria-selected')) !== 'true') await row.click();
    // The head names the selection before the read lands; wait for the
    // preview's bytes, not just for the label.
    await page.waitForFunction(value => (document.querySelector('.memory-preview-head')?.textContent ?? '').includes(value)
      && !!document.querySelector('.memory-dialog .memory-content'), listed, { timeout: 15000 });
    return page.locator('.memory-dialog .memory-content').innerText();
  };
  for (let index = 0; index < count; index += 1) {
    const row = rows.nth(index);
    const listed = (await row.locator('.memory-file-path').innerText()).trim();
    if (expectedRelative && listed !== expectedRelative) continue;
    const content = await readPreview(row, listed);
    if (content.includes(TOKEN)) return { row, listed };
  }
  // Fallback: scan every row by the preview token, so a path display change
  // does not decide the selection.
  for (let index = 0; index < count; index += 1) {
    const row = rows.nth(index);
    const listed = (await row.locator('.memory-file-path').innerText()).trim();
    const content = await readPreview(row, listed);
    if (content.includes(TOKEN)) return { row, listed };
  }
  assert.fail('the remembered note is listed and previews its token');
}
const scopeRoots = () => page.evaluate(() => [...document.querySelectorAll('.memory-dialog .memory-scope')]
  .map(scope => scope.querySelector('.memory-scope-root')?.textContent?.trim() ?? ''));
const scopeFiles = () => page.evaluate(() => [...document.querySelectorAll('.memory-dialog .memory-scope')]
  .map(scope => [...scope.querySelectorAll('.memory-file-path')].map(node => (node.textContent ?? '').trim())));
const scopeCounters = index => page.evaluate(i => document.querySelectorAll('.memory-dialog .memory-scope')[i]?.querySelector('.memory-counters')?.textContent ?? '', index);

try {
  await launch();
  await openWorkspace(workspace);
  await submitTurn('MEMORY_SEED');
  await settle();
  const firstSession = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  evidence.session = firstSession;

  // Memory operations stay discoverable by prefix outside the quick list.
  const memoryCommands = { memory: '/mem', remember: '/rem', dream: '/dre', flush: '/flu' };
  await page.locator('#message').fill('/');
  await page.waitForSelector('#command-popover');
  const byId = {};
  for (const id of Object.keys(memoryCommands)) {
    const candidate = page.locator(`#command-popover [data-command-id="${id}"]`);
    assert.equal(await candidate.count(), 0, `${id} is outside the quick list`);
  }
  for (const [id, prefix] of Object.entries(memoryCommands)) {
    await page.locator('#message').fill(prefix);
    const candidate = page.locator(`#command-popover [data-command-id="${id}"]`);
    await candidate.waitFor();
    const disabled = await candidate.isDisabled();
    const badge = await candidate.locator('.badge-unconnected').count();
    assert.equal(disabled, false, `${id} is usable`);
    assert.equal(badge, 0, `${id} claims no unavailable badge`);
    byId[id] = { id, disabled, badge: null };
  }
  await page.keyboard.press('Escape');
  evidence.catalog = byId;

  // `/remember` writes exactly the note; the Markdown file in the isolated
  // Vault is the evidence that the UI text was not the only thing that
  // happened.
  const candidates = [configuredVault, defaultVault];
  const beforeTokenNotes = new Map();
  for (const candidate of candidates) beforeTokenNotes.set(candidate, new Set((await tokenNotes(candidate)).map(note => note.relative)));
  await submit(`/remember ${NOTE}`);
  const rememberOutcome = await memoryOutcome('记忆写入');
  check('remember reports the runtime outcome', rememberOutcome.ok && rememberOutcome.message.length > 0, rememberOutcome.text);
  let vault = null;
  let note = null;
  for (const candidate of candidates) {
    const added = (await tokenNotes(candidate)).filter(entry => !beforeTokenNotes.get(candidate).has(entry.relative));
    const categoryNotes = added.filter(entry => /^06-Memory\/(Profile|Preferences|Relationships|Experiences|Decisions|Daily|Archive|General)\//.test(entry.relative));
    if (!categoryNotes.length) continue;
    assert.equal(categoryNotes.length, 1, `one global memory note was written under ${candidate}`);
    vault = candidate;
    note = categoryNotes[0];
    break;
  }
  assert.ok(note, `a remembered Markdown note exists under an isolated Vault (${candidates.join(' or ')})`);
  assert.ok(!/^06-Memory\/(Projects|Bots)\//.test(note.relative), 'remember writes to the global scope, not a project or bot path');
  assert.ok(note.text.includes(TOKEN), 'the note file carries the unique token');
  assert.ok(note.text.includes('用户偏好'), 'the note file keeps the full text');
  assert.ok(note.text.includes('<img src=x onerror=alert(1)>'), 'the note stores exactly the text the user typed');
  check('remember writes a global 06-Memory Markdown note in the isolated Vault', true, note.relative);
  evidence.remember = { vault, file: note.relative, bytes: note.text.length, outcome: rememberOutcome.text };

  // The preview keeps user text, but system metadata stays in the Vault.
  await openMemory();
  await selectMemoryNote(note.relative);
  const previewText = await page.locator('.memory-dialog .memory-content').innerText();
  check('memory preview contains the remembered note', previewText.includes(TOKEN));
  assert.ok(previewText.includes('<img src=x onerror=alert(1)>'), 'the preview keeps literal user text');
  assert.match(note.text, /^mkp_node:/m, 'the Vault note contains managed metadata');
  assert.doesNotMatch(previewText, /^mkp_/m, 'the memory preview hides managed metadata');
  assert.equal(await page.locator('.memory-dialog .memory-content img').count(), 0, 'untrusted memory HTML stays text');
  const rolloutText = await page.locator('.memory-rollout').innerText();
  check('memory page states the configured rollout', /active|开启/.test(rolloutText), rolloutText);
  const roots = await scopeRoots();
  const globalRoot = roots[0] ?? '';
  const workspaceRootOne = roots[1] ?? '';
  check('the global memory scope is the isolated Vault', withinVault(vault, globalRoot), globalRoot);
  const listedScopes = await scopeFiles();
  check('the note is listed in the global scope only', !!listedScopes[0]?.includes(note.relative) && !listedScopes[1]?.includes(note.relative), JSON.stringify(listedScopes));
  await page.screenshot({ path: path.join(output, 'r6-memory-page.png') });

  // A narrow window must still show both panes without a horizontal overflow.
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(760, 700));
  await sleep(600);
  check('the memory page fits a narrow window', await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), await page.evaluate(() => `${document.documentElement.scrollWidth}/${window.innerWidth}`));
  await page.screenshot({ path: path.join(output, 'r6-memory-narrow.png') });
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1280, 800));
  await sleep(400);

  // Pause / resume is the runtime's session-scoped switch, never a config edit.
  await page.locator('.memory-dialog').getByRole('button', { name: '暂停本会话记忆' }).click();
  const pauseOutcome = await memoryOutcome('暂停记忆');
  check('pause reports the runtime outcome', pauseOutcome.ok, pauseOutcome.text);
  await page.waitForFunction(() => (document.querySelector('.memory-state')?.textContent ?? '').includes('本会话已暂停'), null, { timeout: 15000 });
  await page.locator('.memory-dialog').getByRole('button', { name: '恢复本会话记忆' }).click();
  const resumeOutcome = await memoryOutcome('恢复记忆');
  check('resume reports the runtime outcome', resumeOutcome.ok, resumeOutcome.text);
  await page.waitForFunction(() => (document.querySelector('.memory-state')?.textContent ?? '').includes('本会话已开启'), null, { timeout: 15000 });
  check('the session pause switch round-trips through the runtime', true);
  evidence.memory = { rollout: rolloutText, scopes: roots.length };

  // `/flush` while capture is configured off: the runtime's own refusal and
  // no extraction request.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  const totalBeforeFlush = requests.total;
  await submit('/flush');
  const flushDisabled = await memoryOutcome('记忆捕获刷新');
  check('flush relays the configured-off refusal', !flushDisabled.ok && flushDisabled.message.length > 0 && requests.total === totalBeforeFlush, flushDisabled.text);

  // `/dream` with no pending observations: the Host reports that the pass did
  // not run, with its exact reason, and no model request is made. The
  // user-authored `/remember` note is not Dream input, and capture is off.
  const dreamNoWork = 'Memory Dream did not run: no new memory content';
  const callsBeforeDream = { total: requests.total, turns: requests.turns, captures: requests.captures };
  const noModelCalls = () => requests.total === callsBeforeDream.total
    && requests.turns === callsBeforeDream.turns && requests.captures === callsBeforeDream.captures;
  await submit('/dream');
  const dreamOutcome = await memoryOutcome('记忆整理');
  check('dream reports the Host no-work refusal with its exact reason and zero calls',
    dreamOutcome.ok === false && dreamOutcome.message === dreamNoWork && noModelCalls(), dreamOutcome.text);
  await submit('/dream batch');
  const batchOutcome = await memoryOutcome('批量记忆整理');
  check('batch dream reports the Host no-work refusal with its reason and zero calls',
    batchOutcome.ok === false && batchOutcome.message.includes('no new memory content') && noModelCalls(),
    batchOutcome.text);

  // While a turn runs, the two maintenance commands are refused locally
  // (IdleOnly); the page/read commands stay available.
  await page.locator('#message').fill('SLOW_TURN');
  await page.locator('#send').click();
  await waitRunning();
  await waitComposerRefusal('flush', '回合运行中不能刷新记忆索引');
  await submit('/flush');
  await composerError('回合运行中不能刷新记忆索引');
  await waitComposerRefusal('dream', '回合运行中不能运行记忆整理');
  await submit('/dream');
  await composerError('回合运行中不能运行记忆整理');
  releaseSlowTurn();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('SLOW_OK')), null, { timeout: 30000 });
  await settle();
  check('maintenance commands stay IdleOnly while a turn runs', true);
  // The first real turn after `/remember` already recalls the note without a
  // restart or a new session.
  check('a turn after /remember recalls the note without a restart', requests.lastPrompt.includes(TOKEN), JSON.stringify(promptFacts()));
  check('recall uses a documented memory section', promptHasMemorySection(requests.lastPrompt), JSON.stringify(promptFacts()));

  // The argument vocabulary is local; the runtime never receives prose.
  await submit('/dream fast');
  await composerError('用法：/dream 或 /dream batch');
  await page.locator('#message').fill('/remember');
  await page.locator('#send').click();
  check('a bare /remember primes the composer instead of sending', (await composerValue()) === '/remember ');
  await page.locator('#message').fill('');
  // Oversized explicit memory is refused locally and never reaches the model.
  const totalBeforeOversize = requests.total;
  await page.locator('#message').fill(`/remember ${'a'.repeat(64 * 1024 + 1)}`);
  await page.locator('#send').click();
  await composerError('内容超过 64 KiB 上限');
  check('an oversized remember is refused locally', requests.total === totalBeforeOversize);
  await page.locator('#message').fill('');

  // The next turn's real prompt payload carries the memory recall; the agent
  // contract is "the model decides whether to use it", not a forced behavior.
  await page.keyboard.press('Escape');
  await submitTurn('MEMORY_PROMPT_PROBE');
  await settle();
  check('the next turn prompt carries the memory recall', promptHasMemorySection(requests.lastPrompt), JSON.stringify(promptFacts()));
  check('the prompt names the remembered note', requests.lastPrompt.includes(TOKEN));

  // Restart: the persisted note is still the listing and the preview, and it
  // is still recalled from durable state.
  await restart();
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  await page.locator(`.session-row[data-session-id="${firstSession}"]`).waitFor({ state: 'visible', timeout: 60000 });
  await page.locator(`.session-row[data-session-id="${firstSession}"]`).click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'),
    null, { timeout: 30000 });
  await openMemory();
  await selectMemoryNote(note.relative);
  check('the note survives a Desktop restart', (await page.locator('.memory-dialog .memory-content').innerText()).includes(TOKEN));
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  await submitTurn('MEMORY_RESTART_PROBE');
  await settle();
  check('the persisted note is recalled after a restart', requests.lastPrompt.includes(TOKEN), JSON.stringify(promptFacts()));
  await openMemory();
  await selectMemoryNote(note.relative);
  const rootsAfterRestart = await scopeRoots();
  const globalRootAfterRestart = rootsAfterRestart[0] ?? '';
  check('the restarted session still reads the isolated Vault', withinVault(vault, globalRootAfterRestart), globalRootAfterRestart);

  // Cross-session: a second session in the same workspace recalls and sees the
  // same global note; the workspace scope is the same root.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  await page.locator('#new-session').click();
  // `/new-session` creates a no-workspace session and selects it; wait for that
  // action to settle, then select workspace A for a same-workspace session.
  await page.waitForFunction(old => {
    const selected = document.querySelector('.session-row[aria-selected="true"]');
    return !selected || selected.dataset.sessionId !== old;
  }, firstSession, { timeout: 30000 });
  await openWorkspace(workspace);
  await submitTurn('MEMORY_SESSION_TWO');
  await settle();
  const secondSession = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  assert.notEqual(secondSession, firstSession);
  check('a second session recalls the global note in its own prompt', requests.lastPrompt.includes(TOKEN), JSON.stringify(promptFacts()));
  await openMemory();
  await selectMemoryNote(note.relative);
  const rootsTwo = await scopeRoots();
  const workspaceRootTwo = rootsTwo[1] ?? '';
  assert.equal(workspaceRootTwo, workspaceRootOne, 'both sessions share one workspace memory scope');
  check('a second session sees the same global note', (await page.locator('.memory-dialog .memory-content').innerText()).includes(TOKEN));

  // Workspace-scoped memory lives in the shared Vault under
  // 06-Memory/Projects/<project-key>/, not under a per-workspace root. Create
  // a project note from workspace A with the CLI (isolated env only), then
  // prove workspace B shares that root but cannot list, preview or recall the
  // project note, while the global note stays visible.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  const cliProject = spawnSync(leveler, ['memory', 'remember', `独立合成标记 ${PROJ_TOKEN}`, '--scope', 'project'], {
    cwd: workspace,
    env: isolatedCliEnv(),
    encoding: 'utf8',
    timeout: 60000,
  });
  assert.equal(cliProject.status, 0, `CLI project remember failed: ${cliProject.error?.message ?? ''} ${cliProject.stderr ?? ''} ${cliProject.stdout ?? ''}`);
  const projectNotes = [];
  for (const file of await walkMarkdown(path.join(vault, '06-Memory'))) {
    const relative = relativeTo(vault, file);
    if (isGeneratedIndex(relative)) continue;
    let text;
    try { text = await readFile(file, 'utf8'); } catch { continue; }
    if (text.includes(PROJ_TOKEN)) projectNotes.push({ file, relative, text });
  }
  check('the CLI creates exactly one project note carrying the project token', projectNotes.length === 1, projectNotes.map(entry => entry.relative).join(', '));
  const projectNote = projectNotes[0];
  const projectPath = /^06-Memory\/Projects\/[^/]+\/(Profile|Preferences|Relationships|Experiences|Decisions|Daily|Archive|General)\//.exec(projectNote.relative);
  check('the project note is written under 06-Memory/Projects/<project-key>/', !!projectPath, projectNote.relative);
  const projectKey = projectNote.relative.split('/')[2] ?? '';
  assert.ok(projectKey.length > 0, 'the project note has a project key');
  check('the project note is independent of the global acceptance token', !projectNote.text.includes(TOKEN), projectNote.relative);
  await openMemory();
  await page.waitForFunction(rel => [...document.querySelectorAll('.memory-dialog .memory-file-path')]
    .some(node => (node.textContent ?? '').trim() === rel), projectNote.relative, { timeout: 30000 });
  const listedProjectA = await scopeFiles();
  check('workspace A session UI lists its project note', !!listedProjectA[1]?.includes(projectNote.relative), JSON.stringify(listedProjectA));
  check('the project note is listed only in the workspace scope', !listedProjectA[0]?.includes(projectNote.relative), JSON.stringify(listedProjectA[0]));

  // Cross-project: another workspace keeps the global scope and shares the
  // same Vault root, but its project scope is isolated by file.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  await openWorkspace(secondWorkspace);
  await submitTurn('MEMORY_OTHER_PROJECT');
  await settle();
  check('another project still recalls only the global note',
    requests.lastPrompt.includes(TOKEN) && !requests.lastPrompt.includes(PROJ_TOKEN),
    JSON.stringify({ ...promptFacts(), project_token_present: requests.lastPrompt.includes(PROJ_TOKEN) }));
  await openMemory();
  await selectMemoryNote(note.relative);
  const rootsOther = await scopeRoots();
  const workspaceRootOther = rootsOther[1] ?? '';
  check('both workspaces share the same Vault root for the project scope',
    workspaceRootOther === workspaceRootTwo && withinVault(vault, workspaceRootOther),
    `${workspaceRootTwo} vs ${workspaceRootOther}`);
  const listedOther = await scopeFiles();
  check('workspace B lists no project note from workspace A',
    listedOther[1]?.length === 0
      && !listedOther.flat().some(entry => entry.includes(projectNote.relative) || entry.includes(`Projects/${projectKey}/`)),
    JSON.stringify(listedOther));
  check('another project still sees the global note', (await page.locator('.memory-dialog .memory-content').innerText()).includes(TOKEN));
  const dialogTextOther = await page.locator('.memory-dialog').innerText();
  check('workspace B UI carries no workspace A project file or marker',
    !dialogTextOther.includes(PROJ_TOKEN) && !dialogTextOther.includes(projectNote.relative),
    `project_token_present=${dialogTextOther.includes(PROJ_TOKEN)} project_path_present=${dialogTextOther.includes(projectNote.relative)}`);
  evidence.scopes = {
    global: globalRoot,
    workspace_a: workspaceRootTwo,
    workspace_b: workspaceRootOther,
    workspace_root_shared: workspaceRootOther === workspaceRootTwo,
    project_file: projectNote.relative,
    project_key: projectKey,
  };
  evidence.project_cli = { status: cliProject.status, stdout: String(cliProject.stdout ?? '').trim().slice(0, 300) };

  // Forget is explicit, bound to the previewed bytes, cancellable, and the
  // Runtime records a tombstone rather than only deleting the file.
  await page.locator('.memory-dialog').getByRole('button', { name: '遗忘此文件' }).click();
  await page.waitForSelector('dialog.confirm-modal[open]', { timeout: 30000 });
  await page.keyboard.press('Escape');
  const dismissed = await page.waitForFunction(() => !document.querySelector('dialog.confirm-modal[open]'), null, { timeout: 5000 }).then(() => true).catch(() => false);
  if (!dismissed) {
    await page.locator('dialog.confirm-modal .modal-actions button').filter({ hasNotText: '遗忘' }).first().click();
    await page.waitForFunction(() => !document.querySelector('dialog.confirm-modal[open]'), null, { timeout: 15000 });
  }
  await sleep(300);
  check('cancelling forget keeps the Vault note', await fileExists(note.file) && (await readFile(note.file, 'utf8').catch(() => '')).includes(TOKEN), note.relative);
  if (!(await page.locator('dialog.memory-dialog[open]').count())) {
    await openMemory();
    await selectMemoryNote(note.relative);
  }
  await page.locator('.memory-dialog').getByRole('button', { name: '遗忘此文件' }).click();
  await page.waitForSelector('dialog.confirm-modal[open]', { timeout: 30000 });
  await page.locator('dialog.confirm-modal .modal-actions button', { hasText: '遗忘' }).click();
  const forgetOutcome = await memoryOutcome('遗忘');
  check('forget reports the runtime outcome', forgetOutcome.ok, forgetOutcome.text);
  check('the forgotten file is removed from the Vault', !(await fileExists(note.file)), note.relative);
  await page.waitForFunction(rel => ![...document.querySelectorAll('.memory-dialog .memory-file-path')].some(node => (node.textContent ?? '').trim() === rel), note.relative, { timeout: 30000 });
  check('the page no longer lists the forgotten note', true);
  await page.waitForFunction(() => /已遗忘\s*[1-9]/.test(document.querySelector('.memory-dialog .memory-scope .memory-counters')?.textContent ?? ''), null, { timeout: 30000 });
  const tombstoneCounters = await scopeCounters(0);
  check('forget records a tombstone in the runtime store', /已遗忘\s*[1-9]/.test(tombstoneCounters), tombstoneCounters);
  await page.screenshot({ path: path.join(output, 'r6-memory-forgotten.png') });

  // The next request proves the tombstone suppresses recall; deleting the file
  // alone is not the acceptance.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  await submitTurn('MEMORY_FORGET_PROBE');
  await settle();
  check('the forgotten note is no longer recalled', !requests.lastPrompt.includes(TOKEN), JSON.stringify(promptFacts()));
  evidence.forget = { outcome: forgetOutcome.text, counters: tombstoneCounters };

  // Real capture drain: enable capture, reload the live config, and `/flush`
  // drains the settled turn into the extraction model.
  await writeFile(configPath, memoryConfig(true), { mode: 0o600 });
  await submit('/reload');
  // Record whatever the reload surface said; the live memory summary below is
  // the authority that the new configuration reached the runtime.
  await page.waitForFunction(() => !!document.querySelector('.toast-text'), null, { timeout: 10000 }).catch(() => {});
  evidence.reload_toast = await page.locator('.toast-text').innerText().catch(() => null);
  // The live config is the runtime's fact: the memory page reports capture as
  // enabled only after the reload applied.
  await openMemory();
  // The configuration switches live in the details block, not the summary
  // line; the live status is the proof the reload reached the Runtime.
  await page.waitForFunction(() => [...document.querySelectorAll('.memory-dialog .memory-details .memory-note')]
    .some(node => (node.textContent ?? '').includes('捕获 开')), null, { timeout: 30000 });
  const summary = await page.evaluate(() => [...document.querySelectorAll('.memory-dialog .memory-details .memory-note')]
    .map(node => node.textContent ?? '').join(' | '));
  check('the reload applied the live memory configuration', summary.includes('捕获 开'), summary);
  const baselineCapture = readSessionCapture(summary);
  check('the page shows the session capture counters before flushing', !!baselineCapture, summary);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('dialog.memory-dialog[open]'), null, { timeout: 15000 });
  // A settled turn with no explicit remember becomes capture input; the
  // structural boundary defers a single orphan turn until `/flush`.
  const captureCallsBefore = requests.captures;
  await submitTurn('MEMORY_CAPTURE_TURN');
  await settle();
  await submit('/flush');
  const flushOutcome = await memoryOutcome('记忆捕获刷新', 120000);
  const deadline = Date.now() + 90000;
  while (requests.captures === captureCallsBefore && Date.now() < deadline) await sleep(300);
  check('flush drains the real capture queue into the extraction model', flushOutcome.ok && requests.captures > captureCallsBefore, `${flushOutcome.text} captures=${requests.captures} before=${captureCallsBefore}`);
  await openMemory();
  // Host reports completed capture work through status.session (captured /
  // pending / failed); completed_capture_jobs is not assigned. The captured
  // counter must grow from its pre-flush value while pending and failed settle
  // to zero.
  await page.waitForFunction(baseline => {
    const line = [...document.querySelectorAll('.memory-dialog .memory-details .memory-note')]
      .map(node => node.textContent ?? '').find(text => text.includes('本会话：'));
    const match = /本会话：已捕获\s*(\d+)\s*·\s*待处理\s*(\d+)\s*·\s*失败\s*(\d+)/.exec(line ?? '');
    return !!match && Number(match[1]) > baseline && Number(match[2]) === 0 && Number(match[3]) === 0;
  }, baselineCapture.captured, { timeout: 60000 });
  const captureLine = await page.evaluate(() => [...document.querySelectorAll('.memory-dialog .memory-details .memory-note')]
    .map(node => node.textContent ?? '').join(' | '));
  const captureCounts = readSessionCapture(captureLine);
  check('the page projects the captured session turn in status.session',
    !!captureCounts && captureCounts.captured > baselineCapture.captured
      && captureCounts.pending === 0 && captureCounts.failed === 0,
    `baseline=${JSON.stringify(baselineCapture)} now=${captureLine}`);
  await page.screenshot({ path: path.join(output, 'r6-memory-capture.png') });
  evidence.capture = {
    outcome: flushOutcome.text,
    captures: requests.captures,
    capture_calls_before: captureCallsBefore,
    session_baseline: baselineCapture,
    session_after_flush: captureCounts,
  };

  assert.deepEqual(errors, []);
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r6-memory-failure.png') }).catch(() => {});
  const visible = await page?.evaluate(() => ({
    toast: document.querySelector('.toast-text')?.textContent ?? null,
    composerError: !document.querySelector('#composer-error')?.hidden ? document.querySelector('#composer-error')?.textContent : null,
    errorBanner: !document.querySelector('#error-banner')?.hidden ? document.querySelector('#error-banner')?.textContent : null,
    memoryDialogOpen: !!document.querySelector('dialog.memory-dialog[open]'),
    memorySummary: document.querySelector('.memory-summary')?.textContent ?? null,
  })).catch(() => null);
  console.error(JSON.stringify({
    ...evidence,
    passed: false,
    error: error.message,
    errors,
    requests: {
      total: requests.total,
      turns: requests.turns,
      captures: requests.captures,
      prompt_bytes: requests.lastPrompt.length,
      prompt_memory_section: promptHasMemorySection(requests.lastPrompt),
      prompt_token_present: requests.lastPrompt.includes(TOKEN),
    },
    visible,
  }, null, 2));
  process.exitCode = 1;
} finally {
  releaseSlowTurn();
  // Close exactly the app this test launched, then let the isolated Runtime
  // reach its short idle timeout and exit on its own. If it is still present,
  // only its precise, verified PIDs are signalled; no broad pattern sweep.
  await stopOwnApp();
  const serverClosed = new Promise(resolve => server.close(resolve));
  server.closeAllConnections?.();
  await serverClosed;
  await settleOwnRuntime();
  // The isolated tree is disposable; the real HOME is never touched here.
  if (!process.env.R6_KEEP_TEMP) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
