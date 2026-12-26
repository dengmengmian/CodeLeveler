// Isolated Electron + workspace runtime. Optional --work uses a loopback-only scripted provider.
import { _electron as electron } from 'playwright';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { createWorkProbe } from './bots-work.mjs';
import { shortcut } from './shortcut.mjs';
import { randomUUID } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, realpath, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import os from 'node:os';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), 'desktop-bots-')));
const home = path.join(dir, 'leveler');
const workspace = path.join(dir, 'workspace');
const out = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../docs/dev/bot-system-r4-abc/r4-b');
for (const folder of [home, workspace, out]) await mkdir(folder, { recursive: true });
const evidence = { binary, workspace, modelRequests: 0, checks: [], pageErrors: [] };
const scripted = process.argv.includes('--git') ? 'git' : process.argv.includes('--work') ? 'work' : process.argv.includes('--runs') ? 'runs' : null;
const probe = scripted ? createWorkProbe(evidence, scripted) : null;
const guard = createServer((req, res) => {
  if (probe) return probe.respond(req, res);
  evidence.modelRequests++;
  res.writeHead(403).end();
});
await new Promise(resolve => guard.listen(0, '127.0.0.1', resolve));
let app;
let page;
let fixtureServer;
const reconnect = process.argv.includes('--reconnect');
const screenshot = name => page.screenshot({ path: path.join(out, (scripted ? scripted + '-' : '') + name + '.png') });
const record = name => { evidence.checks.push(name); console.log(name); };
async function exercise() {
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"
[retry]
max_retries=0
[assist]
prompt_suggestions=false
away_summary=false
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${guard.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
`, { mode: 0o600 });
  const env = {
    HOME: dir, PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: process.env.LANG || 'en_US.UTF-8',
    LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
  };
  async function launch() {
    app = await electron.launch({
      args: [root, '--user-data-dir=' + path.join(dir, 'profile')],
      env,
    });
    page = await app.firstWindow();
    page.setDefaultTimeout(9000);
    page.on('pageerror', error => evidence.pageErrors.push(error.message));
    await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  }
  if (scripted === 'git') {
    // Use a disposable local clone. No test Worker may touch the source checkout.
    const fixture = await realpath(process.env.LEVELER_BOT_GIT_FIXTURE || path.resolve(root, '../../..'));
    await promisify(execFile)('git', ['clone', '--local', '--shared', '--single-branch', '--no-tags', '--', fixture, workspace], { env, cwd: dir });
  }
  if (reconnect) {
    const ready = path.join(dir, randomUUID() + '.json');
    fixtureServer = spawn(binary, ['--repo', workspace, 'serve', '--ready-json', ready], { env, cwd: workspace, stdio: 'ignore' });
    const deadline = Date.now() + 15000;
    while (!existsSync(ready)) {
      assert.ok(Date.now() < deadline && fixtureServer.exitCode == null, 'test daemon did not start');
      await delay(50);
    }
  }
  await launch();
  async function openProject() {
    await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
    const session = await page.evaluate(async request => {
      const folder = await window.desktop.chooseFolder();
      return window.desktop.createTask(folder.id, request);
    }, randomUUID());
    assert.equal(session.session.repository, workspace);
  }
  await openProject();
  const action = name => page.locator(`[data-bot-act="${name}"]`).first();
  const field = name => page.locator(`[data-bot-field="${name}"]`);
  const view = name => page.locator(`[data-bot-act="view"][data-view="${name}"]`).click();
  const query = request => page.evaluate(request => window.desktop.bots({ request, query_id: crypto.randomUUID() }), request);
  await page.locator('#nav-bots').click();
  await action('new-bot').click();
  await field('newName').fill('Release review');
  await field('newDescription').fill('Review documentation and track deliverables');
  await field('newWorkspace').fill(workspace);
  await field('model').fill('fixture/m');
  if (!await field('newSoul').isVisible()) await page.locator('.bot-modal summary').click();
  if (probe) await field('newPermission').selectOption('assisted');
  await field('newSoul').fill('Review requests only.');
  await action('create-bot').click();
  await page.locator('.bot-header-title').waitFor();
  const bot = (await query({ type: 'list' })).bots[0];
  assert.equal(bot.accessible_here, true);
  assert.equal(bot.soul.trim(), 'Review requests only.');
  assert.equal(bot.config.model.provider, 'fixture');
  assert.deepEqual(bot.config.knowledge_read, []);
  if (probe) return probe.exercise({
    page, action, field, view, query, bot, screenshot, record, workspace,
    async finishInBackground(runId, respond) {
      await closeFixture();
      assert.ok(page.isClosed());
      respond();
      const args = ['--repo', workspace, 'bot', 'automation', 'runs', bot.id, '--json'];
      const expiry = Date.now() + 9000;
      let run;
      do {
        const { stdout } = await promisify(execFile)(binary, args, { env, cwd: workspace, timeout: 5000 });
        run = JSON.parse(stdout).find(item => item.id === runId);
        if (run?.state !== 'running') break;
        await delay(150);
      } while (Date.now() < expiry);
      evidence.background = { stateWhileClosed: run?.state, outcome: run?.outcome };
      assert.equal(run?.state, 'completed');
      await launch();
      await page.locator('#nav-bots').click();
      await view('automations');
      await page.getByText('请在该 Bot 所属的工作区打开项目后再管理任务和自动化。').waitFor();
      assert.equal(await action('new-rule').isDisabled(), true);
      assert.equal(await action('open-rule').count(), 0);
      await screenshot('restricted');
      record('D07 unrelated workspace cannot manage the automation');
      await page.locator('#nav-bots').click();
      await openProject();
      await page.locator('#nav-bots').click();
      await view('automations');
      await page.locator('.bot-rule-main').filter({ hasText: 'Manual cancellation' }).click();
      const history = page.locator(`[data-bot-act="open-run"][data-id="${runId}"]`);
      await history.filter({ hasText: '已完成' }).waitFor();
      await history.click();
      await screenshot('restored');
      await action('open-session').click();
      await page.locator('.message.assistant').filter({ hasText: 'Background report ready.' }).waitFor();
      await screenshot('restored-chat');
      evidence.background.restored = true;
    },
    dispatch: () => promisify(execFile)(binary, ['--repo', workspace, 'schedule', 'dispatch', '--max', '1', '--json'], { env, cwd: workspace, timeout: 12000 }),
  });
  async function resize(width, height) {
    await app.evaluate(({ BrowserWindow }, bounds) => {
      BrowserWindow.getAllWindows()[0].setSize(...bounds);
    }, [width, height]);
    await page.waitForFunction(width => window.innerWidth === width, width);
    assert.equal(await page.locator('.bot-page').evaluate(el => el.scrollWidth <= el.clientWidth + 1), true);
  }
  await resize(1440, 900);
  record('D01 created in the isolated workspace with explicit SOUL and model');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  if (!reconnect) await screenshot('overview');
  await page.evaluate(() => {
    window.botEvents = [];
    window.desktop.onEvent(frame => { if (frame.event === 'bots_changed') window.botEvents.push(frame.data.reason); });
  });
  const external = action => promisify(execFile)(binary, ['--repo', workspace, 'bot', action, bot.id, '--json'], { env, cwd: workspace, timeout: 10000 });
  if (reconnect) {
    await page.evaluate(() => {
      window.botConnectionEvents = [];
      window.desktop.onEvent(frame => {
        if (['bots_changed', 'connection'].includes(frame.event)) window.botConnectionEvents.push([Date.now(), frame.event, frame.data?.reason, frame.state, frame.runtime?.state]);
      });
    });
    const before = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.equal(before.pid, fixtureServer.pid);
    const stopped = once(fixtureServer, 'exit');
    fixtureServer.kill('SIGKILL');
    await stopped;
    await page.waitForFunction(() => window.botEvents.some(reason => ['disconnected', 'reconnected'].includes(reason)));
    evidence.pause = JSON.parse((await external('pause')).stdout).lifecycle;
    assert.equal(evidence.pause, 'paused');
    const paused = Date.now();
    await action('resume-bot').waitFor();
    evidence.resyncMs = Date.now() - paused;
    const after = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.notEqual(after.pid, before.pid);
    assert.ok(after.pid > 0);
    evidence.processReplaced = true;
    await external('resume');
    await action('pause-bot').waitFor();
    evidence.events = await page.evaluate(() => window.botEvents);
    assert.ok(evidence.events.some(reason => ['reconnected', 'resync'].includes(reason)));
    record('D07 restored the subscription and reconciled the Bot after an isolated daemon crash');
    return;
  }
  const start = Date.now();
  await external('pause');
  await action('resume-bot').waitFor();
  await external('resume');
  await action('pause-bot').waitFor();
  evidence.cliSyncMs = Date.now() - start;
  evidence.cliEvents = await page.evaluate(() => window.botEvents.slice());
  assert.ok(evidence.cliEvents.filter(reason => reason === 'changed').length >= 2);
  record('B08 external CLI pause and resume reflected through the event stream without a refresh');
  await view('settings');
  await field('soul').fill('Updated from Desktop.');
  await action('save-soul').click();
  await page.locator('.toast[data-tone="success"]').waitFor();
  await field('soul').fill('Keep this draft.');
  const latest = (await query({ type: 'list' })).bots[0];
  assert.equal(latest.soul.trim(), 'Updated from Desktop.');
  const change = await query({ type: 'set_soul', bot_ref: bot.id, expected_version: latest.config_version, expected_soul_sha256: latest.soul_sha256, soul: 'External edit.' });
  assert.ok(change.bot, change.message);
  await action('reload-settings').waitFor();
  assert.equal(await field('soul').inputValue(), 'Keep this draft.');
  await action('save-soul').click();
  await page.locator('.toast[data-tone="error"]').waitFor();
  assert.equal(await field('soul').inputValue(), 'Keep this draft.');
  assert.equal((await query({ type: 'list' })).bots[0].soul.trim(), 'External edit.');
  record('D07 stale SOUL save rejected, draft preserved');
  await view('tasks');
  await action('new-task').click();
  await field('taskTitle').fill('Review docs');
  await field('taskDescription').fill('Check release notes.');
  await field('taskAcceptance').fill('Reviewed by the user');
  await action('create-task').click();
  await action('task-start').click();
  await action('task-accept').click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  await action('task-reopen').waitFor();
  const tasks = (await query({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks;
  assert.equal(tasks[0].state, 'done');
  assert.equal(tasks[0].completion.user_acceptance, true);
  record('D05 task started and explicitly accepted by the user');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await resize(1024, 768);
  await screenshot('tasks');
  await view('automations');
  await action('new-rule').click();
  await field('ruleName').fill('Release reminder');
  await field('rulePrompt').fill('Prepare a reminder.');
  await field('ruleKind').selectOption('once');
  await field('ruleValue').fill('2032-03-20T09:15');
  await field('ruleRequests').fill('3');
  await field('ruleTokens').fill('32000');
  assert.equal(await field('ruleGrant').isChecked(), false);
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  await action('create-rule').click();
  await action('edit-rule').waitFor();
  const rule = (await query({ type: 'automation_list', bot_ref: bot.id })).automations[0];
  assert.equal(rule.grant_valid, true);
  assert.equal(rule.budget.max_model_tokens, 32000);
  record('D04 explicit scheduled grant and token limit persisted');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await screenshot('automations');
  await action('rule-toggle').click();
  await page.locator('.bot-toggle:not(.on)').waitFor();
  await action('rule-grant').click();
  await page.locator('dialog.confirm-modal .button.primary').click();
  await page.locator('.toast[data-tone="success"]').waitFor();
  const regranted = (await query({ type: 'automation_list', bot_ref: bot.id })).automations[0];
  assert.equal(regranted.enabled, false);
  assert.ok(regranted.version > rule.version + 1);
  record('D04 explicitly reissued grant at the selected rule version without enabling the schedule');
  await action('view-needs').click();
  await screenshot('needs');
  await action('select-bot').click();
  await action('chat-bot').click();
  await page.locator('.bot-return').waitFor();
  await page.locator('.bot-return').click();
  await page.locator('.bot-header-title').waitFor();
  await action('open-session').click();
  await page.locator('.bot-return').waitFor();
  await page.locator('.bot-return').click();
  await page.locator('.bot-header-title').waitFor();
  assert.equal((await query({ type: 'list' })).bots[0].sessions.length, 1);
  record('D01 opened and revisited the same real Bot chat without submitting a message');
  await page.locator('#nav-automation').click();
  const linked = page.locator('.schedule-row').filter({ hasText: 'Release reminder' });
  await linked.click();
  const schedule = page.locator('.schedule-detail');
  assert.equal(await schedule.locator('.schedule-actions button').count(), 1);
  await schedule.getByRole('button', { name: '在 Bots 中管理' }).click();
  await page.locator('.bot-detail-head').filter({ hasText: 'Release reminder' }).waitFor();
  record('D04 linked schedule is read-only and opens its original automation');
  await page.keyboard.press(process.platform === 'win32' ? 'Control+,' : shortcut(','));
  await page.locator('.theme-card').filter({ hasText: '深色' }).click();
  await page.locator('#settings-close').click();
  await page.locator('html[data-theme="dark"]').waitFor();
  await resize(860, 680);
  await action('language').click();
  await view('settings');
  await field('name').waitFor();
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await screenshot('settings-dark-narrow');
  record('D08 overview at 1440x900, tasks at 1024x768 and settings at 860x680 fit the viewport');
  evidence.eventCount = await page.evaluate(() => window.botEvents.length);
  assert.ok(evidence.eventCount < 25, 'Snapshot reads must not cause a feedback loop.');
  await view('tasks');
  for (let index = 1; index <= 24; index++) {
    const created = await query({
      type: 'task_create', bot_ref: bot.id, request_id: randomUUID(),
      create: { title: 'Documentation review ' + index + ' ' + 'long-text-'.repeat(9), description: 'review '.repeat(40), acceptance: [], workspace: null },
    });
    assert.ok(created.task, created.message);
  }
  await page.waitForFunction(() => document.querySelectorAll('.bot-task-row').length === 25);
  const rows = page.locator('.bot-task-row');
  await rows.last().scrollIntoViewIfNeeded();
  await rows.last().click();
  await page.locator('.bot-detail-head').filter({ hasText: 'Review docs' }).waitFor();
  assert.equal(await page.locator('.bot-page').evaluate(el => el.scrollWidth <= el.clientWidth + 1), true);
  await screenshot('long-list');
  await field('search').fill('Documentation review 21 ');
  await page.waitForFunction(() => document.querySelectorAll('.bot-task-row').length === 1);
  assert.ok((await rows.first().textContent()).includes('Documentation review 21'));
  record('D08 scrolled and filtered 25 real tasks with long titles in a narrow window');
}

try {
  await exercise();
  assert.equal(evidence.modelRequests, 0);
  assert.deepEqual(evidence.pageErrors, []);
} catch (error) {
  evidence.failure = error.message.split('\n')[0];
  if (page && !page.isClosed()) {
    if (reconnect) evidence.events = await page.evaluate(() => window.botConnectionEvents);
    await screenshot('failure');
    console.error(await page.locator('.bot-error,.toast,.bot-modal-head,#error-banner').allTextContents());
  }
  throw error;
} finally {
  await closeFixture();
  if (fixtureServer && !fixtureServer.killed && fixtureServer.exitCode == null) fixtureServer.kill();
  guard.closeAllConnections();
  guard.close();
  if (scripted === 'git') {
    // Only remove the large, disposable checkout and its sibling test worktrees.
    await rm(workspace + '-leveler-workers', { recursive: true, force: true });
    await rm(workspace, { recursive: true, force: true });
  }
  await writeFile(path.join(out, (scripted || (reconnect ? 'reconnect' : 'electron')) + '.json'), JSON.stringify(evidence, null, 2));
}

async function closeFixture() {
  if (app) {
    // An assertion can leave the temporary test Worker waiting for input.
    await app.evaluate(({ dialog }) => {
      const original = dialog.showMessageBox.bind(dialog);
      dialog.showMessageBox = (owner, options) => options?.message === '退出 CodeLeveler？'
        ? Promise.resolve({ response: 0 }) : original(owner, options);
    });
    await app.close();
    app = null;
  }
}
