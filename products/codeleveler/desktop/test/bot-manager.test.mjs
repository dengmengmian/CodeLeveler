/* global window, document */
import test from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { chromiumLaunchOptions } from './browser-options.mjs';
import { readFile } from 'node:fs/promises';

async function fixture(page, locale = 'zh') {
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === 'packages/conversation-presentation/conversation.mjs') {
      return route.fulfill({ contentType: 'text/javascript', body: await readFile(new URL('../../' + file, import.meta.url)) });
    }
    if (!file) {
      return route.fulfill({
        contentType: 'text/html',
        body: `<link rel="stylesheet" href="styles.css">
          <div id="chat">
            <div id="conversation-scroll" style="height:80px;overflow:auto"><div id="conversation" style="height:400px">existing chat</div></div>
            <textarea id="message">unsent draft</textarea>
            <button id="manager-trigger">open</button>
            <aside id="rightbar"><div class="existing-rightbar">existing rightbar</div></aside>
            <div id="entry-page" hidden></div>
          </div>`,
      });
    }
    if (!/^[a-z][a-z0-9.-]+\.(?:mjs|css)$/.test(file)) return route.abort();
    await route.fulfill({ contentType: file.endsWith('.css') ? 'text/css' : 'text/javascript', body: await readFile(new URL('../src/' + file, import.meta.url)) });
  });
  await page.goto('http://localhost/');
  await page.evaluate(async locale => {
    const { createBotsPage } = await import('./bots.mjs');
    const { pickModel } = await import('./bot-editor.mjs');
    const task = { id: 't', bot_id: 'a', title: 'Check report', state: 'waiting', version: 4, pending: [], acceptance: [], workspace: '/workspace',
      description: 'Verify the report', updated_at: '2026-01-01T00:00:00Z', workers: [] };
    const rule = { id: 'r', name: 'Weekly review', version: 2, trigger: { kind: 'schedule', trigger: { kind: 'daily', time: '08:30' } },
      budget: { max_model_requests: 40, max_duration_secs: 900, max_model_tokens: 1500000 }, prompt: 'Create report',
      enabled: true, state: 'active', target: { kind: 'path', path: '/workspace' } };
    const bot = { id: 'a', attention: [], description: 'Helps with releases', name: 'Alpha', lifecycle: 'active',
      accessible_here: true, config_version: 1, soul_version: 1, soul: 'Original soul', soul_sha256: 'hash',
      sessions: [{ session_id: 'home', source_id: 'fixture', title: 'Release checklist', updated_at: '2026-01-01T00:00:00Z', workspace: '/workspace', workspace_kind: 'project' }],
      config: { default_workspace: '/workspace', permission_mode: 'request_approval', model: null } };
    const api = {
      async listModels(selection) {
        window.modelCalls.push(selection);
        const wait = window.modelCatalogWait;
        window.modelCatalogWait = null;
        if (wait) await wait;
        if (window.modelCatalogError) throw new Error(window.modelCatalogError);
        return window.modelCatalog ?? { models: [] };
      },
      async skillCatalog() { return { skills: [] }; },
      async scanSecrets() { return { findings: [] }; },
      onEvent() { return () => {}; },
      async botsSubscribe() { return { subscribed: true }; },
      async botsUnsubscribe() {},
      async bots({ request }) {
        window.sent.push(request);
        if (request.type === 'list') return { bots: [bot] };
        if (request.type === 'get') return { bot };
        if (request.type === 'update') return { bot: { ...bot, config_version: 2, name: request.update.name } };
        if (request.type === 'set_soul') return { bot: { ...bot, soul: request.soul, soul_sha256: 'next' } };
        if (request.type === 'task_list') return { tasks: [task] };
        if (request.type === 'task_get') return { task };
        if (request.type === 'automation_list') return { automations: [rule] };
        if (request.type === 'automation_runs') return { runs: [] };
        return {};
      },
    };
    window.sent = [];
    window.modelCalls = [];
    window.modelCatalog = null;
    window.modelCatalogError = null;
    window.switchSession = false;
    window.fixture = { bot, task, rule };
    window.app = createBotsPage({
      api, locale: () => locale, source: () => 'fixture', isGroupSession: () => false,
      folder: () => window.folderFixture === undefined ? { id: 'project' } : window.folderFixture,
      workspace: () => '/workspace', session: () => window.sessionFixture ?? ({ id: 'home' }),
      async chooseFolder() {
        const wait = window.chooseFolderWait;
        window.chooseFolderWait = null;
        if (wait) await wait;
        window.chooseFolderCount = (window.chooseFolderCount || 0) + 1;
        return window.chooseFolderResult ?? { id: 'project', path: '/workspace' };
      },
      pickModel,
      async openSession(...args) { window.opened = args; if (window.closeOnOpenSession) window.app.close(); return window.switchSession; },
      async openCreated(...args) { window.created = args; return true; },
      recordBotContext(...args) { window.recorded = args; },
      openTab() {}, preview() {}, persist() {}, close() { window.closed = true; },
    });
    const scroll = document.querySelector('#conversation-scroll');
    scroll.scrollTop = 37;
    window.chatNodes = {
      conversation: document.querySelector('#conversation'),
      rightbar: document.querySelector('#rightbar .existing-rightbar'),
      message: document.querySelector('#message'),
    };
    document.querySelector('#manager-trigger').focus();
  }, locale);
}

