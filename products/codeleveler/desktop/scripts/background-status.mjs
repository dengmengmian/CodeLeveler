// Two real Electron clients, independent profiles, shared isolated Runtime home.
// Only the folder picker and the local test provider are fixtures.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { provider } from '../test/fixtures/provider.mjs';
import { desktopLaunchOptions } from './desktop-launch.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug', process.platform === 'win32' ? 'leveler.exe' : 'leveler');
// Use a pre-batch Runtime for the owner to exercise downgrade behavior.
const legacy = process.env.LEVELER_LEGACY_OWNER_BINARY;
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT ?? path.resolve(root, '../../../test-output/desktop/background');
const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), 'cl-bg-')));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const sentinel = path.join(workspace, 'scratch', 'keep.txt');
const fixture = await provider();
const apps = [];
const runtimes = new Set();
const evidence = { version: execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim(), errors: [] };
const selected = '.session-row[aria-selected=true]';
const row = id => `.session-row[data-session-id="${id}"]`;
const deny = page => page.getByRole('button', { name: '拒绝', exact: true });
const snapshot = (page, id) => page.evaluate(id => window.desktop.snapshot(id), id);
const index = page => page.evaluate(() => window.desktop.listTasks());

async function recordRuntime(page) {
  const { pid } = await page.evaluate(() => window.desktop.runtimeInfo());
  assert.ok(Number.isInteger(pid) && pid > 0);
  runtimes.add(pid);
}

async function waitForIdleExit(pid) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    try { process.kill(pid, 0); } catch (error) {
      if (error.code === 'ESRCH') return;
      throw error;
    }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  throw new Error(`Isolated Runtime ${pid} has not exited; keeping its test home`);
}

async function launch(profile) {
  const app = await electron.launch(desktopLaunchOptions({
    root, profile: path.join(temporary, profile),
    env: {
      ...process.env, HOME: temporary, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined,
      ELECTRON_RUN_AS_NODE: undefined, LEVELER_BINARY: profile === 'owner' && legacy ? legacy : binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5',
    },
  }));
  apps.push(app);
  const page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => evidence.errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  return { app, page };
}

// Read the DOM first. Calling listTasks cannot be what refreshes the row.
async function observe(page, task, expected, stage) {
  const selector = row(task.id);
  await page.locator(selector).waitFor();
  const started = Date.now();
  const reached = await page.waitForFunction(({ selector, expected }) => {
    const item = document.querySelector(selector);
    return item?.dataset.status === expected && item.querySelector('.session-status-dot')?.dataset.status === expected;
  }, { selector, expected }, { polling: 100, timeout: 10000 }).then(() => true, error => {
    if (error.name !== 'TimeoutError') throw error;
    return false;
  });
  const result = await page.locator(selector).evaluate(item => ({
    sidebar: item.dataset.status, dot: item.querySelector('.session-status-dot')?.dataset.status,
    selected: document.querySelector('.session-row[aria-selected=true]')?.dataset.sessionId,
  }));
  const elapsed = Date.now() - started;
  const directory = await index(page);
  const listed = directory.tasks.find(item => item.id === task.id && item.source_id === task.source_id);
  evidence[stage] = { ...result, expected, reached, elapsed, listed: listed?.status, sourceErrors: directory.source_errors?.length ?? 0 };
  console.log(stage, evidence[stage]);
  await page.screenshot({ path: path.join(output, stage + '.png'), scale: 'css' });
}

