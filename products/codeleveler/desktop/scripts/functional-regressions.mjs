// Permanent regressions for the Desktop functional acceptance round:
// plan dock refresh, menu rename, sidebar fork, single-question clarification,
// cross-pane tab drag, and draft survive-restart. Test-only provider; real
// Electron, Runtime, filesystem and native browser.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-functional-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home); await mkdir(workspace);
// macOS resolves Documents independently of HOME. Isolate new chats and forks too.
const profile = path.join(temporary, 'profile');
const managedBase = path.join(temporary, 'managed');
await mkdir(profile);
await mkdir(managedBase);
await writeFile(path.join(profile, 'managed-workspace.json'), JSON.stringify({ path: managedBase }));
await writeFile(path.join(workspace, 'a.txt'), 'a\n');
execFileSync('git', ['init', '-q'], { cwd: workspace });
execFileSync('git', ['add', '-A'], { cwd: workspace });
execFileSync('git', ['-c', 'user.email=a@b.c', '-c', 'user.name=accept', 'commit', '-qm', 'seed'], { cwd: workspace });

const pageServer = createServer((request, response) => {
  const name = request.url === '/b' ? 'B' : 'A';
  response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' });
  response.end(`<!doctype html><title>Page ${name}</title><h1>PAGE_${name}</h1>`);
});
await new Promise(resolve => pageServer.listen(0, '127.0.0.1', resolve));
const pageBase = `http://127.0.0.1:${pageServer.address().port}`;
let held = null;
const provider = createServer(async (request, response) => {
  let raw = ''; for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw);
  const names = (body.tools ?? []).map(tool => tool.function?.name);
  if (!names.length) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    return;
  }
  const userText = body.messages.filter(message => message.role === 'user').map(message => typeof message.content === 'string' ? message.content : '').join('\n');
  const toolCount = body.messages.filter(message => message.role === 'tool').length;
  const chunk = (delta, finish) => JSON.stringify({ choices: [{ index: 0, delta, finish_reason: finish }] });
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  if (userText.includes('PLAN')) {
    const plan = toolCount === 0
      ? [{ step: '读取项目', status: 'in_progress' }, { step: '修改代码', status: 'pending' }, { step: '验证', status: 'pending' }]
      : [{ step: '读取项目', status: 'completed' }, { step: '修改代码', status: 'in_progress' }, { step: '验证', status: 'pending' }];
    if (toolCount >= 2) { held = response; return; }
    response.write(`data: ${chunk({ role: 'assistant', tool_calls: [{ index: 0, id: `plan-${toolCount}`, type: 'function', function: { name: 'update_plan', arguments: JSON.stringify({ plan, explanation: 'regression plan' }) } }] }, null)}\n\n`);
    response.write(`data: ${chunk({}, 'tool_calls')}\n\n`); response.end('data: [DONE]\n\n'); return;
  }
  if (userText.includes('ASK')) {
    // A human-attached turn now offers request_user_input on its first
    // request; only a surface that hides it needs the capability step. Ask
    // once either way, so the case proves one question is answered and the
    // turn completes instead of scripting a second question.
    const asked = body.messages.some(message => message.role === 'assistant'
      && (message.tool_calls ?? []).some(call => call.function?.name === 'request_user_input'));
    if (!names.includes('request_user_input')) {
      response.write(`data: ${chunk({ role: 'assistant', tool_calls: [{ index: 0, id: 'cap-1', type: 'function', function: { name: 'capability', arguments: JSON.stringify({ action: 'enable', id: 'host_interaction' }) } }] }, null)}\n\n`);
      response.write(`data: ${chunk({}, 'tool_calls')}\n\n`);
    } else if (!asked) {
      response.write(`data: ${chunk({ role: 'assistant', tool_calls: [{ index: 0, id: 'ask-1', type: 'function', function: { name: 'request_user_input', arguments: JSON.stringify({ question: '午餐吃什么？', options: ['面条', '米饭'] }) } }] }, null)}\n\n`);
      response.write(`data: ${chunk({}, 'tool_calls')}\n\n`);
    } else {
      response.write(`data: ${chunk({ role: 'assistant', content: 'ASK-DONE' }, null)}\n\n`);
      response.write(`data: ${chunk({}, 'stop')}\n\n`);
    }
    response.end('data: [DONE]\n\n'); return;
  }
  response.write(`data: ${chunk({ role: 'assistant', content: 'NORMAL-OK' }, null)}\n\n`);
  response.write(`data: ${chunk({}, 'stop')}\n\n`); response.end('data: [DONE]\n\n');
});
await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model = "fixture/m"\n[providers.fixture]\nprotocol = "openai_chat"\nbase_url = "http://127.0.0.1:${provider.address().port}"\napi_key = "test-only"\n[models.m]\nprovider = "fixture"\nmodel_id = "fixture-model"\ncontext_window = 131072\nparallel_tool_calls = false\nvision = true\n`, { mode: 0o600 });

const evidence = { scope: 'permanent functional regressions on real Electron/Runtime; test-only provider; isolated home/workspace' };
const cases = {};
let app, page;
async function launch() {
  app = await electron.launch({ args: [root, `--user-data-dir=${profile}`], env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' } });
  page = await app.firstWindow(); page.setDefaultTimeout(30000);
  await app.evaluate(({ dialog }) => { dialog.showMessageBox = async () => ({ response: 0 }); });
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } });
}
const selectedId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
const addWorkspace = async () => {
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));
};
const send = async text => { await page.locator('#message').fill(text); await page.locator('#send').click(); await page.waitForSelector('.session-row[aria-selected="true"]'); };
try {
  await launch();
  await addWorkspace();
  // 1. Plan dock refreshes from plan_updated before any work message commits.
  await send('PLAN regression');
  const planSession = await selectedId();
  await page.waitForSelector('[data-section="plan"]', { timeout: 30000 });
  // Current plan steps are inline in the summary.
  const planCardText = await page.locator('[data-section="plan"]').first().innerText();
  assert.match(planCardText, /执行计划/);
  assert.match(planCardText, /\d+\s*\/\s*\d+/);
  assert.equal(await page.locator('.todo-dock').count(), 0, 'plan steps must not be duplicated');
  cases.plan_summary_on_event = true;
  // F-1 is the plan summary contract. Interrupting the held turn is useful
  // extra evidence, but a busy runner can settle the held provider turn
  // before the composer exposes #stop; that is not a plan-dock failure.
  // Cancellation itself is covered by the TUI cancel gate and the Desktop
  // recovery lanes. Record the interrupted state when it is available, but
  // never let the plan-dock contract depend on that race.
  const stop = page.locator('#stop');
  try {
    if (await stop.isVisible()) {
      await stop.click();
      await page.waitForFunction(() => document.querySelector('#conversation-status').textContent === '已中断', null, { timeout: 10000 });
      await page.locator('[data-section="plan"][data-state="interrupted"]').waitFor({ timeout: 10000 });
    }
  } catch (error) {
    console.warn(`plan interrupt not observed: ${error.message}`);
  }
  assert.equal(await page.locator('#conversation-plan,.plan-view').count(),0);
  const planViewText = await page.locator('[data-section="plan"]').textContent();
  assert.match(planViewText, /已中断|已完成|进行中|待执行/);

  // 2. The session ··· menu rename enters the header editor and lands in Runtime.
  const row = page.locator(`.session-row[data-session-id="${planSession}"]`);
  await row.hover();
  await row.locator('.session-more').click();
  await page.locator('.menu .menu-item').filter({ hasText: '重命名' }).click();
  await page.locator('#conversation-header .title-input').waitFor({ timeout: 5000 });
  await page.locator('#conversation-header .title-input').fill('Renamed by menu');
  await page.locator('#conversation-header .title-input').press('Enter');
  await page.waitForFunction(id => window.desktop.snapshot(id).then(snapshot => snapshot.goal === 'Renamed by menu'), planSession);
  cases.menu_rename = true;

  // 3. A second session, then fork the first from the sidebar while it is not open.
  await page.locator('.group-new').first().click(); await page.waitForTimeout(400);
  const secondSession = await selectedId();
  await send('NORMAL regression');
  await page.waitForFunction(() => document.querySelector('#conversation').innerText.includes('NORMAL-OK'));
  await page.locator(`.session-row[data-session-id="${planSession}"]`).hover();
  await page.locator(`.session-row[data-session-id="${planSession}"] .session-more`).click();
  await page.locator('.menu .menu-item').filter({ hasText: '分叉会话' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.session-title')].some(node => node.textContent.includes('(分叉)')), null, { timeout: 15000 });
  const forkCount = await page.evaluate(() => window.desktop.listTasks().then(index => index.tasks.filter(task => task.title?.includes('(分叉)')).length));
  assert.ok(forkCount >= 1);
  cases.sidebar_fork = true;

  // 4. One clarification question must render once and complete after answering.
  await page.locator('.group-new').first().click(); await page.waitForTimeout(400);
  await send('ASK regression');
  await page.waitForSelector('#takeover .interaction-card', { timeout: 30000 });
  const card = await page.locator('#takeover').innerText();
  assert.equal((card.match(/午餐吃什么/g) ?? []).length, 1, 'single question is not duplicated');
  await page.locator('.interaction-question input[value="面条"]').check();
  await page.locator('.clarification-card .clarification-send').click();
  await page.waitForFunction(() => document.querySelector('#conversation-status').textContent === '已回答', null, { timeout: 30000 });
  const clarificationSession = await selectedId();
  const clarified = await page.evaluate(id => window.desktop.snapshot(id), clarificationSession);
  assert.equal(clarified.pending_interactions.length, 0);
  cases.single_question_clarification = true;

  // 5. Cross-pane tab drag moves the tab; it must not become a floating window.
  await app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows()[0].setContentSize(1560,920));
  await page.waitForFunction(() => innerWidth >= 1500);
  await page.keyboard.press(shortcut('T'));
  await page.waitForFunction(() => window.desktop.browserState().then(state => state.tabs.length === 1));
  const address = page.locator('.browser-address-wrap input');
  await address.fill(`${pageBase}/a`); await address.press('Enter');
  await page.waitForTimeout(700);
  await page.keyboard.press(shortcut('T'));
  await page.waitForFunction(() => window.desktop.browserState().then(state => state.tabs.length === 2));
  await address.fill(`${pageBase}/b`); await address.press('Enter');
  await page.waitForTimeout(700);
  await page.locator('.split-button').click();
  await page.waitForSelector('.right-pane[data-pane="pane2"]');
  const dragTab = page.locator('.right-pane[data-pane="pane1"] .pane-tab').filter({ hasText: /Page [AB]/ }).first();
  const dragTitle = (await dragTab.innerText()).trim();
  await dragTab.dragTo(page.locator('.right-pane[data-pane="pane2"] .tab-items'));
  await page.waitForTimeout(500);
  const moved = await page.evaluate(() => [...document.querySelectorAll('.right-pane .pane-tab')].map(node => node.innerText.trim()));
  assert.ok(moved.includes(dragTitle), `dragged tab ${dragTitle} missing after drop: ${moved}`);
  assert.equal(await page.locator('.rightbar-float').count(), 0);
  cases.cross_pane_drag = true;

  // 6. A draft survives a real Desktop restart. Only a scanned-clean draft is
  // persisted (the scan is asynchronous); wait for that real product state
  // instead of racing the quit against it.
  const draftSession = await selectedId();
  await page.locator('#message').fill('DRAFT-SURVIVES-RESTART');
  await page.waitForFunction(() => {
    const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
    try {
      const drafts = JSON.parse(localStorage.getItem('codeleveler.drafts.v1') || '{}');
      return Object.entries(drafts).some(([key, text]) => key.endsWith(':' + id) && text === 'DRAFT-SURVIVES-RESTART');
    }
    catch { return false; }
  }, null, { timeout: 15000 });
  await app.evaluate(({ app }) => app.exit(0));
  await new Promise(resolve => setTimeout(resolve, 1200));
  await launch();
  await page.locator(`.session-row[data-session-id="${draftSession}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.waitForFunction(() => document.querySelector('#message')?.value === 'DRAFT-SURVIVES-RESTART');
  cases.draft_survives_restart = true;

  Object.assign(evidence, { cases, passed: true });
  await writeFile(path.join(output, 'functional-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { cases, passed: false, error: error.message });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'functional-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'functional-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (held) held.destroy();
  await new Promise(resolve => provider.close(resolve));
  await new Promise(resolve => pageServer.close(resolve));
}
