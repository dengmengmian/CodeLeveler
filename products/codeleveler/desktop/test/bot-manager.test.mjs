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
      async listModels() { return { models: [] }; },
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
    window.switchSession = false;
    window.fixture = { bot, task, rule };
    window.app = createBotsPage({
      api, locale: () => locale, source: () => 'fixture', isGroupSession: () => false,
      folder: () => ({ id: 'project' }), workspace: () => '/workspace', session: () => ({ id: 'home' }),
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
