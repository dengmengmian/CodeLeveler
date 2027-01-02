// The Desktop conversation's information architecture, as one projection.
//
// `conversationItems` is the projection `renderer.mjs` paints. These tests
// drive the real state reducer (the same one the window uses) and assert the
// order, classification and fold facts the reader sees: narration stays where
// it arrived, execution groups are siblings collapsed by default, a completed
// Thought paints no row, and the turn receipt names the runtime's own terminal.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { applyEvent, mergeRestoredConversation, projectSnapshot } from '../src/state.mjs';
import { createLifecycleModule } from '../src/renderer-lifecycle.mjs';
import {
  confirmedChangeFiles, conversationItems, executionStatusLabel, executionView, receiptMarker,
  recapDetail, recapStopLabel, turnDelivery,
} from '../src/presentation.mjs';
import { projectTrajectory } from '../src/trajectory.mjs';

function state() {
  return projectSnapshot({ id: 's1', messages: [], task_status: 'idle' }, []);
}

function send(target, type, extra = {}) {
  return applyEvent(target, { type, ...extra });
}

function tool(target, id, name, { step = 1, args = '{}', effect = 'work', ok = true, preview = 'ok', patch = null, exit } = {}) {
  let next = send(target, 'tool_call_started', { id, name, arguments: args, model_step: step, answer_effect: effect });
  return send(next, 'tool_call_completed', {
    id, ok, preview, applied_diff: patch,
    ...(exit === undefined ? {} : { exit_code: exit }),
  });
}

function assistant(target, id, text) {
  let next = send(target, 'assistant_message_started', { message_id: id });
  next = send(next, 'assistant_text_delta', { message_id: id, delta: text });
  return send(next, 'assistant_message_completed', { message_id: id });
}

function kinds(items) { return items.map(item => item.kind); }

function executionItems(items) {
  return items.filter(item => item.kind === 'execution').map(item => item.execution);
}

test('incomplete verification is visible on the receipt without a warning', () => {
  let s = assistant(state(), 'm1', '已处理。');
  s = send(s, 'turn_completed_partially_unverified', { requirements: ['数据库连接目标'] });
  const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.label, '已完成 · 部分未验证');
  assert.equal(receipt.terminal.tone, 'muted');
  assert.equal(receipt.terminal.detail, '数据库连接目标');
});

test('pure chat is user, the answer, and its receipt — no execution card', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '你好' } });
  s = assistant(s, 'm1', '你好，我在。');
  s = send(s, 'turn_answered');
  const items = conversationItems(s);
  assert.deepEqual(kinds(items), ['user', 'final', 'turn_receipt']);
  assert.equal(items[1].text, '你好，我在。');
  assert.equal(items[1].streaming, false);
  assert.equal(items[2].terminal.status, 'answered');
  assert.equal(items[2].terminal.glyph, '✓');
  assert.equal(items[2].terminal.stats, undefined, 'turn statistics belong in Trajectory');
});

test('narration, execution and the final answer keep true arrival order', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '检查分支' } });
  s = assistant(s, 'm1', '我先检查远端引用和本地分支状态。');
  s = tool(s, 't1', 'run_command', { args: '{"cmd":"git fetch --all --prune"}', step: 1, preview: 'ok' });
  s = tool(s, 't2', 'run_command', { args: '{"cmd":"git status -sb"}', step: 1, preview: 'ok' });
  s = assistant(s, 'm2', '远端引用已经更新，我继续确认提交差异。');
  s = tool(s, 't3', 'run_command', { args: '{"cmd":"git log --oneline -5"}', step: 2, ok: false, preview: 'fatal: not a repository', exit: 128 });
  s = assistant(s, 'm3', '已定位问题，现在修改代码。');
  s = tool(s, 't4', 'apply_patch', {
    step: 3,
    patch: '--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1 +1 @@\n-a\n+b\n',
  });
  s = assistant(s, 'm4', '改好了。');
  s = send(s, 'turn_answered');
  const items = conversationItems(s);
  assert.deepEqual(kinds(items), [
    'user', 'narration', 'execution',
    'narration', 'execution', 'narration', 'execution',
    'final', 'turn_receipt',
  ]);
  assert.equal(items[1].text, '我先检查远端引用和本地分支状态。');
  assert.equal(items[3].text, '远端引用已经更新，我继续确认提交差异。');
  assert.equal(items[5].text, '已定位问题，现在修改代码。');
  assert.equal(items[7].text, '改好了。');
  assert.equal(items[2].execution.variant, 'tools');
  assert.equal(items[2].execution.label, '执行了命令');
  assert.equal(items[4].execution.failure, '失败');
  assert.equal(s.tools.find(t => t.id === 't3').preview, 'fatal: not a repository');
  assert.equal(items[6].execution.variant, 'edit');
  assert.deepEqual(items[6].execution.files.map(file => file.path), ['src/a.rs', 'src/b.rs']);
  assert.equal(items[6].execution.added, 2);
  assert.equal(items[6].execution.removed, 2);
  assert.equal(items[6].execution.label, '修改 2 个文件 · +2 / -2');
});

test('consecutive exploration collapses into one reversible receipt, collapsed by default', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '看一下' } });
  for (const [index, name] of [['read_file'], ['grep'], ['glob']].entries()) {
    s = tool(s, `t${index}`, name[0], { step: 1, effect: 'bookkeeping', args: JSON.stringify({ path: `src/${index}.rs`, pattern: 'x' }) });
  }
  s = send(s, 'turn_completed');
  const [execution] = executionItems(conversationItems(s));
  assert.equal(execution.variant, 'exploration');
  assert.equal(execution.label, '读取 2 次 · 搜索 1 次');
  assert.equal(execution.collapsed, true);
  assert.deepEqual(execution.toolIds, ['t0', 't1', 't2']);
});

test('a failed explorer is not aggregated into a success receipt; its failure stays visible', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '看一下' } });
  s = tool(s, 't1', 'read_file', { step: 1, effect: 'bookkeeping', args: '{"path":"a"}' });
  s = tool(s, 't2', 'grep', { step: 1, effect: 'bookkeeping', args: '{"pattern":"x"}', ok: false, preview: 'error: no such directory' });
  s = send(s, 'turn_completed');
  const [execution] = executionItems(conversationItems(s));
  assert.equal(execution.variant, 'tools');
  assert.equal(execution.failed, 1);
  assert.equal(execution.failure, '失败');
  assert.equal(s.tools.find(t => t.id === 't2').preview, 'error: no such directory');
  assert.equal(executionStatusLabel(execution), '1 项失败');
});

test('different model steps stay different rounds even when both are exploration', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '找' } });
  s = tool(s, 't1', 'read_file', { step: 1, effect: 'bookkeeping', args: '{"path":"a"}' });
  s = tool(s, 't2', 'read_file', { step: 2, effect: 'bookkeeping', args: '{"path":"b"}' });
  s = send(s, 'turn_completed');
  const [execution] = executionItems(conversationItems(s));
  assert.deepEqual(execution.rounds, [1, 2], 'both real model steps remain on the receipt');
  assert.deepEqual(execution.toolIds, ['t1', 't2'], 'the members keep arrival order');
});

