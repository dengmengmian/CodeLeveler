// Test-only delayed transport: exercise waiting states without model inference.
if (process.argv.includes('--version')) { console.log('0.0.0-test'); process.exit(0); }
const readline = require('node:readline');
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
let listRequests = 0;
let selected = null;
const snapshots = Object.fromEntries(['first', 'second'].map(id => [id, {
  id, goal: `${id} conversation`, repository: null, task_status: 'answered',
  messages: [{ id: `${id}-answer`, role: 'assistant', text: `${id} history visible` }],
  pending_interactions: [], active_tools: [],
}]));
snapshots.embedded = { ...snapshots.first, id: 'embedded', goal: 'embedded history', messages: [], history: { entries: [
  {event:{type:'user_message_added',message:{id:'embedded-user',role:'user',text:'embedded input'}}},
  {event:{type:'tool_call_started',id:'embedded-tool',name:'read_file',arguments:'{}'}},
  {event:{type:'tool_call_completed',id:'embedded-tool',ok:true,preview:'embedded result'}},
], omitted_turns: 0 } };
const historyQueries = {};
snapshots.archived = { ...snapshots.first, id: 'archived', goal: 'archived navigation proof', archived: true, archived_at: '2026-01-01T00:00:00Z' };
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line), params = request.params ?? {};
  const reply = result => send({ id: request.id, ok: true, result });
  if (request.method === 'list_tasks') {
    if (++listRequests > 1) send({ event: 'fixture_refresh_started' });
    const include = params.include_archived === true;
    setTimeout(() => {
      reply({ tasks: Object.values(snapshots).filter(s => include || !s.archived).map(s => ({ id: s.id, title: s.goal, source_id: 'fixture', status: 'answered', archived: s.archived, archived_at: s.archived_at })), source_errors: [] });
      send({ event: 'fixture_directory_finished', include_archived: include });
    }, include ? 100 : 1800);
  } else if (request.method === 'open') {
    selected = params.session_id;
    setTimeout(() => reply({ session: snapshots[params.session_id], source_id: 'fixture' }), 900);
  } else if (request.method === 'snapshot') {
    send({ event: 'fixture_snapshot_started' });
    setTimeout(() => reply(snapshots[params.session_id]), 500);
  }
  else if (request.method === 'runtime_info') reply({ history_queries: historyQueries });
  else if (request.method === 'deliver') {
    const command = params.envelope.command, session = params.envelope.session_id;
    if (command.type === 'query_session_history') historyQueries[session] = (historyQueries[session] ?? 0) + 1;
    if (session !== selected) {
      send({ id: request.id, ok: false, error: { message: 'session is not selected', kind: 'invalid_request' } });
      return;
    }
    reply({ ok: true });
    if (command.type === 'query_session_history') setTimeout(() => send({ event: 'runtime', session_id: session, data: { type: 'session_history_loaded', query_id: command.query_id, entries: [] } }), 500);
    if (command.type === 'submit_message') send({ event: 'runtime', session_id: session, data: { type: 'turn_answered' } });
  } else reply({});
});
