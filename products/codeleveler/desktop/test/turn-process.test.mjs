import assert from 'node:assert/strict';
import test from 'node:test';
import { applyEvent, projectSnapshot } from '../src/state.mjs';
import { childConversationState, conversationItems, turnProcesses } from '../src/presentation.mjs';

const session = {id: 'session', task_status: 'idle'};
const user = id => ({type: 'user_message_added', message: {id, role: 'user', text: id}});
const text = id => ({type: 'assistant_text_delta', message_id: id, delta: id});
const tool = (id, ok) => [
  {type: 'tool_call_started', id, name: 'run_command', arguments: '{}'},
  {type: 'tool_call_completed', id, ok, preview: 'output'},
];
const project = state => {
  const items = conversationItems(state);
  return { items, processes: turnProcesses(state, items) };
};

test('only a delivered turn folds, with one identity across a steer, replay and a new live turn', () => {
  const events = [user('u'), text('progress'), ...tool('a', false), ...tool('b', false),
    user('steer'), text('update'), ...tool('c', true), text('answer')];
  const live = events.reduce(applyEvent, projectSnapshot(session));
  assert.equal(project(live).processes.size, 0);
  const done = { type: 'turn_completed' };
  const {processes: settled} = project(applyEvent(live, done));
  const history = [...events, {event: done, turn_elapsed_ms: 12300}];
  const replay = projectSnapshot(session, history);
  const {items, processes} = project([user('next'), text('still streaming')].reduce(applyEvent, replay));
  assert.deepEqual([...processes.keys()].map(row => row.kind), ['narration', 'execution', 'narration', 'execution']);
  const process = processes.get(items[1]);
  assert.equal(process.key, settled.values().next().value.key);
  assert.equal(process.label, '用时 12 秒');
  assert.equal(process.failed, 2);
  assert.equal(process.finalId, 'answer');
  assert.equal(new Set(processes.values()).size, 1);
  assert.equal(items.find(row => row.kind === 'final').text, 'answer');
});

test('independent completed answers use their own timing and never generate an empty process', () => {
  const {processes} = project(projectSnapshot(session, [
    user('u1'), text('a1'), {type: 'turn_answered'},
    user('u2'), text('step2'), text('a2'), {type: 'turn_answered'},
    user('u3'), ...tool('t', true), text('a3'), {event: {type: 'turn_completed_with_warnings'}, turn_elapsed_ms: 65000},
  ]));
  assert.deepEqual([...processes.values()].map(value => value.label), ['执行过程', '用时 1 分 5 秒']);
  assert.equal(new Set([...processes.values()].map(value => value.key)).size, 2);
});

test('a later answer cannot fold an interrupted turn and a derived child receipt cannot trigger folding', () => {
  const { processes } = project(projectSnapshot(session, [
    user('u1'), text('partial'), ...tool('failed', false), {type: 'turn_interrupted'},
    user('u2'), text('progress'), text('answer'), {type: 'turn_completed_partially_unverified', requirements: ['test']},
  ]));
  assert.deepEqual([...processes.keys()].map(row => row.text), ['progress']);
  assert.equal(processes.values().next().value.failed, 0);
  const child = childConversationState({
    childId: 'child',
    history: [{role: 'user', text: 'ask'}, {role: 'assistant', text: 'progress'}, {role: 'assistant', text: 'answer'}],
  }, {session, children: [{id: 'child', done: true, ok: true}]});
  assert.equal(project(child).processes.size, 0);
});

test('unfinished, interrupted, failed and unknown tool outcomes stay visible', () => {
  const events = [user('u'), text('progress'), ...tool('t', true)];
  for (const type of ['turn_failed', 'turn_interrupted', 'turn_cancelled', 'turn_paused', 'turn_blocked', 'turn_truncated', 'turn_incomplete']) {
    assert.equal(project(projectSnapshot(session, [...events, text('partial'), {type}])).processes.size, 0, type);
  }
  assert.equal(project(projectSnapshot(session, [...events, {type: 'turn_completed'}])).processes.size, 0);
  const orphan = tool('orphan', true)[0];
  assert.equal(project(projectSnapshot(session, [...events, orphan, text('answer'), {type: 'turn_answered'}])).processes.size, 0);
});

test('a durable turn start prevents an answer from absorbing earlier history without a terminal', () => {
  const history = [
    { turn_start: true, event: user('oldQ') }, text('oldA'), { type: 'assistant_message_completed', message_id: 'oldA' },
    { turn_start: true, event: user('newQ') }, text('newA'), { type: 'assistant_message_completed', message_id: 'newA' },
  ];
  const done = { type: 'turn_answered' };
  assert.equal(project(projectSnapshot(session, [...history, done])).processes.size, 0);
  const state = projectSnapshot(session, history);
  const continued = [user('steer'), text('answer'), done].reduce(applyEvent, state);
  assert.deepEqual([...project(continued).processes.keys()].map(row => row.text), ['newA']);
});
