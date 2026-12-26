// Exercise the desktop projection against typed Bot snapshots, without a provider.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { readFile } from 'node:fs/promises';

const browser = await chromium.launch({ channel: process.env.CHROME_CHANNEL || 'chrome' });
try {
  const page = await browser.newPage({ viewport: { width: 920, height: 690 } });
  const errors = [];
  page.setDefaultTimeout(2500);
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (!file) return route.fulfill({ contentType: 'text/html', body: '<meta charset="utf-8"><link rel="stylesheet" href="styles.css"><div class="bot-entry" id="entry-page"></div>' });
    if (!['styles.css', 'bots.mjs', 'ui.mjs', 'icons.mjs'].includes(file)) return route.abort();
    await route.fulfill({ contentType: file.endsWith('.css') ? 'text/css' : 'text/javascript', body: await readFile(new URL('../src/' + file, import.meta.url)) });
  });
  await page.goto('http://localhost/');
  await page.evaluate(async () => {
    const { createBotsPage } = await import('./bots.mjs');
    const bot = { id: 'a', name: 'Alpha', lifecycle: 'active', accessible_here: true, config_version: 1, soul_version: 1, soul: 'start', config: { workspace: '/workspace', permission_mode: 'full_access' } };
    const other = { ...bot, id: 'b', name: 'Bravo', config: { workspace: '/other' }, pending: [{ state: 'pending', session_id: 'approval', kind: 'approval' }] };
    const api = {
      async scanSecrets(value) { return { findings: value === 'blocked test draft' ? [{}] : [] }; },
      onEvent(handler) { window.eventHandler = handler; return () => { window.eventHandler = null; }; },
      async botsSubscribe() { window.subscribed = true; return { subscribed: true }; },
      async botsUnsubscribe() { window.subscribed = false; },
      async bots({ request }) {
        window.sent.push(request);
        if (request.type === 'list') {
          const snapshot = structuredClone({ bots: [bot, other] });
          if (window.defer) {
            window.defer = false;
            await new Promise(resolve => { window.release = resolve; });
          }
          return snapshot;
        }
        if (request.type === 'automation_trigger') {
          if (window.lost) { window.lost = false; throw new Error('Unconfirmed receipt'); }
          return { run: { id: 'run', automation_id: 'r', state: 'waiting_workers', session_id: 'run-session' } };
        }
        if (request.type === 'get') return { bot };
        if (request.type === 'task_list') return { tasks: [{ id: 't', title: 'Check report', state: 'waiting', version: 4, workers: [{ title: 'Writer', id: 'w', state: 'completed', workspace: { kind: 'worktree', path: '/work' }, session_id: 'worker', result: { modified_files: ['test.md'] } }] }] };
        if (request.type === 'automation_list') return { automations: [{ id: 'r', name: 'report', version: 2, trigger: { kind: 'schedule', trigger: { kind: 'daily', time: '08:30' } }, budget: { max_model_requests: 40, max_duration_secs: 900, max_model_tokens: 1500000 }, prompt: 'Create report', enabled: true, state: 'needs_grant', grant_valid: false }] };
        if (request.type === 'automation_runs') return { runs: [] };
        return {};
      },
    };
    bot.sessions = [{ session_id: 'run-session', title: '[automation-run:brun_ec2bddf2-df0c-4cec-' }];
    window.bot = bot;
    window.sent = [];
    window.app = createBotsPage({ api, locale: () => 'en', openSession(...args) { window.opened = args; } });
    await window.app.open(document.querySelector('#entry-page'));
  });
  const action = name => page.locator(`[data-bot-act="${name}"]`).first();
  const field = name => page.locator(`[data-bot-field="${name}"]`);
  const view = name => page.locator(`[data-bot-act="view"][data-view="${name}"]`).click();
  const request = type => page.evaluate(type => window.sent.filter(r => r.type === type).at(-1), type);
  const runTitle = await page.locator('.bot-card [data-bot-act="open-session"] strong').textContent();
  // Opening a tab while the selected Bot is still loading must win over that older snapshot.
  await page.evaluate(() => { window.defer = true; });
  await action('select-bot').click();
  await view('tasks');
  await page.locator('.bot-task-row').filter({ hasText: 'Check report' }).waitFor();
  await page.evaluate(() => window.release());
  assert.equal(await page.locator('.bot-tab.active').getAttribute('data-view'), 'tasks');
  await view('automations');
  assert.match(await page.locator('.bot-detail').innerText(), /08:30/);
  await action('rule-grant').click();
  await page.locator('dialog.confirm-modal .button.primary').click();
  const grant = await request('automation_update');
  assert.equal(grant?.expected_version, 2);
  assert.deepEqual(grant.update, { grant_unattended: true, allow_external_side_effects: true });
  await action('new-rule').click();
  await field('ruleName').fill('Scheduled report');
  await field('rulePrompt').fill('Create report');
  await field('ruleKind').selectOption('weekly');
  await field('ruleWeekdays').fill('mon,fri');
  await field('ruleValue').fill('09:45');
  await field('ruleTokens').fill('45000');
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  await action('create-rule').click();
  const rule = (await request('automation_create')).create;
  assert.deepEqual(rule.trigger, { kind: 'schedule', trigger: { kind: 'weekly', time: '09:45', weekdays: 'mon,fri' } });
  assert.equal(rule.budget.max_model_tokens, 45000);
  await action('edit-rule').click();
  await field('ruleKind').selectOption('event');
  assert.equal(await field('ruleGrant').count(), 0);
  await field('ruleEvent').selectOption('interaction_resolved');
  await action('create-rule').click();
  const edited = await request('automation_update');
  assert.equal(edited.expected_version, 2);
  assert.equal(edited.update.allow_external_side_effects, false);
  assert.deepEqual(edited.update.trigger, { kind: 'event', rule: { kinds: ['interaction_resolved'] } });
  await page.evaluate(() => { window.lost = true; });
  await action('rule-trigger').click();
  const first = await request('automation_trigger');
  await action('rule-trigger').click();
  assert.equal((await request('automation_trigger')).request_id, first.request_id);
  await page.getByText('Waiting for Workers').first().waitFor();
  await action('open-session').click();
  assert.equal(await page.evaluate(() => window.opened[2].view.runId), 'run');
  await action('close-modal').click();
  await view('settings');
  assert.equal(await field('permission').inputValue(), 'full_access');
  await field('name').fill('My draft');
  await page.evaluate(() => { window.bot.config_version++; window.bot.name = 'Latest'; window.eventHandler({ event: 'bots_changed', data: { reason: 'changed' } }); });
  await page.getByText('Latest', { exact: true }).first().waitFor();
  assert.equal(await field('name').inputValue(), 'My draft');
  await action('save-config').click();
  assert.equal((await request('update')).expected_version, 1);
  await field('soul').fill('blocked test draft');
  await action('save-soul').click();
  assert.equal(await request('set_soul'), undefined);
  assert.equal(await field('soul').inputValue(), 'blocked test draft');
  await field('soul').fill('new instructions');
  await action('save-soul').click();
  assert.equal((await request('set_soul')).expected_version, 2);
  await view('tasks');
  await field('search').fill('unknown project');
  assert.equal(await action('open-worker').count(), 0);
  await field('search').fill('Writer');
  await action('open-worker').click();
  await page.locator('[data-file="test.md"]').click();
  const [worker, root, route] = await page.evaluate(() => window.opened);
  assert.equal(worker, 'worker');
  assert.equal(root, '/workspace');
  assert.equal(route.preview, undefined, 'an isolated Worker file must not open a same-name parent file');
  assert.equal(route.workerFile, 'test.md');
  assert.equal(route.diff, true);
  assert.equal(runTitle, 'Automation run');
  await action('close-modal').click();
  await action('new-task').click();
  await field('taskTitle').fill('Check');
  await field('taskFiles').fill('report.md');
  await action('create-task').click();
  assert.equal((await request('task_create')).create.acceptance[0].check.kind, 'workspace_file');
  await action('view-needs').click();
  await action('open-session').click();
  assert.deepEqual(await page.evaluate(() => window.opened.slice(0, 2)), ['approval', '/other']);
  await page.evaluate(() => {
    window.eventHandler({ event: 'bots_changed', data: { reason: 'disconnected' } });
  });
  assert.equal(await action('open-session').isDisabled(), true);
  const beforeReconnect = await page.evaluate(() => window.sent.length);
  await page.evaluate(() => {
    window.eventHandler({ event: 'connection', state: 'connected', runtime: { state: 'reconnecting' } });
    window.eventHandler({ event: 'connection', state: 'connected', runtime: { state: 'ready' } });
  });
  assert.equal(await page.evaluate(() => window.sent.length), beforeReconnect);
  assert.equal(await action('open-session').isDisabled(), true);
  await page.evaluate(() => {
    window.eventHandler({ event: 'bots_changed', data: { reason: 'reconnected' } });
  });
  await page.locator('.bot-error').waitFor({ state: 'hidden' });
  await page.evaluate(async () => {
    window.defer = true;
    const stale = window.app.refresh();
    window.bot.name = 'Most recent';
    await window.app.refresh();
    window.release();
    await stale;
  });
  await page.getByText('Most recent', { exact: true }).first().waitFor();
  await page.evaluate(async () => {
    window.defer = true;
    const stale = window.app.refresh();
    await window.app.close();
    window.release();
    await stale;
  });
  assert.equal(await page.locator('.bot-page').count(), 0);
  assert.equal(await page.evaluate(() => window.subscribed), false);
  assert.deepEqual(errors, []);
  console.log('Bots projection passed: schedule wire, event edit, lost response, draft CAS, Worker search, evidence, pending owner, disconnect and stale responses.');
} finally {
  await browser.close();
}
