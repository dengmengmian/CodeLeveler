// R2b Chat / Plan / Goal acceptance on the real Desktop + Runtime.
//
// Test-only OpenAI-compatible provider over real SSE; real Electron, real
// bridge, real daemon and real workspace filesystem. Every mode fact asserted
// here comes from the Runtime snapshot or a provider request body — never from
// the client's own selected state.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-modes-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home);
await mkdir(workspace);

const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const evidence = { scope: 'isolated real Desktop/Runtime; test-only SSE provider; real daemon, workspace and session rows' };
const requests = [];
const providerErrors = [];
let goalMultiWindows = 0;
let releaseGoal;
const inspectGoal = new Promise(resolve => { releaseGoal = resolve; });

const chunk = (delta, finish) => JSON.stringify({ choices: [{ index: 0, delta, finish_reason: finish }] });
const sseText = (text) => [
  `data: ${chunk({ role: 'assistant', content: text }, null)}`,
  `data: ${chunk({}, 'stop')}`,
  'data: [DONE]',
].join('\n\n') + '\n\n';
const sseTools = (calls) => [
  `data: ${chunk({ role: 'assistant', tool_calls: calls.map((call, index) => ({ index, id: call.id, type: 'function', function: { name: call.name, arguments: JSON.stringify(call.arguments) } })) }, null)}`,
  `data: ${chunk({}, 'tool_calls')}`,
  'data: [DONE]',
].join('\n\n') + '\n\n';

