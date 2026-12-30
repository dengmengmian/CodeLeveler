/* global window, document */
import test from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { chromiumLaunchOptions } from './browser-options.mjs';
import { readFile } from 'node:fs/promises';
import { acceptanceReady, chatTasks, projectFiles, currentResult, taskLabels, workerLabels, verificationLabels } from '../src/bot-tasks.mjs';

const task = { id: 't', bot_id: 'a', state: 'waiting', execution_session_id: 'group-a', workers: [
  { id: 'w', task_id: 't', bot_id: 'a', session_id: 'ws', state: 'completed' },
] };
const group = { sessions: { a: 'group-a', b: 'group-b' } };

test('Chat cards bind exact session ownership and deduplicate the root, never sharing private work', () => {
  const other = { ...task, id: 'private', workers: [], execution_session_id: 'home-a' };
  const unbound = { ...task, id: 'new', workers: [], execution_session_id: null };
  const swapped = { ...task, id: 'wrong', workers: [], execution_session_id: 'group-b' };
  const list = [unbound, task, other, swapped, task];
  assert.deepEqual(chatTasks(list, 'group-b', group), [task]);
  assert.deepEqual(chatTasks(list, 'home-a'), [other]);
  assert.deepEqual(chatTasks(list, 'ws'), [task]);
  assert.deepEqual(chatTasks(list, null), []);
  assert.deepEqual(chatTasks(list, 'group-b', { sessions: { b: 'group-b' } }), []);
  assert.deepEqual(chatTasks(list, 'home-a', group), []);
});

test('Worker completion, a reported check and the root state are independent', () => {
  assert.equal(taskLabels[task.state][1], 'Waiting');
  assert.equal(workerLabels[task.workers[0].state][1], 'Execution finished');
  assert.equal(verificationLabels.reported[1], 'Reported only');
  assert.equal(verificationLabels.unverified[1], 'Unverified');
  assert.equal(taskLabels.done[1], 'Done');
  assert.equal(workerLabels.interrupted[1], 'Interrupted');
  assert.equal(workerLabels.unknown[1], 'Unknown');
});

test('No previous result can represent a newer attempt on the same Worker', () => {
  const result = { worker_id: 'w', task_id: 't', attempt: 1, verification: { status: 'verified' } };
  const worker = { ...task.workers[0], result, attempt: 1 };
  assert.equal(currentResult(worker), result);
  assert.equal(currentResult({ ...worker, attempt: 2 }), null);
  assert.equal(currentResult({ ...worker, task_id: 'new' }), null);
  assert.equal(currentResult({ ...worker, id: 'new' }), null);
});

test('Acceptance highlight requires every completed Worker verified on its current attempt', () => {
  const result = (workerId, attempt, status) => ({
    worker_id: workerId, task_id: 't', attempt, verification: { status },
  });
  const worker = (id, attempt, status, state = 'completed') => ({
    id, task_id: 't', attempt, state, result: result(id, attempt, status),
  });
  const task = (state, workers) => ({ state, pending: [], cancel_requested: false, workers });
  const verified = worker('w1', 1, 'verified');
  const unverified = worker('w2', 1, 'unverified');
  assert.equal(acceptanceReady(task('waiting', [verified, unverified])), false);
  assert.equal(acceptanceReady(task('waiting', [verified, worker('w2', 1, 'verified')])), true);
  const stale = { ...worker('w2', 2, 'verified'), result: result('w2', 1, 'verified') };
  assert.equal(acceptanceReady(task('waiting', [verified, stale])), false);
  assert.equal(acceptanceReady(task('needs_user', [verified])), false);
  assert.equal(acceptanceReady(task('working', [verified])), false);
});

test('Main project acceptance requires typed evidence or a check bound to the same criterion', () => {
  const accepted = { ...task, state: 'done', acceptance: [
    { id: 'workspace', check: { kind: 'workspace_file', path: 'src/a' } },
    { id: 'isolated', check: { kind: 'deliverable_file', path: 'src/b' } },
  ], completion: { evidence: [
    { kind: 'file', path: 'src/b', worker_id: 'w', verified: true },
    { kind: 'workspace_file', path: 'src/c', verified: false },
  ], checks: [{ id: 'isolated', passed: true }] } };
  assert.deepEqual(projectFiles(accepted), []);
  accepted.completion.checks.push({ id: 'workspace', passed: true });
  accepted.completion.evidence.push({ kind: 'workspace_file', path: 'src/d', verified: true });
  assert.deepEqual(projectFiles(accepted).sort(), ['src/a', 'src/d']);
  assert.deepEqual(projectFiles({ ...accepted, state: 'working' }), []);
});


