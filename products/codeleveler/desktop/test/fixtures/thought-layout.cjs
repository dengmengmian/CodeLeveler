// Synthetic JSONL transport peer for the analysis-row presentation regression.
// No provider, Runtime or execution evidence is claimed by this fixture.
const readline = require('node:readline');
const date = '2026-10-21T08:00:00Z';
const messages = [
  { id: 'u0', role: 'user', text: '先确认一下测试范围。', seq: 0 },
  { id: 'a0', role: 'assistant', text: '上一轮已确认界面测试范围。', seq: 1 },
  { id: 'u1', role: 'user', text: '可以', seq: 2 },
];
const entries = [
  { type: 'user_message_added', message: messages[0] },
  { type: 'assistant_message_started', message_id: 'a0' },
  { type: 'assistant_text_delta', message_id: 'a0', delta: messages[1].text },
  { type: 'assistant_message_completed', message_id: 'a0' },
  { type: 'turn_answered' },
  { type: 'user_message_added', message: messages[2] },
].map(event => ({ event, turn_start: event.type === 'user_message_added' }));
const snapshot = {
  id: 'thoughts',
  goal: 'Analysis row order',
  repository: null,
  model: 'synthetic/render-fixture',
  task_status: 'running',
  messages,
  pending_interactions: [],
  active_tools: [],
};
const sessions = {
  thoughts: snapshot,
  'analysis-only': { ...snapshot, id: 'analysis-only', goal: 'Analysis only' },
  'analysis-finished': { ...snapshot, id: 'analysis-finished', goal: 'Analysis finished' },
  'analysis-retry': { ...snapshot, id: 'analysis-retry', goal: 'Analysis retry' },
};
function send(frame) {
  process.stdout.write(JSON.stringify(frame) + '\n');
}
function event(session, data) {
  send({ event: 'runtime', session_id: session, data });
}
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  const params = request.params ?? {};
  let result = {};
  if (request.method === 'list_tasks') result = {
    tasks: Object.values(sessions).map(session => ({ id: session.id, title: session.goal, source_id: 'synthetic', primary_workspace: null, status: session.task_status, created_at: date, updated_at: date, last_activity_at: date })),
    source_errors: [],
  };
  else if (request.method === 'open') result = { session: sessions[params.session_id] };
  else if (request.method === 'snapshot') result = sessions[params.session_id];
  else if (request.method === 'runtime_info') result = { synthetic: true };
  else if (request.method === 'deliver') {
    const command = params.envelope.command;
    const session = params.envelope.session_id;
    send({ id: request.id, ok: true, result: { ok: true } });
    if (command.type === 'query_session_history') setImmediate(() => {
      event(session, { type: 'session_history_loaded', query_id: command.query_id, session_id: session, entries, omitted_turns: 0 });
      if (session !== 'thoughts') {
        event(session, { type: 'reasoning_started' });
        event(session, { type: 'reasoning_delta', delta: 'Analysis without another activity.' });
        if (session === 'analysis-finished') {
          event(session, { type: 'reasoning_completed', elapsed_ms: 500 });
          event(session, { type: 'assistant_message_started', message_id: 'a2' });
          event(session, { type: 'assistant_text_delta', message_id: 'a2', delta: 'Analysis finished; response is streaming.' });
        } else if (session === 'analysis-retry') {
          event(session, { type: 'model_retrying', attempt: 2, max_attempts: 3 });
        }
        return;
      }
      event(session, { type: 'reasoning_started' });
      event(session, { type: 'reasoning_delta', delta: 'First line of reasoning.\n关于 tools/list 的检查：tools/list 走同样的 Host' });
      event(session, { type: 'reasoning_completed', elapsed_ms: 2300 });
      event(session, { type: 'assistant_message_started', message_id: 'a1' });
      event(session, { type: 'assistant_text_delta', message_id: 'a1', delta: '好，我把运营端 MCP 验证固化成回归用例。先看下 lib.sh 的辅助函数和现有用例的完整写法：' });
      event(session, { type: 'tool_call_started', id: 'read', name: 'read_file', arguments: JSON.stringify({ path: 'lib.sh' }) });
      event(session, { type: 'tool_call_completed', id: 'read', ok: true, preview: 'Fixture file content.' });
      // A mixed execution group forms at the third adjacent call.
      event(session, { type: 'tool_call_started', id: 'config', name: 'read', arguments: JSON.stringify({ path: 'config.json' }) });
      event(session, { type: 'tool_call_completed', id: 'config', ok: true, preview: '{}' });
      event(session, { type: 'tool_call_started', id: 'command', name: 'bash', arguments: JSON.stringify({ command: 'printf fixture' }) });
      event(session, { type: 'tool_call_completed', id: 'command', ok: true, preview: 'fixture', exit_code: 0 });
      event(session, { type: 'reasoning_started' });
      event(session, { type: 'reasoning_delta', delta: '正在核对第二个理由。\nThe user repeated the same question: "你好这是什么东西？" — "Hello, what is this?" Still no attachment reached this side, so I cannot guess what "this" refers to.' });
      event(session, { type: 'command_progress', label: 'git fetch --all --prune', elapsed_ms: 3000 });
    });
    return;
  } else if (request.method !== 'connect') {
    send({ id: request.id, ok: false, error: { message: 'Unsupported synthetic method', kind: 'invalid_request' } });
    return;
  }
  send({ id: request.id, ok: true, result });
});
