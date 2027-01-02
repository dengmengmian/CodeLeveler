// Pure Node behaviour coverage for turn failure recovery and reopened
// running-session stream continuity. These tests drive the same state and
// presentation projection the renderer uses, without a DOM.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { applyEvent, mergeRestoredConversation, projectSnapshot } from '../src/state.mjs';
import {
  conversationItems,
  failureCardIsCurrent,
  failureRetryDraft,
} from '../src/presentation.mjs';

const DATE = '2026-12-30T01:00:00Z';
const ISO_DATE = '2026-12-30T01:00:00.000Z';

function snapshotFor(id = 's1', status = 'idle', extra = {}) {
  return {
    id,
    messages: [],
    task_status: status,
    pending_interactions: [],
    active_tools: [],
    ...extra,
  };
}

function send(state, type, extra = {}) {
  return applyEvent(state, { type, ...extra });
}

function failureEvent(overrides = {}) {
  return {
    category: 'network',
    source: 'provider',
    provider: 'example',
    model: 'example-model',
    provider_code: 'ECONNRESET',
    request_id: 'req-1',
    status: 503,
    retries: 2,
    retryability: 'safe',
    delivery: { kind: 'not_sent' },
    summary: '连接模型服务失败。',
    detail: 'connect ECONNREFUSED',
    ...overrides,
  };
}

function failedState({ prompt = '检查项目状态', failure = failureEvent(), tools = [], id = 's1', extraSnapshot = {} } = {}) {
  let state = projectSnapshot(snapshotFor(id, 'idle', extraSnapshot), []);
  if (prompt !== null) {
    state = send(state, 'user_message_added', { message: { id: 'u1', role: 'user', text: prompt } });
  }
  for (const tool of tools) {
    state = send(state, 'tool_call_started', {
      id: tool.id,
      name: tool.name ?? 'read_file',
      arguments: '{}',
      model_step: 1,
      answer_effect: tool.effect ?? 'work',
    });
    state = send(state, 'tool_call_completed', { id: tool.id, ok: true, preview: 'ok' });
  }
  state = send(state, 'turn_failed', { failure, error: 'legacy error text' });
  return state;
}

function onlyError(state) {
  const errors = conversationItems(state).filter(item => item.kind === 'turn_error');
  assert.equal(errors.length, 1);
  return errors[0].error;
}

test('structured failure fields survive live and replay with redacted detail', () => {
  const failure = failureEvent({
    retryability: 'caution',
    delivery: { kind: 'sent_no_response' },
    detail: 'POST /v1 Authorization: Bearer sk-abcdefghijklmnop\npassword=hunter2',
  });
  const live = failedState({ failure });
  const error = onlyError(live);
  assert.equal(error.category, 'network');
  assert.equal(error.retryability, 'caution');
  assert.deepEqual(error.delivery, { kind: 'sent_no_response' });
  assert.equal(error.source, 'provider');
  assert.equal(error.provider, 'example');
  assert.equal(error.model, 'example-model');
  assert.equal(error.providerCode, 'ECONNRESET');
  assert.equal(error.requestId, 'req-1');
  assert.equal(error.status, 503);
  assert.equal(error.retries, 2);
  assert.equal(error.text, '连接模型服务失败。');
  assert.ok(error.detail.includes('[已脱敏]'));
  assert.ok(!error.detail.includes('sk-abcdefghijklmnop'));
  assert.ok(!error.detail.includes('hunter2'));
  assert.equal(error.live, true);
  assert.equal(error.sessionId, 's1');

  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '检查项目状态' } } },
    { event: { type: 'turn_failed', failure, error: 'legacy error text' } },
  ];
  const restored = projectSnapshot(snapshotFor('s1', 'failed'), history);
  const replayed = onlyError(restored);
  assert.equal(replayed.category, 'network');
  assert.equal(replayed.retryability, 'caution');
  assert.deepEqual(replayed.delivery, { kind: 'sent_no_response' });
  assert.equal(replayed.live, false);
  assert.equal(replayed.text, '连接模型服务失败。');
  assert.ok(replayed.detail.includes('[已脱敏]'));
  assert.ok(!replayed.detail.includes('sk-abcdefghijklmnop'));
});

