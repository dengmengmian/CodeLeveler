// Desktop live model switch: a choice committed while a real turn runs waits
// for the live turn's next model request boundary and is then adopted by that
// SAME turn.
//
// Real local HOME/profile, real configured providers, real Desktop binary. A
// new test session is created; existing state is read-only. Evidence comes
// from the runtime's snapshot (model / configured_model), the client's own
// notices, and the durable session database (turns + per-model requests).
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repo = path.resolve(root, '../../..');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repo, 'test-output/desktop');
await mkdir(output, { recursive: true });
const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, `../../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const binarySha = createHash('sha256').update(readFileSync(leveler)).digest('hex');
const evidence = {
  scope: 'real local HOME/profile, real configured providers, real Desktop binary; no isolated HOME; only a new test session is created',
  binary: { path: leveler, sha256: binarySha },
};

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
function dbPath() {
  const home = process.env.LEVELER_HOME || path.join(process.env.HOME || '', '.leveler');
  // The desktop home surface owns the no-workspace session database.
  return path.join(home, 'state', 'no-workspace', 'sessions.db');
}
function durableFacts(sessionId) {
  const db = dbPath();
  const q = sql => execFileSync('sqlite3', [db, sql], { encoding: 'utf8' }).trim();
  const turns = q(`select count(*) from turns where session_id='${sessionId}';`);
  const turnStatus = q(`select status from turns where session_id='${sessionId}' order by ordinal desc limit 1;`);
  const models = q(`select provider || '/' || model, count(*) from model_requests where session_id='${sessionId}' group by provider, model order by 2 desc;`);
  return {
    turns: Number(turns || 0),
    turnStatus: turnStatus || null,
    perModel: models
      ? Object.fromEntries(models.split('\n').map(line => line.split('|')).map(([name, n]) => [name, Number(n)]))
      : {},
  };
}

let app;
let page;
const errors = [];
const stop = async () => {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => {
    if (child.exitCode !== null) { resolve(); return; }
    child.once('exit', resolve);
    setTimeout(resolve, 20000);
  });
  await Promise.race([
    app.evaluate(({ app: electronApp }) => { setTimeout(() => electronApp.exit(0), 100); return 'scheduled'; }).catch(() => {}),
    delay(3000),
  ]);
  await exited;
  if (child.exitCode === null) { try { child.kill(); } catch { /* already gone */ } }
  await Promise.race([app.close().catch(() => {}), delay(5000)]);
  app = null;
};
const launch = async () => {
  const env = { ...process.env, LEVELER_BINARY: leveler };
  if (!process.env.LEVELER_HOME) { delete env.LEVELER_HOME; }
  delete env.LEVELER_CONFIG_DIR;
  const options = { env };
  if (process.env.LEVELER_DESKTOP_EXE) {
    options.executablePath = path.resolve(process.env.LEVELER_DESKTOP_EXE);
    options.args = [`--user-data-dir=${process.env.LEVELER_USER_DATA ?? path.join(output, 'live-switch-profile')}`];
  } else {
    options.args = [root];
  }
  app = await electron.launch(options);
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 30000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 30000 });
};

const tasks = () => page.evaluate(() => window.desktop.listTasks({ include_archived: false }));
const taskCount = async () => (await tasks()).tasks?.length ?? 0;
const snapshot = id => page.evaluate(sessionId => window.desktop.snapshot(sessionId), id);
const selectedSessionId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');

try {
  await launch();
  const baseline = await taskCount();
  evidence.baseline_tasks = baseline;

  // A multi-step real task: many tool rounds, so the turn is still running
  // when the person switches.
  await page.locator('#message').fill(
    '请创建 d1.txt 到 d6.txt 共 6 个文件，内容分别为 1 到 6，每个都要单独写入，不要合并。然后逐个读回确认。',
  );
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  const sid = await selectedSessionId();
  assert.ok(sid, 'the submitted task opens its session');
  assert.equal(await taskCount(), baseline + 1, 'the first send creates exactly one session');
  evidence.created_session = sid;

  await page.waitForFunction(async id => (await window.desktop.snapshot(id)).status === 'running', sid, { timeout: 120000 });
  const before = await snapshot(sid);
  const current = before.configured_model ?? before.model;
  assert.ok(current?.model, 'the running session names its model');
  evidence.model_before = current;

  // Open the picker mid-turn and choose a DIFFERENT configured model.
  await page.locator('#model-picker').click();
  await page.waitForSelector('.menu');
  const items = page.locator('.menu .menu-item').filter({ has: page.locator('.menu-label') });
  const count = await items.count();
  let chosen = null;
  for (let index = 0; index < count; index += 1) {
    const label = (await items.nth(index).locator('.menu-label').first().innerText()).trim();
    if (label && label !== current.model) {
      const badge = (await items.nth(index).locator('.badge-unconnected').first().innerText().catch(() => '')).trim();
      chosen = { model: label, provider: badge };
      await items.nth(index).click();
      break;
    }
  }
  assert.ok(chosen?.model && chosen?.provider, 'a different configured model is on offer');
  await page.waitForFunction(() => !document.querySelector('.menu'));
  evidence.model_chosen = chosen;

  // The runtime reports the committed choice as what it is: first that it will
  // apply at the next model request (while the turn still sends to the old
  // model), then that the running turn adopted it.
  const noticeHandle = await page.waitForFunction(() => {
    const text = document.querySelector('.toast-host')?.innerText ?? '';
    return (text.includes('将在下一次模型请求时切换') || text.includes('已切换模型')) ? text : false;
  }, null, { timeout: 120000 });
  const notice = await noticeHandle.jsonValue();
  evidence.first_notice = notice;
  const sawWaiting = notice.includes('将在下一次模型请求时切换');
  evidence.waiting_notice = sawWaiting;

  // The committed row moved, and the header/picker show that choice.
  const committed = await page.waitForFunction(async ({ id, model }) => {
    const snap = await window.desktop.snapshot(id);
    const configured = snap.configured_model ?? snap.model;
    return configured?.model === model ? true : false;
  }, { id: sid, model: chosen.model }, { timeout: 60000 });
  assert.ok(committed, 'the committed model is the chosen one');
  assert.ok((await page.locator('#model-picker').innerText()).includes(chosen.model), 'the picker shows the committed choice');

  // Adoption: the EXECUTING model becomes the choice while the same turn runs.
  const adopted = await page.waitForFunction(async ({ id, model }) => {
    const snap = await window.desktop.snapshot(id);
    return snap.model?.model === model && snap.status === 'running' ? true : false;
  }, { id: sid, model: chosen.model }, { timeout: 240000 });
  assert.ok(adopted, 'the running turn adopts the committed model at a request boundary');
  evidence.adopted_while_running = true;
  if (sawWaiting) {
    const adoptedNotice = await page.waitForFunction(() => {
      const text = document.querySelector('.toast-host')?.innerText ?? '';
      return text.includes('已切换模型') ? text : false;
    }, null, { timeout: 240000 }).then(handle => handle.jsonValue()).catch(() => null);
    evidence.adopted_notice = adoptedNotice;
    assert.ok(adoptedNotice, 'the client announces the adopted switch, not only the wait');
  }

  // The durable post-switch request is the proof the new model actually
  // EXECUTED. Wait for it while the turn is still running: that is the
  // strongest same-turn evidence and does not depend on how long the chosen
  // provider takes to finish the remaining task.
  const executed = Date.now() + 300000;
  let facts = durableFacts(sid);
  while (Date.now() < executed) {
    if ((facts.perModel[`${chosen.provider}/${chosen.model}`] ?? 0) >= 1) break;
    await delay(500);
    facts = durableFacts(sid);
  }
  evidence.durable = facts;
  // The adoption was observed while the turn was running (above), so the only
  // turn in the ledger is that turn — a completed status just means the task
  // finished quickly after the boundary; a running status is the stronger
  // live case. Either way, both models' requests belong to one turn.
  assert.equal(facts.turns, 1, `the switch opened no new turn: ${JSON.stringify(facts)}`);
  assert.ok(['running', 'completed'].includes(facts.turnStatus), `the turn is the submitted one: ${JSON.stringify(facts)}`);
  assert.ok(facts.perModel[`${chosen.provider}/${chosen.model}`] >= 1, `the new model executed a request: ${JSON.stringify(facts)}`);
  assert.ok(facts.perModel[`${current.provider}/${current.model}`] >= 1, 'the turn-start model served its request');
  assert.equal(await taskCount(), baseline + 1, 'the switch opened no new session');

  // The turn was already in progress above; record (do not fail on) how long
  // the chosen provider needs to finish the remaining task.
  const settled = Date.now() + 120000;
  while (Date.now() < settled && durableFacts(sid).turnStatus === 'running') await delay(1000);
  evidence.turn_status_at_script_end = durableFacts(sid).turnStatus;

  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'model-live-switch-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'model-live-switch-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'model-live-switch-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`).catch(() => {});
  throw error;
} finally {
  await stop();
}
process.exit(evidence.passed ? 0 : 1);