let owner;
try {
  await mkdir(output, { recursive: true });
  await mkdir(home);
  await mkdir(path.dirname(sentinel), { recursive: true });
  await writeFile(sentinel, 'must-survive-denial');
  await writeFile(path.join(workspace, 'fixture.txt'), 'desktop-real-tool-evidence');
  await writeFile(path.join(home, 'config.toml'), [
    'default_model="fixture/m"', '[providers.fixture]', 'protocol="openai_chat"',
    `base_url="${fixture.baseURL}"`, 'api_key="test-only-fixture"', '[models.m]',
    'provider="fixture"', 'model_id="fixture-model"', 'context_window=131072', 'parallel_tool_calls=false',
  ].join('\n'), { mode: 0o600 });
  owner = await launch('owner');
  const a = owner.page;
  await owner.app.evaluate(({ dialog }, folder) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, workspace);
  await a.locator('#add-workspace').click();
  await a.waitForFunction(() => document.querySelector('#workspace-picker').textContent.includes('workspace'));
  await a.locator('#message').fill('fixture-interactions: read fixture.txt and propose removing scratch; I will deny approval.');
  await a.locator('#message').press('Enter');
  await deny(a).waitFor();
  const id = await a.locator(selected).getAttribute('data-session-id');
  const pending = await snapshot(a, id);
  await recordRuntime(a);
  assert.equal(pending.task_status, 'waiting_user');
  assert.equal(pending.repository, workspace);
  const approval = pending.pending_interactions.find(item => item.type === 'approval');
  assert.ok(approval);
  const task = (await index(a)).tasks.find(item => item.id === id);
  assert.ok(task?.source_id);
  evidence.session = id;
  const { page: b } = await launch('observer');
  await b.locator(row(id)).waitFor();
  await b.locator('#new-session').click();
  await b.locator(selected + ':not([data-session-id="' + id + '"])').waitFor();
  await b.locator('#permission-picker:enabled').waitFor({ state: 'attached' });
  const other = await b.locator(selected).getAttribute('data-session-id');
  const otherTask = (await index(b)).tasks.find(item => item.id === other);
  assert.ok(otherTask?.source_id);
  assert.notEqual(otherTask.source_id, task.source_id);
  assert.equal((await snapshot(b, other)).repository, null);
  await recordRuntime(b);
  evidence.observerSession = other;
  const waiting = legacy ? 'unknown' : 'waiting_user';
  await observe(b, task, waiting, 'backgroundApproval');
  if (legacy) {
    const item = b.locator(row(id));
    assert.match(await item.getAttribute('aria-description'), /实时状态未确认/);
    assert.equal(await item.locator('.session-status-dot').innerText(), '?');
    assert.equal((await index(b)).tasks.find(t => t.id === id).status_confirmed, false);
    evidence.legacyOwner = execFileSync(legacy, ['--version'], { encoding: 'utf8' }).trim();
  }

  if (!legacy) {
    // Opening the pending task must not settle it. Leave it again before denial.
    await b.locator(row(id)).click();
    await deny(b).waitFor();
    assert.equal((await snapshot(b, id)).task_status, 'waiting_user');
    await b.locator('#permission-picker:enabled').waitFor({ state: 'attached' });
    await b.locator(row(other)).click();
    await b.locator(row(other) + '[aria-selected=true]').waitFor();
    await b.locator('#permission-picker:enabled').waitFor({ state: 'attached' });
    await recordRuntime(b);
    await observe(b, task, 'waiting_user', 'afterSwitch');
  }
  assert.ok((await snapshot(a, id)).pending_interactions.some(item => item.request?.id === approval.request.id));
  await deny(a).click();
  await a.waitForFunction(async id => {
    const state = await window.desktop.snapshot(id);
    return ['answered', 'completed'].includes(state.task_status) && !!state.task_terminal;
  }, id, { timeout: 30000 });
  const settled = await snapshot(a, id);
  assert.equal(settled.pending_interactions.length, 0);
  assert.equal(await readFile(sentinel, 'utf8'), 'must-survive-denial');
  await observe(b, task, settled.task_status, 'afterDenial');
  assert.equal((await snapshot(b, other)).id, other);
  assert.deepEqual(fixture.errors, []);
  assert.deepEqual(evidence.errors, []);
  for (const stage of legacy ? ['backgroundApproval', 'afterDenial'] : ['backgroundApproval', 'afterSwitch', 'afterDenial']) {
    const state = evidence[stage];
    assert.equal(state.selected, other, stage);
    assert.equal(state.sourceErrors, 0, stage);
    const expectedListing = legacy && stage === 'backgroundApproval' ? 'running' : state.expected;
    assert.equal(state.listed, expectedListing, stage + ' directory');
    assert.equal(state.sidebar, state.expected, stage + ' sidebar');
    assert.equal(state.dot, state.expected, stage + ' indicator');
    assert.ok(state.reached, stage + ' automatic update');
  }
  evidence.passed = true;
} catch (error) {
  evidence.passed = false;
  evidence.failure = error.message;
  if (owner && !owner.page.isClosed() && await deny(owner.page).isVisible()) await deny(owner.page).click();
  throw error;
} finally {
  await writeFile(path.join(output, 'background-status.json'), JSON.stringify(evidence, null, 2) + '\n');
  for (const app of apps.reverse()) {
    // The isolated client may still be showing a running task on failure.
    if (!evidence.passed) await app.evaluate(({ dialog }) => { dialog.showMessageBox = async () => ({ response: 0 }); });
    await app.close();
  }
  // Deleting the home while a daemon is draining can recreate partial stores.
  try {
    await Promise.all([...runtimes].map(waitForIdleExit));
  } finally {
    await fixture.close();
  }
  await rm(temporary, { recursive: true, force: true });
}
