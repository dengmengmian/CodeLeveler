// Read-only visual-audit transport for answered clarification history.
if (process.argv.includes('--version')) { console.log('0.0.0-audit'); process.exit(0); }
const readline = require('node:readline');
const questionInput = {
  question: '接下来想让我做什么？',
  questions: [{
    header: '下一步',
    question: '接下来想让我做什么？',
    kind: 'single',
    options: ['编写', '排查问题'],
    allow_other: true,
  }],
};
const history = [
  { at: '2026-12-30T01:00:00Z', event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: '接下来想让我做什么？' } } },
  { at: '2026-12-30T01:00:01Z', event: { type: 'assistant_message_started', message_id: 'a1' } },
  { at: '2026-12-30T01:00:01Z', event: { type: 'assistant_text_delta', message_id: 'a1', delta: '我先确认一下下一步的方向。' } },
  { at: '2026-12-30T01:00:02Z', event: {
    type: 'tool_call_started', id: 'ask-real-1', name: 'request_user_input',
    arguments: JSON.stringify(questionInput), model_step: 1, answer_effect: 'bookkeeping',
  } },
  { at: '2026-12-30T01:00:03Z', event: { type: 'tool_call_completed', id: 'ask-real-1', ok: true, preview: '下一步: 排查问题' } },
  { at: '2026-12-30T01:00:04Z', event: { type: 'assistant_message_started', message_id: 'a2' } },
  { at: '2026-12-30T01:00:04Z', event: { type: 'assistant_text_delta', message_id: 'a2', delta: '好的，我来排查这个问题。' } },
  { at: '2026-12-30T01:00:05Z', event: { type: 'turn_answered' } },
];
const snapshot = {
  id: 'clarification-history', goal: '澄清历史展示', repository: null, model: null,
  task_status: 'answered', messages: [], pending_interactions: [], active_tools: [],
  history: { entries: history },
};
let selected = null;
function send(value) { process.stdout.write(JSON.stringify(value) + '\n'); }
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  const params = request.params ?? {};
  const reply = result => send({ id: request.id, ok: true, result });
  if (request.method === 'list_tasks') {
    reply({ tasks: [{ id: snapshot.id, title: snapshot.goal, source_id: 'audit', primary_workspace: null, status: snapshot.task_status }], source_errors: [] });
  } else if (request.method === 'open') {
    selected = params.session_id;
    reply({ session: snapshot, source_id: 'audit' });
  } else if (request.method === 'snapshot') {
    reply(snapshot);
  } else if (request.method === 'providers') {
    reply({ providers: [], models: [], resolved_default_model: null });
  } else if (request.method === 'secret_scan') {
    reply({ findings: [], use_targets: [], use_fields: [] });
  } else if (request.method === 'deliver') {
    reply({ ok: true });
    const command = params.envelope.command;
    const session = params.envelope.session_id;
    if (command.type === 'query_session_history' && session === selected) {
      send({ event: 'runtime', session_id: session, data: { type: 'session_history_loaded', query_id: command.query_id, entries: history } });
    }
  } else {
    reply({});
  }
});
