import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

import { applyEvent, projectSnapshot } from '../src/state.mjs';
import { conversationItems } from '../src/presentation.mjs';
import { projectTrajectory } from '../src/trajectory.mjs';

const SKIPPED_NOTE = 'The user saw this question and chose to skip it; proceed using your best judgment.';
const ATTACHMENT_ONLY_NOTE = 'The user answered with 1 image attachment; the attached picture is their answer.';

function state() {
  return projectSnapshot({ id: 's1', messages: [], task_status: 'idle' }, []);
}

function send(target, type, extra = {}) {
  return applyEvent(target, { type, ...extra });
}

function tool(target, id, name, { step = 1, args = '{}', ok = true, preview = 'ok' } = {}) {
  let next = send(target, 'tool_call_started', {
    id, name, arguments: args, model_step: step, answer_effect: 'bookkeeping',
  });
  return send(next, 'tool_call_completed', { id, ok, preview });
}

function assistant(target, id, text) {
  let next = send(target, 'assistant_message_started', { message_id: id });
  next = send(next, 'assistant_text_delta', { message_id: id, delta: text });
  return send(next, 'assistant_message_completed', { message_id: id });
}

const actualInput = {
  question: '接下来想让我做什么？',
  questions: [{
    header: '下一步',
    question: '接下来想让我做什么？',
    kind: 'single',
    options: ['编写', '排查问题'],
    allow_other: true,
  }],
};

test('answered single choice renders one right-side user bubble in tool order, not the tool row', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '帮我想想下一步' } });
  s = assistant(s, 'a1', '我先确认下一步。');
  s = tool(s, 'ask-1', 'request_user_input', {
    args: JSON.stringify({ question: '选1还是先做2？', options: ['1', '2'], allow_other: true }),
    preview: '先做2',
  });
  s = assistant(s, 'a2', '好的，先做2。');
  s = send(s, 'turn_answered');

  const items = conversationItems(s);
  assert.deepEqual(items.map(item => item.kind), [
    'user', 'narration', 'clarification_answer', 'final', 'turn_receipt',
  ]);
  const answer = items.find(item => item.kind === 'clarification_answer');
  assert.equal(answer.toolId, 'ask-1');
  assert.equal(answer.question, '选1还是先做2？');
  assert.equal(answer.answer, '先做2');
  assert.equal(items.find(item => item.kind === 'narration').text, '我先确认下一步。');
  assert.equal(items.find(item => item.kind === 'final').text, '好的，先做2。');
  assert.equal(items.some(item => item.kind === 'execution'), false, 'the answered tool row must not render');
  assert.equal(items.some(item => item.kind === 'user' && item.message.text === '先做2'), false, 'no fake user message is invented');
  assert.equal(s.tools.some(entry => entry.id === 'ask-1' && entry.name === 'request_user_input'), true, 'state keeps the real tool fact');
  const trajectory = projectTrajectory([
    { event: { type: 'tool_call_started', id: 'ask-1', name: 'request_user_input', arguments: JSON.stringify(actualInput) } },
    { event: { type: 'tool_call_completed', id: 'ask-1', ok: true, preview: '下一步: 排查问题' } },
  ]);
  assert.equal(trajectory.records.some(record => record.kind === 'tool' && record.callId === 'ask-1'), true, 'Trajectory keeps the clarified tool call');
});

test('restored history renders the real multi-question example with its question and answer', () => {
  const history = [
    { at: '2026-12-30T00:00:00Z', event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '开始' } } },
    { at: '2026-12-30T00:00:01Z', event: { type: 'assistant_message_started', message_id: 'a1' } },
    { at: '2026-12-30T00:00:01Z', event: { type: 'assistant_text_delta', message_id: 'a1', delta: '先确认下一步。' } },
    { at: '2026-12-30T00:00:02Z', event: {
      type: 'tool_call_started', id: 'ask-real-1', name: 'request_user_input',
      arguments: JSON.stringify(actualInput), model_step: 1, answer_effect: 'bookkeeping',
    } },
    { at: '2026-12-30T00:00:03Z', event: { type: 'tool_call_completed', id: 'ask-real-1', ok: true, preview: '下一步: 排查问题' } },
    { at: '2026-12-30T00:00:04Z', event: { type: 'assistant_message_started', message_id: 'a2' } },
    { at: '2026-12-30T00:00:04Z', event: { type: 'assistant_text_delta', message_id: 'a2', delta: '好的，我来排查问题。' } },
    { at: '2026-12-30T00:00:05Z', event: { type: 'turn_answered' } },
  ];
  const restored = projectSnapshot({
    id: 'history-s1', messages: [], task_status: 'answered', history: { entries: history },
  }, history);
  const items = conversationItems(restored);
  const answer = items.find(item => item.kind === 'clarification_answer');
  assert.ok(answer);
  assert.equal(answer.toolId, 'ask-real-1');
  assert.equal(answer.question, '接下来想让我做什么？');
  assert.equal(answer.answer, '排查问题');
  assert.equal(items.some(item => item.kind === 'execution'), false);
  assert.equal(items.find(item => item.kind === 'final').text, '好的，我来排查问题。');
});