test('a confirmed edit shares its round with another call but still owns the summary', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '改并确认' } });
  s = send(s, 'tool_call_started', { id: 'e1', name: 'apply_patch', arguments: '{}', model_step: 1, answer_effect: 'work' });
  s = send(s, 'tool_call_completed', { id: 'e1', ok: true, preview: 'applied', applied_diff: '--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-a\n+b\n' });
  s = tool(s, 'r1', 'read_file', { step: 1, effect: 'bookkeeping', args: '{"path":"src/a.ts"}' });
  s = send(s, 'turn_completed');
  const [execution] = executionItems(conversationItems(s));
  assert.equal(execution.variant, 'edit');
  assert.equal(execution.label, '修改 1 个文件 · +1 / -1 · 另有 1 项');
  assert.deepEqual(execution.editTools, ['e1']);
  assert.deepEqual(execution.toolIds, ['e1', 'r1'], 'the other call is still on the same real round');
});

test('a single command is its own row, not an "executed 1 item" parent', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '查' } });
  s = tool(s, 't1', 'run_command', { args: '{"cmd":"git status"}' });
  s = send(s, 'turn_completed');
  const [execution] = executionItems(conversationItems(s));
  assert.equal(execution.variant, 'tool');
  assert.equal(execution.toolIds.length, 1);
  assert.equal(execution.label, '运行命令');
  assert.equal(executionStatusLabel(execution), '');
});

test('a group keeps its stable identity while its members update', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '跑' } });
  s = tool(s, 't1', 'run_command', { args: '{"cmd":"a"}', step: 1 });
  const two = tool(s, 't2', 'run_command', { args: '{"cmd":"b"}', step: 1 });
  const [before] = executionItems(conversationItems(s));
  const [after] = executionItems(conversationItems(two));
  assert.equal(before.id, after.id, 'the first member owns the group identity');
  assert.equal(after.toolIds.length, 2);
});

test('streaming Thought is live; a completed Thought paints no conversation row', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '想' } });
  s = send(s, 'reasoning_started');
  s = send(s, 'reasoning_delta', { delta: '先看入口。' });
  let items = conversationItems(s);
  assert.equal(items.at(-1).kind, 'live_thought');
  assert.equal(items.at(-1).text, '先看入口。');
  s = send(s, 'reasoning_completed', { elapsed_ms: 1600 });
  items = conversationItems(s);
  assert.equal(items.some(item => item.kind === 'live_thought'), false);
  const thought = items.find(item => item.kind === 'thought');
  assert.ok(thought, 'the semantic Thought is retained');
  assert.equal(thought.visible, false, 'the settled Thought is not a conversation row');
  assert.equal(thought.thought.body, '先看入口。');
});

test('an interrupted Thought is kept and never presented as completed analysis', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '想' } });
  s = send(s, 'reasoning_started');
  s = send(s, 'reasoning_delta', { delta: '半句' });
  s = send(s, 'tool_call_started', { id: 't1', name: 'read_file', arguments: '{}', model_step: 1, answer_effect: 'bookkeeping' });
  const thought = conversationItems(s).find(item => item.kind === 'thought');
  assert.ok(thought, 'the interrupted segment survives the action');
  assert.equal(thought.thought.interrupted, true);
  assert.equal(thought.visible, false);
});

test('a terminal turn without an answer reads no_final_answer, never a green completion', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '跑' } });
  s = tool(s, 't1', 'run_command', { args: '{"cmd":"true"}' });
  s = send(s, 'turn_completed');
  const items = conversationItems(s);
  const receipt = items.find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.status, 'no_final_answer');
  assert.equal(receipt.terminal.tone, 'warning');
  assert.equal(items.some(item => item.kind === 'final'), false);
  assert.deepEqual(receiptMarker('answered'), { glyph: '✓', label: '回答结束', tone: 'success' });
});

test('a cancelled or failed turn keeps its own status word', () => {
  let cancelled = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '停' } });
  const stopped = send(cancelled, 'turn_cancelled');
  assert.equal(conversationItems(stopped).at(-1).terminal.status, 'interrupted');
  const lost = send(cancelled, 'turn_interrupted');
  assert.match(conversationItems(lost).at(-1).terminal.detail, /运行进程/);
  cancelled = send(cancelled, 'task_cancelled');
  assert.equal(conversationItems(cancelled).at(-1).terminal.status, 'cancelled');

  let failed = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '坏' } });
  failed = send(failed, 'turn_failed', { error: 'provider down' });
  const receipt = conversationItems(failed).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.status, 'failed');
  assert.equal(receipt.terminal.hidden, true, 'the receipt metadata must not repeat the inline failure');
  assert.equal(receipt.terminal.detail, null, 'the turn error already presents the reason');
  assert.equal(conversationItems(failed).find(item => item.kind === 'turn_error').error.text, 'provider down');
});

test('an approval request is attached to the group that is waiting, once', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '写' } });
  s = send(s, 'tool_call_started', { id: 't1', name: 'apply_patch', arguments: '{}', model_step: 1, answer_effect: 'work' });
  s = send(s, 'approval_requested', { request: { id: 'a1', call_id: 't1', tool: 'apply_patch', summary: 'write' } });
  let [execution] = executionItems(conversationItems(s));
  assert.equal(execution.waiting, true);
  assert.equal(executionStatusLabel(execution), '等待审批');
  assert.equal(JSON.stringify(conversationItems(s)).includes('a1'), false, 'the approval is not duplicated into the transcript');
  s = send(s, 'approval_resolved', { id: 'a1' });
  [execution] = executionItems(conversationItems(s));
  assert.equal(execution.waiting, false);
  // A waiting call in a multi-call group keeps the state on the collapsed
  // summary, where the single decision card cannot be missed.
  const rows = [
    { id: 'x1', name: 'run_command', status: 'running', modelStep: 1, preview: '', seq: 1 },
    { id: 'x2', name: 'run_command', status: 'success', modelStep: 1, preview: 'ok', seq: 2 },
  ];
  const view = executionView({ kind: 'round', round: { modelStep: 1, tools: rows, status: 'running', allOk: false, batches: [] } }, rows, new Set(['x1']));
  assert.equal(view.waiting, true);
  assert.equal(executionStatusLabel(view), '等待审批');
});

test('a mixed live group names the operation and keeps every outcome visible', () => {
  const tools = [
    { id: 'live-read', name: 'read_file', arguments: '{"path":"src/active.rs"}', status: 'running' },
    { id: 'bad', name: 'bash', status: 'failed' },
    { id: 'stopped', name: 'bash', status: 'cancelled' },
    { id: 'uncertain', name: 'bash', status: 'unknown' },
    { id: 'live-other', name: 'read_file', status: 'running' },
  ];
  const view = executionView({ kind: 'round', round: { tools } }, tools, new Set());
  assert.equal(view.label, '正在读取');
  assert.equal(view.liveAction, 'src/active.rs');
  assert.equal(view.liveToolId, 'live-read');
  assert.equal(executionStatusLabel(view), '2 项运行中 · 1 项失败 · 1 项已停止 · 1 项结果未知');
});

test('unscoped command progress can attach only to a unique running command', async () => {
  const { commandProgressToolId } = await import('../src/presentation.mjs');
  const tools = [
    { id: 'read', name: 'read_file', status: 'running' },
    { id: 'command', name: 'command', arguments: '{"command":" sleep 2 "}', status: 'running' },
    { id: 'completed', name: 'command', status: 'success' },
  ];
  assert.equal(commandProgressToolId(tools, new Set(), 'sleep 2'), 'command');
  assert.equal(commandProgressToolId(tools, new Set(), 'sleep 3'), null);
  assert.equal(commandProgressToolId(tools, new Set(['command']), 'sleep 2'), null);
  assert.equal(commandProgressToolId([...tools, { id: 'other-command', name: 'bash', status: 'running' }], new Set(), 'sleep 2'), null);
});