const provider = createServer(async (request, response) => {
  try {
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    const toolNames = (body.tools ?? []).map(tool => tool.function?.name);
    if (!toolNames.length) {
      // Prediction / classification calls carry no tools; they are not turns.
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    const messages = body.messages ?? [];
    const userText = messages.filter(message => message.role === 'user')
      .map(message => typeof message.content === 'string' ? message.content : '').join('\n');
    // A confirmed plan is a fresh Chat turn without a MODE_ marker; handle it
    // before the marker scan so history cannot misclassify it as the earlier
    // Plan turn.
    const lastUser = [...messages].reverse().find(message => message.role === 'user'
      && typeof message.content === 'string');
    if (lastUser?.content?.includes('Execute the confirmed plan')) {
      requests.push({ at: Date.now(), turnText: 'EXECUTE_CONFIRMED_PLAN', userText: lastUser.content, toolNames, messages, toolResults: 0 });
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end(sseText('CONFIRMED_PLAN_EXECUTED'));
      return;
    }
    // The turn is identified by its OWN marker message: earlier turns' markers
    // and tool results stay in the model context forever, and the runtime may
    // inject internal notices as user-role rows between rounds.
    const lastUserIndex = messages.reduce((last, message, index) => message.role === 'user'
      && typeof message.content === 'string' && message.content.includes('MODE_') ? index : last, -1);
    const turnText = lastUserIndex >= 0 && typeof messages[lastUserIndex].content === 'string' ? messages[lastUserIndex].content : '';
    const toolResults = messages.slice(lastUserIndex + 1).filter(message => message.role === 'tool');
    requests.push({ at: Date.now(), turnText, userText, toolNames, messages, toolResults: toolResults.length });
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    if (turnText.includes('MODE_PLAN_WRITE')) {
      if (toolResults.length) {
        response.end(sseText('PLAN_WRITE_REFUSED'));
      } else {
        response.end(sseTools([{ id: 'write-1', name: 'write', arguments: { path: 'plan-wrote.txt', content: 'must not exist' } }]));
      }
      return;
    }
    if (turnText.includes('MODE_PLAN')) {
      const refreshed = turnText.includes('refresh');
      if (!toolResults.length) {
        response.end(sseTools([{ id: refreshed ? 'plan-2' : 'plan-1', name: 'update_plan', arguments: { explanation: refreshed ? 'refreshed acceptance plan' : 'acceptance plan', plan: refreshed ? [
          { step: '重新确认范围', status: 'in_progress' },
          { step: '执行验证', status: 'pending' },
        ] : [
          { step: '读取工作区', status: 'completed' },
          { step: '分析入口', status: 'in_progress' },
          { step: '给出方案', status: 'pending' },
        ] } }]));
      } else {
        response.end(sseText('PLAN_DONE'));
      }
      return;
    }
    if (turnText.includes('MODE_GOAL_SINGLE')) {
      if (!toolResults.length) {
        response.end(sseTools([{ id: 'goal-plan', name: 'update_plan', arguments: { explanation: '验收目标', plan: [
          { step: '检查工作区', status: 'completed' }, { step: '验证任务交付', status: 'in_progress' },
        ] } }]));
      } else if (toolResults.length === 1) {
        // Hold the next response until the test inspects the live plan.
        await inspectGoal;
        response.end(sseTools([{ id: 'goal-single', name: 'update_goal', arguments: { status: 'complete', summary: 'GOAL_SINGLE_DONE', deliver_answer: true } }]));
      } else {
        response.end(sseText('GOAL_SINGLE_DONE'));
      }
      return;
    }
    if (turnText.includes('MODE_GOAL_MULTI')) {
      // Each goal window is a fresh turn: the previous window's tool result is
      // not the discriminator. Window 1 yields once; the runtime opens a new
      // window for the SAME objective, which completes; the window's delivery
      // round (its update_goal result in context) speaks the final text.
      goalMultiWindows += 1;
      if (toolResults.length) {
        response.end(sseText('GOAL_MULTI_DONE'));
      } else if (goalMultiWindows === 1) {
        response.end(sseTools([{ id: 'goal-yield', name: 'update_goal', arguments: { status: 'yield', summary: 'window one ended' } }]));
      } else {
        response.end(sseTools([{ id: 'goal-complete', name: 'update_goal', arguments: { status: 'complete', summary: 'GOAL_MULTI_DONE', deliver_answer: true } }]));
      }
      return;
    }
    if (turnText.includes('MODE_STEER')) {
      if (!toolResults.length) {
        response.end(sseTools([{ id: 'slow-1', name: 'command', arguments: { command: 'sleep 3', reason: 'hold the turn open for a steer' } }]));
      } else {
        response.end(sseText('STEER_DONE'));
      }
      return;
    }
    response.end(sseText('CHAT_OK'));
  } catch (error) {
    providerErrors.push(error.message);
    response.destroy(error);
  }
});
await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model = "fixture/m"
[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${provider.address().port}"
api_key = "test-only"
[models.m]
provider = "fixture"
model_id = "fixture-model"
context_window = 131072
parallel_tool_calls = false
vision = false
`, { mode: 0o600 });

let app;
let page;
const pageErrors = [];

async function launch() {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } });
}

const selectedId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
const snapshot = async () => {
  const id = await selectedId();
  return id ? page.evaluate(sessionId => window.desktop.snapshot(sessionId), id) : null;
};
async function waitSnapshot(predicate, message) {
  for (let attempt = 0; attempt < 300; attempt += 1) {
    const value = await snapshot().catch(() => null);
    if (value && predicate(value)) return value;
    await page.waitForTimeout(50);
  }
  throw new Error(message);
}
const taskCount = async () => (await page.evaluate(() => window.desktop.listTasks({ include_archived: false }))).tasks?.length ?? 0;
const idle = () => page.waitForFunction(() => {
  const status = document.querySelector('#conversation-status')?.textContent ?? '';
  return status !== '连接 Runtime…' && !['运行中', '等待你处理'].includes(status);
}, null, { timeout: 180000 });
const receipts = () => page.locator('.turn-receipt').count();
async function waitTurn(before) {
  await page.waitForFunction(count => document.querySelectorAll('.turn-receipt').length >= count, before + 1, { timeout: 180000 });
  await idle();
}
const triggerMode = () => page.locator('#mode-picker .trigger-label').innerText();

async function addWorkspace() {
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));
}
async function openModeMenu() {
  // A post-turn refresh briefly disables every composer control; a click that
  // races that window never reaches the button. Wait for the real enabled
  // state, then retry if the menu did not open.
  for (let attempt = 0; attempt < 40; attempt += 1) {
    await page.waitForFunction(() => document.querySelector('#mode-picker') && !document.querySelector('#mode-picker').disabled, null, { timeout: 30000 });
    await page.locator('#mode-picker').click();
    try {
      await page.waitForSelector('.menu .menu-item', { timeout: 1000 });
      return;
    } catch {
      await page.waitForTimeout(100);
    }
  }
  throw new Error('the execution-mode menu did not open');
}
async function chooseMode(label) {
  await openModeMenu();
  await page.locator('.menu .menu-item').filter({ hasText: new RegExp(`^${label}$`) }).first().click();
}
async function switchMode(label) {
  await chooseMode(label);
  await page.waitForFunction(expected => document.querySelector('#mode-picker .trigger-label')?.textContent === expected, label);
}
const send = async text => { await page.locator('#message').fill(text); await page.locator('#send').click(); };

try {
  await launch();
  await addWorkspace();

  // A. Browsing and choosing a pre-session mode creates nothing.
  const beforeTasks = await taskCount();
  await page.locator('#message').fill('MODE_PLAN 多步规划');
  await openModeMenu();
  const menuItems = await page.locator('.menu .menu-item').allInnerTexts();
  assert.ok(menuItems.some(item => item === '对话') && menuItems.some(item => item === '计划') && menuItems.some(item => item === '目标'), `mode menu: ${menuItems}`);
  await page.keyboard.press('Escape');
  assert.equal(await taskCount(), beforeTasks, 'browsing the mode menu must not create a session');
  assert.equal(await page.locator('#message').inputValue(), 'MODE_PLAN 多步规划');
  await chooseMode('计划');
  await page.waitForFunction(() => document.querySelector('#mode-picker .trigger-label')?.textContent === '计划');
  assert.equal(await taskCount(), beforeTasks, 'choosing a pending mode must not create a session');
  assert.equal(await page.locator('#message').inputValue(), 'MODE_PLAN 多步规划');
  evidence.pending_mode_is_inert = true;

  // B. Plan session: created with the requested axis, runs the Chat profile
  //    without the goal executor, and its plan comes from runtime events.
  const receiptsBeforePlan = await receipts();
  await page.locator('#send').click();
  await waitSnapshot(value => value.collaboration === 'plan', 'created session must carry the plan axis');
  const planId = await selectedId();
  await page.waitForSelector('[data-section="plan"]', { timeout: 120000 });
  await waitTurn(receiptsBeforePlan);
  const planSnapshot = await snapshot();
  assert.equal(planSnapshot.collaboration, 'plan');
  assert.ok((planSnapshot.plan?.steps ?? []).length >= 2, JSON.stringify(planSnapshot.plan));
  const planRequest = requests.find(request => request.turnText.includes('MODE_PLAN 多步规划'));
  assert.ok(planRequest, 'the plan turn must reach the provider');
  assert.equal(planRequest.toolNames.includes('update_goal'), false, 'plan must not expose the goal executor');
  assert.ok(planRequest.toolNames.includes('update_plan'), 'plan keeps the plan control');
  const planCardText = await page.locator('[data-section="plan"]').first().innerText();
  assert.equal(await page.locator('#goal-status:visible').count(), 0);
  assert.match(planCardText, /执行计划/);
  assert.match(planCardText, /\d+\s*\/\s*\d+/);
  assert.equal(await page.locator('.todo-dock').count(), 0, 'the plan must not repeat beside its viewport summary');
  assert.equal(await page.locator('#conversation-plan, .plan-view').count(), 0);
  const planViewText = await page.locator('[data-section="plan"]').innerText();
  for (const step of planSnapshot.plan.steps) assert.ok(planViewText.includes(step.description), `plan view must show ${step.description}`);
  evidence.plan_runtime_plan = planSnapshot.plan;

  // B2. The Desktop Plan approval card is explicit: rejecting implementation
  //     keeps the Plan axis, starts no turn, and writes nothing.
  await page.waitForSelector('.plan-approval-card', { timeout: 30000 });
  const planCardBeforeReject = await page.locator('.plan-approval-card').innerText();
  assert.match(planCardBeforeReject, /确认实施计划/);
  const receiptsBeforeReject = await receipts();
  await page.locator('.plan-approval-card').getByRole('button', { name: '拒绝实施' }).click();
  await page.waitForFunction(() => !document.querySelector('.plan-approval-card'));
  assert.equal((await snapshot()).collaboration, 'plan');
  assert.equal(await receipts(), receiptsBeforeReject, 'rejecting starts no implementation turn');
  evidence.plan_reject_kept_plan = true;

  // C. Plan is genuinely read-only: a write is refused without an approval
  //    card (even with auto-approve, an approval cannot stand in for the
  //    user's Plan -> Chat authorization).
  const receiptsBeforeWrite = await receipts();
  await send('MODE_PLAN_WRITE 尝试写入');
  await waitTurn(receiptsBeforeWrite);
  assert.equal(await page.locator('.approval-card').count(), 0, 'Plan writes are not approval cards');
  assert.equal(await page.locator('.plan-approval-card').count(), 0, 'the rejected proposal stays dismissed until a new plan');
  await assert.rejects(() => stat(path.join(workspace, 'plan-wrote.txt')), 'plan must not write');
  const planWriteRequests = requests.filter(request => request.turnText.includes('MODE_PLAN_WRITE'));
  const planWriteRequest = planWriteRequests.at(-1);
  assert.ok(planWriteRequest, 'the Plan write attempt reached the provider');
  assert.ok(planWriteRequest.toolResults >= 1, 'the write attempt produced a tool result to inspect');
  const toolTexts = (planWriteRequest.messages ?? []).filter(message => message.role === 'tool')
    .map(message => typeof message.content === 'string' ? message.content : JSON.stringify(message.content ?? ''));
  const refusal = toolTexts.find(text => text.includes('Plan mode is read-only'));
  assert.ok(refusal, `the model receives the structural Plan refusal: ${JSON.stringify(toolTexts).slice(-1200)}`);
  assert.equal((await snapshot()).collaboration, 'plan');
  evidence.plan_write_refused_without_approval = true;

  // C2. A fresh plan declaration re-opens the decision; approving the Desktop
  //     Plan card is the structured Plan -> Chat transition and starts the
  //     implementation turn in Chat (never a Goal).
  const receiptsBeforePlanRefresh = await receipts();
  await send('MODE_PLAN 多步规划 refresh');
  await waitTurn(receiptsBeforePlanRefresh);
  await page.waitForSelector('.plan-approval-card', { timeout: 30000 });
  const receiptsBeforeConfirm = await receipts();
  await page.locator('.plan-approval-card').getByRole('button', { name: '批准实施' }).click();
  await waitTurn(receiptsBeforeConfirm);
  const confirmedSnapshot = await waitSnapshot(value => value.collaboration === 'chat', 'approving the plan must enter Chat');
  assert.equal(confirmedSnapshot.collaboration, 'chat');
  await page.waitForFunction(() => !document.querySelector('.plan-approval-card'));
  const confirmRequest = requests.find(request => request.turnText === 'EXECUTE_CONFIRMED_PLAN');
  assert.ok(confirmRequest, 'the implementation turn carries the confirmed plan');
  assert.ok(confirmRequest.userText.includes('0. 重新确认范围'), confirmRequest.userText);
  assert.ok(confirmRequest.userText.includes('1. 执行验证'), confirmRequest.userText);
  assert.equal(confirmRequest.toolNames.includes('update_goal'), false, 'plan confirmation never enters Goal');
  evidence.plan_approval_entered_chat = true;

  // D. Switch an existing session to chat; only the Runtime's snapshot counts.
  await switchMode('对话');
  await waitSnapshot(value => value.collaboration === 'chat', 'runtime must confirm chat');
  const receiptsBeforeChat = await receipts();
  await send('MODE_CHAT 普通对话');
  await waitTurn(receiptsBeforeChat);
  const chatRequest = requests.find(request => request.turnText.includes('MODE_CHAT'));
  assert.ok(chatRequest);
  assert.equal(chatRequest.toolNames.includes('update_goal'), false);
  assert.equal(await page.locator('#goal-status:visible').count(), 0);
  evidence.mode_switch_confirmed_by_runtime = true;

  // E. Goal session: the goal executor runs, completion settles the goal and
  //    the Runtime itself returns the axis to chat.
  await switchMode('目标');
  await waitSnapshot(value => value.collaboration === 'goal', 'runtime must confirm goal');
  const beforeGoal = await taskCount();
  const receiptsBeforeGoal = await receipts();
  await send('MODE_GOAL_SINGLE 完成目标');
  const goalBar = page.locator('[data-section="goal"][data-phase="running"]');
  await goalBar.waitFor({timeout: 30000});
  await page.locator('[data-section="plan"]').waitFor();
  // The previous Chat turn can leave this card visible with its own 0/2
  // progress. Wait for the Goal's update_plan to be projected before reading
  // the live progress, rather than assuming the card element is the new plan.
  await page.waitForFunction(
    () => /1\/2/.test(document.querySelector('[data-section="plan"]')?.innerText ?? ''),
    null,
    { timeout: 30000 },
  );
  const goalText = await goalBar.innerText();
  assert.match(goalText, /完成目标/);
  assert.match(goalText, /执行中/);
  assert.match(await page.locator('[data-section="plan"]').innerText(), /1\/2/);
  assert.equal(await page.locator('#composer-docks .goal-dock').count(), 0);
  assert.equal(await page.locator('#goal-status:visible').count(), 0);
  assert.match(await page.locator('[data-section="plan"]').innerText(), /验证任务交付/);
  await page.locator('#header-summary-toggle').click();
  await page.locator('#goal-status[data-phase="running"]').waitFor();
  assert.equal(await page.evaluate(() => {
    const bar = document.querySelector('#goal-status').getBoundingClientRect();
    return bar.height === 50 && bar.top >= document.querySelector('#view-tabs').getBoundingClientRect().bottom
      && bar.bottom <= document.querySelector('#conversation-scroll').getBoundingClientRect().top;
  }), true);
  await page.locator('#header-summary-toggle').click();
  await goalBar.waitFor();
  evidence.goal_status_bar = goalText;
  releaseGoal();
  await waitTurn(receiptsBeforeGoal);
  const closed = await waitSnapshot(value => value.collaboration === 'chat', 'a completed goal ends its goal route');
  assert.equal(await taskCount(), beforeGoal, 'the goal ran in the same session');
  assert.equal(await triggerMode(), '对话');
  assert.equal(await page.locator('#goal-status:visible').count(), 0);
  assert.equal(await page.locator('[data-section="goal"]').count(), 0);
  const goalRequests = requests.filter(request => request.turnText.includes('MODE_GOAL_SINGLE'));
  assert.ok(goalRequests.length >= 1);
  assert.equal(goalRequests[0].toolNames.includes('update_goal'), true, 'goal must expose update_goal');
  assert.ok(goalRequests[0].userText.includes('完成目标'));
  evidence.goal_single_window = { requests: goalRequests.length, final_axis: closed.collaboration };

  // F. Multi-window goal: yield opens a fresh window for the SAME goal; the
  //    user sees one logical turn and one terminal, never a window "complete".
  await switchMode('目标');
  await waitSnapshot(value => value.collaboration === 'goal', 'runtime must confirm goal again');
  const receiptsBeforeMulti = await receipts();
  await send('MODE_GOAL_MULTI 长任务');
  await waitTurn(receiptsBeforeMulti);
  const multiRequests = requests.filter(request => request.turnText.includes('MODE_GOAL_MULTI'));
  const checkpointRequests = multiRequests.filter(request => request.turnText.startsWith('[GOAL CHECKPOINT]'));
  assert.equal(multiRequests.length >= 3, true, `yield → checkpoint window → delivery: ${multiRequests.length}`);
  assert.equal(multiRequests[0].toolNames.includes('update_goal'), true);
  // The runtime continues the SAME objective in a fresh window seeded from a
  // durable goal checkpoint, not by replaying the previous window's turn.
  assert.equal(checkpointRequests.length >= 2, true, `checkpoint window requests: ${checkpointRequests.length}`);
  assert.ok(checkpointRequests.at(-1).toolResults >= 1, 'the checkpoint window delivers after its own update_goal result');
  assert.equal(await receipts() - receiptsBeforeMulti, 1, 'a yielded window must not paint a completion receipt');
  await waitSnapshot(value => value.collaboration === 'chat', 'the finished goal returns to chat');
  evidence.goal_multi_window = {
    requests: multiRequests.length,
    checkpoint_requests: checkpointRequests.length,
    receipts: (await receipts()) - receiptsBeforeMulti,
  };

  // G. Steering a running turn: the text reaches the next model round of the
  //    same turn; no new session and no new logical turn.
  const receiptsBeforeSteer = await receipts();
  await send('MODE_STEER 长命令');
  await page.waitForFunction(() => ['运行中', '等待你处理'].includes(document.querySelector('#conversation-status')?.textContent ?? ''), null, { timeout: 60000 });
  const tasksBeforeSteer = await taskCount();
  await page.locator('#message').fill('STEER_TEXT_123');
  await page.locator('#message').press(shortcut('Enter'));
  await waitTurn(receiptsBeforeSteer);
  const steerSeen = requests.some(request => request.messages.some(message => message.role === 'user'
    && typeof message.content === 'string' && message.content.includes('STEER_TEXT_123')));
  assert.equal(steerSeen, true, 'the running turn must receive the steer text');
  assert.equal(await taskCount(), tasksBeforeSteer, 'steering must not create a session');
  evidence.running_steer = { delivered: true };

  // H. Reopening and restarting keep the Runtime's axis and plan. The axis was
  //    returned to plan first: a completed Goal legitimately left it as chat.
  await switchMode('计划');
  const reopened = await waitSnapshot(value => value.collaboration === 'plan', 'the plan axis is confirmed before reopening');
  assert.ok((reopened.plan?.steps ?? []).length >= 2, 'reopened plan steps');

  await app.evaluate(({ app: electronApp }) => electronApp.exit(0));
  app = null;
  await new Promise(resolve => setTimeout(resolve, 1500));
  await launch();
  await page.waitForSelector(`.session-row[data-session-id="${planId}"]`, { timeout: 30000 });
  await page.locator(`.session-row[data-session-id="${planId}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  const restarted = await waitSnapshot(value => value.id === planId, 'the plan session reopens after restart');
  assert.equal(restarted.collaboration, 'plan', 'the runtime axis survives a Desktop restart');
  assert.ok((restarted.plan?.steps ?? []).length >= 2, 'restarted plan steps');
  await page.waitForFunction(() => document.querySelector('#mode-picker .trigger-label')?.textContent === '计划');
  evidence.restart = { axis: restarted.collaboration, plan_steps: (restarted.plan?.steps ?? []).length };

  // I. A refused switch keeps the Runtime's value on screen (no optimistic UI).
  const refusedAxis = restarted.collaboration;
  await app.evaluate(({ ipcMain }) => {
    const original = ipcMain._invokeHandlers.get('desktop:deliver');
    globalThis.__modesDeliverHandler = original;
    ipcMain.removeHandler('desktop:deliver');
    ipcMain.handle('desktop:deliver', (event, envelope) => envelope.command.type === 'set_product_axes'
      ? { ok: false, error: { kind: 'rejected', message: 'Test-only mode refusal' } }
      : original(event, envelope));
  });
  try {
    await chooseMode('对话');
    await page.waitForFunction(() => !document.querySelector('#composer-error').hidden
      && document.querySelector('#composer-error').textContent.includes('Test-only mode refusal'));
    assert.equal((await snapshot()).collaboration, refusedAxis, 'a refused switch must not change the runtime axis');
    assert.equal(await triggerMode(), '计划');
  } finally {
    await app.evaluate(({ ipcMain }) => {
      ipcMain.removeHandler('desktop:deliver');
      ipcMain.handle('desktop:deliver', globalThis.__modesDeliverHandler);
      delete globalThis.__modesDeliverHandler;
    });
  }
  evidence.refused_switch_not_optimistic = true;

  assert.deepEqual(pageErrors, []);
  assert.deepEqual(providerErrors, []);
  Object.assign(evidence, { passed: true, provider_requests: requests.length, page_errors: pageErrors });
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: pageErrors, provider_errors: providerErrors });
  // Request-level facts for diagnosing a stuck turn; message bodies stay out
  // of the evidence file.
  evidence.requests = requests.slice(-40).map(request => ({
    turn: String(request.turnText ?? '').slice(0, 80),
    tools: request.toolResults,
    has_goal: request.toolNames.includes('update_goal'),
    has_plan: request.toolNames.includes('update_plan'),
    roles: request.messages.map(message => message.role),
  }));
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r2b-modes-failure.png') }).catch(() => {});
  throw error;
} finally {
  releaseGoal();
  await writeFile(path.join(output, 'r2b-modes-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence, null, 2));
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  await new Promise(resolve => provider.close(resolve));
}
