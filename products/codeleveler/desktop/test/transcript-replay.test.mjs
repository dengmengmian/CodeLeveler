// Independent regression coverage for durable-history replay in projectSnapshot.
//
// The R0 performance fixture (test/fixtures/transcript-performance.cjs) opens a
// 2500-turn session: 5000 messages and 1000 tool calls. Projecting that durable
// log must stay well under the interaction budget while producing the exact
// same transcript the immutable event-by-event mapping produces.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import {
  applyEvent,
  projectSnapshot,
  terminalEvents,
} from '../src/state.mjs';
import { committedFinalAnswer, messageTime, turnAllowsAnswer, turnTerminalFromEvent } from '../src/presentation.mjs';

const DATE = '2026-12-30T01:00:00Z';
const ISO_DATE = '2026-12-30T01:00:00.000Z';

// Mirrors buildHistory() in test/fixtures/transcript-performance.cjs.
function buildHistory(turns, toolsTotal) {
  const entries = [];
  const toolEvery = Math.max(1, Math.floor(turns / toolsTotal));
  let toolSeq = 0;
  for (let t = 0; t < turns; t += 1) {
    entries.push({
      event: { type: 'user_message_added', message: { id: `u${t}`, role: 'user', text: `第 ${t + 1} 轮请求：检查并继续。` } },
      turn_start: true,
      turn_elapsed_ms: 1200,
      at: DATE,
    });
    entries.push({ event: { type: 'assistant_message_started', message_id: `a${t}` } });
    entries.push({ event: { type: 'assistant_text_delta', message_id: `a${t}`, delta: `第 ${t + 1} 轮回答：已完成检查并继续下一步。` } });
    entries.push({ event: { type: 'assistant_message_completed', message_id: `a${t}` } });
    if (t % toolEvery === 0 && toolSeq < toolsTotal) {
      const id = `tool-${toolSeq}`;
      entries.push({
        event: {
          type: 'tool_call_started',
          id,
          name: 'read',
          arguments: JSON.stringify({ path: `src/file-${toolSeq}.ts` }),
          model_step: 1,
          answer_effect: 'bookkeeping',
        },
      });
      entries.push({ event: { type: 'tool_call_completed', id, ok: true, preview: `export const value = ${toolSeq};` } });
      toolSeq += 1;
    }
    entries.push({ event: { type: 'turn_answered' } });
  }
  return { entries, tools: toolSeq };
}

function snapshotFor(id, title, entries) {
  return {
    id,
    title,
    goal: `${id} transcript`,
    repository: null,
    task_status: 'answered',
    last_sequence: entries.length,
    messages: [],
    pending_interactions: [],
    active_tools: [],
  };
}

function deepFreeze(value) {
  if (value === null || typeof value !== 'object' || Object.isFrozen(value)) return value;
  Object.freeze(value);
  for (const key of Object.keys(value)) deepFreeze(value[key]);
  return value;
}

