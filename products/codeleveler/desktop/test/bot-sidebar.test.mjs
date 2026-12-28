import test from 'node:test';
import assert from 'node:assert/strict';
import { groupRecipient, groupTaskUsage, orderedEntries } from '../src/bot-sidebar.mjs';

const create = (id, created_at) => ({ id, created_at, name: 'QA', accessible_here: true });
const first = create('one', '2025-01');
const second = create('two', '2025-02');
const group = { ...create('team', '2025-03'), members: ['one', 'two'], sessions: { one: 's1', two: 's2' } };

test('shortcuts interleave groups and accessible Bots without duplicating pinned recent items', () => {
  const bots = [first, second, { ...create('hidden', '2025-04'), accessible_here: false },
    { ...create('archived', '2025-05'), lifecycle: 'archived' }];
  const entries = orderedEntries(bots, [group], { pins: ['one', 'removed'], recent: ['team', 'one', 'hidden'] });
  assert.deepEqual(entries.map(b => b.id), ['one', 'team', 'two']);
  assert.deepEqual(orderedEntries(bots, [group], { pins: [], recent: [] }), [group, second, first]);
});

test('matching names or overlapping memberships cannot redirect a group session', () => {
  const other = { ...group, id: 'other', sessions: { one: 's3', two: 's4' } };
  assert.deepEqual(groupRecipient([other, group], 's2'), { group, member: 'two' });
  assert.equal(groupRecipient([other, { ...group, members: ['one'] }], 's2'), null);
  assert.equal(groupRecipient([other, group], 'home'), null);
  assert.equal(groupRecipient([other, group], undefined), null);
});

test('a handoff shows the matching task budget, independent of new group defaults and cached tokens', () => {
  const usage = { requests: 5, input_tokens: 80, cached_input_tokens: 60, output_tokens: 10 };
  const budget = { max_model_requests: 4, max_model_tokens: 100, max_duration_secs: 90 };
  const task = { task_id: 'task', usage, budget, workers: 2, active_workers: 1, handoffs: 2, elapsed_secs: 7, exhausted: true };
  const snapshot = { ...group, budget: { ...budget, max_model_requests: 42 }, task_usage: [{ ...task, task_id: 'other', exhausted: false }, task] };
  assert.equal(groupTaskUsage(group, 'task', 'zh'), null);
  assert.equal(groupTaskUsage(snapshot, 'missing', 'zh'), null);
  const summary = groupTaskUsage(snapshot, 'task', 'zh');
  assert.match(summary, /预算耗尽/);
  assert.match(summary, /5\/4/);
  assert.match(summary, /90\/100/);
  assert.match(summary, /7\/90/);
  assert.match(summary, /1\/2/);
  assert.doesNotMatch(groupTaskUsage(snapshot, 'other', 'en'), /exhausted/);
});


test('an unbudgeted task reports real usage without fabricated limits or exotic fields', () => {
  const task = {
    task_id: 'task',
    usage: { requests: 2, input_tokens: 50, cached_input_tokens: 10, output_tokens: 5 },
    workers: 1, active_workers: 0, handoffs: 0, elapsed_secs: 9, wall_secs: 30,
    exhausted: false, exhausted_dimensions: [],
  };
  const snapshot = { ...group, task_usage: [task] };
  const zh = groupTaskUsage(snapshot, 'task', 'zh');
  assert.match(zh, /任务用量/);
  assert.match(zh, /2 次请求（未设显式上限）/);
  assert.match(zh, /55 tokens/);
  assert.match(zh, /9s 有效执行/);
  assert.doesNotMatch(zh, /undefined|null|预算耗尽/);
  const en = groupTaskUsage(snapshot, 'task', 'en');
  assert.match(en, /2 requests \(no explicit limit\)/);
  assert.match(en, /9s active/);
  const partial = { ...task, task_id: 'partial', budget: { max_duration_secs: 120 },
    exhausted: true, exhausted_dimensions: ['duration'] };
  const format = groupTaskUsage({ ...group, task_usage: [partial] }, 'partial', 'en');
  assert.match(format, /Budget exhausted/);
  assert.match(format, /2 requests \(no explicit limit\)/);
  assert.match(format, /9\/120s active/);
  assert.match(format, /exhausted: duration/);
});
