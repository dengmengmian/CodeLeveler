import { test } from 'node:test';
import assert from 'node:assert/strict';
import { conversationPlan } from '../src/presentation.mjs';
import { applyEvent, projectSnapshot } from '../src/state.mjs';

const steps = [
  { description: '查看仓库', status: 'done' },
  { description: '验证构建', status: 'running' },
  { description: '整理结果', status: 'pending' },
  { description: '先前的构建方案', status: 'abandoned' },
];

test('the conversation shows only the current session plan and its real running step', () => {
  let session = projectSnapshot({ id: 'first', task_status: 'running' });
  const empty = projectSnapshot({ id: 'second', task_status: 'completed' });
  assert.equal(conversationPlan(session), null);
  const declaration = { type: 'plan_updated', plan: { steps } };
  session = applyEvent(session, declaration);
  const expected = { phase: 'running', done: 1, total: 3, current: '验证构建' };
  assert.deepEqual(conversationPlan(session), expected);
  assert.deepEqual(conversationPlan(applyEvent(session, declaration)), expected);
  assert.equal(conversationPlan(empty), null);
  const pending = steps.map(step => step.status === 'running' ? { ...step, status: 'pending' } : step);
  assert.deepEqual(conversationPlan(applyEvent(session, {
    type: 'plan_updated', plan: { steps: pending },
  })), { ...expected, current: null });
});

test('plan steps distinguish plan completion from the Runtime owner terminal', () => {
  const read = (steps, state, taskStatus) => conversationPlan(projectSnapshot({
    id: 'session', task_status: taskStatus, plan: { steps, state },
  }));
  const incomplete = { phase: 'incomplete', done: 1, total: 3, current: null };
  assert.deepEqual(read(steps, 'completed', 'completed'), incomplete);
  assert.deepEqual(read(steps, 'active', 'answered'), incomplete);
  assert.deepEqual(read(steps, 'active', 'failed'), { ...incomplete, phase: 'failed' });
  assert.deepEqual(read(steps, 'interrupted', 'cancelled'), { ...incomplete, phase: 'interrupted' });
  assert.deepEqual(read(steps, 'active', 'blocked'), { ...incomplete, phase: 'blocked' });
  assert.deepEqual(read(steps, 'interrupted', 'blocked'), { ...incomplete, phase: 'blocked' });
  assert.deepEqual(read(steps, 'interrupted', 'failed'), { ...incomplete, phase: 'failed' });
  assert.deepEqual(read(steps, 'interrupted', 'running'), { ...incomplete, phase: 'interrupted' });
  assert.deepEqual(read(steps, 'completed', 'blocked'), incomplete);
  const failed = steps.map(step => step.status === 'running' ? { ...step, status: 'failed' } : step);
  assert.deepEqual(read(failed, 'interrupted', 'failed'), { ...incomplete, phase: 'failed' });
  const done = steps.map(step => step.status === 'abandoned' ? step : { ...step, status: 'done' });
  const complete = { ...incomplete, phase: 'completed', done: 3 };
  assert.deepEqual(read(done, 'completed', 'completed'), complete);
  assert.deepEqual(read(done, 'interrupted', 'cancelled'), complete);
  assert.deepEqual(read(steps.slice(-1), 'completed', 'completed'), { ...incomplete, phase: 'abandoned', done: 0, total: 0 });
});