// Reference replay built only on the public immutable applyEvent contract.
// It intentionally mirrors projectSnapshot's documented replay wiring (seq =
// log index, historyReplay, historyTurn, anchor, durable wall time) so the
// optimized path can be compared against the original event-by-event mapping.
function replayWithPublicApply(snapshot, history) {
  let state = {
    session: snapshot,
    messages: [],
    reviews: [],
    nextSeq: 0,
    status: snapshot.task_status ?? snapshot.status ?? 'unknown',
    tools: [],
    thoughts: [],
    reasoning: '',
    reasoningSuperseded: false,
    approvals: [],
    clarifications: [],
    definitionTrust: [],
    btw: null,
    activity: '',
    activityElapsedMs: null,
    plan: snapshot.plan ?? null,
    diff: snapshot.diff ?? null,
    diffError: null,
    streamingMessageId: null,
    lastTerminal: null,
    turnErrors: [],
    turnTerminals: [],
    turnStartedAt: null,
    budget: null,
    deliveryText: null,
    deliverySeq: null,
    historyPending: false,
  };
  let anchor = null;
  let historyTurn = -1;
  for (const [index, entry] of history.entries()) {
    const raw = entry.event ?? entry;
    if (raw.type === 'user_message_added') anchor = raw.message.id;
    if (raw.type === 'assistant_message_started') anchor = raw.message_id;
    if (entry.turn_start) historyTurn += 1;
    const event = { ...raw, seq: index, historyReplay: true, historyTurn: historyTurn < 0 ? undefined : historyTurn };
    if (raw.type === 'reasoning_started' || raw.type === 'reasoning_delta' || raw.type === 'reasoning_completed') {
      state = applyEvent(state, event);
    } else {
      state = applyEvent(state, { ...event, anchor });
    }
    if (['user_message_added', 'assistant_message_started', 'assistant_message_completed'].includes(raw.type)) {
      const id = raw.type === 'user_message_added' ? raw.message.id : raw.message_id;
      const message = state.messages.find(item => item.id === id);
      const time = messageTime({ time: entry.at });
      if (message && time) message.time = time;
    }
  }
  return state;
}

test('R0-scale replay (5000 messages, 1000 tools) stays within 300ms and preserves the full transcript', t => {
  const mid = buildHistory(100, 50);
  // Warm the shared mapping code so the measurement is the projection itself.
  projectSnapshot(snapshotFor('mid', '200 条消息', mid.entries), mid.entries);

  const { entries, tools } = buildHistory(2500, 1000);
  assert.equal(tools, 1000);
  assert.equal(entries.length, 14500);
  const snapshot = snapshotFor('huge', '5000 条消息', entries);
  const inputSnapshot = structuredClone({ snapshot, entries });

  // Wall-clock timing in a parallel test run is noisy; measure several
  // independent projections after warm-up and gate on the median while still
  // reporting the whole distribution (budget stays 300ms).
  const samples = [];
  let state;
  for (let sample = 0; sample < 5; sample += 1) {
    const startedAt = performance.now();
    state = projectSnapshot(snapshot, entries);
    samples.push(performance.now() - startedAt);
  }
  samples.sort((left, right) => left - right);
  const percentile = ratio => samples[Math.min(samples.length - 1, Math.ceil(samples.length * ratio) - 1)];
  const elapsedMs = percentile(0.5);
  t.diagnostic(`projectSnapshot R0-scale replay p50=${elapsedMs.toFixed(1)}ms min=${samples[0].toFixed(1)}ms p95=${percentile(0.95).toFixed(1)}ms max=${samples.at(-1).toFixed(1)}ms samples=${samples.length} (${state.messages.length} messages, ${state.tools.length} tools)`);

  assert.equal(state.messages.length, 5000);
  assert.equal(state.tools.length, 1000);
  assert.equal(state.nextSeq, entries.length);
  assert.equal(state.messages[0].id, 'u0');
  assert.equal(state.messages[0].text, '第 1 轮请求：检查并继续。');
  assert.equal(state.messages[1].id, 'a0');
  assert.equal(state.messages[1].text, '第 1 轮回答：已完成检查并继续下一步。');
  assert.equal(state.messages.at(-1).id, 'a2499');
  assert.equal(state.messages.at(-1).text, '第 2500 轮回答：已完成检查并继续下一步。');
  // Only entries that carry `at` (here the user line) stamp durable wall time.
  assert.ok(state.messages.filter(message => message.role === 'user').every(message => message.time === ISO_DATE));
  assert.ok(state.messages.filter(message => message.role === 'assistant').every(message => message.time === undefined));
  assert.equal(state.messages.filter(message => message.role === 'assistant' && message.final === true).length, 2500);
  assert.equal(state.tools[0].id, 'tool-0');
  assert.equal(state.tools[0].anchor, 'a0');
  assert.equal(state.tools[0].status, 'success');
  assert.equal(state.tools[0].preview, 'export const value = 0;');
  assert.equal(state.tools[0].seq, 4);
  assert.equal(state.tools[999].id, 'tool-999');
  assert.equal(state.tools[999].anchor, 'a1998');
  assert.equal(state.tools[999].preview, 'export const value = 999;');
  assert.equal(state.turnTerminals.length, 2500);
  // The R0 fixture attaches `turn_elapsed_ms` to the turn_start entry, not to
  // the terminal entry, so the durable terminal elapsed is absent (null).
  assert.ok(state.turnTerminals.every(row => row.status === 'answered' && row.elapsedMs === null && row.at === null && row.endedHm === null));
  assert.equal(state.lastTerminal, 'answered');
  assert.deepEqual({ snapshot, entries }, inputSnapshot, 'replay must not mutate its snapshot or history input');
  assert.ok(elapsedMs < 300, `R0-scale projection p50 took ${elapsedMs.toFixed(1)}ms; the budget is 300ms`);
});