test('process notices stay out of the conversation while compaction summaries remain', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '真的问题' } });
  s = send(s, 'user_message_added', { message: { id: 'n1', role: 'user', kind: 'runtime_notice', text: '子任务已结束' } });
  s = send(s, 'assistant_message_started', { message_id: 'm1' });
  s = send(s, 'assistant_text_delta', { message_id: 'm1', delta: '答' });
  s = send(s, 'turn_answered');
  let items = conversationItems(s);
  assert.deepEqual(kinds(items), ['user', 'final', 'turn_receipt']);
  assert.equal(s.messages.find(message => message.id === 'n1').kind, 'runtime_notice');

  let compacted = send(state(), 'user_message_added', { message: { id: 'u2', role: 'user', text: '之前聊过' }, seq: 0 });
  compacted.messages.push({ id: 'c1', role: 'user', kind: 'compaction_summary', text: '摘要正文', seq: 1 });
  compacted.messages.push({ id: 'm2', role: 'assistant', text: '答', seq: 2 });
  compacted = send(compacted, 'turn_answered', { seq: 3 });
  items = conversationItems(compacted);
  assert.deepEqual(kinds(items), ['user', 'summary', 'final', 'turn_receipt']);
  assert.equal(items[1].text, '摘要正文');
});

test('live and replay preserve one goal recap without reinserting progress or blocked detail', () => {
  const snapshot = { id: 's1', messages: [], task_status: 'idle' };
  const events = [
    { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'goal' } },
    { type: 'context_compacted', from: 100, to: 40 },
    { type: 'goal_recap_created', recap: { checkpoint_id: 'c1', display_summary: 'First stage done' } },
    { type: 'turn_blocked', reason: 'A long explanation belongs in Trajectory' },
  ];
  const history = events.map(event => ({ event }));
  const restored = projectSnapshot(snapshot, history);
  const live = events.reduce(applyEvent, projectSnapshot(snapshot));
  for (const projected of [live, restored, mergeRestoredConversation(restored, live)]) {
    const items = conversationItems(projected);
    assert.deepEqual(kinds(items), ['user', 'compaction', 'notice', 'turn_receipt']);
    assert.equal(items[1].text, '上下文已压缩 100 → 40 条');
    assert.equal(items[1].label, '上下文压缩');
    assert.equal(items[1].message.noticeKind, 'compaction');
    assert.equal(items[2].message.noticeKind, 'goal_recap');
    assert.equal(items[2].text, 'First stage done');
    // The full projection travels with the row, not just the summary: a
    // renderer that only saw the text could not show the recap's own facts.
    assert.equal(items[2].message.recap.checkpoint_id, 'c1');
    assert.equal(items[3].terminal.status, 'blocked');
    assert.equal(items[3].terminal.detail, null);
  }
});

test('a reopened snapshot restores durable goal recaps with the new detail fields', () => {
  const snapshot = {
    id: 's1', messages: [], task_status: 'idle',
    recaps: [{
      checkpoint_id: 'c1',
      display_summary: '第一阶段完成',
      completed_steps: ['调研现状', '实现接口'],
      stop_outcome: 'incomplete',
      stop_detail: 'no-progress streak; model steps that only repeated refused calls short-circuited',
      created_at: '2026-12-01T00:00:00Z',
    }],
  };
  // No history: the snapshot is all a reopened client has. The recap must not
  // disappear just because history replay did not carry a runtime projection.
  const projected = projectSnapshot(snapshot, []);
  const items = conversationItems(projected);
  const notice = items.find(item => item.kind === 'notice');
  assert.ok(notice, 'the durable recap is a visible notice');
  assert.equal(notice.message.recap.checkpoint_id, 'c1');
  const detail = recapDetail(notice.message.recap);
  assert.deepEqual(detail.steps, ['调研现状', '实现接口']);
  assert.equal(detail.stop, '本轮未完成');

  // A model-step ceiling is a resource stop, not a machine sentence.
  assert.equal(
    recapStopLabel('model_step_ceiling=1; mechanical safety breaker, not a task budget', 'turn_limit_reached'),
    '预算用尽',
  );
  // Unstructured detail is data, not a trigger for phrase-based labels.
  assert.equal(recapStopLabel('budget_exhausted dimension=model_tokens', 'incomplete'), '本轮未完成');
  assert.equal(recapStopLabel('', 'turn_limit_reached'), '预算用尽');

  // Old protocol data (summary only) still renders as the plain notice.
  const legacy = projectSnapshot({ id: 's1', messages: [], task_status: 'idle', recaps: [{ checkpoint_id: 'c0', display_summary: '旧版回顾' }] }, []);
  const legacyNotice = conversationItems(legacy).find(item => item.kind === 'notice');
  assert.deepEqual(recapDetail(legacyNotice.message.recap), { steps: [], stop: '' });
});

test('the runtime compaction prefix marks a replacement message, not a user turn', () => {
  const summary = { id: 'c1', role: 'user', text: '对话摘要（已压缩历史）：前面聊过解析器。', seq: 0 };
  const items = conversationItems({ messages: [summary], tools: [], turnTerminals: [] });
  assert.deepEqual(kinds(items), ['summary']);
  assert.equal(items[0].text, '前面聊过解析器。');
});

test('runtime compaction markers project counts, summary and time even for equal counts', () => {
  const history = [
    { event: { type: 'context_compacted', from: 5, to: 2, id: 'c1', summary: '摘要一' }, at: '2026-12-30T01:00:00Z' },
    { event: { type: 'context_compacted', from: 5, to: 2, id: 'c2', summary: '摘要二' }, at: '2026-12-30T02:00:00Z' },
  ];
  const items = conversationItems(projectSnapshot({ id: 's', messages: [], task_status: 'idle' }, history));
  const markers = items.filter(item => item.kind === 'compaction');
  assert.equal(markers.length, 2);
  assert.deepEqual(markers.map(item => item.text), ['上下文已压缩 5 → 2 条', '上下文已压缩 5 → 2 条']);
  assert.deepEqual(markers.map(item => item.from), [5, 5]);
  assert.deepEqual(markers.map(item => item.to), [2, 2]);
  assert.deepEqual(markers.map(item => item.summary), ['摘要一', '摘要二']);
  assert.deepEqual(markers.map(item => item.time), ['2026-12-30T01:00:00.000Z', '2026-12-30T02:00:00.000Z']);
  assert.ok(markers.every(item => item.label === '上下文压缩'));
});

test('multiple historical turns never bleed work, files or receipts into each other', () => {
  const history = [
    { turn_elapsed_ms: 0, turn_start: true, event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '第一轮' } } },
    { turn_elapsed_ms: 100, turn_start: false, event: { type: 'assistant_message_started', message_id: 'm1' } },
    { turn_elapsed_ms: 110, turn_start: false, event: { type: 'assistant_text_delta', message_id: 'm1', delta: '第一答' } },
    { turn_elapsed_ms: 120, turn_start: false, event: { type: 'assistant_message_completed', message_id: 'm1' } },
    { turn_elapsed_ms: 3300, turn_start: false, event: { type: 'turn_answered' } },
    { turn_elapsed_ms: 0, turn_start: true, event: { type: 'user_message_added', message: { id: 'u2', role: 'user', text: '第二轮' } } },
    { turn_elapsed_ms: 40, turn_start: false, event: { type: 'tool_call_started', id: 'e1', name: 'apply_patch', arguments: '{}', model_step: 1, answer_effect: 'work' } },
    { turn_elapsed_ms: 50, turn_start: false, event: { type: 'tool_call_completed', id: 'e1', ok: true, preview: 'applied', applied_diff: '--- a/two.md\n+++ b/two.md\n@@ -1 +1 @@\n-a\n+b\n' } },
    { turn_elapsed_ms: 90, turn_start: false, event: { type: 'assistant_message_started', message_id: 'm2' } },
    { turn_elapsed_ms: 100, turn_start: false, event: { type: 'assistant_text_delta', message_id: 'm2', delta: '第二答' } },
    { turn_elapsed_ms: 2000, turn_start: false, event: { type: 'turn_answered' } },
  ];
  const s = projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, history);
  const items = conversationItems(s);
  assert.deepEqual(kinds(items), [
    'user', 'final', 'turn_receipt',
    'user', 'execution', 'final', 'turn_receipt',
  ]);
  assert.deepEqual(items[4].execution.files.map(file => file.path), ['two.md']);
  assert.equal(items.filter(item => item.kind === 'final').length, 2);
  assert.equal(items.filter(item => item.kind === 'turn_receipt').length, 2);
  const terminals = projectTrajectory(history).records.filter(record => record.kind === 'terminal');
  assert.deepEqual(terminals.map(record => record.durationMs), [3300, 2000], 'Trajectory uses the durable turn elapsed');
});