test('empty Bots header offers a retry only in the creation menu after a failed read', async t => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await fixture(page);
  await page.evaluate(async html => {
    const { botSidebar } = await import('./bot-sidebar.mjs');
    const root = new window.DOMParser().parseFromString(html, 'text/html');
    document.body.prepend(root.querySelector('.bot-sections'), root.querySelector('#group-recipient'));
    window.directory = [];
    window.sidebar = botSidebar({
      api: {
        async botsSubscribe() { await window.subscribeWait; },
        async bots() {
          if (!window.directory) throw new Error('offline');
          return { bots: window.directory, groups: [] };
        },
      },
      locale: () => 'en', session: () => null, openingSession: () => false,
      onDirectory() {}, syncTasks() {}, headerChanged() {}, directoryChanged() {},
    });
    window.sidebar.init();
  }, await readFile(new URL('../src/index.html', import.meta.url), 'utf8'));
  const fold = page.locator('#bot-fold');
  const badge = page.locator('#nav-needs');
  await page.locator('#nav-needs[data-count="0"]').waitFor({ state: 'attached' });
  assert.equal(await fold.isDisabled(), true);
  assert.equal(await fold.getAttribute('aria-expanded'), null);
  assert.equal(await fold.locator('svg').count(), 1);
  const add = page.locator('#bot-add');
  const retry = page.getByRole('menuitem', { name: 'Retry loading' });
  await add.click();
  assert.equal(await retry.count(), 0);
  await page.keyboard.press('Escape');
  await page.evaluate(() => { window.directory = [window.fixture.bot]; return window.sidebar.refresh(); });
  assert.equal(await fold.getAttribute('aria-expanded'), 'true');
  await fold.click();
  await page.evaluate(() => { window.directory = null; return window.sidebar.refresh(); });
  assert.equal(await badge.isVisible(), false);
  assert.equal(await fold.isDisabled(), true);
  assert.equal(await page.locator('#bot-shortcuts').isVisible(), false);
  await add.click();
  assert.equal(await page.getByRole('menuitem', { name: 'New Bot' }).isEnabled(), true);
  assert.equal(await page.getByRole('menuitem', { name: 'Create group' }).isEnabled(), true);
  assert.equal(await page.getByText('Could not load Bots').isVisible(), true);
  await page.evaluate(() => { window.subscribeWait = new Promise(resolve => { window.resume = resolve; }); });
  await retry.click();
  await add.click();
  assert.equal(await retry.count(), 0);
  assert.equal(await page.getByText('Loading Bots…').isVisible(), true);
  await page.keyboard.press('Escape');
  await page.evaluate(() => window.resume());
  await page.getByRole('alert').filter({ hasText: 'offline' }).waitFor();
  await page.evaluate(() => { window.directory = [{ ...window.fixture.bot, attention: [{ key: 'approval' }] }]; });
  await add.click();
  await retry.click();
  await page.locator('#bot-fold[aria-expanded="false"]').waitFor();
  assert.equal(await badge.isVisible(), true);
  assert.equal(await badge.textContent(), '1');
  await fold.click();
  assert.equal(await page.locator('#bot-shortcuts .bot-quick').isVisible(), true);
  await add.click();
  assert.equal(await retry.count(), 0);
});