test('out-of-order, duplicate and transient tool events replay into one consistent row', () => {
  const image = { sha256: 'a'.repeat(64), mime_type: 'image/png', width: 1, height: 1 };
  const history = [
    { event: { type: 'tool_call_completed', id: 't1', ok: true, preview: 'early done' } },
    { event: { type: 'tool_call_output', id: 't1', chunk: ' late chunk' } },
    { event: { type: 'tool_call_started', id: 't1', name: 'read', arguments: '{"path":"a.ts"}' } },
    { event: { type: 'tool_call_started', id: 't1', name: 'read', arguments: '{"path":"a.ts"}' } },
    { event: { type: 'tool_call_images', id: 't1', images: [image] } },
    { event: { type: 'tool_call_started', id: 't2', name: 'bash', arguments: '{"cmd":"sleep 9"}' } },
    { event: { type: 'tool_call_output', id: 't2', chunk: 'partial' } },
    { event: { type: 'turn_answered' } },
  ];
  const state = projectSnapshot(snapshotFor('s', 'tool replay', history), history);
  assert.deepEqual(state.tools.map(tool => tool.id), ['t1', 't2']);
  const [t1, t2] = state.tools;
  assert.equal(t1.name, 'read');
  assert.equal(t1.arguments, '{"path":"a.ts"}');
  assert.equal(t1.status, 'success');
  assert.equal(t1.preview, 'early done', 'a transient chunk never extends a completed preview');
  assert.deepEqual(t1.images, [image]);
  assert.equal(t1.started, true);
  assert.equal(t1.completed, true);
  assert.equal(t1.seq, 0);
  assert.equal(t2.status, 'unknown', 'a terminal turn settles an orphaned running call to unknown');
  assert.equal(t2.preview, 'partial');
  assert.equal(t2.seq, 5);
  assert.equal(state.lastTerminal, 'no_final_answer');
  assert.equal(state.turnTerminals.length, 1);
  assert.equal(state.turnTerminals[0].at, null);
  assert.equal(state.turnTerminals[0].endedHm, null);
  assert.equal(state.turnTerminals[0].elapsedMs, null);
  assert.equal(state.turnTerminals[0].status, 'no_final_answer');
});

test('duplicate delivery, start and reset events keep one assistant message per id', () => {
  const history = [
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'Hello ' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'world' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_message_completed', message_id: 'a1' } },
    { event: { type: 'assistant_attempt_reset', message_id: 'a1' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'Second attempt' } },
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'next' } } },
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'next' } } },
  ];
  const state = projectSnapshot(snapshotFor('s', 'message replay', history), history);
  assert.deepEqual(state.messages.map(message => message.id), ['a1', 'u1']);
  assert.equal(state.messages[0].text, 'Second attempt');
  assert.equal(state.messages[0].seq, 6);
  assert.equal(state.messages[1].text, 'next');
  assert.equal(state.messages[1].seq, 8, 'a duplicate user line keeps the original row and sequence');
  assert.equal(state.streamingMessageId, 'a1');
  assert.equal(state.nextSeq, history.length);
});

