import { test } from 'node:test';
import assert from 'node:assert/strict';
import { BACKGROUND_FILTERS, selectBackgroundTasks } from '../src/background-tab.mjs';

const job = (taskId, extra = {}) => ({ task_id: taskId, program: 'sh', args: ['-c', 'echo hi'], ...extra });

test('background task filters separate running, settled and failed rows without inventing status', () => {
  const active = [
    job('run-1'),
    job('active-failed', { status: 'failed' }),
  ];
  const settled = [
    job('ok-1', { status: 'completed', started_at: 1, finished_at: 2 }),
    job('bad-1', { status: 'failed' }),
    job('lost-1', { status: 'lost' }),
    job('stopped-1', { status: 'completed', stopped: true }),
  ];
  assert.deepEqual(BACKGROUND_FILTERS.map(item => item.id), ['all', 'running', 'settled', 'failed']);

  const all = selectBackgroundTasks({ active, settled, filter: 'all' });
  assert.deepEqual(all.active.map(item => item.task_id), ['run-1', 'active-failed']);
  assert.deepEqual(all.settled.map(item => item.task_id), ['ok-1', 'bad-1', 'lost-1', 'stopped-1']);

  const running = selectBackgroundTasks({ active, settled, filter: 'running' });
  assert.deepEqual(running.active.map(item => item.task_id), ['run-1']);
  assert.deepEqual(running.settled, []);

  const ended = selectBackgroundTasks({ active, settled, filter: 'settled' });
  assert.deepEqual(ended.active, []);
  assert.deepEqual(ended.settled.map(item => item.task_id), ['ok-1', 'bad-1', 'lost-1', 'stopped-1']);

  const failed = selectBackgroundTasks({ active, settled, filter: 'failed' });
  assert.deepEqual(failed.active.map(item => item.task_id), ['active-failed']);
  assert.deepEqual(failed.settled.map(item => item.task_id), ['bad-1', 'lost-1']);
});

test('cleared settled rows disappear from every filter and running rows stay live', () => {
  const active = [job('run-1')];
  const settled = [job('ok-1', { status: 'completed' }), job('bad-1', { status: 'failed' })];
  const cleared = new Set(['ok-1']);
  assert.deepEqual(selectBackgroundTasks({ active, settled, filter: 'all', cleared }).settled.map(item => item.task_id), ['bad-1']);
  assert.deepEqual(selectBackgroundTasks({ active, settled, filter: 'settled', cleared }).settled.map(item => item.task_id), ['bad-1']);
  assert.deepEqual(selectBackgroundTasks({ active, settled, filter: 'failed', cleared }).settled.map(item => item.task_id), ['bad-1']);
  assert.deepEqual(selectBackgroundTasks({ active, settled, filter: 'running', cleared }).active.map(item => item.task_id), ['run-1']);
});

test('unknown filter falls back to the complete list instead of hiding tasks', () => {
  const active = [job('run-1')];
  const settled = [job('ok-1', { status: 'completed' })];
  const result = selectBackgroundTasks({ active, settled, filter: 'not-a-filter' });
  assert.deepEqual(result.active.map(item => item.task_id), ['run-1']);
  assert.deepEqual(result.settled.map(item => item.task_id), ['ok-1']);
});