test('the Bot manager is a real centered dialog that preserves chat state and edits across grouped tabs', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => window.app.openManager({ selectedBot: 'a', view: 'settings' }));
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.waitFor({ state: 'visible' });
    assert.equal(await dialog.getAttribute('aria-modal'), 'true');
    const nav = dialog.locator('.bot-manager-nav');
    const tablist = dialog.locator('.bot-manager-tabs');
    assert.equal(await tablist.getAttribute('role'), 'tablist');
    for (const label of ['基本信息', '模型与权限', '身份与职责', '任务', '自动化', '历史会话']) {
      assert.equal(await nav.getByRole('tab', { name: label }).count(), 1, label);
    }
    assert.equal(await nav.getByRole('tab').count(), 6);
    const basicsTab = nav.getByRole('tab', { name: '基本信息' });
    assert.equal(await basicsTab.getAttribute('aria-selected'), 'true');
    assert.equal(await basicsTab.getAttribute('tabindex'), '0');
    assert.equal(await nav.getByRole('tab', { name: '历史会话' }).getAttribute('tabindex'), '-1');
    await basicsTab.focus();
    await page.keyboard.press('ArrowRight');
    await dialog.locator('[data-bot-act="bot-permission"]').waitFor();
    assert.equal(await nav.getByRole('tab', { name: '模型与权限' }).getAttribute('aria-selected'), 'true');
    assert.equal(await nav.getByRole('tab', { name: '基本信息' }).getAttribute('aria-selected'), 'false');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'model');
    assert.equal((await dialog.locator('#bot-manager-heading').innerText()).trim(), '模型与权限');
    await nav.getByRole('tab', { name: '模型与权限' }).focus();
    await page.keyboard.press('ArrowLeft');
    await dialog.locator('[data-bot-field="name"]').waitFor();
    assert.equal(await nav.getByRole('tab', { name: '基本信息' }).getAttribute('aria-selected'), 'true');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'basics');
    await nav.getByRole('tab', { name: '基本信息' }).focus();
    await page.keyboard.press('End');
    await dialog.locator('#bot-manager-heading').filter({ hasText: '历史会话' }).waitFor();
    assert.equal(await nav.getByRole('tab', { name: '历史会话' }).getAttribute('aria-selected'), 'true');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'history');
    await nav.getByRole('tab', { name: '历史会话' }).focus();
    await page.keyboard.press('Home');
    await dialog.locator('#bot-manager-heading').filter({ hasText: '基本信息' }).waitFor();
    assert.equal(await nav.getByRole('tab', { name: '基本信息' }).getAttribute('aria-selected'), 'true');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'basics');
    assert.equal(await dialog.locator('.bot-manager-avatar').innerText(), 'A');
    assert.equal(await dialog.locator('.bot-manager-name').innerText(), 'Alpha');
    assert.equal(await dialog.getByRole('button', { name: '关闭' }).count(), 1);
    assert.equal(await page.locator('#message').inputValue(), 'unsent draft');
    assert.equal(await page.locator('#conversation-scroll').evaluate(node => node.scrollTop), 37);
    assert.equal(await page.evaluate(() => {
      const nodes = window.chatNodes;
      return document.querySelector('#conversation') === nodes.conversation
        && document.querySelector('#rightbar .existing-rightbar') === nodes.rightbar
        && document.querySelector('#message') === nodes.message;
    }), true);
    assert.equal(await page.locator('#entry-page').isHidden(), true);

    const name = dialog.locator('[data-bot-field="name"]');
    await name.fill('Release assistant');
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '有未保存的修改');
    assert.equal(await dialog.locator('.bot-manager-note').evaluate(node => node.classList.contains('dirty')), true);
    await nav.getByRole('tab', { name: '模型与权限' }).click();
    await dialog.locator('[data-bot-act="bot-permission"]').waitFor();
    await nav.getByRole('tab', { name: '身份与职责' }).click();
    await dialog.locator('[data-bot-field="soul"]').waitFor();
    await dialog.locator('[data-bot-field="soul"]').fill('New instructions');
    await nav.getByRole('tab', { name: '基本信息' }).click();
    assert.equal(await name.inputValue(), 'Release assistant');
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '有未保存的修改');

    await dialog.locator('[data-bot-act="save-config"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'update'));
    const update = await page.evaluate(() => window.sent.find(request => request.type === 'update'));
    assert.equal(update.update.name, 'Release assistant');
    await nav.getByRole('tab', { name: '身份与职责' }).click();
    await dialog.locator('[data-bot-act="save-soul"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'set_soul'));
    assert.equal(await page.evaluate(() => window.sent.find(request => request.type === 'set_soul').soul), 'New instructions');

    await dialog.locator('.bot-manager-cancel').click();
    await dialog.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'manager-trigger');
    assert.equal(await page.locator('#message').inputValue(), 'unsent draft');
    assert.equal(await page.locator('#conversation-scroll').evaluate(node => node.scrollTop), 37);

    await page.evaluate(() => window.app.openManager({ selectedBot: 'a', view: 'settings' }));
    await dialog.waitFor({ state: 'visible' });
    await page.evaluate(() => window.app.close());
    assert.equal(await page.locator('dialog.bot-manager-dialog').count(), 0);
    await page.evaluate(() => {
      document.activeElement?.blur();
      window.app.openManager({ selectedBot: 'a', view: 'settings' });
    });
    await dialog.waitFor({ state: 'visible' });
    await page.evaluate(() => window.app.close());
    assert.equal(await page.locator('dialog.bot-manager-dialog').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'message');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('the Bot manager reuses real tasks, automations and history, closes on a real session switch, and fits narrow English themes', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage({ viewport: { width: 390, height: 780 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page, 'en');
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'dark';
      window.app.openManager({ selectedBot: 'a', view: 'settings' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.waitFor({ state: 'visible' });
    const box = await dialog.boundingBox();
    assert.ok(box.width <= 390 && box.height <= 780, JSON.stringify(box));
    const nav = dialog.locator('.bot-manager-nav');
    const tablist = dialog.locator('.bot-manager-tabs');
    assert.equal(await tablist.getAttribute('role'), 'tablist');
    for (const label of ['Basics', 'Model & permissions', 'Identity & instructions', 'Tasks', 'Automations', 'Conversations']) {
      assert.equal(await nav.getByRole('tab', { name: label }).count(), 1, label);
    }
    assert.equal(await nav.getByRole('tab', { name: 'Basics' }).getAttribute('aria-selected'), 'true');
    await nav.getByRole('tab', { name: 'Tasks' }).click();
    await dialog.locator('.bot-task-list .bot-task-row').filter({ hasText: 'Check report' }).waitFor();
    assert.equal(await page.evaluate(() => window.sent.some(request => request.type === 'task_list')), true);
    await nav.getByRole('tab', { name: 'Automations' }).click();
    await dialog.locator('.bot-rule-row').filter({ hasText: 'Weekly review' }).waitFor();
    await dialog.locator('.bot-detail').filter({ hasText: 'Weekly review' }).waitFor();
    assert.equal(await page.evaluate(() => window.sent.some(request => request.type === 'automation_list')), true);
    await nav.getByRole('tab', { name: 'Conversations' }).click();
    const open = dialog.locator('[data-bot-act="open-session"]').filter({ hasText: 'Release checklist' });
    await open.waitFor();
    await page.evaluate(() => { window.switchSession = true; window.closeOnOpenSession = true; });
    await open.click();
    await dialog.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => window.opened?.[0]), 'home');
    assert.deepEqual(await page.evaluate(() => window.recorded), ['a', 'home', '/workspace', 'project', 'fixture']);
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('the Bot model tab recomputes thinking compatibility on model switch and keeps drafts across tabs', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.fixture.bot.config.thinking = 'high';
      window.fixture.bot.config.model = { provider: 'alt', model: 'Fixture Pro' };
      window.modelCatalog = {
        models: [
          { provider: 'fixture', model: 'Fixture Pro' },
          { provider: 'alt', model: 'Fixture Pro' },
          { provider: 'fixture', model: 'Fixture Flash' },
        ],
        default_model: { provider: 'fixture', model: 'Fixture Flash' },
        thinking: [
          { model: { provider: 'fixture', model: 'Fixture Pro' }, state: { access: 'adjustable', choices: ['auto', 'off', 'low', 'high', 'max'], configured: 'high', off_mode: null } },
          { model: { provider: 'alt', model: 'Fixture Pro' }, state: { access: 'unsupported', choices: [] } },
          { model: { provider: 'fixture', model: 'Fixture Flash' }, state: { access: 'adjustable', choices: ['auto', 'max'], configured: 'max', off_mode: null } },
        ],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.waitFor({ state: 'visible' });
    await dialog.locator('[data-bot-field="thinkingMode"]').waitFor();
    await dialog.locator('.bot-thinking-warning').waitFor();
    assert.match(await dialog.locator('.bot-thinking-warning').innerText(), /不兼容/);
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').count(), 0);
    assert.equal(await page.evaluate(() => window.fixture.bot.config.thinking), 'high', 'rendering never rewrites the saved config');

    await dialog.locator('[data-tab="basics"]').click();
    await dialog.locator('[data-bot-field="name"]').waitFor();
    await dialog.locator('[data-tab="model"]').click();
    await dialog.locator('.bot-thinking-warning').waitFor();

    await dialog.locator('[data-bot-act="bot-model"]').click();
    await page.getByRole('menuitemradio', { name: /Fixture Pro fixture/ }).click();
    await dialog.locator('.bot-thinking-warning').waitFor({ state: 'detached' });
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'high');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.botAct), 'bot-model',
      'selecting a model returns focus to the rebuilt model trigger');

    await dialog.locator('[data-bot-act="bot-model"]').click();
    await page.getByRole('menuitemradio', { name: /Fixture Flash/ }).click();
    await dialog.locator('.bot-thinking-warning').waitFor();
    assert.match(await dialog.locator('.bot-thinking-warning').innerText(), /高/);
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'high');
    await dialog.locator('[data-bot-act="bot-thinking-compatible"]').click();
    await page.getByRole('menuitemradio', { name: '最高' }).click();
    await dialog.locator('.bot-thinking-warning').waitFor({ state: 'detached' });
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'max');

    await dialog.locator('[data-bot-act="save-config"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'update'));
    const update = await page.evaluate(() => window.sent.find(request => request.type === 'update'));
    assert.deepEqual(update.update.config.model, { provider: 'fixture', model: 'Fixture Flash' });
    assert.equal(update.update.config.thinking, 'max');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('the create dialog shows the catalog default instead of the session and sends model and thinking drafts', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.sessionFixture = { id: 'home', model: { provider: 'alt', model: 'Session Model' }, configured_model: { provider: 'alt', model: 'Session Model' } };
      window.modelCatalog = {
        models: [
          { provider: 'fixture', model: 'Fixture Pro' },
          { provider: 'fixture', model: 'Fixture Flash' },
        ],
        default_model: { provider: 'fixture', model: 'Fixture Flash' },
        thinking: [
          { model: { provider: 'fixture', model: 'Fixture Pro' }, state: { access: 'adjustable', choices: ['auto', 'off', 'high', 'max'], configured: 'high', off_mode: null } },
        ],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model', modal: { type: 'new-bot', workspace: '' } });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.locator('[data-bot-act="create-bot"]').waitFor();
    await dialog.locator('.bot-modal .bot-model-default').filter({ hasText: '无项目默认：Fixture Flash' }).waitFor();
    assert.doesNotMatch(await dialog.innerText(), /Session Model/);
    await dialog.locator('.bot-modal [data-bot-act="bot-model"]').click();
    const picker = page.locator('dialog.bot-model-picker');
    await picker.waitFor();
    await picker.locator('input[type=search]').fill('Flash');
    assert.equal(await picker.getByRole('menuitemradio', { name: /Fixture Pro/ }).count(), 0);
    await picker.getByRole('menuitemradio', { name: /Fixture Flash/ }).waitFor();
    await picker.locator('input[type=search]').fill('Pro fixture');
    await picker.getByRole('menuitemradio', { name: /Fixture Pro fixture/ }).click();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.botAct), 'bot-model',
      'selecting a model in the create dialog returns focus to its rebuilt trigger');
    await dialog.locator('.bot-modal details.bot-advanced summary').click();
    await dialog.locator('.bot-modal [data-bot-field="newThinkingStrength"]').selectOption('high');
    await dialog.locator('[data-bot-act="create-bot"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'create'));
    const create = await page.evaluate(() => window.sent.find(request => request.type === 'create').create);
    assert.deepEqual(create.model, { provider: 'fixture', model: 'Fixture Pro' });
    assert.equal(create.thinking, 'high');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('a failed model catalog never blocks creating a Bot without a model, and catalog reads are not repeated per Bot', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.modelCatalogError = 'provider offline';
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model', modal: { type: 'new-bot', workspace: '' } });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.locator('[data-bot-act="create-bot"]').waitFor();
    await dialog.locator('.bot-modal .bot-model-default').filter({ hasText: '无法读取模型配置' }).waitFor();
    assert.equal(await dialog.locator('[data-bot-act="create-bot"]').isEnabled(), true);
    await dialog.locator('[data-bot-act="create-bot"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'create'));
    const create = await page.evaluate(() => window.sent.find(request => request.type === 'create').create);
    assert.equal(Object.hasOwn(create, 'model'), false);
    assert.equal(Object.hasOwn(create, 'thinking'), false);
    const calls = await page.evaluate(() => window.modelCalls.length);
    assert.ok(calls <= 2, `expected shared catalog reads, got ${calls}`);
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('an asynchronous catalog repaint preserves manager tab focus and the create draft, focus and open details', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }],
        default_model: { provider: 'fixture', model: 'Fixture Pro' },
        thinking: [
          { model: { provider: 'fixture', model: 'Fixture Pro' }, state: { access: 'adjustable', choices: ['auto', 'off', 'high'], configured: 'high', off_mode: null } },
        ],
      };
      window.modelCatalogWait = new Promise(resolve => { window.releaseModelCatalog = resolve; });
      window.app.openManager({ selectedBot: 'a', view: 'settings' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    const basicsTab = dialog.locator('[data-tab="basics"]');
    await basicsTab.waitFor();
    await basicsTab.focus();
    await page.keyboard.press('ArrowRight');
    await dialog.locator('[data-bot-act="bot-permission"]').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'model');
    await page.evaluate(() => window.releaseModelCatalog());
    await dialog.locator('[data-bot-field="thinkingStrength"]').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.tab), 'model',
      'the async catalog paint keeps focus on the rebuilt model tab');
    assert.equal(await dialog.locator('[data-tab="model"]').getAttribute('aria-selected'), 'true');
    await dialog.locator('.bot-manager-close').click();
    await dialog.waitFor({ state: 'detached' });

    await page.evaluate(() => {
      window.modelCatalogWait = new Promise(resolve => { window.releaseModelCatalog = resolve; });
      window.app.openManager({ selectedBot: 'a', view: 'settings', modal: { type: 'new-bot', workspace: '' } });
    });
    const create = page.locator('dialog.bot-manager-dialog .bot-modal');
    await create.locator('[data-bot-field="newName"]').waitFor();
    await create.locator('[data-bot-field="newName"]').fill('Draft assistant');
    await create.locator('[data-bot-field="newDescription"]').fill('Keep this draft');
    await create.locator('.bot-advanced summary').click();
    assert.equal(await create.locator('.bot-advanced').evaluate(node => node.open), true);
    await create.locator('[data-bot-field="newName"]').focus();
    await page.evaluate(() => window.releaseModelCatalog());
    await create.locator('[data-bot-model-default]').filter({ hasText: '无项目默认：Fixture Pro · fixture' }).waitFor();
    assert.equal(await create.locator('[data-bot-field="newName"]').inputValue(), 'Draft assistant');
    assert.equal(await create.locator('[data-bot-field="newDescription"]').inputValue(), 'Keep this draft');
    assert.equal(await create.locator('.bot-advanced').evaluate(node => node.open), true);
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.botField), 'newName',
      'the async catalog paint keeps the create draft focus instead of resetting it to a hidden node');
    assert.deepEqual(
      await create.locator('[data-bot-field="newThinkingStrength"] option').evaluateAll(options => options.map(option => option.value)),
      ['', 'high'], 'thinking choices come from the host state.choices projection');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('the shared model picker returns focus to a live trigger when its original anchor is replaced', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }, { provider: 'fixture', model: 'Fixture Flash' }],
        default_model: { provider: 'fixture', model: 'Fixture Flash' },
        thinking: [],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.locator('[data-bot-act="bot-model"]').waitFor();
    await dialog.locator('[data-bot-act="bot-model"]').click();
    const picker = page.locator('dialog.bot-model-picker');
    await picker.waitFor();
    await page.evaluate(() => {
      window.staleModelTrigger = document.querySelector('[data-bot-act="bot-model"]');
      document.querySelector('[data-bot-act="refresh"]').click();
    });
    await page.waitForFunction(() => window.staleModelTrigger && !window.staleModelTrigger.isConnected);
    assert.equal(await picker.count(), 1, 'the top-layer picker stays mounted while the manager repaints');
    await picker.locator('input[type=search]').press('Escape');
    await picker.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.botAct), 'bot-model');
    assert.equal(await page.evaluate(() => document.activeElement?.isConnected), true);
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('a late model choice cannot modify a reloaded draft and unsupported thinking values are rejected', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.fixture.bot.config.thinking = 'high';
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }, { provider: 'fixture', model: 'Fixture Flash' }],
        default_model: { provider: 'fixture', model: 'Fixture Pro' },
        thinking: [
          { model: { provider: 'fixture', model: 'Fixture Pro' }, state: { access: 'adjustable', choices: ['auto', 'off', 'low', 'high'], configured: 'high', off_mode: null } },
          { model: { provider: 'fixture', model: 'Fixture Flash' }, state: { access: 'adjustable', choices: ['auto', 'max'], configured: 'max', off_mode: null } },
        ],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.locator('[data-bot-field="thinkingStrength"]').waitFor();
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'high');
    await dialog.locator('[data-bot-act="bot-model"]').click();
    const picker = page.locator('dialog.bot-model-picker');
    await picker.waitFor();
    await page.evaluate(() => {
      window.staleModelTrigger = document.querySelector('[data-bot-act="bot-model"]');
      window.fixture.bot.name = 'Reloaded';
      document.querySelector('[data-bot-act="refresh"]').click();
    });
    await page.waitForFunction(() => window.staleModelTrigger && !window.staleModelTrigger.isConnected);
    await page.waitForFunction(() => window.modelCalls.length >= 3);
    await picker.getByRole('menuitemradio', { name: /Fixture Flash/ }).click();
    await picker.waitFor({ state: 'detached' });
    await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 0)));
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存',
      'a choice made in the stale picker does not dirty the reloaded draft');
    assert.equal(await dialog.locator('[data-bot-act="bot-model"]').innerText(), '跟随默认模型');
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'high');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.botAct), 'bot-model');

    await page.evaluate(() => {
      const select = document.querySelector('[data-bot-field="thinkingStrength"]');
      const option = document.createElement('option');
      option.value = 'medium';
      option.textContent = 'Medium';
      select.append(option);
      select.value = 'medium';
      select.dispatchEvent(new window.Event('change', { bubbles: true }));
    });
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').inputValue(), 'high',
      'a strength outside state.choices is reverted instead of silently changing the draft');
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存');
    await dialog.locator('[data-bot-act="save-config"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'update'));
    const update = await page.evaluate(() => window.sent.find(request => request.type === 'update'));
    assert.equal(update.update.config.thinking, 'high');
    assert.equal(update.update.config.model, null);
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('an explicit thinking override returns to inherit when the project catalog is unknown', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.folderFixture = null;
      window.fixture.bot.config.thinking = 'off';
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }],
        default_model: { provider: 'fixture', model: 'Fixture Pro' },
        thinking: [
          { model: { provider: 'fixture', model: 'Fixture Pro' }, state: { access: 'adjustable', choices: ['auto', 'off', 'high'], configured: 'high', off_mode: null } },
        ],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    await dialog.locator('.bot-model-default').filter({ hasText: '默认模型取决于所选项目' }).waitFor();
    const mode = dialog.locator('[data-bot-field="thinkingMode"]');
    assert.equal(await mode.isDisabled(), false);
    assert.equal(await dialog.locator('[data-bot-field="thinkingStrength"]').count(), 0);
    assert.deepEqual(await mode.locator('option').evaluateAll(options => options.map(option => option.value)), ['inherit', 'off']);
    await mode.selectOption('inherit');
    await page.waitForFunction(() => document.querySelector('[data-bot-field="thinkingMode"]')?.value === 'inherit');
    await dialog.locator('[data-bot-act="save-config"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'update'));
    const update = await page.evaluate(() => window.sent.find(request => request.type === 'update'));
    assert.equal(update.update.clear_thinking, true);
    assert.equal(update.update.config.thinking, null);
    assert.equal(update.update.config.model, null);
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('a configured model removed from the catalog is reported with explicit repair entries', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.fixture.bot.config.model = { provider: 'removed', model: 'Gone' };
      window.fixture.bot.config.thinking = 'high';
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }],
        default_model: { provider: 'fixture', model: 'Fixture Pro' },
        thinking: [],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    const warning = dialog.locator('.bot-model-unavailable');
    await warning.waitFor();
    assert.match(await warning.innerText(), /Gone · removed/);
    assert.match(await warning.innerText(), /不在当前可用模型列表/);
    assert.equal(await dialog.locator('[data-bot-act="bot-model"]').innerText(), 'Gone · removed');
    assert.equal(await dialog.locator('[data-bot-field="thinkingMode"]').isDisabled(), false);
    assert.equal(await page.evaluate(() => window.fixture.bot.config.model.model), 'Gone');

    await dialog.locator('[data-bot-act="bot-model-replace"]').click();
    const picker = page.locator('dialog.bot-model-picker');
    await picker.waitFor();
    await picker.getByRole('menuitemradio', { name: /Fixture Pro fixture/ }).click();
    await warning.waitFor({ state: 'detached' });
    assert.equal(await dialog.locator('[data-bot-act="bot-model"]').innerText(), 'Fixture Pro · fixture');
    assert.equal(await page.evaluate(() => window.fixture.bot.config.model.model), 'Gone', 'choosing a model only edits the draft');

    await dialog.locator('.bot-manager-close').click();
    await dialog.waitFor({ state: 'detached' });
    await page.evaluate(() => window.app.openManager({ selectedBot: 'a', view: 'settings', settingsTab: 'model' }));
    await dialog.locator('[data-bot-act="bot-model"]').filter({ hasText: 'Fixture Pro' }).waitFor();
    await dialog.locator('[data-bot-act="discard-settings"]').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
    await warning.waitFor();
    await dialog.locator('[data-bot-act="bot-model-reset"]').click();
    await warning.waitFor({ state: 'detached' });
    assert.equal(await dialog.locator('[data-bot-act="bot-model"]').innerText(), '跟随默认模型');
    await dialog.locator('[data-bot-act="save-config"]').click();
    await page.waitForFunction(() => window.sent.some(request => request.type === 'update'));
    const update = await page.evaluate(() => window.sent.find(request => request.type === 'update'));
    assert.equal(update.update.config.model, null);
    assert.equal(update.update.config.thinking, 'high');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});

