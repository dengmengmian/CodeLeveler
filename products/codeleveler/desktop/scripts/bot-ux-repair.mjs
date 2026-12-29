// Desktop regression for a completed verifier that found a real failing test.
// Only model messages are scripted. Runtime runs both commands, handles the
// refusal and decides whether a trusted Worker-scoped completion is possible.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { botJourney } from './bot-ux-fixture.mjs';

const command = 'node --test double.test.mjs';
const title = 'Repair double and verify';
const failure = 'Verification failed. double(3) returned 5, expected 6.';
const source = 'export function double(n) { return n * 2; }\n';
const broken = source.replace('n * 2', 'n * 2 - 1');
const spec = `import test from 'node:test';
import assert from 'node:assert/strict';
import { double } from './double.mjs';
test('double three', () => assert.equal(double(3), 6));
`;
const call = (tool, args) => ({ tool, args });
const test = () => call('command', { command, reason: 'Check double three' });
const wait = id => call('worker_inspect', { action: 'wait', worker_ids: [id], timeout_ms: 30000 });
const taskCheck = [
  { id: 'completed', description: 'Worker completed', check: { kind: 'worker_completed' } },
  { id: 'tested', description: 'The exact test passed', check: { kind: 'verification_passed', command } },
];
let verifier, implementer, taskId, checkId, repairId;
let checkStep = 0, repairStep = 0, coordinatorStep = 0;
const rejected = Promise.withResolvers();
const resume = Promise.withResolvers();
async function script(request, evidence) {
  const tools = request.tools?.map(item => item.function.name) ?? [];
  const result = request.messages.filter(message => message.role === 'tool').at(-1);
  const content = result?.content ?? '';
  if (evidence.streams === 1) return 'Opened project.';
  if (!tools.includes('task_manage')) {
    // Under Agent Capability Parity both Workers share the ordinary tool
    // surface; the Worker brief identifies the diagnostic role.
    const isVerifier = JSON.stringify(request.messages ?? []).includes('Do not repair');
    if (isVerifier) {
      switch (checkStep++) {
        case 0: return test();
        case 1:
          assert.match(content, /exit: 1/);
          assert.match(content, /5 !== 6/);
          evidence.realFailure = true;
          return call('update_goal', { status: 'complete', summary: failure,
            verification: { status: 'not_applicable', detail: 'Read-only assessment. The requested output is the failure diagnosis.' } });
        default: return failure;
      }
    }
    switch (repairStep++) {
      case 0: return call('read', { path: 'double.mjs' });
      case 1: return call('write', { path: 'double.mjs', content: source });
      case 2: return call('declare_scope', { requirements: [{ kind: 'command', text: 'Run ' + command + ' and confirm exit 0',
        target: command, source_quote: 'Run ' + command + ' and confirm exit 0' }] });
      case 3: return test();
      case 4:
        assert.match(content, /pass 1/);
        return call('update_goal', { status: 'complete', summary: 'Corrected double. The test now passes.',
          requirements: [{ id: 'R1', status: 'done', check_call_id: result.tool_call_id }],
          verification: { status: 'passed', citations: [{ call_id: result.tool_call_id }] } });
      default: return 'Corrected double. The test now passes.';
    }
  }
  const inspect = () => call('task_inspect', { action: 'get', task_id: taskId });
  const complete = worker_id => call('task_manage', { action: 'complete', task_id: taskId,
    expected_version: JSON.parse(content).task.version, evidence: [{ kind: 'worker', worker_id }] });
  switch (coordinatorStep++) {
    case 0: return call('task_manage', { action: 'create', title, acceptance: taskCheck });
    case 1: {
      const { task } = JSON.parse(content);
      taskId = task.id;
      return call('task_manage', { action: 'start', task_id: taskId, expected_version: task.version });
    }
    case 2: return call('worker_create', { task_id: taskId, group_member_id: verifier.id, title: 'Baseline verification',
      required_tools: ['read', 'command'], brief: 'Investigate the output of ' + command + ' and report the observed result, including failures. Do not repair.' });
    case 3:
      checkId = JSON.parse(content).worker.id;
      return wait(checkId);
    case 4:
      assert.ok(content.includes(failure), 'Coordinator must receive the real failed assessment.');
      evidence.failureFeedback = true;
      return inspect();
    case 5: return complete(checkId);
    case 6:
      assert.match(content, /blocked: .*verification status is .reported/);
      evidence.refusal = content.slice(0, 300);
      rejected.resolve();
      await resume.promise;
      return call('worker_control', { action: 'dismiss', worker_id: checkId, reason: 'Baseline diagnosis retained. Repair required.' });
    case 7: return call('worker_create', { task_id: taskId, group_member_id: implementer.id, title,
      required_tools: ['read', 'write', 'command'], brief: failure + ' Repair double.mjs. Run ' + command + ' and confirm exit 0.' });
    case 8:
      repairId = JSON.parse(content).worker.id;
      return wait(repairId);
    case 9:
      assert.equal(JSON.parse(content).workers[0].result.verification.status, 'verified');
      return inspect();
    case 10: return complete(repairId);
    case 11:
      assert.equal(JSON.parse(content).task.state, 'done');
      return 'Repair verified in the isolated workspace.';
    default: return 'No further actions.';
  }
}