test('failure copy and actions use structured fields, never error text', () => {
  const cases = [
    {
      failure: failureEvent({ category: 'network', summary: 'Rate limit authentication provider stopped' }),
      title: '无法连接模型服务',
      guidance: /重新连接/,
      actions: ['reconnect', 'switch-model', 'retry'],
      retry: true,
    },
    {
      failure: failureEvent({ category: 'authentication', retryability: 'never', delivery: { kind: 'responded' }, summary: 'network timeout' }),
      title: '模型认证失败',
      guidance: /凭据/,
      actions: ['switch-model'],
      retry: false,
    },
    {
      failure: failureEvent({ category: 'rate_limit', retryability: 'caution', delivery: { kind: 'stream_interrupted', text: true, tool_args: false } }),
      title: '模型请求受限',
      guidance: /限流/,
      actions: ['switch-model'],
      retry: false,
    },
    {
      failure: failureEvent({ category: 'local_configuration', retryability: 'never', delivery: { kind: 'not_sent' } }),
      title: '模型配置不可用',
      guidance: /配置/,
      actions: ['switch-model'],
      retry: false,
    },
    {
      failure: failureEvent({ category: 'permission', retryability: 'never', delivery: { kind: 'not_sent' } }),
      title: '权限不足',
      guidance: /授权/,
      actions: [],
      retry: false,
    },
    {
      failure: failureEvent({ category: 'cancelled', retryability: 'never', delivery: { kind: 'not_sent' } }),
      title: '本轮已取消',
      guidance: /继续/,
      actions: [],
      retry: false,
    },
  ];
  for (const item of cases) {
    const error = onlyError(failedState({ prompt: '原输入', failure: item.failure }));
    assert.equal(error.title, item.title, item.failure.category);
    assert.match(error.guidance, item.guidance, item.failure.category);
    assert.deepEqual(error.actions, item.actions, item.failure.category);
    assert.equal(error.retry !== null, item.retry, item.failure.category);
  }

  // A legacy failure without structured fields never guesses from its text.
  const legacy = onlyError(failedState({ prompt: '原输入', failure: { summary: 'network timeout: 模型服务不可用', detail: 'raw' } }));
  assert.equal(legacy.title, '本轮执行失败');
  assert.equal(legacy.guidance, null);
  assert.deepEqual(legacy.actions, []);
  assert.equal(legacy.retry, null);
});

test('unknown delivery is reported as unknown, not as a definite failure', () => {
  for (const failure of [
    failureEvent({ category: 'network', retryability: 'unknown', delivery: { kind: 'unknown' } }),
    failureEvent({ category: 'provider', retryability: 'safe', delivery: { kind: 'unknown' } }),
  ]) {
    const error = onlyError(failedState({ failure }));
    assert.equal(error.title, '本轮结果未知');
    assert.ok(!error.title.includes('失败'));
    assert.match(error.guidance, /未知/);
    assert.match(error.guidance, /不要盲目重发或重放工具/);
    assert.ok(!error.actions.includes('retry'));
    assert.equal(error.retry, null);
  }
});