test('late project picker and catalog results never mutate a cancelled or reloaded Bot draft', async () => {
  const browser = await chromium.launch(chromiumLaunchOptions());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  try {
    await fixture(page);
    await page.evaluate(() => {
      window.chooseFolderWait = new Promise(resolve => { window.releaseFolderPick = resolve; });
      window.chooseFolderResult = { id: 'late', path: '/late-project' };
      window.app.openManager({ selectedBot: 'a', view: 'settings', modal: { type: 'new-bot', workspace: '' } });
    });
    const dialog = page.locator('dialog.bot-manager-dialog');
    const create = dialog.locator('.bot-modal');
    await create.locator('[data-bot-act="choose-bot-folder"]').waitFor();
    await create.locator('[data-bot-act="choose-bot-folder"]').click();
    await page.keyboard.press('Escape');
    await create.waitFor({ state: 'detached' });
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存');
    await page.evaluate(async () => {
      window.releaseFolderPick();
      await new Promise(resolve => setTimeout(resolve, 0));
    });
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存',
      'a cancelled create modal is not revived by a late folder result');
    assert.equal(await dialog.locator('[data-bot-act="choose-bot-folder"]').getAttribute('title'), '/workspace');

    await page.evaluate(() => {
      window.chooseFolderWait = new Promise(resolve => { window.releaseFolderPick = resolve; });
      window.chooseFolderResult = { id: 'late-2', path: '/late-project-2' };
      window.staleProjectTrigger = document.querySelector('[data-bot-act="choose-bot-folder"]');
    });
    await dialog.locator('[data-bot-act="choose-bot-folder"]').click();
    await page.evaluate(() => {
      window.fixture.bot.name = 'Reloaded';
      window.app.refresh();
    });
    await page.waitForFunction(() => window.staleProjectTrigger && !window.staleProjectTrigger.isConnected);
    await page.evaluate(async () => {
      window.releaseFolderPick();
      await new Promise(resolve => setTimeout(resolve, 0));
    });
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存',
      'a late folder result cannot dirty the reloaded settings draft');
    assert.equal(await dialog.locator('[data-bot-act="choose-bot-folder"]').getAttribute('title'), '/workspace');
    assert.equal(await dialog.locator('[data-bot-field="name"]').inputValue(), 'Reloaded');

    await page.evaluate(() => {
      window.modelCatalog = {
        models: [{ provider: 'fixture', model: 'Fixture Pro' }],
        default_model: { provider: 'fixture', model: 'Fixture Pro' },
        thinking: [],
      };
      window.app.openManager({ selectedBot: 'a', view: 'settings', modal: { type: 'new-bot', workspace: '' } });
    });
    const reloadedModal = page.locator('dialog.bot-manager-dialog .bot-modal');
    await reloadedModal.locator('[data-bot-model-default]').filter({ hasText: '无项目默认：Fixture Pro · fixture' }).waitFor();
    await page.evaluate(() => {
      window.modelCatalogWait = new Promise(resolve => { window.releaseModelCatalog = resolve; });
    });
    await reloadedModal.locator('[data-bot-act="bot-model"]').click();
    await page.keyboard.press('Escape');
    await reloadedModal.waitFor({ state: 'detached' });
    await page.evaluate(async () => {
      window.releaseModelCatalog();
      await new Promise(resolve => setTimeout(resolve, 0));
    });
    assert.equal(await page.locator('dialog.bot-model-picker').count(), 0,
      'a cancelled create modal does not open a picker when its catalog read finishes late');
    assert.equal(await dialog.locator('.bot-manager-note').innerText(), '更改需显式保存');
    assert.equal(errors.length, 0, errors.join('\n'));
  } finally {
    await browser.close();
  }
});
