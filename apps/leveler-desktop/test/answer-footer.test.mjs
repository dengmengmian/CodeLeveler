import test from 'node:test';
import assert from 'node:assert/strict';
import {projectSnapshot, applyEvent} from '../src/state.mjs';
import {conversationItems} from '../src/presentation.mjs';
import {messageTime} from '../src/presentation.mjs';

const usage = {requests: 2, unmeasured_requests: 0, input_tokens: 9000, output_tokens: 1000, cached_input_tokens: 8100};
const events = [
  {type: 'user_message_added', message: {id: 'u1', role: 'user', text: 'hello'}},
  {type: 'assistant_message_started', message_id: 'a1'},
  {type: 'assistant_text_delta', message_id: 'a1', delta: 'hello'},
  {type: 'turn_usage', usage},
  {type: 'turn_answered'},
];

test('historical message dates use the durable event time and leave missing dates unknown', () => {
  const dates = ['2026-10-23T05:42:00Z', '2026-10-23T05:43:00Z', '2026-10-23T05:43:00Z', null, null];
  const dated = projectSnapshot({id:'s',messages:[]}, events.map((event,index) => ({event,at:dates[index]})));
  assert.equal(messageTime(dated.messages[0]), '2026-10-23T05:42:00.000Z');
  assert.equal(messageTime(dated.messages[1]), '2026-10-23T05:43:00.000Z');
  const legacy = projectSnapshot({id:'s',messages:[]}, events.map(event => ({event})));
  assert.equal(messageTime(legacy.messages[0]), null);
  assert.equal(messageTime(legacy.messages[1]), null);
});

test('the answer footer owns settled usage in live and history without leaking into another turn', () => {
  let live = projectSnapshot({id: 's', messages: []});
  for (const event of events) live = applyEvent(live, event);
  const replay = projectSnapshot({id: 's', messages: []}, events.map(event => ({event})));
  for (const state of [live, replay]) {
    const answer = conversationItems(state).find(item => item.kind === 'final');
    assert.deepEqual(answer?.terminal?.usage, usage);
  }
  live = applyEvent(live, {type: 'user_message_added', message: {id: 'u2', role: 'user', text: 'next'}});
  live = applyEvent(live, {type: 'assistant_message_started', message_id: 'a2'});
  live = applyEvent(live, {type: 'assistant_text_delta', message_id: 'a2', delta: 'next'});
  live = applyEvent(live, {type: 'turn_answered'});
  const answers = conversationItems(live).filter(item => item.kind === 'final');
  assert.deepEqual(answers[0].terminal.usage, usage);
  assert.equal(answers[1].terminal.usage, null);
});
