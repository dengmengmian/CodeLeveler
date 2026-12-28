import test from 'node:test';
import assert from 'node:assert/strict';
import { chatTasks, projectFiles, currentResult, taskLabels, workerLabels, verificationLabels } from '../src/bot-tasks.mjs';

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