test('duplicate compaction and goal recap notices dedupe by runtime identity', () => {
  const recap = { checkpoint_id: 'c1', display_summary: '阶段回顾', steps: [{ description: 'done' }] };
  const history = [
    { event: { type: 'context_compacted', from: 5, to: 2 } },
    { event: { type: 'context_compacted', from: 5, to: 2 } },
    { event: { type: 'goal_recap_created', recap } },
    { event: { type: 'goal_recap_created', recap } },
  ];
  const state = projectSnapshot(snapshotFor('s', 'notice replay', history), history);
  assert.deepEqual(state.messages.map(message => message.id), ['compact-5-2', 'recap-c1']);
  assert.equal(state.messages[0].text, '上下文已压缩 5 → 2 条');
  assert.equal(state.messages[1].text, '阶段回顾');
  assert.deepEqual(state.messages[1].recap, recap);
});

test('compaction markers keep meaning, summary, time and distinct event identities', () => {
  const history = [
    { event: { type: 'context_compacted', from: 5, to: 2, id: 'c1', summary: '第一次摘要' }, at: DATE },
    { event: { type: 'context_compacted', from: 5, to: 2, id: 'c2', summary: '第二次摘要' }, at: '2026-12-30T02:00:00Z' },
    // A duplicate delivery of the same identity is still the same marker.
    { event: { type: 'context_compacted', from: 5, to: 2, id: 'c1', summary: '第一次摘要' }, at: DATE },
  ];
  const state = projectSnapshot(snapshotFor('s', 'compaction identity', history), history);
  const markers = state.messages.filter(message => message.noticeKind === 'compaction');
  assert.equal(markers.length, 2, 'different event identities stay distinct even with the same from/to');
  assert.equal(new Set(markers.map(message => message.id)).size, 2);
  assert.ok(markers.every(message => message.text === '上下文已压缩 5 → 2 条'));
  assert.deepEqual(markers.map(message => message.summary), ['第一次摘要', '第二次摘要']);
  assert.deepEqual(markers.map(message => message.time), [ISO_DATE, '2026-12-30T02:00:00.000Z']);
  assert.equal(markers[0].from, 5);
  assert.equal(markers[0].to, 2);
});

test('compaction sequence identities stay distinct while live repeat keeps its own marker', () => {
  const history = [
    { event: { type: 'context_compacted', from: 7, to: 3, seq: 10 }, at: DATE },
    { event: { type: 'context_compacted', from: 7, to: 3, seq: 11 }, at: '2026-12-30T03:00:00Z' },
  ];
  const restored = projectSnapshot(snapshotFor('s', 'compaction seq', history), history);
  const markers = restored.messages.filter(message => message.noticeKind === 'compaction');
  assert.equal(markers.length, 2);
  assert.deepEqual(markers.map(message => message.time), [ISO_DATE, '2026-12-30T03:00:00.000Z']);

  let live = projectSnapshot(snapshotFor('s', 'compaction live', []), []);
  live = applyEvent(live, { type: 'context_compacted', from: 7, to: 3 });
  live = applyEvent(live, { type: 'context_compacted', from: 7, to: 3 });
  const liveMarkers = live.messages.filter(message => message.noticeKind === 'compaction');
  assert.equal(liveMarkers.length, 2, 'two distinct live compactions with the same from/to are both kept');
  assert.equal(new Set(liveMarkers.map(message => message.id)).size, 2);

  let duplicate = projectSnapshot(snapshotFor('s', 'compaction duplicate', []), []);
  duplicate = applyEvent(duplicate, { type: 'context_compacted', from: 7, to: 3, seq: 20 });
  duplicate = applyEvent(duplicate, { type: 'context_compacted', from: 7, to: 3, seq: 20 });
  assert.equal(duplicate.messages.filter(message => message.noticeKind === 'compaction').length, 1,
    'the same live event identity dedupes');
});

