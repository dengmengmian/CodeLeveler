// Synthetic read-only peer for isolated Electron child-followup acceptance.
import { appendFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { createInterface } from 'node:readline';
if (process.argv.includes('--version')) { console.log('0.0.0-audit'); process.exit(0); }
const logPath = Reflect.get(globalThis.process, 'env')['CHILD_FOLLOWUP_LOG'];
const makeChild = (id, nickname) => ({
  id, nickname, role: 'worker', purpose: `${nickname} 任务`, title: `${nickname} 任务`,
  state: 'settled', done: true, ok: true, summary: `${nickname} 已完成`, scope: [], input_tokens: 1, output_tokens: 2,
});
const parentEvents = id => [
  { event: { type: 'user_message_added', message: { id: `${id}-u1`, role: 'user', text: '请检查主对话渲染与子 Agent 复用，给出 Markdown、代码和工具记录。' } } },
  { event: { type: 'assistant_message_started', message_id: `${id}-a1` } },
  { event: { type: 'assistant_text_delta', message_id: `${id}-a1`, delta: '我先读取渲染入口并运行验证命令，整理 **复用步骤**。' } },
  { event: { type: 'assistant_message_completed', message_id: `${id}-a1` } },
  { event: { type: 'tool_call_started', id: `${id}-t1`, name: 'read_file', arguments: JSON.stringify({ path: 'products/codeleveler/desktop/src/renderer.mjs' }), model_step: 1, answer_effect: 'work' } },
  { event: { type: 'tool_call_completed', id: `${id}-t1`, ok: true, preview: 'export function renderConversation() { /* main chat */ }' } },
  { event: { type: 'tool_call_started', id: `${id}-t2`, name: 'run_command', arguments: JSON.stringify({ command: 'npm test' }), model_step: 1, answer_effect: 'work' } },
  { event: { type: 'tool_call_completed', id: `${id}-t2`, ok: true, preview: '622 tests passed', exit_code: 0 } },
  { event: { type: 'assistant_message_started', message_id: `${id}-a2` } },
  { event: { type: 'assistant_text_delta', message_id: `${id}-a2`, delta: `## 主会话结论\n\n- 子会话沿用主聊天的 Markdown、代码块与工具折叠\n- 右侧摘要可直接进入具体子 Agent\n\n\`\`\`ts\nexport const reuseMainChat = true;\n\`\`\`\n\n> audit ${id} parent message` } },
  { event: { type: 'assistant_message_completed', message_id: `${id}-a2` } },
  { event: { type: 'turn_answered' } },
  { event: { type: 'user_message_added', message: { id: `${id}-u2`, role: 'user', text: '继续确认草稿、滚动与同级切换。' } } },
  { event: { type: 'assistant_message_started', message_id: `${id}-a3` } },
  { event: { type: 'assistant_text_delta', message_id: `${id}-a3`, delta: '已确认：草稿恢复、滚动位置、同级切换与右侧栏保持一致。' } },
  { event: { type: 'assistant_message_completed', message_id: `${id}-a3` } },
  { event: { type: 'turn_answered' } },
];
const base = id => ({
  id, goal: `audit ${id}`, repository: null, model: null, task_status: 'answered',
  messages: [{ id: `${id}-message`, role: 'assistant', text: `audit ${id} parent message` }], pending_interactions: [], active_tools: [],
  history: { entries: parentEvents(id) }, last_sequence: parentEvents(id).length,
});
const snapshots = {
  ordinary: {
    ...base('ordinary'), task_status: 'running',
    children: [makeChild('child-a', 'Child A'), makeChild('child-b', 'Child B · 分析并验证子会话渲染复用的完整过程记录')],
  },
  'bot-session': {
    ...base('bot-session'), task_status: 'running',
    children: [makeChild('bot-child', 'Bot Child')],
  },
};
const tasks = [
  { id: 'ordinary', title: 'audit ordinary', source_id: 'audit', primary_workspace: null, status: 'running' },
  { id: 'bot-session', title: 'Bot Session', source_id: 'audit', primary_workspace: null, status: 'running', identity_kind: 'bot' },
];
const bots = [{
  id: 'bot-one', name: 'Alpha', description: 'fixture bot', lifecycle: 'active', accessible_here: true,
  config_version: 1, soul_version: 1, soul: '', attention: [], pending: [],
  config: { default_workspace: null, permission_mode: 'full_access', model: null },
  sessions: [{ session_id: 'bot-session', source_id: 'audit', title: 'Bot Session', workspace: null, kind: 'projectless' }],
}];
let selected = null;
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
const runtime = (sessionId, data) => send({ event: 'runtime', session_id: sessionId, data });
const later = (ms, fn) => setTimeout(fn, ms);
const log = entry => { if (logPath) appendFileSync(logPath, JSON.stringify(entry) + '\n'); };
const childById = (sessionId, childId) => snapshots[sessionId]?.children?.find(child => child.id === childId);
const setChild = (sessionId, childId, patch) => {
  const child = childById(sessionId, childId);
  if (child) Object.assign(child, patch);
};
const finishChild = (sessionId, childId, ok, summary) => {
  setChild(sessionId, childId, { state: 'settled', done: true, ok, summary });
  runtime(sessionId, { type: 'sub_agent_state_changed', id: childId, state: 'settled' });
  runtime(sessionId, { type: 'child_followup_finished', session_id: sessionId, child_id: childId, ok, summary, stop: ok ? 'completed' : 'cancelled' });
};
const startChild = (sessionId, childId) => {
  setChild(sessionId, childId, { state: 'running', done: false, ok: false, phase: '续聊中' });
  runtime(sessionId, { type: 'sub_agent_state_changed', id: childId, state: 'running' });
  runtime(sessionId, { type: 'child_followup_started', session_id: sessionId, child_id: childId });
};
const historyFor = childId => {
  if (childId === 'child-b') return [
    { ordinal: 0, role: 'user', text: 'initial task' },
    { ordinal: 1, role: 'assistant', text: 'initial answer' },
  ];
  if (childId === 'bot-child') return [
    { ordinal: 0, role: 'user', text: 'bot initial task' },
    { ordinal: 1, role: 'assistant', text: '## Bot 子会话\n\nBot 与普通 Agent 共用同一套主聊天渲染：\n\n```js\nconst botChild = true;\n```' },
  ];
  return [
    { ordinal: 0, role: 'user', text: `${childId} initial task` },
    { ordinal: 1, role: 'assistant', text: '我先读取需要复用的主聊天渲染入口。' },
    { ordinal: 2, role: 'assistant', text: '{"path":"products/codeleveler/desktop/src/renderer.mjs"}', tool_name: 'read_file' },
    { ordinal: 3, role: 'tool', text: 'export function renderConversation() { /* main chat */ }', is_error: false },
    { ordinal: 4, role: 'assistant', text: `## ${childId} initial answer\n\n子会话沿用主聊天的 **Markdown**、代码块与工具折叠：\n\n\`\`\`ts\nexport const reused = true;\n\`\`\`` },
  ];
};
const appendHistory = (sessionId, childId, entries) => runtime(sessionId, {
  type: 'child_history_appended', session_id: sessionId, child_id: childId,
  entries: entries.map((entry, index) => ({ ordinal: index, ...entry })),
});
createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  const params = request.params ?? {};
  const reply = result => send({ id: request.id, ok: true, result });
  log({ method: request.method, params });
  if (request.method === 'list_tasks') { reply({ tasks, source_errors: [] }); return; }
  if (request.method === 'open') {
    selected = params.session_id;
    reply({ session: snapshots[selected], source_id: 'audit' });
    return;
  }
  if (request.method === 'snapshot') { reply(snapshots[params.session_id]); return; }
  if (request.method === 'providers') { reply({ providers: [], models: [], resolved_default_model: null }); return; }
  if (request.method === 'secret_scan') { reply({ findings: [], use_targets: [], use_fields: [] }); return; }
  if (request.method === 'connect') { reply({ source_id: 'audit' }); return; }
  if (request.method === 'bots_subscribe' || request.method === 'bots_unsubscribe') { reply({ subscribed: true }); return; }
  if (request.method === 'bots') {
    const botRequest = params.request ?? params;
    if (botRequest.type === 'list') reply({ bots });
    else if (botRequest.type === 'group_list') reply({ groups: [] });
    else if (botRequest.type === 'open_chat') reply({ session_id: 'bot-session' });
    else reply({});
    return;
  }
  if (request.method === 'deliver') {
    const c = params.envelope.command;
    const sessionId = params.envelope.session_id;
    log({ command: c, session_id: sessionId });
    if (c.type === 'query_session_history') {
      reply({ ok: true });
      runtime(sessionId, { type: 'session_history_loaded', query_id: c.query_id, entries: [] });
      return;
    }
    if (c.type === 'query_child_history') {
      reply({ ok: true });
      const { child_id: childId, query_id: queryId } = c;
      if (childId === 'child-b') {
        later(40, () => appendHistory(sessionId, childId, [
          { role: 'user', text: 'late question' },
          { role: 'assistant', text: 'late answer' },
        ]));
        later(80, () => appendHistory(sessionId, childId, [
          { role: 'user', text: 'late question' },
          { role: 'assistant', text: 'late answer' },
        ]));
        later(220, () => runtime(sessionId, {
          type: 'child_history_loaded', query_id: queryId, session_id: sessionId, child_id: childId,
          entries: historyFor(childId), read_only: false,
        }));
      } else {
        later(30, () => runtime(sessionId, {
          type: 'child_history_loaded', query_id: queryId, session_id: sessionId, child_id: childId,
          entries: historyFor(childId), read_only: false,
        }));
      }
      return;
    }
    if (c.type === 'submit_child_message') {
      const content = String(c.content ?? '');
      if (content.includes('reject')) {
        reply({ ok: false, error: { kind: 'rejected', message: '子 Agent 拒绝这次续聊' } });
        return;
      }
      reply({ ok: true });
      if (content.startsWith('!')) {
        later(50, () => startChild(sessionId, c.child_id));
        later(100, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-bang', text: content }));
      } else if (content.startsWith('delay')) {
        later(30, () => startChild(sessionId, c.child_id));
        later(600, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-delay', text: content }));
        later(650, () => appendHistory(sessionId, c.child_id, [
          { role: 'user', text: content },
          { role: 'assistant', text: `reply ${content}` },
        ]));
        later(800, () => finishChild(sessionId, c.child_id, true, `summary ${content}`));
      } else if (content.startsWith('noack')) {
        later(30, () => startChild(sessionId, c.child_id));
        later(240, () => finishChild(sessionId, c.child_id, true, 'finished without ack'));
      } else if (content.startsWith('dupack')) {
        later(30, () => startChild(sessionId, c.child_id));
        later(70, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-dupack', text: content }));
        later(120, () => appendHistory(sessionId, c.child_id, [
          { role: 'user', text: content },
          { role: 'assistant', text: `reply ${content}` },
        ]));
        later(240, () => finishChild(sessionId, c.child_id, true, `summary ${content}`));
        later(600, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-dupack-repeat', text: content }));
      } else if (content.startsWith('noid')) {
        later(30, () => runtime(sessionId, { type: 'child_followup_started', child_id: c.child_id }));
        later(60, () => runtime(sessionId, {
          type: 'child_history_appended', child_id: c.child_id,
          entries: [{ role: 'user', text: 'no-session-late-delta' }],
        }));
        later(90, () => runtime(sessionId, { type: 'child_followup_finished', child_id: c.child_id, ok: true, summary: 'no-session-summary', stop: 'completed' }));
      } else if (content.startsWith('long')) {
        later(30, () => startChild(sessionId, c.child_id));
        later(80, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-long', text: content }));
        later(120, () => appendHistory(sessionId, c.child_id, [{ role: 'user', text: content }]));
      } else {
        later(30, () => startChild(sessionId, c.child_id));
        later(70, () => runtime(sessionId, { type: 'child_input_accepted', session_id: sessionId, child_id: c.child_id, message_id: 'm-ok', text: content }));
        later(120, () => appendHistory(sessionId, c.child_id, [
          { role: 'user', text: content },
          { role: 'assistant', text: `reply ${content}` },
        ]));
        later(260, () => finishChild(sessionId, c.child_id, true, `summary ${content}`));
      }
      return;
    }
    if (c.type === 'cancel_child') {
      reply({ ok: true });
      log({ cancelled: { session_id: sessionId, child_id: c.child_id } });
      later(60, () => finishChild(sessionId, c.child_id, false, '已停止'));
      return;
    }
    if (c.type === 'interrupt_current_turn') {
      reply({ ok: true });
      log({ interruptedParent: sessionId });
      return;
    }
    reply({ ok: true });
    if (c.type === 'query_budget') {
      runtime(sessionId, { type: 'budget_loaded', query_id: c.query_id, status: { level: 'normal', model_tokens: 0, cost_known: false, duration_ms: 0, limits: {} } });
    }
    if (c.type === 'query_context') {
      runtime(sessionId, { type: 'context_loaded', query_id: c.query_id, accounting: null });
    }
    return;
  }
  reply({});
});
