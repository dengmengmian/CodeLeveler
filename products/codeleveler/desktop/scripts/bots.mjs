// Exercise the desktop projection against typed Bot snapshots, without a provider.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { readFile } from 'node:fs/promises';

const browser = await chromium.launch(process.env.CHROME_BIN ? { executablePath: process.env.CHROME_BIN } : { channel: process.env.CHROME_CHANNEL || 'chrome' });
try {
  const page = await browser.newPage({ viewport: { width: 920, height: 690 } });
  const errors = [];
  page.setDefaultTimeout(2500);
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === 'packages/conversation-presentation/conversation.mjs') {
      return route.fulfill({ contentType: 'text/javascript', body: await readFile(new URL('../../' + file, import.meta.url)) });
    }
    if (!file) return route.fulfill({ contentType: 'text/html', body: '<meta charset="utf-8"><link rel="stylesheet" href="styles.css"><div class="bot-entry" id="entry-page"></div><aside id="rightbar"></aside>' });
    if (file !== 'styles.css' && file !== 'tokens.css' && !/^[a-z][a-z0-9.-]+\.mjs$/.test(file)) return route.abort();
    await route.fulfill({ contentType: file.endsWith('.css') ? 'text/css' : 'text/javascript', body: await readFile(new URL('../src/' + file, import.meta.url)) });
  });
  await page.goto('http://localhost/');
  await page.evaluate(async () => {
    const { createBotsPage } = await import('./bots.mjs');
    const { createBotTasks } = await import('./bot-tasks.mjs');
    const task = {
      id: 't', bot_id: 'a', title: 'Check report', state: 'waiting', version: 4, pending: [], acceptance: [], workspace: '/workspace',
      workers: [{ title: 'Writer', id: 'w', task_id: 't', bot_id: 'a', attempt: 1, controlled_by: 'bot',
        state: 'completed', workspace: { kind: 'worktree', state: 'ready', path: '/work' }, session_id: 'worker',
        result: { attempt: 1, worker_id: 'w', task_id: 't', modified_files: ['test.md'] } }],
    };
    const bot = { id: 'a', attention: [], description: '', name: 'Alpha', lifecycle: 'active', accessible_here: true, config_version: 1, soul_version: 1, soul: 'start', config: {
      default_workspace: '/workspace', permission_mode: 'full_access', model: { model: 'Writer 3', provider: 'Example' },
    } };
    const other = { ...bot, id: 'b', name: 'Bravo', config: { ...bot.config, default_workspace: '/another-default' }, attention: [{ key: 'ask', session_id: 'approval', workspace: '/other', workspace_kind: 'project', kind: 'approval', summary: 'Review', created_at: '2026-01-01T00:00:00Z' }] };
    const api = {
      async listModels() { return { models: [] }; },
      async skillCatalog() { return { skills: [] }; },
      async scanSecrets(value) { return { findings: value === 'blocked test draft' ? [{}] : [] }; },
      onEvent(handler) { window.eventHandler = handler; return () => { window.eventHandler = null; }; },
      async botsSubscribe() { window.subscribed = true; return { subscribed: true }; },
      async botsUnsubscribe() { window.subscribed = false; },
      async bots({ request }) {
        window.sent.push(request);
        if (request.type === 'create') return { bot: { id: 'committed', ...request.create } };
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
        if (request.type === 'update') return { type: 'error', code: 'conflict', current_version: bot.config_version };
        if (request.type === 'set_soul') return { bot };
        if (request.type === 'task_list') return { tasks: request.bot_ref === 'a' ? [task] : [] };
        if (request.type === 'task_get' || request.type === 'task_create') return { task };
        if (request.type === 'automation_update' && window.grantConflict) {
          window.grantConflict = false;
          bot.config_version = 7;
          bot.config.permission_mode = 'assisted';
          return { type: 'error', code: 'conflict', current_version: bot.config_version };
        }
        if (request.type === 'automation_list') return { automations: [{ id: 'r', name: 'report', version: 2, target: { kind: 'project', path: '/fixed' }, trigger: { kind: 'schedule', trigger: { kind: 'daily', time: '08:30' } }, budget: { max_model_requests: 40, max_duration_secs: 900, max_model_tokens: 1500000 }, prompt: 'Create report', enabled: true, state: 'needs_grant', grant_valid: false }] };
        if (request.type === 'automation_runs') return { runs: [] };
        return {};
      },
    };
    bot.sessions = [{ session_id: 'run-session', title: '[automation-run:brun_ec2bddf2-df0c-4cec-' }];
    window.bot = bot;
    window.sent = [];
    const rightbar = document.querySelector('#rightbar');
    const context = { api, locale: () => 'en', source: () => 'fixture', isGroupSession: () => false,
      folder: () => ({ id: 'project' }), workspace: () => '/workspace', session: () => 'home',
      async openCreated(created) {
        (window.binds ??= []).push(created.id);
        if (window.binds.length === 1) {
          window.eventHandler({ event: 'connection', state: 'connected', runtime: { state: 'unavailable' } });
          throw new Error('Permission denied');
        }
        return true;
      },
      openSession(...args) { window.opened = args; }, persist() {},
      openTab(kind, tab) { rightbar.replaceChildren(tasks.view(tab)); },
      openTasks(route) { tasks.open(route); },
    };
    const tasks = createBotTasks(context);
    tasks.sync({ sessionId: 'home', bots: [bot, other] });
    window.app = createBotsPage(context);
    window.openPage = view => window.app.open(document.querySelector('#entry-page'), { view, selectedBot: 'a' });
    await window.openPage('history');
  });
  const action = name => page.locator(`[data-bot-act="${name}"]`).first();
  const field = name => page.locator(`[data-bot-field="${name}"]`);
  const view = name => page.locator(`[data-bot-act="view"][data-view="${name}"]`).click();
  const request = type => page.evaluate(type => window.sent.filter(r => r.type === type).at(-1), type);
  const runTitle = await page.locator('.bot-row[data-bot-act="open-session"] strong').textContent();
  // Opening a tab while the selected Bot is still loading must win over that older snapshot.
  await page.evaluate(() => { window.defer = true; window.stale = window.app.refresh(); });
  await page.waitForFunction(() => window.release);
  await view('tasks');
  await page.locator('.bot-task-row').filter({ hasText: 'Check report' }).waitFor();
  await page.evaluate(() => { window.release(); return window.stale; });
  assert.equal(await page.locator('.bot-page .bot-task-row').count(), 1);
  assert.equal(await page.locator('#rightbar .bot-task-row').count(), 0);
  await page.evaluate(() => document.querySelector('#rightbar').replaceChildren());
  await view('automations');
  assert.match(await page.locator('.bot-detail').innerText(), /08:30/);
  const checkScope = async (root, version, permission, thinking, fixed = true) => {
    const scope = page.locator(root + ' .bot-scope');
    const text = await scope.innerText();
    for (const value of ['Writer 3', 'Example', 'Bot configuration v' + version, '/workspace', permission, thinking]) {
      assert.ok(text.includes(value), 'Missing scope value ' + value);
    }
    for (const legacy of ['read_file', 'Review <report>', 'calendar-' + 'x'.repeat(120), 'Entire MindSpace', 'Notes/']) {
      assert.equal(text.includes(legacy), false, 'Unexpected legacy scope value ' + legacy);
    }
    const fields = await scope.locator('.bot-kv > b').allTextContents();
    assert.deepEqual(fields, ['/workspace', ...(fixed ? ['/fixed'] : []), permission, 'Writer 3 · Example', thinking]);
    const labels = await scope.locator('.bot-kv > span').allTextContents();
    assert.deepEqual(labels, ['Default project (preselect only)', ...(fixed ? ['Execution target'] : []), 'Permission', 'Model', 'Thinking']);
    assert.equal(await scope.evaluate(node => node.scrollWidth <= node.clientWidth), true);
    assert.equal(await page.locator(root).evaluate(node => node.scrollWidth <= node.clientWidth), true);
  };
  await page.setViewportSize({ width: 420, height: 690 });
  await checkScope('.bot-detail', 1, 'Full', 'Follow model default');
  await page.evaluate(async () => {
    window.bot.config.thinking = 'off';
    await window.app.refresh();
  });
  await checkScope('.bot-detail', 1, 'Full', 'Off');
  await action('rule-grant').click();
  const confirmation = await page.locator('dialog.confirm-modal .confirm-body').innerText();
  assert.match(confirmation, /Bot configuration v1/);
  assert.match(confirmation, /Rule v2/);
  await page.locator('dialog.confirm-modal .button.primary').click();
  const grant = await request('automation_update');
  assert.equal(grant?.expected_version, 2);
  assert.deepEqual(grant.update, { expected_bot_version: 1, grant_unattended: true, allow_external_side_effects: true });
  await action('new-rule').click();
  await checkScope('.bot-modal', 1, 'Full', 'Off', false);
  await page.setViewportSize({ width: 920, height: 690 });
  await field('ruleName').fill('Scheduled report');
  await field('rulePrompt').fill('Create report');
  await field('ruleKind').selectOption('weekly');
  await field('ruleWeekdays').fill('mon,fri');
  await field('ruleValue').fill('09:45');
  await page.locator('details:has([data-bot-field="ruleTokens"]) > summary').click();
  await field('ruleTokens').fill('45000');
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  await action('create-rule').click();
  const rule = (await request('automation_create')).create;
  assert.deepEqual(rule.trigger, { kind: 'schedule', trigger: { kind: 'weekly', time: '09:45', weekdays: 'mon,fri' } });
  assert.equal(rule.budget.max_model_tokens, 45000);
  assert.equal(rule.expected_bot_version, 1);
  await action('edit-rule').click();
  await checkScope('.bot-modal', 1, 'Full', 'Off');
  await field('ruleName').fill('Updated report');
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  await page.evaluate(() => { window.grantConflict = true; });
  await action('create-rule').click();
  await page.locator('.bot-modal [role="alert"]').waitFor();
  assert.equal((await request('automation_update')).update.expected_bot_version, 1);
  assert.equal(await field('ruleName').inputValue(), 'Updated report');
  await checkScope('.bot-modal', 7, 'Assisted', 'Off');
  assert.equal(await field('ruleGrant').isChecked(), false);
  assert.equal(await field('ruleExternal').isChecked(), false);
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  await action('create-rule').click();
  const scheduled = await request('automation_update');
  assert.equal(scheduled.expected_version, 2);
  assert.equal(scheduled.update.name, 'Updated report');
  assert.equal(scheduled.update.expected_bot_version, 7);
  assert.equal(scheduled.update.grant_unattended, true);
  await action('edit-rule').click();
  await field('ruleKind').selectOption('event');
  assert.equal(await field('ruleGrant').count(), 0);
  await field('ruleEvent').selectOption('interaction_resolved');
  await action('create-rule').click();
  const edited = await request('automation_update');
  assert.equal(edited.expected_version, 2);
  assert.equal(edited.update.allow_external_side_effects, false);
  assert.equal(edited.update.expected_bot_version, undefined);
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
  assert.equal(await action('bot-permission').textContent(), 'Assisted');
  await field('name').fill('My draft');
  await page.evaluate(() => { window.bot.config_version++; window.bot.name = 'Latest'; window.eventHandler({ event: 'bots_changed', data: { reason: 'changed' } }); });
  await page.getByText('Latest', { exact: true }).first().waitFor();
  assert.equal(await field('name').inputValue(), 'My draft');
  await action('save-config').click();
  assert.equal((await request('update')).expected_version, 7);
  await field('soul').fill('blocked test draft');
  await action('save-soul').click();
  assert.equal(await request('set_soul'), undefined);
  assert.equal(await field('soul').inputValue(), 'blocked test draft');
  await field('soul').fill('new instructions');
  await action('save-soul').click();
  assert.equal((await request('set_soul')).expected_version, 8);
  await view('tasks');
  await field('search').fill('unknown project');
  assert.equal(await action('open-task').count(), 0);
  await field('search').fill('Writer');
  await action('open-task').click();
  await action('open-worker').click();
  await page.locator('[data-file="test.md"]').click();
  const [worker, root, route] = await page.evaluate(() => window.opened);
  assert.equal(worker, 'worker');
  assert.equal(root, '/workspace');
  assert.equal(route.preview, undefined, 'an isolated Worker file must not open a same-name parent file');
  assert.equal(route.workerFile, 'test.md');
  assert.equal(route.diff, true);
  assert.equal(runTitle, 'Automation run');
  assert.equal(route.view.view, 'tasks');
  assert.equal(route.view.taskId, 't');
  assert.equal(route.view.workerId, 'w');
  await action('back-task').click();
  await action('task-list').click();
  await action('new-task').click();
  await field('taskTitle').fill('Check');
  await field('taskFiles').fill('report.md');
  await action('create-task').click();
  assert.equal((await request('task_create')).create.acceptance[0].check.kind, 'workspace_file');
  assert.equal((await request('task_create')).create.workspace, '/workspace');
  await page.evaluate(() => {
    document.querySelector('#rightbar').replaceChildren();
    return window.openPage('needs');
  });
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
  await page.evaluate(() => window.openPage('history'));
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
  await page.evaluate(() => window.app.open(document.querySelector('#entry-page'), {
    modal: { type: 'new-bot', workspace: '/workspace' },
  }));
  await action('create-bot').click();
  await page.getByRole('alert').filter({ hasText: 'Permission denied' }).waitFor();
  const reopen = page.getByRole('button', { name: 'Reopen chat' });
  assert.equal(await reopen.isEnabled(), true);
  await reopen.click();
  assert.deepEqual(await page.evaluate(() => window.binds), ['committed', 'committed']);
  assert.equal(await page.evaluate(() => window.sent.filter(r => r.type === 'create').length), 1);
  await page.evaluate(() => window.app.close());
  assert.deepEqual(errors, []);
  console.log('Bots projection passed: schedule wire, narrow grant scope, grant conflict, event edit, lost response, draft CAS, Worker search, evidence, pending owner, disconnect and stale responses.');
} finally {
  await browser.close();
}