test('confirmed change files and the workspace snapshot are different facts', () => {
  const tools = [
    { id: 't1', status: 'success', appliedDiff: '--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-a\n+b\n' },
    { id: 't2', status: 'success', appliedDiff: '--- a/src/b.ts\n+++ b/src/b.ts\n@@ -1 +1 @@\n-a\n+b\n' },
  ];
  assert.deepEqual(confirmedChangeFiles(['t1'], tools).map(file => file.path), ['src/a.ts']);
  // A workspace diff is a different object: present only when it was read, and
  // never substituted for the call's own confirmed history.
  assert.deepEqual(confirmedChangeFiles(['t1'], tools.map(tool => ({ ...tool, appliedDiff: null }))), []);
});

test('a history replay keeps live events that arrived while the query was in flight', () => {
  // The durable log ends at the first turn. The live state already contains
  // the next prompt and its wait for approval; replaying history must neither
  // drop those facts nor duplicate the first turn.
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, [
    { turn_elapsed_ms: 0, turn_start: true, event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '第一轮' } } },
    { turn_elapsed_ms: 100, turn_start: false, event: { type: 'tool_call_started', id: 't1', name: 'run_command', arguments: '{}', model_step: 1, answer_effect: 'work' } },
    { turn_elapsed_ms: 200, turn_start: false, event: { type: 'tool_call_completed', id: 't1', ok: true, preview: 'ok' } },
    { turn_elapsed_ms: 300, turn_start: false, event: { type: 'assistant_message_started', message_id: 'm1' } },
    { turn_elapsed_ms: 310, turn_start: false, event: { type: 'assistant_text_delta', message_id: 'm1', delta: '第一答' } },
    { turn_elapsed_ms: 400, turn_start: false, event: { type: 'turn_answered' } },
  ]);
  let live = send(replayed, 'user_message_added', { message: { id: 'u2', role: 'user', text: '第二轮' } });
  live = send(live, 'tool_call_started', { id: 'w1', name: 'write_file', arguments: '{}', model_step: 1, answer_effect: 'work' });
  live = send(live, 'approval_requested', { request: { id: 'a1', call_id: 'w1', tool: 'write_file', summary: '写' } });
  const lastDurable = Math.max(...replayed.messages.map(message => message.seq), ...replayed.tools.map(tool => tool.seq));
  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(merged.messages.map(message => message.id), ['u1', 'm1', 'u2']);
  assert.deepEqual(merged.tools.map(tool => tool.id), ['t1', 'w1']);
  assert.equal(merged.messages.filter(message => message.id === 'u1').length, 1, 'the replay duplicated the user line');
  assert.ok(merged.messages.find(message => message.id === 'u2').seq > lastDurable, 'the live turn starts after the durable log');
  assert.ok(merged.nextSeq > 3);
  const items = conversationItems(merged);
  assert.ok(items.some(item => item.kind === 'user' && item.message.id === 'u2'), 'the live prompt disappeared behind the replay');
  assert.ok(items.some(item => item.kind === 'execution' && item.execution.waiting), 'the waiting approval disappeared behind the replay');
});

test('a replay that regenerated user message ids does not duplicate the user line', () => {
  // The durable history projection creates a fresh MessageId for every user
  // fact, so id equality cannot identify the same line across a replay.
  const live = {
    ...projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, []),
    messages: [
      { id: 'live-u1', role: 'user', text: '同一个问题', seq: 0, live: true },
      { id: 'live-u2', role: 'user', text: '同一个问题', seq: 1, live: true },
    ],
    nextSeq: 2,
  };
  const replayed = {
    ...projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, []),
    messages: [
      { id: 'replay-u1', role: 'user', text: '同一个问题', seq: 0 },
      { id: 'replay-u2', role: 'user', text: '同一个问题', seq: 1 },
    ],
    nextSeq: 2,
  };
  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(merged.messages.map(message => message.id), ['replay-u1', 'replay-u2'], 'the same prompt was appended again');
  assert.equal(merged.messages.length, 2);
});

test('an interrupted partial and its resumed answer are not duplicated after a replay', () => {
  // The runtime's history projection re-creates user ids and appends an
  // interruption note to the interrupted partial. Live rows from the same
  // turn therefore have neither the same id nor exactly the same text; the
  // merge must still recognize them as the same two messages.
  const interrupted = '答案一\n\n[Response interrupted before completion. This is incomplete output.]';
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, [
    { turn_elapsed_ms: 0, turn_start: true, event: { type: 'user_message_added', message: { id: 'replay-u1', role: 'user', text: '问题一' } } },
    { turn_elapsed_ms: 50, turn_start: false, event: { type: 'assistant_message_started', message_id: 's-partial-1' } },
    { turn_elapsed_ms: 60, turn_start: false, event: { type: 'assistant_text_delta', message_id: 's-partial-1', delta: interrupted } },
    { turn_elapsed_ms: 70, turn_start: false, event: { type: 'assistant_message_completed', message_id: 's-partial-1' } },
    { turn_elapsed_ms: 80, turn_start: false, event: { type: 'turn_cancelled' } },
    { turn_elapsed_ms: 90, turn_start: true, event: { type: 'user_message_added', message: { id: 'replay-u2', role: 'user', text: '问题二' } } },
    { turn_elapsed_ms: 100, turn_start: false, event: { type: 'assistant_message_started', message_id: 'replay-m2' } },
    { turn_elapsed_ms: 110, turn_start: false, event: { type: 'assistant_text_delta', message_id: 'replay-m2', delta: '答案二' } },
    { turn_elapsed_ms: 120, turn_start: false, event: { type: 'assistant_message_completed', message_id: 'replay-m2' } },
    { turn_elapsed_ms: 130, turn_start: false, event: { type: 'turn_answered' } },
  ]);
  const live = {
    ...projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, []),
    messages: [
      { id: 'live-u1', role: 'user', text: '问题一', seq: 0, live: true },
      { id: 'live-held', role: 'assistant', text: '答案一', final: true, seq: 1, live: true },
      { id: 'live-u2', role: 'user', text: '问题二', seq: 2, live: true },
      { id: 'live-resumed', role: 'assistant', text: '答案二', final: true, seq: 3, live: true },
    ],
    nextSeq: 4,
  };
  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(merged.messages.map(message => message.text), ['问题一', interrupted, '问题二', '答案二']);
  assert.equal(merged.messages.length, 4, 'the replay duplicated the interrupted turn');
  assert.deepEqual(merged.messages.map(message => message.id), ['replay-u1', 's-partial-1', 'replay-u2', 'replay-m2']);
});

