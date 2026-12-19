// Real Electron + Runtime budget acceptance with an isolated fixture provider.
//
// The provider is a test-only SSE server that reports real token usage; the
// footer reads the runtime's durable progress ledger. The second request is
// held open so the test observes the soft warning while execution continues.
// Its reported spend crosses the cap and the runtime refuses the third call.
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
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-budget-'));
const home = path.join(temporary, 'home');
await mkdir(home, { recursive: true });

let requests = 0;
let releaseSecond;
const secondResponse = new Promise(resolve => { releaseSecond = resolve; });
const data = value => `data: ${JSON.stringify(value)}\n\n`;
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
  const round = requests;
  if (round === 2) await secondResponse;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const plan = [
    { step: '记录预算进度', status: round === 1 ? 'in_progress' : 'completed' },
    { step: '继续目标', status: round === 1 ? 'pending' : 'in_progress' },
  ];
  const tool_calls = [{ index: 0, id: `budget-plan-${round}`, type: 'function', function: {
    name: 'update_plan', arguments: JSON.stringify({ explanation: '验证目标预算', plan }),
  } }];
  response.write(data({ choices: [{ index: 0, delta: { role: 'assistant', tool_calls }, finish_reason: null }] }));
  response.write(data({ choices: [], usage: { prompt_tokens: 300, completion_tokens: round === 1 ? 100 : 30000 } }));
  response.write(data({ choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }] }));
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = { scope: 'isolated real Desktop/Runtime; test-only SSE provider with usage; GUI budget settings and Goal telemetry', steps: {} };
let app;
let page;
try {
  app = await electron.launch(desktopLaunchOptions({
    root,
    profile: path.join(temporary, 'profile'),
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, `../../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' },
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

  await page.locator('#mode-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^目标$/ }).first().click();
  await page.waitForFunction(() => document.querySelector('#mode-picker .trigger-label')?.textContent === '目标');
  await page.locator('#message').fill('分两步验证当前目标的资源预算，记录步骤并继续。');
  await page.locator('#send').click();
  await page.waitForSelector('#context-stats .usage-warning', { timeout: 30000 });
  evidence.steps.soft = {
    telemetry: await page.locator('#context-stats').innerText(),
    requests,
  };
  assert.equal(requests, 2, 'the budget warning must not stop the second model request');
  assert.match(evidence.steps.soft.telemetry, /目标 400 Token/);
  assert.equal(await page.locator('.budget-dock').count(), 0);
  await page.screenshot({ path: path.join(output, 'budget-soft.png') });
  await page.locator('#context-stats .usage-pill').click();
  const usage = page.locator('#token-stats-dialog [role="tabpanel"]');
  const usageDetails = await usage.innerText();
  assert.match(usageDetails, /目标累计/);
  assert.match(usageDetails, /会话累计/);
  assert.match(usageDetails, /Token 上限\s+20,000/);
  await page.keyboard.press('Escape');

  const beforeBlocked = requests;
  releaseSecond();
  await page.getByText('预算停止', { exact: true }).waitFor({ timeout: 120000 });
  // Read the authoritative ledger independently of the displayed footer.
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
  await page.waitForFunction(() => globalThis.__budgetEvents.some(event => event.status?.level === 'exhausted'));
  const budgetEvents = await page.evaluate(() => globalThis.__budgetEvents ?? []);
  evidence.steps.hard = {
    telemetry: await page.locator('#context-stats').innerText(),
    composer_error: (await page.locator('#composer-error').innerText().catch(() => '')).slice(0, 500),
    transcript: (await page.locator('#conversation').innerText().catch(() => '')).slice(-600),
    budget_events: budgetEvents,
    requests_before: beforeBlocked,
    requests_after: requests,
  };
  assert.equal(requests, beforeBlocked, 'hard cap must prevent the next provider request');
  assert.equal(await page.locator('#context-stats .usage-warning').count(), 0);
  await page.screenshot({ path: path.join(output, 'budget-hard.png') });
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'budget-failure.png') }).catch(() => {});
  throw error;
} finally {
  releaseSecond();
  const { writeFileSync, mkdirSync } = await import('node:fs');
  mkdirSync(output, { recursive: true });
  writeFileSync(path.join(output, 'budget-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
}
