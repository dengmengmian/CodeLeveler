// A reopened session's snapshot carries raw persisted transcript rows
// (`snapshot.messages`), while its durable history query projects continuation
// fragments into the single user-visible reply. Until that query answers, raw
// rows must not be painted as a placeholder transcript.
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { mergeRestoredConversation, projectSnapshot } from '../src/state.mjs';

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