test('a live coordination notice omitted from history does not duplicate the following answer', () => {
  let live = send(state(), 'user_message_added', { message: { id: 'notice', role: 'user', kind: 'runtime_notice', text: 'Worker result' } });
  live = assistant(live, 'live', 'Reviewed');
  live = send(live, 'turn_answered');
  live = send(live, 'user_message_added', { message: { id: 'next', role: 'user', text: 'Worker result' } });
  const replay = projectSnapshot({ id: 's1', messages: [] }, [
    { event: { type: 'assistant_message_started', message_id: 'persisted' } },
    { event: { type: 'assistant_text_delta', message_id: 'persisted', delta: 'Reviewed' } },
    { event: { type: 'turn_answered' } },
  ]);
  const items = conversationItems(mergeRestoredConversation(replay, live));
  assert.deepEqual(items.filter(i => i.kind === 'final' || i.kind === 'narration').map(i => i.text), ['Reviewed']);
  assert.deepEqual(items.filter(i => i.kind === 'user').map(i => i.message.id), ['next']);
});

test('a terminal refresh before the first history response keeps the answer after its tools', async () => {
  const user = { id: 'u', role: 'user', text: '核对项目名称' };
  const answer = '已收到子智能体的结果。';
  const events = [
    { type: 'user_message_added', message: user },
    { type: 'tool_call_started', id: 'enable', name: 'capability', model_step: 1, arguments: '{}', answer_effect: 'work' },
    { type: 'tool_call_completed', id: 'enable', ok: true, preview: 'ok' },
    { type: 'tool_call_started', id: 'child', name: 'spawn_agent', model_step: 2, arguments: '{}', answer_effect: 'work' },
    { type: 'tool_call_completed', id: 'child', ok: true, preview: 'ok' },
    { type: 'assistant_message_started', message_id: 'a' },
    { type: 'assistant_text_delta', message_id: 'a', delta: answer },
    { type: 'assistant_message_completed', message_id: 'a' },
    { type: 'delivery_committed', text: answer },
    { type: 'turn_answered' },
  ];
  const live = events.reduce(applyEvent, state());
  const snapshot = { id: 's1', task_status: 'answered', last_sequence: 10, messages: [
    { ...user, id: 'snapshot-u' }, { id: 'snapshot-a', role: 'assistant', text: answer },
  ] };
  const deps = {
    current: { ...live, approvals: [{ id: 'old' }] }, history: [], historyLoaded: true, lastEventSeq: 10,
    api: { snapshot: async () => snapshot }, staleSequence: seq => seq < deps.lastEventSeq,
    reconcileUserShellTabs() {}, setStateSyncing() {}, render() {},
  };
  const lifecycle = createLifecycleModule(deps);
  assert.equal(await lifecycle.refreshSnapshot(), false);
  const interim = deps.current;
  assert.deepEqual(interim.approvals, []);
  const history = events.map((event, i) => ({ event, turn_start: i === 0, turn_elapsed_ms: i * 100 }));
  const restored = mergeRestoredConversation(projectSnapshot(snapshot, history), interim);
  for (const view of [live, interim, restored]) {
    const parts = conversationItems(view);
    assert.deepEqual(kinds(parts), ['user', 'execution', 'execution', 'final', 'turn_receipt']);
    assert.equal(parts.at(-2).text, answer);
    assert.equal(parts.at(-1).terminal.status, 'answered');
  }
  assert.equal(restored.turnTerminals[0].elapsedMs, 900);

  const next = send(live, 'user_message_added', { message: { id: 'next', role: 'user', text: '再查一次' } });
  deps.current = next;
  snapshot.last_sequence = 9;
  snapshot.pending_interactions = [{ type: 'approval', request: { id: 'new' } }];
  await lifecycle.refreshSnapshot();
  assert.equal(deps.current, next);
  snapshot.last_sequence = 11;
  snapshot.task_status = 'waiting_user';
  await lifecycle.refreshSnapshot();
  const waiting = deps.current;
  assert.deepEqual(waiting.approvals, [{ id: 'new' }]);
  assert.equal(waiting.status, 'waiting_user');
  assert.deepEqual(kinds(conversationItems(waiting)), ['user', 'execution', 'execution', 'final', 'turn_receipt', 'user']);
  const unanswered = send(tool(next, 'retry', 'spawn_agent'), 'turn_answered');
  const refreshed = mergeRestoredConversation(projectSnapshot(snapshot, []), unanswered);
  assert.deepEqual(conversationItems(refreshed).filter(item => item.kind === 'turn_receipt').map(item => item.terminal.status),
    ['answered', 'no_final_answer']);
});

test('a context fallback still shows another client’s new messages or a longer reply', () => {
  const user = { id: 'u1', role: 'user', text: '第一问' };
  const first = assistant(tool(send(state(), 'user_message_added', { message: user }), 't1', 'spawn_agent'), 'a1', '第一答');
  const live = send(first, 'turn_answered');
  const fallback = messages => mergeRestoredConversation(projectSnapshot({
    id: 's1', last_sequence: 9, task_status: 'answered', messages,
  }, [], { awaitingHistory: false }), live);
  const remote = [
    { ...user, id: 'u2' }, { id: 'a2', role: 'assistant', text: '第一答' },
    { id: 'u3', role: 'user', text: '第二问' }, { id: 'a3', role: 'assistant', text: '第二答' },
  ];
  const extended = fallback(remote);
  assert.deepEqual(extended.messages.map(message => message.text), ['第一问', '第一答', '第二问', '第二答']);
  assert.ok(extended.messages[2].seq > extended.turnTerminals[0].seq);
  assert.ok(Number.isInteger(extended.nextSeq));
  assert.deepEqual(kinds(conversationItems(extended)).slice(0, 5), ['user', 'execution', 'final', 'turn_receipt', 'user']);
  for (const id of ['a1', 'a2']) {
    const longer = fallback([user, { id, role: 'assistant', text: '第一答补全' }]);
    assert.deepEqual(longer.messages.map(message => message.text), ['第一问', '第一答补全']);
    assert.deepEqual(kinds(conversationItems(longer)), ['user', 'execution', 'final', 'turn_receipt']);
  }
});

test('a snapshot active context is not promoted into the transcript once history exists', () => {
  const restored = projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, [
    { turn_elapsed_ms: 0, turn_start: true, event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '真正的问题' } } },
    { turn_elapsed_ms: 100, turn_start: false, event: { type: 'assistant_message_started', message_id: 'm1' } },
    { turn_elapsed_ms: 110, turn_start: false, event: { type: 'assistant_text_delta', message_id: 'm1', delta: '真正回答' } },
  ]);
  const placeholder = projectSnapshot({
    id: 's',
    task_status: 'answered',
    messages: [
      { id: 'snapshot-u', role: 'user', text: '模型上下文里的旧问题' },
      { id: 'snapshot-m', role: 'assistant', text: '模型上下文里的旧回答' },
    ],
  });
  const merged = mergeRestoredConversation(restored, { ...placeholder, messages: [...placeholder.messages] });
  assert.deepEqual(merged.messages.map(message => message.id), ['u1', 'm1'], 'snapshot context leaked into the transcript');
  // A brand-new session with no history keeps its snapshot rows.
  const empty = mergeRestoredConversation(projectSnapshot({ id: 's', messages: [] }, []), placeholder);
  assert.deepEqual(empty.messages.map(message => message.id), ['snapshot-u', 'snapshot-m']);
});

