// R3b Chat / Plan / Goal skill boundaries on the real Desktop + Runtime.
//
// A trusted skill is delivered through the same registry in all three axes.
// Plan is structurally read-only: a write the skill asks for is refused by
// the runtime without an approval prompt, the real refusal reaches the model,
// and the workspace stays untouched. Goal keeps its executor and settles back
// to chat. A test-only SSE provider makes the tool request; nothing here calls
// a real model.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFile as execFileCb } from 'node:child_process';
import { promisify } from 'node:util';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const execFile = promisify(execFileCb);
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-r3b-skills-modes-'));
const home = path.join(temporary, 'home');
const userHome = path.join(temporary, 'user-home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(userHome, { recursive: true });
await mkdir(path.join(workspace, '.leveler', 'skills', 'r3b-plan'), { recursive: true });
await mkdir(path.join(workspace, '.leveler', 'skills', 'r3b-goal'), { recursive: true });
await writeFile(
  path.join(workspace, '.leveler', 'skills', 'r3b-plan', 'SKILL.md'),
  '---\nname: r3b-plan\ndescription: R3b plan fixture\n---\n\nR3B_PLAN_BODY\n',
);
await writeFile(
  path.join(workspace, '.leveler', 'skills', 'r3b-goal', 'SKILL.md'),
  '---\nname: r3b-goal\ndescription: R3b goal fixture\n---\n\nR3B_GOAL_BODY\n',
);
const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
// The human approval is the same trust transaction the CLI writes; this only
// removes the interactive confirm for an isolated fixture.
await execFile(leveler, ['trust', 'allow', '--yes'], {
  cwd: workspace,
  env: { ...process.env, LEVELER_HOME: home, HOME: userHome },
});

const chunk = (delta, finish) => JSON.stringify({ choices: [{ index: 0, delta, finish_reason: finish }] });
const sseText = value => [
  `data: ${chunk({ role: 'assistant', content: value }, null)}`,
  `data: ${chunk({}, 'stop')}`,
  'data: [DONE]',
].join('\n\n') + '\n\n';
const sseTools = calls => [
  `data: ${chunk({ role: 'assistant', tool_calls: calls.map((call, index) => ({ index, id: call.id, type: 'function', function: { name: call.name, arguments: JSON.stringify(call.arguments) } })) }, null)}`,
  `data: ${chunk({}, 'tool_calls')}`,
  'data: [DONE]',
].join('\n\n') + '\n\n';

const requests = [];
const providerErrors = [];
const provider = createServer(async (request, response) => {
  try {
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    const toolNames = (body.tools ?? []).map(tool => tool.function?.name).filter(Boolean);
    if (!toolNames.length) {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    const messages = body.messages ?? [];
    const serialized = JSON.stringify(messages);
    const lastUserIndex = messages.reduce((last, message, index) => (
      message.role === 'user' && typeof message.content === 'string' && message.content.includes('R3B_')
        ? index : last
    ), -1);
    const turnText = lastUserIndex >= 0 ? String(messages[lastUserIndex].content ?? '') : '';
    const turnMessages = messages.slice(lastUserIndex + 1);
    const toolMessages = turnMessages.filter(message => message.role === 'tool');
    const toolResults = toolMessages.length;
    const assistantCalls = turnMessages
      .filter(message => message.role === 'assistant' && Array.isArray(message.tool_calls))
      .flatMap(message => message.tool_calls)
      .map(call => ({
        id: call.id ?? null,
        name: call.function?.name ?? call.name ?? null,
        arguments: call.function?.arguments ?? call.arguments ?? null,
      }));
    const toolResultMessages = toolMessages.map(message => ({
      tool_call_id: message.tool_call_id ?? null,
      content: typeof message.content === 'string' ? message.content : JSON.stringify(message.content ?? null),
    }));
    requests.push({
      turnText,
      toolNames,
      toolResults,
      assistantCalls,
      toolResultMessages,
      hasPlanBody: serialized.includes('R3B_PLAN_BODY'),
      hasGoalBody: serialized.includes('R3B_GOAL_BODY'),
    });
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    if (turnText.includes('R3B_PLAN_TASK')) {
      if (!toolResults) {
        const writeToolName = toolNames.find(name => name === 'write_file' || name === 'write') ?? 'write_file';
        response.end(sseTools([{ id: 'r3b-plan-write', name: writeToolName, arguments: { path: 'r3b-plan-wrote.txt', content: 'must not exist' } }]));
      } else {
        response.end(sseText('R3B_PLAN_DONE'));
      }
      return;
    }
    if (turnText.includes('R3B_GOAL_TASK')) {
      if (!toolResults) {
        response.end(sseTools([{ id: 'r3b-goal-complete', name: 'update_goal', arguments: { status: 'complete', summary: 'R3B_GOAL_DONE', deliver_answer: true } }]));
      } else {
        response.end(sseText('R3B_GOAL_DONE'));
      }
      return;
    }
    response.end(sseText('R3B_CHAT_DONE'));
  } catch (error) {
    providerErrors.push(error.message);
    response.writeHead(500);
    response.end('fixture failed');
  }
});
await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${provider.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="fixture-model"\ncontext_window=131072\nparallel_tool_calls = false\n`, { mode: 0o600 });

const profile = path.join(temporary, 'profile');
const evidence = { scope: 'real Electron + Runtime; isolated HOME/workspace; test-only SSE provider' };
let app;
let page;
const errors = [];
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, HOME: userHome, USERPROFILE: undefined, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 30000 });
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.textContent.includes(name), path.basename(workspace));
  const send = async value => {
    await page.locator('#message').fill(value);
    await page.waitForFunction(() => { const button = document.querySelector('#send'); return button && !button.disabled && !button.hidden; });
    await page.locator('#send').click();
  };
  const waitReply = async value => {
    await page.waitForFunction(text => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes(text)), value, { timeout: 60000 });
    await page.waitForFunction(async () => {
      const id = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId;
      if (!id) return false;
      const snapshot = await window.desktop.snapshot(id);
      return !['running', 'waiting_user'].includes(snapshot.task_status);
    }, null, { timeout: 60000 });
  };
  const chooseMode = async label => {
    await page.locator('#mode-picker').click();
    await page.waitForFunction(() => !!document.querySelector('.menu .menu-item'));
    await page.locator('.menu .menu-item').filter({ hasText: label }).first().click();
    await page.waitForFunction(expected => document.querySelector('#mode-picker .trigger-label')?.textContent === expected, label);
  };
  const snapshot = () => page.evaluate(() => window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId));

  await send('R3B_CHAT_TASK seed the session');
  await waitReply('R3B_CHAT_DONE');

  // Plan: the skill is delivered, but Plan is structurally read-only. Its
  // write request is refused by the runtime directly (plan read-only
  // admission, no approval prompt), the exact refusal reaches the model, and
  // the workspace stays untouched. The provider then emits the final answer.
  await chooseMode('计划');
  await page.waitForFunction(async () => (await window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId)).collaboration === 'plan');
  await page.evaluate(() => {
    window.__r3bPlanApprovalSeen = false;
    const observe = () => { if (document.querySelector('.approval-card')) window.__r3bPlanApprovalSeen = true; };
    window.__r3bPlanObserver?.disconnect();
    window.__r3bPlanObserver = new MutationObserver(observe);
    window.__r3bPlanObserver.observe(document.body, { childList: true, subtree: true, attributes: true });
    observe();
  });
  await send('/r3b-plan R3B_PLAN_TASK');
  await page.waitForFunction(() => {
    if (document.querySelector('.approval-card')) {
      window.__r3bPlanApprovalSeen = true;
      return true;
    }
    return [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('R3B_PLAN_DONE'));
  }, null, { timeout: 60000 });
  const firstOutcome = await page.evaluate(() => Boolean(window.__r3bPlanApprovalSeen));
  if (firstOutcome) {
    await page.screenshot({ path: path.join(output, 'r3b-skills-plan-unexpected-approval.png') });
    await page.locator('.approval-card').getByRole('button', { name: '拒绝', exact: true }).click().catch(() => {});
    await page.waitForFunction(() => !document.querySelector('.approval-card'), null, { timeout: 10000 }).catch(() => {});
  }
  assert.equal(firstOutcome, false, 'Plan read-only write must be refused directly without an approval prompt');
  await waitReply('R3B_PLAN_DONE');
  const planApprovalSeen = await page.evaluate(() => {
    window.__r3bPlanObserver?.disconnect();
    window.__r3bPlanObserver = null;
    return Boolean(window.__r3bPlanApprovalSeen) || document.querySelectorAll('.approval-card').length > 0;
  });
  assert.equal(planApprovalSeen, false, 'no approval prompt may appear for the Plan write refusal');
  await page.screenshot({ path: path.join(output, 'r3b-skills-plan-refused.png') });
  const planRequests = requests.filter(item => item.turnText.includes('R3B_PLAN_TASK'));
  const planRequest = planRequests[0];
  assert.ok(planRequest, 'the plan turn must reach the provider');
  assert.equal(planRequest.hasPlanBody, true, 'the trusted skill body reaches Plan');
  assert.equal(planRequest.toolNames.includes('update_goal'), false, 'Plan never gains the goal executor');
  const planFailureTurn = planRequests.find(item => item.toolResultMessages.length > 0);
  assert.ok(planFailureTurn, 'the provider must receive the refused write result');
  const writeCall = planFailureTurn.assistantCalls.find(item => item.name === 'write_file' || item.name === 'write');
  assert.ok(writeCall, `the model write request must be captured: ${JSON.stringify(planFailureTurn.assistantCalls)}`);
  assert.ok(['write_file', 'write'].includes(writeCall.name), `unexpected write tool captured: ${writeCall.name}`);
  const writeArgs = typeof writeCall.arguments === 'string' ? JSON.parse(writeCall.arguments) : writeCall.arguments;
  assert.equal(writeArgs.path, 'r3b-plan-wrote.txt');
  assert.equal(writeArgs.content, 'must not exist');
  const writeResult = planFailureTurn.toolResultMessages.find(item => item.tool_call_id === writeCall.id) ?? planFailureTurn.toolResultMessages.at(-1);
  assert.ok(writeResult, 'the write tool result must be captured');
  assert.match(writeResult.content, /Plan mode is read-only|read.?only|只读/i, `the real Plan refusal must reach the model: ${writeResult.content}`);
  assert.equal(existsSync(path.join(workspace, 'r3b-plan-wrote.txt')), false, 'a refused Plan write must not touch the workspace');
  const planSnapshot = await snapshot();
  assert.equal(planSnapshot.collaboration, 'plan');
  evidence.plan = {
    approval_prompted: false,
    write_tool: writeCall.name,
    write_request: writeArgs,
    write_failure: writeResult.content,
    final_response: 'R3B_PLAN_DONE',
    workspace_written: false,
    skill_loaded: true,
    goal_tool_hidden: true,
  };

  // Goal: the same skill is delivered through the goal route; the goal
  // executor stays available and the completed goal returns to chat.
  await chooseMode('目标');
  await page.waitForFunction(async () => (await window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId)).collaboration === 'goal');
  await send('/r3b-goal R3B_GOAL_TASK');
  await waitReply('R3B_GOAL_DONE');
  await page.waitForFunction(async () => (await window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId)).collaboration === 'chat', null, { timeout: 60000 });
  const goalRequest = requests.find(item => item.turnText.includes('R3B_GOAL_TASK'));
  assert.ok(goalRequest, 'the goal turn must reach the provider');
  assert.equal(goalRequest.hasGoalBody, true, 'the trusted skill body reaches Goal');
  assert.equal(goalRequest.toolNames.includes('update_goal'), true, 'Goal keeps its completion protocol');
  const goalSnapshot = await snapshot();
  assert.equal(goalSnapshot.collaboration, 'chat');
  evidence.goal = { skill_loaded: true, update_goal_exposed: true, returned_to_chat: true };

  assert.deepEqual(errors, []);
  assert.deepEqual(providerErrors, []);
  Object.assign(evidence, { page_errors: errors, provider_errors: providerErrors, passed: true });
  await writeFile(path.join(output, 'skills-modes-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors, provider_errors: providerErrors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'skills-modes-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'skills-modes-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => provider.close(resolve));
  const isolatedEnv = { ...process.env, LEVELER_HOME: home, HOME: userHome };
  await execFile(leveler, ['trust', 'revoke'], { cwd: workspace, env: isolatedEnv, timeout: 20000 }).catch(() => {});
  await execFile(leveler, ['runtime', 'stop'], { cwd: workspace, env: isolatedEnv, timeout: 20000 }).catch(() => {});
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