test('reasoning segments fold into thoughts and unfinished reasoning is interrupted by action or terminal', () => {
  const history = [
    { event: { type: 'reasoning_started' } },
    { event: { type: 'reasoning_delta', delta: 'plan A' } },
    { event: { type: 'reasoning_completed', elapsed_ms: 500 } },
    { event: { type: 'reasoning_started' } },
    { event: { type: 'reasoning_delta', delta: 'partial B' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'answer' } },
    { event: { type: 'turn_answered' } },
    { event: { type: 'reasoning_started' } },
    { event: { type: 'reasoning_delta', delta: 'dangling' } },
    { event: { type: 'turn_cancelled', reason: 'stopped' } },
  ];
  const state = projectSnapshot(snapshotFor('s', 'reasoning replay', history), history);
  assert.equal(state.reasoning, '');
  assert.equal(state.thoughts.length, 3);
  assert.equal(state.thoughts[0].text, 'plan A');
  assert.equal(state.thoughts[0].elapsedMs, 500);
  assert.equal(state.thoughts[0].anchor, null);
  assert.equal(state.thoughts[1].text, 'partial B');
  assert.equal(state.thoughts[1].interrupted, true);
  assert.equal(state.thoughts[1].elapsedMs, 0);
  assert.equal(state.thoughts[1].anchor, 'a1');
  assert.equal(state.thoughts[2].text, 'dangling');
  assert.equal(state.thoughts[2].interrupted, true);
  assert.ok(state.thoughts[2].id.startsWith('th-interrupted-'));
  assert.equal(state.turnTerminals.length, 2);
  assert.equal(state.turnTerminals[1].status, 'cancelled');
  assert.equal(state.turnTerminals[1].detail, 'stopped');
  assert.equal(state.lastTerminal, 'cancelled');
});

test('terminal status and committed answer match the presentation projection for every terminal event', () => {
  for (const answered of [true, false]) {
    const history = [
      { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'question' } } },
      ...(answered ? [
        { event: { type: 'assistant_message_started', message_id: 'a1' } },
        { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'the answer' } },
        { event: { type: 'assistant_message_completed', message_id: 'a1' } },
      ] : []),
    ];
    const base = projectSnapshot(snapshotFor('s', 'terminal parity', history), history);
    for (const type of terminalEvents) {
      const event = {
        type,
        ...(type === 'turn_completed_partially_unverified' ? { requirements: ['first check', 'second check'] } : {}),
      };
      const expectedStatus = turnTerminalFromEvent(type, base.messages, base.tools, null);
      const expectedAnswer = turnAllowsAnswer(expectedStatus) ? committedFinalAnswer(base.messages, base.tools, null) : null;

      const live = applyEvent(base, event);
      assert.equal(live.lastTerminal, expectedStatus, `live ${type} status`);
      assert.equal(live.turnTerminals.at(-1).status, expectedStatus, `live ${type} receipt`);
      assert.equal(live.messages.find(message => message.role === 'assistant')?.final === true, expectedAnswer !== null, `live ${type} final flag`);

      const replayHistory = [...history, { event }];
      const replayed = projectSnapshot(snapshotFor('s2', 'terminal replay', replayHistory), replayHistory);
      assert.equal(replayed.turnTerminals[0].status, expectedStatus, `replay ${type} receipt`);
      assert.equal(replayed.lastTerminal, expectedStatus, `replay ${type} lastTerminal`);
      assert.equal(replayed.messages.find(message => message.role === 'assistant')?.final === true, expectedAnswer !== null, `replay ${type} final flag`);
    }
  }
});