test('only the runtime-delivered block is the final answer', () => {
  // Two assistant blocks after the last tool is a shape a retrying/closeout
  // model produces. The runtime's DeliveryCommitted names the answer; the
  // other block is narration, not a second final answer.
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'q' } });
  s = assistant(s, 'm2', 'answer');
  s = assistant(s, 'm3', 'closing note');
  s = send(s, 'delivery_committed', { text: 'answer' });
  s = send(s, 'turn_answered');
  const items = conversationItems(s);
  const finals = items.filter(item => item.kind === 'final');
  assert.equal(finals.length, 1, 'the turn has exactly one final answer');
  assert.equal(finals[0].text, 'answer', 'the runtime named this block, not the last one');
  assert.ok(items.some(item => item.kind === 'narration' && item.text === 'closing note'),
    'the closing note stays visible as narration');
});

test('without a delivery fact the last assistant block is the only final', () => {
  // Legacy logs and turns whose delivery event was not persisted still must
  // not present two final answers.
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'q' } });
  s = assistant(s, 'm2', 'note');
  s = assistant(s, 'm3', 'answer');
  s = send(s, 'turn_answered');
  const finals = conversationItems(s).filter(item => item.kind === 'final');
  assert.equal(finals.length, 1);
  assert.equal(finals[0].text, 'answer');
});

test('a replayed delivery names the same answer', () => {
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'answered' }, [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'q' } } },
    { event: { type: 'assistant_message_started', message_id: 'm2' } },
    { event: { type: 'assistant_text_delta', message_id: 'm2', delta: 'note' } },
    { event: { type: 'assistant_message_started', message_id: 'm3' } },
    { event: { type: 'assistant_text_delta', message_id: 'm3', delta: 'answer' } },
    { event: { type: 'delivery_committed', text: 'answer' } },
    { event: { type: 'turn_answered' } },
  ]);
  const finals = conversationItems(replayed).filter(item => item.kind === 'final');
  assert.equal(finals.length, 1);
  assert.equal(finals[0].text, 'answer');
});

test('a terminal-time history reload does not duplicate the turn error', () => {
  // The live error is keyed by the live seq; the replay re-numbers every event
  // by log index. Merging by id alone rendered the same failure twice.
  let live = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'q' } });
  live = assistant(live, 'm1', 'partial answer');
  live = send(live, 'turn_failed', { error: 'provider exploded' });
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'failed' }, [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'q' } } },
    { event: { type: 'assistant_message_started', message_id: 'm1' } },
    { event: { type: 'assistant_text_delta', message_id: 'm1', delta: 'partial answer' } },
    { event: { type: 'assistant_message_completed', message_id: 'm1' } },
    { event: { type: 'turn_failed', error: 'provider exploded' } },
  ]);
  const merged = mergeRestoredConversation(replayed, live);
  const errors = conversationItems(merged).filter(item => item.kind === 'turn_error');
  assert.equal(errors.length, 1, 'the same durable failure appears once');
  assert.equal(errors[0].error.text, 'provider exploded');
});

test('the same error text in a different turn is a different failure', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'q1' } });
  s = send(s, 'turn_failed', { error: 'provider exploded' });
  s = send(s, 'user_message_added', { message: { id: 'u2', role: 'user', text: 'q2' } });
  s = send(s, 'turn_failed', { error: 'provider exploded' });
  const errors = conversationItems(s).filter(item => item.kind === 'turn_error');
  assert.equal(errors.length, 2, 'two turns, two failures');
  assert.deepEqual(errors.map(item => item.error.turn), [1, 2]);
});

// The promotion surface has one durable identity: the input journal row id is
// the user message id the runtime stages and later delivers. These tests pin
// the projection races around a stop that promotes an accepted append.

const promoted = (id, text = 'carried append') => ({
  message: { id, role: 'user', text, kind: 'pending_input' },
});

test('a promoted row that arrives before the replay is kept exactly once', () => {
  // Live: the stop is cancelled first, then the promotion driver stages the
  // next turn. The durable log queried by a terminal refresh may be older than
  // that event, so the merge must keep the live row.
  let live = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'slow task' }, seq: 0 });
  live = send(live, 'assistant_message_started', { message_id: 'm1', seq: 1 });
  live = send(live, 'assistant_text_delta', { message_id: 'm1', delta: 'interrupted', seq: 2 });
  live = send(live, 'turn_cancelled', { seq: 3 });
  live = send(live, 'user_message_added', { ...promoted('promoted-1'), seq: 4 });
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'cancelled' }, [
    { event: { type: 'user_message_added', message: { id: 'replay-u1', role: 'user', text: 'slow task' } } },
    { event: { type: 'assistant_message_started', message_id: 'replay-m1' } },
    { event: { type: 'assistant_text_delta', message_id: 'replay-m1', delta: 'interrupted' } },
    { event: { type: 'assistant_message_completed', message_id: 'replay-m1' } },
    { event: { type: 'turn_cancelled' } },
  ]);
  const merged = mergeRestoredConversation(replayed, live);
  assert.deepEqual(
    merged.messages.filter(message => message.text === 'carried append').map(message => message.id),
    ['promoted-1'],
  );
  assert.equal(
    conversationItems(merged).filter(item => item.kind === 'user' && item.message.text === 'carried append').length,
    1,
  );
});

test('a replay that already carries the promoted row does not duplicate the live row', () => {
  let live = send(state(), 'user_message_added', { ...promoted('promoted-1'), seq: 5 });
  // The durable transcript keeps the accepted input's identity and reports it
  // as delivered; the live row still carries the admission-time kind.
  const replayed = projectSnapshot({ id: 's', messages: [], task_status: 'running' }, [
    { at: '2026-12-09T02:31:38Z', event: { type: 'user_message_added', message: { id: 'promoted-1', role: 'user', text: 'carried append', kind: 'delivered_input' } } },
  ]);
  const merged = mergeRestoredConversation(replayed, live);
  const rows = merged.messages.filter(message => message.text === 'carried append');
  assert.equal(rows.length, 1, 'the promoted row must not appear twice');
  assert.equal(rows[0].id, 'promoted-1');
  assert.ok(rows[0].time, 'the durable row keeps the runtime wall time');
});

test('duplicate delivery of one promoted event is idempotent', () => {
  const event = { ...promoted('promoted-1'), seq: 7 };
  let live = send(state(), 'user_message_added', event);
  live = send(live, 'user_message_added', event);
  assert.equal(live.messages.filter(message => message.id === 'promoted-1').length, 1);
});

test('a stop and the next turn arriving together keep both rows in arrival order', () => {
  let live = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: 'slow task' }, seq: 0 });
  live = send(live, 'turn_cancelled', { seq: 1 });
  live = send(live, 'user_message_added', { ...promoted('promoted-1'), seq: 2 });
  live = send(live, 'assistant_message_started', { message_id: 'm2', seq: 3 });
  live = send(live, 'assistant_text_delta', { message_id: 'm2', delta: 'answer', seq: 4 });
  live = send(live, 'turn_answered', { seq: 5 });
  const items = conversationItems(live);
  assert.deepEqual(
    items.filter(item => item.kind === 'user').map(item => item.message.id),
    ['u1', 'promoted-1'],
  );
  assert.ok(
    items.findIndex(item => item.kind === 'user' && item.message.id === 'promoted-1')
      < items.findIndex(item => item.kind === 'final'),
    'the promoted prompt precedes the answer that belongs to it',
  );
});