test('two answered questions with identical answer text stay associated by tool call id', () => {
  const entries = [
    { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '第一问' } },
    { type: 'tool_call_started', id: 'call-first', name: 'request_user_input', arguments: JSON.stringify({ question: '问题一' }), model_step: 1 },
    { type: 'tool_call_completed', id: 'call-first', ok: true, preview: '先做2' },
    { type: 'turn_answered' },
    { type: 'user_message_added', message: { id: 'u2', role: 'user', text: '先做2' } },
    { type: 'tool_call_started', id: 'call-second', name: 'request_user_input', arguments: JSON.stringify({ question: '问题二' }), model_step: 1 },
    { type: 'tool_call_completed', id: 'call-second', ok: true, preview: '先做2' },
    { type: 'turn_answered' },
  ].map((event, index) => ({ at: `2026-12-30T00:00:0${index}Z`, event }));
  const restored = projectSnapshot({ id: 's2', messages: [], task_status: 'answered' }, entries);
  const items = conversationItems(restored);
  const answers = items.filter(item => item.kind === 'clarification_answer');
  assert.deepEqual(answers.map(item => [item.toolId, item.question]), [
    ['call-first', '问题一'],
    ['call-second', '问题二'],
  ]);
  assert.equal(answers.every(item => item.answer === '先做2'), true);
  assert.equal(items.filter(item => item.kind === 'user' && item.message.text === '先做2').length, 1,
    'the ordinary user message stays an ordinary message, never a question reply');
});

test('multi-question answers keep every question and answer line', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '确认几件事' } });
  s = tool(s, 'multi-1', 'request_user_input', {
    args: JSON.stringify({
      question: '请确认这两项',
      questions: [
        { header: '方式', question: '拉取方式用哪种？', kind: 'single', options: ['stash', 'commit'] },
        { header: '范围', question: '要不要运行测试？', kind: 'single', options: ['是', '否'] },
      ],
    }),
    preview: '方式: stash\n范围: 是',
  });
  s = send(s, 'turn_answered');
  const answer = conversationItems(s).find(item => item.kind === 'clarification_answer');
  assert.ok(answer);
  assert.equal(answer.answer, '方式: stash\n范围: 是');
  assert.ok(answer.question.includes('请确认这两项'));
  assert.ok(answer.question.includes('拉取方式用哪种？'));
  assert.ok(answer.question.includes('要不要运行测试？'));
});

test('skip, attachment-only and failed clarification calls stay visible tool rows, never fake answers', () => {
  const cases = [
    { ok: true, preview: SKIPPED_NOTE, label: 'skip' },
    { ok: true, preview: ATTACHMENT_ONLY_NOTE, label: 'attachment-only' },
    { ok: false, preview: 'request_user_input: invalid arguments', label: 'failure' },
  ];
  for (const entry of cases) {
    let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: entry.label } });
    s = tool(s, `ask-${entry.label}`, 'request_user_input', {
      args: JSON.stringify({ question: '继续吗？', options: ['是', '否'] }),
      ok: entry.ok,
      preview: entry.preview,
    });
    s = send(s, entry.ok ? 'turn_answered' : 'turn_failed', entry.ok ? {} : { error: 'failed' });
    const items = conversationItems(s);
    assert.equal(items.some(item => item.kind === 'clarification_answer'), false, `${entry.label} is not an answer bubble`);
    const execution = items.find(item => item.kind === 'execution');
    assert.ok(execution, `${entry.label} keeps its tool row`);
    assert.ok(execution.execution.toolIds.includes(`ask-${entry.label}`));
    if (!entry.ok) assert.equal(execution.execution.failed, 1, 'failed clarification remains visible');
  }
});

test('clarification answers carrying archived images keep the tool row and its images', () => {
  let s = send(state(), 'user_message_added', { message: { id: 'u1', role: 'user', text: '带图回答' } });
  s = send(s, 'tool_call_started', {
    id: 'ask-image', name: 'request_user_input', arguments: JSON.stringify({ question: '选哪一张？' }),
    model_step: 1, answer_effect: 'bookkeeping',
  });
  s = send(s, 'tool_call_images', { id: 'ask-image', images: [{ sha256: 'a'.repeat(64), mime_type: 'image/png' }] });
  s = send(s, 'tool_call_completed', { id: 'ask-image', ok: true, preview: '这张' });
  s = send(s, 'turn_answered');
  const items = conversationItems(s);
  assert.equal(items.some(item => item.kind === 'clarification_answer'), false);
  assert.ok(items.some(item => item.kind === 'execution' && item.execution.toolIds.includes('ask-image')));
});

test('the old answer-text mapping is gone from the Desktop renderer', async () => {
  const source = await readFile(new URL('../src/renderer.mjs', import.meta.url), 'utf8');
  assert.equal(source.includes('clarificationReplies'), false);
  assert.equal(source.includes('回答先前等待中的问题'), false);
});