test('retry is offered only for provably unsent, safe failures without side-effecting tools', () => {
  const safe = onlyError(failedState({ failure: failureEvent({ category: 'timeout', retryability: 'safe', delivery: { kind: 'not_sent' } }) }));
  assert.ok(safe.actions.includes('retry'));
  assert.deepEqual(safe.retry, { prompt: '检查项目状态' });

  for (const failure of [
    failureEvent({ category: 'network', retryability: 'caution', delivery: { kind: 'not_sent' } }),
    failureEvent({ category: 'network', retryability: 'safe', delivery: { kind: 'sent_no_response' } }),
    failureEvent({ category: 'network', retryability: 'safe', delivery: { kind: 'responded' } }),
    failureEvent({ category: 'network', retryability: 'safe', delivery: { kind: 'stream_interrupted', text: true, tool_args: false } }),
    failureEvent({ category: 'network', retryability: 'never', delivery: { kind: 'not_sent' } }),
    failureEvent({ category: 'network', retryability: 'unknown', delivery: { kind: 'not_sent' } }),
    failureEvent({ category: 'local_configuration', retryability: 'safe', delivery: { kind: 'not_sent' } }),
  ]) {
    const error = onlyError(failedState({ prompt: '原输入', failure }));
    assert.ok(!error.actions.includes('retry'), JSON.stringify(failure));
    assert.equal(error.retry, null, JSON.stringify(failure));
  }

  // A side-effecting call already ran in this turn: no retry, so no side
  // effect can be repeated. Tool calls themselves are never replayed.
  const edited = onlyError(failedState({
    prompt: '改文件',
    tools: [{ id: 't1', name: 'edit', effect: 'work' }],
  }));
  assert.ok(!edited.actions.includes('retry'));
  assert.equal(edited.retry, null);

  // Read-only bookkeeping did not change the world; the same safe failure can
  // still restore its prompt to a draft for confirmation.
  const explored = onlyError(failedState({
    prompt: '先读一下',
    tools: [{ id: 't1', name: 'read_file', effect: 'bookkeeping' }],
  }));
  assert.ok(explored.actions.includes('retry'));
  assert.equal(explored.retry.prompt, '先读一下');

  // A running/unknown tool is not proven side-effect free.
  let unknownTool = projectSnapshot(snapshotFor('s1'), []);
  unknownTool = send(unknownTool, 'user_message_added', { message: { id: 'u1', role: 'user', text: '先读' } });
  unknownTool = send(unknownTool, 'tool_call_started', { id: 't1', name: 'read_file', arguments: '{}', model_step: 1, answer_effect: 'bookkeeping' });
  unknownTool = send(unknownTool, 'turn_failed', { failure: failureEvent() });
  assert.ok(!onlyError(unknownTool).actions.includes('retry'));

  // No user prompt means there is nothing to restore.
  const promptless = onlyError(failedState({ prompt: null }));
  assert.ok(!promptless.actions.includes('retry'));
});

test('retry restores only to an empty draft; stale, historical and cross-session cards do nothing', () => {
  const live = failedState({ id: 's1', prompt: '检查项目状态' });
  const error = onlyError(live);
  assert.equal(failureCardIsCurrent(error, live), true);
  assert.deepEqual(failureRetryDraft(error, live, { draft: '' }), { action: 'restore', text: '检查项目状态' });
  const blocked = failureRetryDraft(error, live, { draft: '用户正在写的草稿' });
  assert.equal(blocked.action, 'blocked');
  assert.equal(blocked.reason, 'draft-not-empty');
  assert.equal(blocked.text, undefined);

  const nextTurn = send(live, 'user_message_added', { message: { id: 'u2', role: 'user', text: '新任务' } });
  assert.equal(failureCardIsCurrent(error, nextTurn), false);
  assert.deepEqual(failureRetryDraft(error, nextTurn, { draft: '' }), { action: 'ignore' });
  const superseded = conversationItems(nextTurn).find(item => item.kind === 'turn_error').error;
  assert.deepEqual(superseded.actions, [], 'a superseded card loses its operations');
  assert.equal(superseded.retry, null);

  const anotherSession = { ...live, session: { ...live.session, id: 's2' } };
  assert.equal(failureCardIsCurrent(error, anotherSession), false);
  assert.deepEqual(failureRetryDraft(error, anotherSession, { draft: '' }), { action: 'ignore' });

  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '检查项目状态' } } },
    { event: { type: 'turn_failed', failure: failureEvent() } },
  ];
  const restored = projectSnapshot(snapshotFor('s1', 'failed'), history);
  const historical = onlyError(restored);
  assert.equal(historical.live, false);
  assert.deepEqual(historical.actions, []);
  assert.equal(historical.retry, null);
  assert.equal(failureCardIsCurrent(historical, restored), false);
  assert.deepEqual(failureRetryDraft(historical, restored, { draft: '' }), { action: 'ignore' });

  // Normal and Bot sessions share the same recovery path.
  const bot = failedState({ id: 'bot-1', prompt: 'Bot 的输入', extraSnapshot: { identity_kind: 'bot' } });
  const botError = onlyError(bot);
  assert.equal(botError.sessionId, 'bot-1');
  assert.equal(failureCardIsCurrent(botError, bot), true);
  assert.deepEqual(failureRetryDraft(botError, bot, { draft: '' }), { action: 'restore', text: 'Bot 的输入' });
});