test('reconnecting while a promoted row is being staged keeps the live row', () => {
  // A reconnect frame is a fresh snapshot. The history it carries can predate
  // the promotion; a live row already on screen is still the person's message.
  let live = send(state(), 'user_message_added', { ...promoted('promoted-1'), seq: 9 });
  const reconnect = projectSnapshot({ id: 's', messages: [], task_status: 'running' }, [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'slow task' } } },
  ]);
  const merged = mergeRestoredConversation(reconnect, live);
  assert.equal(merged.messages.filter(message => message.id === 'promoted-1').length, 1);
  assert.ok(conversationItems(merged).some(item => item.kind === 'user' && item.message.id === 'promoted-1'));
});

test('another client message observed live survives an older replay', () => {
  let live = send(state(), 'user_message_added', { message: { id: 'other-1', role: 'user', text: 'from the TUI' }, seq: 12 });
  const replay = projectSnapshot({ id: 's', messages: [], task_status: 'running' }, []);
  const merged = mergeRestoredConversation(replay, live);
  assert.deepEqual(merged.messages.map(message => message.id), ['other-1']);
});

test('the current edit and write tool names own their confirmed diff group', () => {
  for (const name of ['edit', 'write']) {
    let s = send(state(), 'user_message_added', { message: { id: `u-${name}`, role: 'user', text: '改' } });
    s = tool(s, `e-${name}`, name, { patch: '--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-a\n+b\n' });
    s = send(s, 'turn_completed');
    const [execution] = executionItems(conversationItems(s));
    assert.equal(execution.variant, 'edit', `${name} must own the confirmed diff group`);
    assert.deepEqual(execution.files.map(file => file.path), ['src/a.ts']);
    assert.deepEqual(execution.editTools, [`e-${name}`]);
  }
});

test('a truncated response keeps visible prose without promoting a final answer', () => {
  const partial = assistant(state(), 'partial', '一半');
  const live = send(partial, 'agent_activity', { label: '正在继续生成' });
  assert.equal(live.activity, '正在继续生成');
  const stopped = send(live, 'turn_truncated', { error: '已达到模型输出上限' });
  assert.equal(stopped.activity, '');
  assert.equal(stopped.lastTerminal, 'truncated');
  assert.equal(receiptMarker(stopped.lastTerminal).label, '模型输出未完成');
  assert.equal(stopped.turnTerminals.at(-1).detail, '已达到模型输出上限');
  assert.equal(stopped.messages.at(-1).final, undefined);
  const items = conversationItems(stopped);
  assert.ok(items.some(item => item.kind === 'narration' && item.text === '一半'));
  assert.ok(!items.some(item => item.kind === 'final'));
});

test('turn failure uses product summary before technical and legacy diagnostics', () => {
  const failure = { summary: '用户提示', detail: 'technical' };
  const event = { type: 'turn_failed', failure, error: 'legacy' };
  const failed = applyEvent(state(), event);
  const restored = projectSnapshot({ id: 's', messages: [], task_status: 'failed' }, [{ event }]);
  for (const [projected, live] of [[failed, true], [restored, false]]) {
    const [{ error }] = conversationItems(projected).filter(item => item.kind === 'turn_error');
    assert.equal(error.text, failure.summary);
    assert.equal(error.detail, failure.detail);
    assert.equal(error.live, live);
  }
  assert.equal(failed.turnTerminals.at(-1).detail, failure.summary);
});

test('turn failure disclosure only shows diagnostics that add information', () => {
  for (const { event, text, detail } of [
    { event: {}, text: '', detail: null },
    { event: { error: '' }, text: '', detail: null },
    { event: { error: 'provider down' }, text: 'provider down', detail: null },
    { event: { error: 'provider down\n\x1b[31mHTTP 503\x1b[0m' }, text: 'provider down', detail: 'provider down\nHTTP 503' },
    { event: { failure: { summary: '无法连接模型服务。\n请确认配置。', detail: 'HTTP 503' } }, text: '无法连接模型服务。', detail: '无法连接模型服务。\n请确认配置。\n\nHTTP 503' },
    { event: { failure: { summary: '无法连接模型服务。', detail: '无法连接模型服务。' } }, text: '无法连接模型服务。', detail: null },
  ]) {
    const [{ error }] = conversationItems(send(state(), 'turn_failed', event)).filter(item => item.kind === 'turn_error');
    assert.deepEqual({ text: error.text, detail: error.detail }, { text, detail });
  }
});

test('recovery progress gives way to the next response or tool', () => {
  const live = send(state(), 'agent_activity', { label: '正在继续生成' });
  assert.equal(assistant(live, 'm', '已回答').activity, '');
  assert.equal(send(live, 'tool_call_started', { id: 't', name: 'read', arguments: '{}' }).activity, '');
});

test('a continued assistant message stays one answer and has distinct trajectory segments', () => {
  const entries = [
    { type: 'assistant_message_started', message_id: 'm' },
    { type: 'assistant_text_delta', message_id: 'm', delta: 'A' },
    { type: 'assistant_message_completed', message_id: 'm' },
    { type: 'agent_activity', kind: 'recovery', label: '正在继续生成' },
    { type: 'assistant_text_delta', message_id: 'm', delta: 'B' },
    { type: 'assistant_message_completed', message_id: 'm' },
    { type: 'delivery_committed', text: 'AB' },
    { type: 'turn_answered' },
  ];
  const result = entries.reduce(applyEvent, state());
  assert.deepEqual(conversationItems(result).filter(item => item.kind === 'final').map(item => item.text), ['AB']);
  const texts = projectTrajectory(entries.map(event => ({ event }))).records.filter(record => record.subtype === 'text');
  assert.deepEqual(texts.map(record => record.text), ['A', 'B']);
  assert.equal(new Set(texts.map(record => record.id)).size, texts.length);
});

test('a budget stop or provider failure cannot promote a partial response', () => {
  for (const type of ['turn_incomplete', 'turn_failed', 'turn_cancelled', 'turn_interrupted']) {
    const stopped = send(assistant(state(), 'm', 'partial'), type, { error: 'stopped' });
    assert.equal(stopped.messages.at(-1).final, undefined, type);
    assert.ok(!conversationItems(stopped).some(item => item.kind === 'final'), type);
  }
});

const EXECUTABLE_VERIFICATION_TEMPLATE = 'goal completed without executable verification (no executable check recorded); insufficient evidence';
const EXECUTABLE_VERIFICATION_CHINESE = '目标已完成，但未做可执行验证（no executable check recorded）；证据不足';

test('a Goal warning without executable verification is localized on the receipt and delivery', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '完成目标' } });
  s = assistant(s, 'm1', '已完成。');
  s = send(s, 'turn_completed_with_warnings', { reason: EXECUTABLE_VERIFICATION_TEMPLATE });
  const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.status, 'completed_with_warnings');
  assert.equal(receipt.terminal.tone, 'warning');
  assert.equal(receipt.terminal.label, '已完成，但有警告');
  assert.equal(receipt.terminal.detail, EXECUTABLE_VERIFICATION_CHINESE);
  assert.equal(s.turnTerminals.at(-1).detail, EXECUTABLE_VERIFICATION_TEMPLATE, 'the reducer terminal keeps the runtime detail verbatim');
  const delivery = turnDelivery(s);
  assert.equal(delivery.terminal.status, 'completed_with_warnings');
  assert.equal(delivery.terminal.detail, EXECUTABLE_VERIFICATION_CHINESE);
  assert.equal(s.turnTerminals.at(-1).detail, EXECUTABLE_VERIFICATION_TEMPLATE, 'the delivery projection never mutates the terminal');
});