test('the inbox and task panel agree on unresolved Workers before human acceptance', async () => {
  const { canAcceptTask } = await import('../src/bot-tasks.mjs');
  const task = { state:'waiting', workers:[], pending:[] };
  assert.equal(canAcceptTask(task), true);
  for (const state of ['interrupted','unknown','failed','cancelled','running']) {
    assert.equal(canAcceptTask({...task, workers:[{state}]}), false);
    assert.equal(canAcceptTask({...task, workers:[{state, dismissed:true}]}), true);
  }
  assert.equal(canAcceptTask({...task, pending:[{state:'pending'}]}), false);
  assert.equal(canAcceptTask({...task, cancel_requested:true}), false);
});

test('management tasks tab owns list and detail', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === 'packages/conversation-presentation/conversation.mjs') {
      return route.fulfill({ contentType: 'text/javascript', body: await readFile(new URL('../../' + file, import.meta.url)) });
    }
    if (!file) return route.fulfill({ contentType: 'text/html', body: '<div class="bot-entry" id="entry-page"></div><aside id="rightbar"></aside>' });
    if (!/^[a-z][a-z0-9.-]+\.(?:mjs|css)$/.test(file)) return route.abort();
    await route.fulfill({ contentType: file.endsWith('.css') ? 'text/css' : 'text/javascript', body: await readFile(new URL('../src/' + file, import.meta.url)) });
  });
  try {
    await page.goto('http://localhost/');
    await page.evaluate(async () => {
      const { createBotsPage } = await import('./bots.mjs');
      const { createBotTasks } = await import('./bot-tasks.mjs');
      const task = { id: 't', bot_id: 'a', title: 'Check report', state: 'waiting', version: 4, pending: [], acceptance: [], workspace: '/workspace',
        description: 'Verify the report', updated_at: '2026-01-01T00:00:00Z', workers: [] };
      const bot = { id: 'a', attention: [{ key: 'review', kind: 'task', task_id: 't', summary: 'Check report' }], description: '', name: 'Alpha', lifecycle: 'active', accessible_here: true, config_version: 1, soul_version: 1, soul: 'start', sessions: [],
        config: { default_workspace: '/workspace', permission_mode: 'full_access', model: { model: 'Writer 3', provider: 'Example' } },
      };
      const api = {
        async listModels() { return { models: [] }; },
        async skillCatalog() { return { skills: [] }; },
        onEvent() { return () => {}; },
        async botsSubscribe() { return { subscribed: true }; },
        async botsUnsubscribe() {},
        async bots({ request }) {
          window.sent.push(request);
          if (request.type === 'list') return { bots: [bot] };
          if (request.type === 'task_list') return { tasks: [task] };
          if (request.type === 'task_get') return { task };
          if (request.type === 'get') return { bot };
          return {};
        },
      };
      window.sent = [];
      const rightbar = document.querySelector('#rightbar');
      const context = { api, locale: () => 'en', source: () => 'fixture', isGroupSession: () => false,
        folder: () => ({ id: 'project' }), workspace: () => '/workspace', session: () => ({ id: 'home' }),
        openSession(...args) { window.opened = args; }, openTab(kind, tab) { rightbar.replaceChildren(botTasks.view(tab)); },
        openTasks(route) { botTasks.open(route); }, close() {}, persist() {},
      };
      const botTasks = createBotTasks(context);
      botTasks.sync({ sessionId: 'home', bots: [bot] });
      window.app = createBotsPage(context);
      await window.app.open(document.querySelector('#entry-page'), { view: 'tasks', selectedBot: 'a' });
    });
    const root = page.locator('#entry-page .bot-page');
    await root.locator('[data-bot-act="view"][data-view="tasks"]').click();
    await root.locator('.bot-task-list .bot-task-row').filter({ hasText: 'Check report' }).waitFor();
    assert.equal((await root.locator('.bot-page-title').textContent()).trim(), 'Tasks');
    assert.equal(await root.locator('[data-bot-act="new-task"]').count(), 1);
    assert.equal(await root.locator('[data-bot-field="search"]').count(), 1);
    assert.equal(await root.locator('[data-bot-field="filter"]').count(), 1);
    assert.equal(await page.locator('#rightbar .bot-task-row').count(), 0);
    await root.locator('.bot-task-list .bot-task-row').click();
    await root.locator('.bot-detail .bot-task-detail').filter({ hasText: 'Check report' }).waitFor();
    assert.equal(await root.locator('.bot-task-list .bot-task-row').count(), 1);
    await root.locator('[data-bot-field="search"]').fill('missing');
    assert.equal(await root.locator('.bot-task-list .bot-task-row').count(), 0);
    await root.locator('[data-bot-field="search"]').fill('Check');
    await root.locator('[data-bot-field="filter"]').selectOption('done');
    assert.equal(await root.locator('.bot-task-list .bot-task-row').count(), 0);
    await root.locator('[data-bot-field="filter"]').selectOption('waiting');
    assert.equal(await root.locator('.bot-task-list .bot-task-row').count(), 1);
    await root.locator('[data-bot-act="new-task"]').click();
    await root.locator('[data-bot-field="taskTitle"]').waitFor();
    assert.deepEqual(errors, []);
    await page.evaluate(() => window.app.open(document.querySelector('#entry-page'), { view: 'needs' }));
    await page.locator('#entry-page [data-bot-act="select-bot-task"]').first().click();
    const needsDetail = page.locator('#entry-page .bot-task-detail[data-id="t"]');
    await needsDetail.waitFor({ state: 'visible', timeout: 2000 });
    assert.match(await needsDetail.innerText(), /Check report/);
  } finally {
    await browser.close();
  }
});