test('a terminal-time history reload keeps a live failure actionable once, without reviving old history', () => {
  let live = projectSnapshot(snapshotFor('s1'), []);
  live = send(live, 'user_message_added', { message: { id: 'u1', role: 'user', text: '检查项目状态' } });
  live = send(live, 'turn_failed', { failure: failureEvent() });
  const history = [
    { event: { type: 'user_message_added', message: { id: 'replay-u1', role: 'user', text: '检查项目状态' } } },
    { event: { type: 'turn_failed', failure: failureEvent() } },
  ];
  const replayed = projectSnapshot(snapshotFor('s1', 'failed'), history);
  const merged = mergeRestoredConversation(replayed, live);
  const errors = conversationItems(merged).filter(item => item.kind === 'turn_error');
  assert.equal(errors.length, 1);
  assert.equal(errors[0].error.live, true, 'the current failed turn stays actionable after its own reload');
  assert.ok(errors[0].error.actions.includes('retry'));
  assert.equal(failureCardIsCurrent(errors[0].error, merged), true);

  // Reopening the same durable history with no live failure does not revive it.
  const reopened = onlyError(replayed);
  assert.equal(reopened.live, false);
  assert.deepEqual(reopened.actions, []);
});

test('reopening a running session hints possible missing stream fragments without inventing a loss', () => {
  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '写一段说明' } }, turn_start: true, at: DATE },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: '已经写到一半' }, at: DATE },
  ];
  const snapshot = snapshotFor('s1', 'running');
  const frozen = structuredClone({ snapshot, history });
  const state = projectSnapshot(snapshot, history);
  assert.deepEqual(state.reopenedStreamNotice, { messageId: 'a1' });
  assert.equal(state.status, 'running', 'reopen does not change or fake the runtime status');
  assert.deepEqual({ snapshot, history }, frozen, 'reopen never mutates the snapshot or history storage');

  const hint = conversationItems(state).find(item => item.kind === 'reopen_hint');
  assert.ok(hint, 'the hint is a visible conversation item');
  assert.equal(hint.label, '重开提示');
  assert.match(hint.text, /可能缺少/);
  assert.ok(!hint.text.includes('丢失'));
  assert.ok(!hint.text.includes('开始运行'));
  assert.equal(hint.messageId, 'a1');

  // A completed stream, an idle session, or a log with no open stream does not
  // produce the hint.
  const completed = [
    ...history.slice(0, 2),
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: '完整回答' } },
    { event: { type: 'assistant_message_completed', message_id: 'a1' } },
  ];
  assert.equal(projectSnapshot(snapshotFor('s1', 'running'), completed).reopenedStreamNotice, null);
  assert.ok(!conversationItems(projectSnapshot(snapshotFor('s1', 'running'), completed)).some(item => item.kind === 'reopen_hint'));
  assert.equal(projectSnapshot(snapshotFor('s1', 'answered'), history).reopenedStreamNotice, null);
  const userOnly = [{ event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '写一段说明' } }, at: DATE }];
  assert.equal(projectSnapshot(snapshotFor('s1', 'running'), userOnly).reopenedStreamNotice, null);

  // A live event means the stream is live again, so the caution clears.
  const liveUpdate = send(state, 'assistant_text_delta', { message_id: 'a1', delta: '继续补齐' });
  assert.equal(liveUpdate.reopenedStreamNotice, null);
  assert.ok(!conversationItems(liveUpdate).some(item => item.kind === 'reopen_hint'));

  // Merging a newer live stream over a reopened snapshot does not re-show it.
  const advanced = send(projectSnapshot(snapshotFor('s1', 'running'), []), 'assistant_message_started', { message_id: 'a1' });
  const advancedText = send(advanced, 'assistant_text_delta', { message_id: 'a1', delta: '已经写到一半，而且更多' });
  const merged = mergeRestoredConversation(state, advancedText);
  assert.equal(merged.reopenedStreamNotice, null);
  assert.ok(!conversationItems(merged).some(item => item.kind === 'reopen_hint'));

  // Bot sessions use the same path and produce the same visible hint.
  const bot = projectSnapshot(snapshotFor('bot-1', 'running', { identity_kind: 'bot' }), history);
  assert.ok(conversationItems(bot).some(item => item.kind === 'reopen_hint'));
});

test('provider rejection keeps the reported cause and gives action-only guidance', () => {
  const failure = failureEvent({ category: 'invalid_request', summary: '模型服务拒绝了当前请求。' });
  const error = onlyError(failedState({ failure }));
  assert.equal(error.text, failure.summary);
  assert.equal(error.guidance, '请调整输入或切换其他模型。');
});
