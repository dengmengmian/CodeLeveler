import test from 'node:test';
import assert from 'node:assert/strict';
import { goalStatus, goalTerminalFromEvent } from '../src/presentation.mjs';

const owed = { goal_id: 'goal-1', objective: '更新定价并运行测试', running: false };
const view = (updates = {}, session = {}) => ({
  status: 'idle', ...updates, session: { collaboration: 'goal', execution_task: owed, ...session },
});

test('the Goal bar follows the current Runtime identity and route', () => {
  assert.equal(goalStatus(view()).phase, 'queued');
  assert.equal(goalStatus(view({}, { collaboration: 'chat' })), null);
  assert.equal(goalStatus(view({}, { collaboration: 'plan' })), null);
  assert.equal(goalStatus(view({}, { execution_task: null, task_terminal: { outcome: 'completed' } })), null);
  assert.equal(goalStatus(view(), { connected: false }).phase, 'unknown');
  assert.equal(goalStatus(view({ status: 'unknown' })).phase, 'unknown');
});

test('Goal progress uses the effective active plan steps', () => {
  const plan = { state: 'active', steps: [{ status: 'done' }, { status: 'running' }, { status: 'abandoned' }] };
  const active = view({ plan }, { execution_task: { ...owed, running: true } });
  assert.equal(goalStatus(active).phase, 'running');
  assert.deepEqual(goalStatus(active).progress, { done: 1, total: 2 });
  assert.equal(goalStatus({ ...active, plan: { ...plan, state: 'completed' } }).progress, null);
  assert.equal(goalStatus(view()).progress, null);
  assert.equal(goalStatus({ ...active, plan: { steps: [{ status: 'abandoned' }] } }).progress, null);
});

test('waiting and budget stops require a genuine waiter or matching durable stop', () => {
  const running = { ...owed, running: true };
  const terminal = { outcome: 'budget_limited', stop: 'budget_exhausted', reason: 'Token budget exhausted' };
  const budget = { scope: 'goal-1', level: 'exhausted' };
  assert.equal(goalStatus(view({ status: 'waiting_user' })).phase, 'queued');
  assert.equal(goalStatus(view({ status: 'waiting_user', approvals: [{ id: 'a' }] })).phase, 'waiting');
  assert.equal(goalStatus(view({ budget }, { execution_task: running })).phase, 'running');
  assert.equal(goalStatus(view({ budget }, { task_terminal: terminal, execution_task: running })).phase, 'running');
  assert.equal(goalStatus(view({ budget }, { task_terminal: terminal })).phase, 'budget');
  assert.equal(goalStatus(view({ budget: { ...budget, scope: 'older-goal' } }, { task_terminal: terminal })).phase, 'queued');
});

test('terminal labels require an explicit event linked to the current goal', () => {
  const terminal = { goalId: 'goal-1', ...goalTerminalFromEvent({ type: 'turn_completed' }) };
  assert.equal(goalStatus(view(), { terminal }).phase, 'completed');
  assert.equal(goalStatus(view(), { terminal: { ...terminal, goalId: 'older-goal' } }).phase, 'queued');
  assert.deepEqual(goalTerminalFromEvent({ type: 'turn_cancelled' }), { state: 'cancelled' });
  assert.deepEqual(goalTerminalFromEvent({ type: 'turn_failed', failure: { message: 'transport' } }), { state: 'failed', detail: 'transport' });
  assert.equal(goalTerminalFromEvent({ type: 'turn_completed_with_warnings', unregistered_task: true }), null);
  assert.equal(goalTerminalFromEvent({ type: 'turn_answered', reason: '已完成，需要审批' }), null);
  assert.equal(goalTerminalFromEvent({ type: 'turn_yielded', reason: '已完成' }), null);
});