test('a chat-bound waiting task replies in chat without acceptance placeholders', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === 'packages/conversation-presentation/conversation.mjs') {
      return route.fulfill({ contentType: 'text/javascript', body: await readFile(new URL('../../' + file, import.meta.url)) });
    }
    if (!file) return route.fulfill({ contentType: 'text/html', body: '<div class="bot-entry" id="entry-page"></div><aside id="rightbar"></aside><textarea id="message"></textarea>' });
    if (!/^[a-z][a-z0-9.-]+\.(?:mjs|css)$/.test(file)) return route.abort();
    await route.fulfill({ contentType: file.endsWith('.css') ? 'text/css' : 'text/javascript', body: await readFile(new URL('../src/' + file, import.meta.url)) });
  });
  try {
    await page.goto('http://localhost/');
    await page.evaluate(async () => {
      const { createBotTasks } = await import('./bot-tasks.mjs');
      const task = { id: 't', bot_id: 'a', title: 'Needs reply', state: 'needs_user', version: 1, pending: [], acceptance: [], workspace: '/workspace',
        description: 'Waiting for your reply', updated_at: '2026-01-01T00:00:00Z', workers: [], execution_session_id: 'home' };
      const bot = { id: 'a', attention: [], description: '', name: 'Alpha', lifecycle: 'active', accessible_here: true, config_version: 1, soul_version: 1, soul: 'start',
        sessions: [{ session_id: 'home', source_id: 'fixture' }],
        config: { default_workspace: '/workspace', permission_mode: 'full_access', model: { model: 'Writer 3', provider: 'Example' } },
      };
      const api = {
        async listModels() { return { models: [] }; },
        async skillCatalog() { return { skills: [] }; },
        onEvent() { return () => {}; },
        async botsSubscribe() { return { subscribed: true }; },
        async botsUnsubscribe() {},
        async bots({ request }) {
          if (request.type === 'list') return { bots: [bot] };
          if (request.type === 'task_list') return { tasks: [task] };
          if (request.type === 'task_get') return { task };
          if (request.type === 'get') return { bot };
          return {};
        },
      };
      const rightbar = document.querySelector('#rightbar');
      const context = { api, locale: () => 'en', source: () => 'fixture', isGroupSession: () => false,
        folder: () => ({ id: 'project' }), workspace: () => '/workspace', session: () => 'home',
        openSession(...args) { window.opened = args; }, openTab(kind, tab) { rightbar.replaceChildren(botTasks.view(tab)); },
        openTasks(route) { botTasks.open(route); }, close() {}, persist() {},
      };
      const botTasks = createBotTasks(context);
      botTasks.sync({ bots: [bot], sessionId: 'home', sourceId: 'fixture' });
      document.body.append(botTasks.cards());
      window.finishTask = () => {
        task.state = 'done';
        botTasks.sync({ bots: [bot], sessionId: 'home', sourceId: 'fixture' });
      };
    });
    await page.locator('#message').fill('unsent draft');
    const card = page.locator('.bot-task-card');
    await card.waitFor({ state: 'visible' });
    await card.click();
    const detail = page.locator('#rightbar .bot-task-detail');
    await detail.waitFor({ state: 'visible' });
    const reply = page.locator('#rightbar [data-bot-act="reply-task"]');
    assert.equal(await reply.count(), 1);
    assert.equal(await reply.isVisible(), true);
    assert.equal(await page.locator('#rightbar [data-bot-act="task-accept"]').isVisible(), false);
    const text = await detail.innerText();
    assert.equal(/No confirmed main project files yet|暂无主项目文件交付凭证|Requires human acceptance or verified file evidence|需要人工验收或已核验的文件证据/.test(text), false);
    await reply.click();
    await page.waitForFunction(() => document.activeElement === document.querySelector('#message'));
    assert.equal(await page.locator('#message').inputValue(), 'unsent draft');
    await page.evaluate(() => window.finishTask());
    await page.waitForFunction(() => document.querySelectorAll('.bot-task-card').length === 0);
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
});
