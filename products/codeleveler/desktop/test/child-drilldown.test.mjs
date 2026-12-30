import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { childConversationState, conversationItems } from '../src/presentation.mjs';

const renderer = readFileSync(new URL('../src/renderer.mjs', import.meta.url), 'utf8');

test('child history projects onto the main conversation facts and paints through conversationItems', () => {
  const parent = {
    session: { id: 'ordinary', title: 'audit ordinary' },
    children: [{ id: 'child-a', state: 'settled', done: true, ok: true }],
  };
  const state = childConversationState({
    childId: 'child-a',
    history: [
      { ordinal: 0, role: 'user', text: 'child initial task' },
      { ordinal: 1, role: 'assistant', text: 'reading the renderer' },
      { ordinal: 2, role: 'assistant', text: '{"path":"src/renderer.mjs"}', tool_name: 'read_file' },
      { ordinal: 3, role: 'tool', text: 'export function renderConversation() {}', is_error: false },
      { ordinal: 4, role: 'assistant', text: '## result\n\n```ts\nconst reused = true;\n```' },
    ],
  }, parent);
  assert.equal(state.session, parent.session);
  assert.deepEqual(state.messages.map(message => message.role), ['user', 'assistant', 'assistant']);
  assert.equal(state.tools.length, 1);
  assert.equal(state.tools[0].name, 'read_file');
  assert.equal(state.tools[0].preview, 'export function renderConversation() {}');
  assert.equal(state.tools[0].status, 'success');
  const items = conversationItems(state);
  assert.ok(items.every(item => item.kind !== 'turn_receipt', 'child projection never invents main receipts'));
  assert.deepEqual(items.map(item => item.kind), ['user', 'narration', 'execution', 'final']);
  assert.equal(items[0].message.text, 'child initial task');
  assert.match(items[3].text, /## result/);
  assert.equal(items[2].execution.toolIds.length, 1);
  assert.ok(parent.session.id === 'ordinary');
});

test('child history keeps failed tools and multiple turns in the main fact structure', () => {
  const state = childConversationState({
    childId: 'child-b',
    history: [
      { ordinal: 0, role: 'user', text: 'first' },
      { ordinal: 1, role: 'assistant', text: '{"command":"false"}', tool_name: 'run_command' },
      { ordinal: 2, role: 'tool', text: 'exit: 1', is_error: true },
      { ordinal: 3, role: 'assistant', text: 'first answer' },
      { ordinal: 4, role: 'user', text: 'second' },
      { ordinal: 5, role: 'assistant', text: 'second answer' },
    ],
  }, { session: { id: 'ordinary' }, children: [{ id: 'child-b', state: 'settled', done: true, ok: true }] });
  assert.equal(state.tools[0].status, 'failed');
  assert.equal(state.tools[0].preview, 'exit: 1');
  const items = conversationItems(state);
  assert.deepEqual(items.filter(item => item.kind === 'final').map(item => item.text), ['second answer']);
  assert.ok(items.some(item => item.kind === 'narration' && item.text === 'first answer'));
  assert.ok(items.some(item => item.kind === 'execution' && item.execution.failed === 1));
});

test('child tools without a result stay unknown instead of reporting success', () => {
  const state = childConversationState({
    childId: 'child-unfinished',
    history: [
      { ordinal: 0, role: 'user', text: 'inspect' },
      { ordinal: 1, role: 'assistant', text: '{"path":"README.md"}', tool_name: 'read_file' },
    ],
  }, { session: { id: 'ordinary' } });
  assert.equal(state.tools.length, 1);
  assert.equal(state.tools[0].status, 'unknown');
  assert.equal(state.tools[0].preview, '');
  const items = conversationItems(state);
  assert.ok(items.some(item => item.kind === 'execution' && item.execution.unknown === 1));
});

test('parallel child tool results without protocol call ids never attach ambiguously', () => {
  const state = childConversationState({
    childId: 'child-parallel',
    history: [
      { ordinal: 0, role: 'user', text: 'parallel work' },
      { ordinal: 1, role: 'assistant', text: '{"path":"a.ts"}', tool_name: 'read_file' },
      { ordinal: 2, role: 'assistant', text: '{"command":"ls"}', tool_name: 'run_command' },
      { ordinal: 3, role: 'tool', text: 'file-a-body', is_error: false },
      { ordinal: 4, role: 'tool', text: 'exit: 1', is_error: true },
    ],
  }, { session: { id: 'ordinary' } });
  assert.deepEqual(state.tools.map(tool => tool.seq), [1, 2, 3, 4]);
  assert.equal(state.tools[0].name, 'read_file');
  assert.equal(state.tools[0].status, 'unknown');
  assert.equal(state.tools[0].preview, '');
  assert.equal(state.tools[1].name, 'run_command');
  assert.equal(state.tools[1].status, 'unknown');
  assert.equal(state.tools[1].preview, '');
  assert.equal(state.tools[2].preview, 'file-a-body');
  assert.equal(state.tools[2].status, 'success');
  assert.equal(state.tools[3].preview, 'exit: 1');
  assert.equal(state.tools[3].status, 'failed');
});

test('child terminal state comes from the actual child status and keeps settled Markdown final', () => {
  const settled = childConversationState({
    childId: 'child-settled',
    history: [
      { ordinal: 0, role: 'user', text: 'write result' },
      { ordinal: 1, role: 'assistant', text: '## Final\n\n```ts\nconst ok = true;\n```' },
    ],
  }, {
    session: { id: 'ordinary' },
    children: [{ id: 'child-settled', state: 'settled', done: true, ok: true }],
  });
  assert.ok(settled.turnTerminals.every(terminal => terminal.status !== 'answered'));
  assert.deepEqual(settled.turnTerminals.map(terminal => terminal.status), ['completed']);
  const settledItems = conversationItems(settled);
  assert.ok(settledItems.every(item => item.kind !== 'turn_receipt'));
  const last = settledItems.filter(item => item.kind === 'final' || item.kind === 'narration').at(-1);
  assert.equal(last.kind, 'final');
  assert.match(last.text, /## Final/);

  const running = childConversationState({
    childId: 'child-running',
    history: [
      { ordinal: 0, role: 'user', text: 'still working' },
      { ordinal: 1, role: 'assistant', text: 'partial prose' },
    ],
  }, {
    session: { id: 'ordinary' },
    children: [{ id: 'child-running', state: 'running', done: false, ok: false }],
  });
  assert.deepEqual(running.turnTerminals, []);
  const runningItems = conversationItems(running);
  assert.ok(runningItems.every(item => item.kind !== 'final'));
  assert.ok(runningItems.some(item => item.kind === 'narration' && item.text === 'partial prose'));
});

test('child context shares the main renderer and does not keep a separate body drilldown surface', () => {
  assert.match(renderer, /query_child_history/);
  assert.match(renderer, /submit_child_message/);
  assert.match(renderer, /child_history_loaded/);
  assert.match(renderer, /child_history_appended/);
  assert.match(renderer, /child_input_accepted/);
  assert.match(renderer, /child_followup_finished/);
  assert.match(renderer, /childConversationState/);
  assert.doesNotMatch(renderer, /agent-drilldown-history|agent-drilldown-facts|agent-drilldown-title/);
  assert.doesNotMatch(renderer, /未提供独立会话身份、对话历史或输入接口/);
});