test('replayed transcript, tools and thoughts equal the public immutable applyEvent oracle', () => {
  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'first' } }, turn_start: true, turn_elapsed_ms: 1200, at: DATE },
    { event: { type: 'tool_call_started', id: 't1', name: 'read', arguments: '{"path":"a.ts"}' } },
    { event: { type: 'tool_call_completed', id: 't1', ok: true, preview: 'ok' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'done' } },
    { event: { type: 'assistant_message_completed', message_id: 'a1' } },
    { event: { type: 'turn_answered' }, turn_elapsed_ms: 1300 },
    { event: { type: 'user_message_added', message: { id: 'u2', role: 'user', text: 'second' } }, turn_start: true, at: DATE },
    { event: { type: 'tool_call_started', id: 't1', name: 'read', arguments: '{"path":"b.ts"}' } },
    { event: { type: 'tool_call_started', id: 't1', name: 'write', arguments: '{"path":"b.ts"}' } },
    { event: { type: 'tool_call_completed', id: 't1', ok: false, preview: 'failed' } },
    { event: { type: 'tool_call_output', id: 't1', chunk: 'ignored after completion' } },
    { event: { type: 'tool_task_outcome', id: 't1', outcome: 'cancelled' } },
    { event: { type: 'assistant_message_started', message_id: 'a2' } },
    { event: { type: 'assistant_text_delta', message_id: 'a2', delta: 'second done' } },
    { event: { type: 'assistant_attempt_reset', message_id: 'a2' } },
    { event: { type: 'assistant_message_started', message_id: 'a2' } },
    { event: { type: 'assistant_text_delta', message_id: 'a2', delta: 'retry done' } },
    { event: { type: 'goal_recap_created', recap: { checkpoint_id: 'c1', display_summary: '回顾' } } },
    { event: { type: 'goal_recap_created', recap: { checkpoint_id: 'c1', display_summary: '回顾' } } },
    { event: { type: 'context_compacted', from: 5, to: 2 } },
    { event: { type: 'context_compacted', from: 5, to: 2 } },
    { event: { type: 'reasoning_started' } },
    { event: { type: 'reasoning_delta', delta: 'thought' } },
    { event: { type: 'reasoning_completed', elapsed_ms: 300 } },
    { event: { type: 'turn_failed', failure: { summary: 'boom', detail: 'trace' } } },
  ];
  const snapshot = snapshotFor('s', 'oracle replay', history);
  const projected = projectSnapshot(snapshot, history);
  const oracle = replayWithPublicApply(snapshot, history);

  assert.deepEqual(projected.messages, oracle.messages);
  assert.deepEqual(projected.tools, oracle.tools);
  assert.deepEqual(projected.thoughts, oracle.thoughts);
  assert.deepEqual(projected.turnErrors, oracle.turnErrors);
  assert.equal(projected.streamingMessageId, oracle.streamingMessageId);
  assert.equal(projected.turnTerminals.length, oracle.turnTerminals.length);
  for (const [index, terminal] of projected.turnTerminals.entries()) {
    const reference = oracle.turnTerminals[index];
    assert.equal(terminal.seq, reference.seq);
    assert.equal(terminal.eventType, reference.eventType);
    assert.equal(terminal.status, reference.status);
    assert.equal(terminal.detail, reference.detail);
    assert.equal(terminal.at, null);
    assert.equal(terminal.endedHm, null);
  }
  const historyTerminals = history.filter(entry => terminalEvents.has((entry.event ?? entry).type));
  assert.deepEqual(
    projected.turnTerminals.map(row => row.elapsedMs),
    historyTerminals.map(entry => Number.isFinite(entry.turn_elapsed_ms) ? entry.turn_elapsed_ms : null),
  );
  assert.equal(projected.lastTerminal, 'failed');
  assert.equal(projected.nextSeq, history.length);
});

