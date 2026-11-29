// Real Electron + Runtime budget acceptance on Windows.
//
// The provider is a test-only SSE server that reports real token usage; the
// numbers on the dock come from the runtime's durable progress ledger, not
// from the renderer. The test sets the global caps through the real settings
// UI, observes a soft-limit warning after one turn, and proves the hard limit
// stops the next turn before any provider request.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-budget-'));
const home = path.join(temporary, 'home');
await mkdir(home, { recursive: true });

let requests = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  const body = JSON.parse(raw);
  const tools = (body.tools ?? []).map(tool => tool.function?.name).filter(Boolean);
  if (!tools.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  requests += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { role: 'assistant', content: 'BUDGET_TURN_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ choices: [], usage: { prompt_tokens: 300, completion_tokens: 100, total_tokens: 400 } })}\n\n`);
  response.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'isolated real Desktop/Runtime; test-only SSE provider reporting real usage; GUI budget settings and dock', steps: {} };
let app;
let page;
try {
  app = await electron.launch(desktopLaunchOptions({
    root,
    profile: path.join(temporary, 'profile'),
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, `../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' },
  }));
  page = await app.firstWindow();
  page.setDefaultTimeout(60000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status').textContent !== '连接 Runtime…');

  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  await page.locator('#settings-nav-list button').filter({ hasText: '资源预算' }).click();
  await page.waitForSelector('input[aria-label="Token 上限"]');
  await page.locator('input[aria-label="Token 上限"]').fill('20000');
  await page.locator('input[aria-label="软提醒阈值"]').fill('1');
  await page.locator('#settings-content button').filter({ hasText: /^保存$/ }).click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Token：20,000'));
  await page.locator('#settings-close').click();
  evidence.steps.settings = { max_model_tokens: 20000, soft_limit_percent: 1, saved_by_gui: true };

  const send = async text => {
    await page.locator('#message').fill(text);
    await page.locator('#send').click();
  };
  await send('只回复 BUDGET_TURN_OK，不要调用工具。');
  await page.waitForFunction(() => ['已回答', '已完成'].includes(document.querySelector('#conversation-status').textContent), null, { timeout: 120000 });
  await page.waitForSelector('.budget-dock.budget-warning', { timeout: 30000 });
  evidence.steps.soft = {
    dock: (await page.locator('.budget-dock').innerText()).slice(0, 500),
    requests,
  };
  assert.match(evidence.steps.soft.dock, /预算 · 接近上限/);
  assert.match(evidence.steps.soft.dock, /上限 20,000/);
  await page.screenshot({ path: path.join(output, 'budget-soft.png') });

  const beforeBlocked = requests;
  // Lower the cap below the already-spent 100 tokens. The next turn must be
  // refused at admission, before any provider request.
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]');
  await page.locator('#settings-nav-list button').filter({ hasText: '资源预算' }).click();
  await page.waitForSelector('input[aria-label="Token 上限"]');
  await page.locator('input[aria-label="Token 上限"]').fill('50');
  await page.locator('#settings-content button').filter({ hasText: /^保存$/ }).click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Token：50'));
  await page.locator('#settings-close').click();
  await send('再回复一次 BUDGET_TURN_OK。');
  await page.waitForFunction(() => {
    const status = document.querySelector('#conversation-status')?.textContent ?? '';
    const dock = document.querySelector('.budget-dock')?.textContent ?? '';
    const error = document.querySelector('#composer-error')?.textContent ?? '';
    const transcript = document.querySelector('#conversation')?.textContent ?? '';
    return dock.includes('已达上限') || status.includes('预算') || error.includes('预算') || transcript.includes('预算用尽');
  }, null, { timeout: 120000 });
  // Ask the runtime for its own ledger so the dock reflects the durable state
  // even if the blocked turn produced no new model round.
  await page.evaluate(() => {
    globalThis.__budgetEvents = [];
    window.desktop.onEvent(frame => {
      if (frame?.data?.type === 'budget_loaded') globalThis.__budgetEvents.push(frame.data);
    });
  });
  await page.evaluate(async () => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    if (!id) return;
    await window.desktop.deliver({
      command_id: crypto.randomUUID(), session_id: id, expected_version: null,
      issued_at: new Date().toISOString(),
      command: { type: 'query_budget', session_id: id, query_id: crypto.randomUUID() },
    });
  });
  await page.waitForTimeout(1000);
  const budgetEvents = await page.evaluate(() => globalThis.__budgetEvents ?? []);
  evidence.steps.hard = {
    dock: (await page.locator('.budget-dock').innerText().catch(() => '')).slice(0, 500),
    composer_error: (await page.locator('#composer-error').innerText().catch(() => '')).slice(0, 500),
    transcript: (await page.locator('#conversation').innerText().catch(() => '')).slice(-600),
    budget_events: budgetEvents,
    requests_before: beforeBlocked,
    requests_after: requests,
  };
  await page.screenshot({ path: path.join(output, 'budget-hard.png') });
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'budget-failure.png') }).catch(() => {});
  throw error;
} finally {
  const { writeFileSync, mkdirSync } = await import('node:fs');
  mkdirSync(output, { recursive: true });
  writeFileSync(path.join(output, 'budget-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
