// A reopened session's snapshot carries raw persisted transcript rows
// (`snapshot.messages`), while its durable history query projects continuation
// fragments into the single user-visible reply. Until that query answers, raw
// rows must not be painted as a placeholder transcript.
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { applyEvent, mergeRestoredConversation, projectSnapshot } from '../src/state.mjs';

const snapshot = {
  id: 's',
  task_status: 'completed',
  last_sequence: 12,
  latest_turn_ordinal: 1,
  messages: [
    { id: 'u1', role: 'user', text: 'prompt' },
    { id: 'a1', role: 'assistant', text: 'LEFT/' },
    { id: 'a2', role: 'assistant', text: '\n' },
    { id: 'a3', role: 'assistant', text: 'RIGHT' },
  ],
};

const history = [
  { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'prompt' } } },
  { event: { type: 'assistant_message_started', message_id: 'final' } },
  { event: { type: 'assistant_text_delta', message_id: 'final', delta: 'LEFT/\nRIGHT' } },
  { event: { type: 'assistant_message_completed', message_id: 'final' } },
  { event: { type: 'turn_answered' } },
];

test('awaiting durable history keeps raw snapshot rows out of the first transcript', () => {
  const pending = projectSnapshot(snapshot, [], { awaitingHistory: true });
  assert.equal(pending.historyPending, true);
  assert.deepEqual(pending.messages, [], 'continuation fragments must not flash as separate messages');

  // Once durable history answers, the transcript is the merged reply and no
  // pending state remains.
  const restored = projectSnapshot(snapshot, history, { awaitingHistory: false });
  assert.equal(restored.historyPending, false);
  assert.deepEqual(restored.messages.map(message => message.text), ['prompt', 'LEFT/\nRIGHT']);

  const merged = mergeRestoredConversation(restored, pending);
  assert.equal(merged.historyPending, false);
  assert.deepEqual(merged.messages.map(message => message.text), ['prompt', 'LEFT/\nRIGHT']);
});

test('a brand-new session keeps its snapshot rows without awaiting history', () => {
  const fresh = projectSnapshot(
    { id: 'new', task_status: 'idle', messages: [{ id: 'u1', role: 'user', text: 'hello' }] },
    [],
    { awaitingHistory: false },
  );
  assert.equal(fresh.historyPending, false);
  assert.deepEqual(fresh.messages.map(message => message.text), ['hello']);
});

test('a pending history state adopted by live events is cleared when the replay lands', () => {
  const pending = projectSnapshot(snapshot, [], { awaitingHistory: true });
  const restored = projectSnapshot(snapshot, history, { awaitingHistory: false });
  // The merge keeps the restored transcript and the authoritative pending flag.
  const merged = mergeRestoredConversation(restored, { ...pending, nextSeq: 3 });
  assert.equal(merged.historyPending, false);
  assert.ok(merged.messages.every(message => !message.snapshotContext));
});
test('a live suffix received after reopening a running turn merges into the durable full reply', () => {
  // The client reopened an active stream but had missed the earlier chunk;
  // the next delta completed "PARTIALFINISH" while only "FINISH" was live.
  const replayed = projectSnapshot(
    { id: 's', task_status: 'answered', messages: [] },
    [
      { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'Stream.' } } },
      { event: { type: 'assistant_message_started', message_id: 'durable-m' } },
      { event: { type: 'assistant_text_delta', message_id: 'durable-m', delta: 'PARTIALFINISH' } },
      { event: { type: 'assistant_message_completed', message_id: 'durable-m' } },
      { event: { type: 'turn_answered' } },
    ],
  );
  let live = projectSnapshot({ id: 's', task_status: 'running', messages: [] }, []);
  live = applyEvent(live, { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'Stream.' } });
  live = applyEvent(live, { type: 'assistant_message_started', message_id: 'live-m' });
  live = applyEvent(live, { type: 'assistant_text_delta', message_id: 'live-m', delta: 'FINISH' });
  live = applyEvent(live, { type: 'assistant_message_completed', message_id: 'live-m' });
  live = applyEvent(live, { type: 'delivery_committed', text: 'PARTIALFINISH' });
  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(merged.messages.map(message => message.text), ['Stream.', 'PARTIALFINISH']);
});