test('replay does not mutate frozen input, returns fresh transcript rows, and live events continue after replay', () => {
  const recap = { checkpoint_id: 'c1', display_summary: '回顾' };
  const image = { sha256: 'b'.repeat(64), mime_type: 'image/png', width: 2, height: 2 };
  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'first' } }, turn_start: true, at: DATE },
    { event: { type: 'tool_call_started', id: 't1', name: 'read', arguments: '{"path":"a.ts"}' } },
    { event: { type: 'tool_call_images', id: 't1', images: [image] } },
    { event: { type: 'tool_call_completed', id: 't1', ok: true, preview: 'ok' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'done' } },
    { event: { type: 'goal_recap_created', recap } },
    { event: { type: 'turn_answered' } },
  ];
  const snapshot = {
    id: 's',
    messages: [],
    task_status: 'answered',
    pending_interactions: [],
    active_tools: [],
  };
  const inputSnapshot = structuredClone({ snapshot, history });
  deepFreeze(snapshot);
  deepFreeze(history);

  const projected = projectSnapshot(snapshot, history);
  assert.deepEqual({ snapshot, history }, inputSnapshot, 'frozen snapshot and history must stay untouched');

  // The projection owns its transcript rows: editing the result never writes
  // back into the durable record or the snapshot.
  const firstText = projected.messages[0].text;
  projected.messages[0].text = 'changed';
  assert.equal(history[0].event.message.text, firstText);
  projected.messages[0].text = firstText;

  const frozenProjection = structuredClone(projected);
  deepFreeze(projected);

  const liveUser = applyEvent(projected, { type: 'user_message_added', message: { id: 'live-u', role: 'user', text: 'live' } });
  assert.deepEqual(projected, frozenProjection, 'applying a live event must not mutate the previous state');
  assert.notEqual(liveUser.messages, projected.messages);
  assert.equal(liveUser.messages.at(-1).id, 'live-u');
  assert.equal(liveUser.messages.at(-1).seq, projected.nextSeq, 'a live message takes its sequence after the replay');

  const liveTool = applyEvent(liveUser, { type: 'tool_call_started', id: 'live-tool', name: 'read', arguments: '{}' });
  assert.equal(liveTool.tools.at(-1).id, 'live-tool');
  assert.equal(liveTool.tools.at(-1).seq, liveUser.nextSeq, 'a live tool takes its sequence after the replay');
  assert.equal(liveTool.tools.at(-1).anchor, 'live-u');
  assert.deepEqual(liveUser.tools, structuredClone(liveUser.tools));

  // The empty-history snapshot branch also clones its placeholder rows.
  const freshSnapshot = {
    id: 'fresh',
    messages: [{ id: 'ctx1', role: 'user', text: 'context row' }],
    task_status: 'idle',
    pending_interactions: [],
    active_tools: [],
  };
  deepFreeze(freshSnapshot);
  const fresh = projectSnapshot(freshSnapshot);
  fresh.messages[0].text = 'changed placeholder';
  assert.equal(freshSnapshot.messages[0].text, 'context row');
});

test('exported applyEvent keeps its two-argument contract so reduce cannot inject replay state', () => {
  // Both reduce runs apply the same events through applyEvent, whose turn
  // clock reads Date.now(). A fixed clock keeps that comparison about the
  // public two-argument contract rather than the wall-clock millisecond.
  const realNow = Date.now;
  const fixedNow = 1767000000000;
  Date.now = () => fixedNow;
  try {
    assert.equal(applyEvent.length, 2, 'applyEvent must not expose the private replay context as a parameter');
    const base = projectSnapshot({
      id: 'arity', messages: [], task_status: 'running', pending_interactions: [], active_tools: [],
    });
    const original = structuredClone(base);
    const events = [
      { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'hello' } },
      { type: 'assistant_message_started', message_id: 'a1' },
      { type: 'assistant_text_delta', message_id: 'a1', delta: 'hi' },
    ];
    deepFreeze(base);
    // Array.prototype.reduce passes (accumulator, element, index, array); the
    // three-argument export treated index 0/1 as a replay context and mutated
    // or crashed on the caller's immutable state.
    const reduced = events.reduce(applyEvent, base);
    const sequential = events.reduce((state, event) => applyEvent(state, event), base);
    assert.deepEqual(reduced, sequential);
    assert.deepEqual(base, original, 'reduce must not mutate the initial projection');
    assert.deepEqual(reduced.messages.map(message => message.id), ['u1', 'a1']);
    assert.equal(reduced.messages[1].text, 'hi');
    assert.equal(reduced.turnStartedAt, fixedNow, 'the turn clock still reads the injected clock');
    // An explicit third argument is ignored by the public two-argument function.
    const withExtra = applyEvent(base, events[0], { messageIndex: new Map(), toolIndex: new Map(), toolIds: new Set() });
    assert.deepEqual(base, original);
    assert.deepEqual(withExtra.messages.map(message => message.id), ['u1']);
    assert.notEqual(withExtra.messages, base.messages);
  } finally {
    Date.now = realNow;
  }
});