await botJourney('repair', script, async ({ page, workspace, git, project, query, screenshot, evidence, record }) => {
  await writeFile(path.join(workspace, 'double.mjs'), broken);
  await writeFile(path.join(workspace, 'double.test.mjs'), spec);
  await git('add', 'double.mjs', 'double.test.mjs');
  await git('commit', '-qm', 'Failing test fixture');
  await project();
  await page.locator('#message').fill('Open project');
  await page.locator('#send').click();
  await page.locator('.message.assistant').filter({ hasText: 'Opened project.' }).waitFor();
  // Prepare identities only. The UI opens the group, chooses a member, sends
  // the assignment, and follows the real handoffs before and after repair.
  const create = async name => {
    const created = await query({ type: 'create', request_id: randomUUID(), create: {
      name, default_workspace: workspace, permission_mode: 'assisted',
    } });
    assert.ok(created.bot, created.message);
    return created.bot;
  };
  const owner = await create('Coordinator');
  verifier = await create('Verifier');
  implementer = await create('Repairer');
  const name = 'Arithmetic';
  const members = [owner.id, verifier.id, implementer.id];
  const { group } = await query({ type: 'group_create', request_id: randomUUID(), name, members });
  const saved = await query({ type: 'group_update', group_id: group.id, expected_version: group.version, name, members, roles: {}, mode: 'collaborative' });
  assert.equal(saved.group.mode, 'collaborative');
  assert.ok(!saved.group.budget);
  const getTask = async () => (await query({ type: 'task_list', bot_ref: owner.id, include_closed: true })).tasks.find(task => task.id === taskId);
  await page.locator('.bot-quick-name').filter({ hasText: name }).click();
  await page.locator('#group-recipient').click();
  await page.getByRole('menuitem', { name: owner.name }).click();
  await page.locator('#group-recipient').filter({ hasText: owner.name }).waitFor();
  await page.locator('.bot-welcome').waitFor();
  await page.locator('#message').fill('Ask Verifier to diagnose double, then ask Repairer to fix it and verify in an isolated workspace.');
  await page.locator('#send').click();
  let timer;
  try {
    await Promise.race([rejected.promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('Missing completion refusal: ' + evidence.tools.join(', '))), 30000);
    })]);
    const task = await getTask();
    const check = task.workers.find(item => item.id === checkId);
    assert.notEqual(task.state, 'done');
    assert.equal(check.state, 'completed');
    assert.notEqual(check.result.verification?.status, 'verified');
    const directory = await query({ type: 'list' });
    assert.ok(directory.bots.every(bot => Array.isArray(bot.attention) && !bot.attention.length));
    assert.equal(await page.locator('#nav-needs').isVisible(), false);
    record('N23 Failed verification with an autonomous repair path requires no human action.');
    evidence.before = { task: task.state, verifier: check.state, verification: check.result.verification?.status };
    record('J09 a completed verifier observed a genuine failure. Host rejected premature completion.');
    const card = page.locator('.bot-task-card[data-id="' + taskId + '"]');
    await card.waitFor();
    assert.equal(await card.count(), 1);
    await screenshot('verification-card');
    await card.click();
    await page.locator('.bot-task-detail[data-state="' + task.state + '"]').waitFor();
    await screenshot('verification-task');
    await page.locator('[data-bot-act="open-worker"][data-id="' + checkId + '"]').click();
    const detail = page.locator('.bot-worker-detail[data-state="completed"]');
    await detail.filter({ hasText: failure }).waitFor();
    assert.equal(await detail.locator('.bot-verification[data-status="verified"]').count(), 0);
    await screenshot('verification-worker');
    await page.locator('[data-bot-act="back-task"]').click();
  } finally {
    clearTimeout(timer);
    resume.resolve();
  }
  await page.locator('.bot-task-detail[data-state="done"]').waitFor({ timeout: 30000 });
  const task = await getTask();
  assert.equal(task.state, 'done');
  assert.equal(task.completion.user_acceptance, false);
  assert.equal(task.workers.length, 2);
  const repair = task.workers.find(item => item.id === repairId);
  assert.equal(repair.state, 'completed');
  assert.equal(repair.result.verification.status, 'verified');
  assert.ok(repair.result.verification.records.some(row => row.command === command && row.exit_code === 0 && row.state === 'verified'));
  assert.equal(await readFile(path.join(workspace, 'double.mjs'), 'utf8'), broken);
  assert.equal(await readFile(path.join(repair.workspace.path, 'double.mjs'), 'utf8'), source);
  assert.equal(await readFile(path.join(repair.workspace.path, 'double.test.mjs'), 'utf8'), spec);
  evidence.after = { task: task.state, repair: repair.state, verification: repair.result.verification.status, command, mainUnchanged: true };
  await screenshot('repaired-task');
  await page.locator('[data-bot-act="open-worker"][data-id="' + repairId + '"]').click();
  await page.locator('.bot-worker-detail .bot-verification[data-status="verified"]').waitFor();
  await screenshot('repaired-worker');
  assert.equal(await page.locator('.bot-task-card[data-id="' + taskId + '"]').count(), 1);
  record('J09 isolated repair passed the exact command and Host settled Done. Main project unchanged.');
});