test('a suspended running projection survives reopening and merges into the settled history', () => {
  // While the turn streams, the snapshot history has only the user row. The
  // client's already-received live partial row must survive the reopen, take
  // the next delta, and merge into the terminal durable reply without a copy.
  const runningSnapshot = { id: 's', task_status: 'running', messages: [], history: {
    entries: [{ event: { type: 'user_message_added', message: { id: 'h-u1', role: 'user', text: 'Stream.' } } }],
  } };
  const replayed = projectSnapshot(runningSnapshot);
  let suspended = projectSnapshot({ id: 's', task_status: 'running', messages: [] }, []);
  suspended = applyEvent(suspended, { type: 'user_message_added', message: { id: 'l-u1', role: 'user', text: 'Stream.' } });
  suspended = applyEvent(suspended, { type: 'assistant_message_started', message_id: 'live-m' });
  suspended = applyEvent(suspended, { type: 'assistant_text_delta', message_id: 'live-m', delta: 'PARTIAL' });
  let merged = mergeRestoredConversation(replayed, suspended);
  assert.deepEqual(merged.messages.map(message => message.text), ['Stream.', 'PARTIAL']);
  merged = applyEvent(merged, { type: 'assistant_text_delta', message_id: 'live-m', delta: 'FINISH' });
  merged = applyEvent(merged, { type: 'assistant_message_completed', message_id: 'live-m' });
  merged = applyEvent(merged, { type: 'delivery_committed', text: 'PARTIALFINISH' });
  assert.deepEqual(merged.messages.map(message => message.text), ['Stream.', 'PARTIALFINISH']);
  const settled = projectSnapshot(
    { id: 's', task_status: 'answered', messages: [] },
    [
      { event: { type: 'user_message_added', message: { id: 'h-u1', role: 'user', text: 'Stream.' } } },
      { event: { type: 'assistant_message_started', message_id: 'durable-m' } },
      { event: { type: 'assistant_text_delta', message_id: 'durable-m', delta: 'PARTIALFINISH' } },
      { event: { type: 'assistant_message_completed', message_id: 'durable-m' } },
      { event: { type: 'turn_answered' } },
    ],
  );
  const final = mergeRestoredConversation(settled, merged);
  assert.deepEqual(final.messages.map(message => message.text), ['Stream.', 'PARTIALFINISH']);
});

test('two identical user messages with distinct identities stay two rows across replay and live reconciliation', () => {
  const identical = '继续';
  const replayed = projectSnapshot(
    { id: 's', task_status: 'answered', messages: [] },
    [
      { turn_start: true, event: { type: 'user_message_added', message: { id: 'u-turn-1', role: 'user', text: identical } } },
      { event: { type: 'assistant_message_started', message_id: 'a1' } },
      { event: { type: 'assistant_text_delta', message_id: 'a1', delta: '一' } },
      { event: { type: 'assistant_message_completed', message_id: 'a1' } },
      { event: { type: 'turn_answered' } },
      { turn_start: true, event: { type: 'user_message_added', message: { id: 'u-turn-2', role: 'user', text: identical } } },
      { event: { type: 'assistant_message_started', message_id: 'a2' } },
      { event: { type: 'assistant_text_delta', message_id: 'a2', delta: '二' } },
      { event: { type: 'assistant_message_completed', message_id: 'a2' } },
      { event: { type: 'turn_answered' } },
    ],
    { awaitingHistory: false },
  );
  assert.deepEqual(replayed.messages.filter(message => message.role === 'user').map(message => message.text), [identical, identical]);

  // The live stream carried the same two submissions under distinct message ids.
  let live = projectSnapshot({ id: 's', task_status: 'running', messages: [] }, []);
  live = applyEvent(live, { type: 'user_message_added', message: { id: 'live-1', role: 'user', text: identical } });
  live = applyEvent(live, { type: 'assistant_message_started', message_id: 'l1' });
  live = applyEvent(live, { type: 'assistant_text_delta', message_id: 'l1', delta: '一' });
  live = applyEvent(live, { type: 'assistant_message_completed', message_id: 'l1' });
  live = applyEvent(live, { type: 'turn_answered' });
  live = applyEvent(live, { type: 'user_message_added', message: { id: 'live-2', role: 'user', text: identical } });
  live = applyEvent(live, { type: 'assistant_message_started', message_id: 'l2' });
  live = applyEvent(live, { type: 'assistant_text_delta', message_id: 'l2', delta: '二' });
  live = applyEvent(live, { type: 'assistant_message_completed', message_id: 'l2' });
  live = applyEvent(live, { type: 'turn_answered' });

  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(merged.messages.filter(message => message.role === 'user').map(message => message.text), [identical, identical]);
  assert.deepEqual(merged.messages.filter(message => message.role === 'assistant').map(message => message.text), ['一', '二']);
});