test('a replayed Goal warning without executable verification keeps the same Chinese detail', () => {
  const events = [
    { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '完成目标' } },
    { type: 'assistant_message_started', message_id: 'm1' },
    { type: 'assistant_text_delta', message_id: 'm1', delta: '已完成。' },
    { type: 'assistant_message_completed', message_id: 'm1' },
    { type: 'turn_completed_with_warnings', reason: EXECUTABLE_VERIFICATION_TEMPLATE },
  ];
  const s = projectSnapshot({ id: 's1', messages: [], task_status: 'idle' }, events.map(event => ({ event })));
  const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.status, 'completed_with_warnings');
  assert.equal(receipt.terminal.detail, EXECUTABLE_VERIFICATION_CHINESE);
  assert.equal(s.turnTerminals.at(-1).detail, EXECUTABLE_VERIFICATION_TEMPLATE);
  assert.equal(turnDelivery(s).terminal.detail, EXECUTABLE_VERIFICATION_CHINESE);
});

test('the localized Goal warning keeps parentheses and multiline reasons verbatim', () => {
  const reason = 'required check (npm test)\nfailed with exit 1';
  const raw = `goal completed without executable verification (${reason}); insufficient evidence`;
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '完成目标' } });
  s = send(s, 'turn_completed_with_warnings', { reason: raw });
  const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.detail, `目标已完成，但未做可执行验证（${reason}）；证据不足`);
  assert.equal(turnDelivery(s).terminal.detail, receipt.terminal.detail);
});

test('unknown warnings and partial template matches stay verbatim', () => {
  for (const reason of [
    'goal completed without executable verification; insufficient evidence',
    'goal completed without executable verification (missing suffix)',
    'goal completed without executable verification (reason); insufficient evidence (extra)',
    'Goal completed without executable verification (reason); insufficient evidence',
    'some other warning (reason); insufficient evidence',
  ]) {
    let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '完成目标' } });
    s = send(s, 'turn_completed_with_warnings', { reason });
    const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
    assert.equal(receipt.terminal.status, 'completed_with_warnings');
    assert.equal(receipt.terminal.tone, 'warning');
    assert.equal(receipt.terminal.detail, reason);
    assert.equal(turnDelivery(s).terminal.detail, reason);
    assert.equal(s.turnTerminals.at(-1).detail, reason);
  }
});

test('the same template on a non-target terminal status stays verbatim with its own status', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '完成' } });
  s = assistant(s, 'm1', '答');
  s = send(s, 'turn_answered', { reason: EXECUTABLE_VERIFICATION_TEMPLATE });
  const receipt = conversationItems(s).find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.status, 'answered');
  assert.equal(receipt.terminal.tone, 'success');
  assert.equal(receipt.terminal.detail, EXECUTABLE_VERIFICATION_TEMPLATE);
  assert.equal(turnDelivery(s).terminal.detail, EXECUTABLE_VERIFICATION_TEMPLATE);

  let truncated = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '完成' } });
  truncated = send(truncated, 'turn_truncated', { error: EXECUTABLE_VERIFICATION_TEMPLATE });
  const truncatedReceipt = conversationItems(truncated).find(item => item.kind === 'turn_receipt');
  assert.equal(truncatedReceipt.terminal.status, 'truncated');
  assert.equal(truncatedReceipt.terminal.tone, 'warning');
  assert.equal(truncatedReceipt.terminal.detail, EXECUTABLE_VERIFICATION_TEMPLATE);
  assert.equal(turnDelivery(truncated).terminal.detail, EXECUTABLE_VERIFICATION_TEMPLATE);
});

test('localizing the Goal warning never translates user text or tool output', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: EXECUTABLE_VERIFICATION_TEMPLATE } });
  s = tool(s, 't1', 'run_command', { args: '{"cmd":"true"}', preview: EXECUTABLE_VERIFICATION_TEMPLATE });
  s = assistant(s, 'm1', EXECUTABLE_VERIFICATION_TEMPLATE);
  s = send(s, 'turn_completed_with_warnings', { reason: EXECUTABLE_VERIFICATION_TEMPLATE });
  const items = conversationItems(s);
  assert.equal(items.find(item => item.kind === 'user').message.text, EXECUTABLE_VERIFICATION_TEMPLATE);
  assert.equal(items.find(item => item.kind === 'final').text, EXECUTABLE_VERIFICATION_TEMPLATE);
  assert.equal(s.tools.find(t => t.id === 't1').preview, EXECUTABLE_VERIFICATION_TEMPLATE);
  const receipt = items.find(item => item.kind === 'turn_receipt');
  assert.equal(receipt.terminal.detail, EXECUTABLE_VERIFICATION_CHINESE);
});

test('a late runtime notice cannot move the replay boundary past a delivered answer', () => {
  const history = [
    { type: 'user_message_added', message: { id: 'u', role: 'user', text: '进展' } },
    { type: 'assistant_message_started', message_id: 'a' },
    { type: 'assistant_text_delta', message_id: 'a', delta: '已核对' },
    { type: 'assistant_message_completed', message_id: 'a' },
    { type: 'delivery_committed', text: '已核对' },
    { type: 'user_message_added', message: { id: 'n', role: 'user', kind: 'runtime_notice', text: '后台工作已记录' } },
    { type: 'turn_answered' },
  ];
  const live = history.reduce((s, event) => applyEvent(s, event), state());
  const restored = projectSnapshot({ id: 's1', messages: [], task_status: 'answered' }, history);
  for (const view of [live, restored]) {
    const parts = conversationItems(view);
    assert.deepEqual(kinds(parts), ['user', 'final', 'turn_receipt']);
    assert.equal(parts.at(-1).terminal.status, 'answered');
    assert.equal(view.messages.find(m => m.id === 'n').kind, 'runtime_notice');
  }
});

test('a recorded turn starting with a notice does not borrow the previous answer or its delivery', () => {
  const history = [
    { turn_start: true, event: { type: 'user_message_added', message: { id: 'u', role: 'user', text: '检查' } } },
    { event: { type: 'assistant_text_delta', message_id: 'a', delta: '第一答' } },
    { event: { type: 'delivery_committed', text: '第一答' } },
    { event: { type: 'turn_answered' } },
    { turn_start: true, event: { type: 'user_message_added', message: { id: 'n', role: 'user', kind: 'runtime_notice', text: '后台工作已记录' } } },
  ];
  const project = (...entries) => projectSnapshot({ id: 's1', messages: [], task_status: 'answered' },
    [...history, ...entries, { event: { type: 'turn_answered' } }]);
  const empty = project();
  assert.deepEqual(empty.turnTerminals.map(item => item.status), ['answered', 'no_final_answer']);
  assert.equal(empty.lastTerminal, 'no_final_answer');
  assert.deepEqual(conversationItems(empty).filter(item => item.kind === 'turn_receipt').map(item => item.terminal.status),
    ['answered', 'no_final_answer']);
  const resumed = projectSnapshot({ id: 's1', messages: [], task_status: 'running' }, history);
  assert.equal(applyEvent(resumed, { type: 'turn_answered' }).lastTerminal, 'no_final_answer');
  const answered = project(
    { event: { type: 'assistant_text_delta', message_id: 'repeat', delta: '第一答' } },
    { event: { type: 'assistant_text_delta', message_id: 'b', delta: '第二答' } },
  );
  assert.deepEqual(answered.messages.filter(message => message.final).map(message => message.id), ['a', 'b']);
  assert.deepEqual(conversationItems(answered).filter(item => item.kind === 'final').map(item => item.message.id), ['a', 'b']);
});