test('history replay skips local wall-clock receipts while live terminals keep them', () => {
  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'question' } }, turn_start: true, at: DATE },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'answer' } },
    { event: { type: 'turn_answered' }, turn_elapsed_ms: 4321 },
  ];
  const originalLocale = Date.prototype.toLocaleTimeString;
  let localeCalls = 0;
  Date.prototype.toLocaleTimeString = function (...args) {
    localeCalls += 1;
    return originalLocale.apply(this, args);
  };
  let projected;
  try {
    projected = projectSnapshot(snapshotFor('s', 'clock replay', history), history);
  } finally {
    Date.prototype.toLocaleTimeString = originalLocale;
  }
  assert.equal(localeCalls, 0, 'replay owns no local wall clock and must not format a time per historical turn');
  assert.equal(projected.turnTerminals.length, 1);
  assert.equal(projected.turnTerminals[0].status, 'answered');
  assert.equal(projected.turnTerminals[0].at, null, 'the discarded local start stamp is never synthesized in replay');
  assert.equal(projected.turnTerminals[0].endedHm, null, 'the discarded local end time is never synthesized in replay');
  assert.equal(projected.turnTerminals[0].elapsedMs, 4321, 'the runtime turn_elapsed_ms is preserved');
  assert.equal(projected.turnStartedAt, null);

  // A live terminal still records the local receipt from the injected clock.
  const realNow = Date.now;
  const fixedNow = 1767000000000;
  Date.now = () => fixedNow;
  try {
    let live = projectSnapshot(snapshotFor('live', 'live clock', []), []);
    live = applyEvent(live, { type: 'user_message_added', message: { id: 'u2', role: 'user', text: 'question' } });
    live = applyEvent(live, { type: 'turn_answered' });
    assert.equal(live.turnTerminals.length, 1);
    assert.equal(live.turnTerminals[0].at, fixedNow);
    assert.equal(typeof live.turnTerminals[0].endedHm, 'string');
    assert.ok(live.turnTerminals[0].endedHm.length > 0);
    assert.equal(live.turnTerminals[0].elapsedMs, 0);
  } finally {
    Date.now = realNow;
  }
});

test('public applyEvent copies the terminal receipt list instead of appending to the prior state', () => {
  let state = projectSnapshot(snapshotFor('s', 'copied receipts', []), []);
  state = applyEvent(state, { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'question' } });
  state = applyEvent(state, { type: 'turn_answered' });
  const priorArray = state.turnTerminals;
  const frozen = Object.freeze([...priorArray]);
  const priorState = { ...state, turnTerminals: frozen };
  const next = applyEvent(priorState, { type: 'turn_answered' });
  assert.notEqual(next.turnTerminals, frozen, 'public applyEvent must return a fresh receipt array');
  assert.equal(frozen.length, 1, 'the prior receipt array is never mutated');
  assert.equal(priorArray.length, 1);
  assert.equal(next.turnTerminals.length, 2);
  assert.equal(next.turnTerminals[0], frozen[0], 'existing receipts keep their identity');
});
