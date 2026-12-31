// Synthetic JSONL transport peer for the Computer Use presentation
// acceptance. It projects one computer_observe availability tool result into
// the real Desktop renderer. It claims no OS access: this fixture never asks
// for accessibility, screen recording, input control, personal applications
// or screen content, and it changes no real interface. The availability
// payload below is a fixture fact rendered as a tool card; real Computer Use
// operation stays with E20.
const readline = require('node:readline');

const date = '2026-10-21T08:00:00Z';
const sessionId = 'computer-use-availability';
const userText = '检查电脑操作权限';
const answerText = '已读取电脑操作权限的可用性结果。';
const availabilityPreview = [
  'computer_observe availability (synthetic fixture, no OS access)',
  '{"accessibility":"available","screen_recording":"available","synthetic_fixture":true}',
  'COMPUTER_OBSERVE_AVAILABILITY_FIXTURE',
].join('\n');

const messages = [{ id: 'cu-answer-1', role: 'assistant', text: answerText }];
const entries = [];
let sequence = 0;

function send(frame) { process.stdout.write(JSON.stringify(frame) + '\n'); }
function event(session, data) { send({ event: 'runtime', session_id: session, data }); }
// Seed the durable history without emitting live events: the fixture is a
// read-only transport peer, so the renderer loads this record through
// query_session_history when the session is opened.
function seed(data) {
  sequence += 1;
  entries.push({
    turn_elapsed_ms: entries.length * 40,
    turn_start: data.type === 'user_message_added' && data.message.kind == null,
    event: data,
  });
}

seed({ type: 'user_message_added', message: { id: 'cu-user-1', role: 'user', text: userText } });
seed({
  type: 'tool_call_started',
  id: 'cu-observe-1',
  name: 'computer_observe',
  arguments: JSON.stringify({ action: 'availability' }),
  parallel: false,
  model_step: 1,
  answer_effect: 'bookkeeping',
});
seed({
  type: 'tool_call_completed',
  id: 'cu-observe-1',
  ok: true,
  preview: availabilityPreview,
  applied_diff: null,
  exit_code: null,
  stop: null,
});
seed({ type: 'assistant_message_started', message_id: 'cu-answer-1' });
seed({ type: 'assistant_text_delta', message_id: 'cu-answer-1', delta: answerText });
seed({ type: 'assistant_message_completed', message_id: 'cu-answer-1' });
seed({ type: 'turn_answered' });

function snapshot() {
  return {
    id: sessionId,
    goal: 'Computer Use availability presentation',
    repository: '/synthetic/computer-use',
    model: 'synthetic/render-fixture',
    task_status: 'answered',
    last_sequence: sequence,
    messages,
    pending_interactions: [],
    active_tools: [],
    plan: null,
    diff: { files: [] },
  };
}

readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  const params = request.params ?? {};
  let result = {};
  if (request.method === 'list_tasks') {
    result = {
      tasks: [{
        id: sessionId,
        title: 'Computer Use availability presentation',
        source_id: 'synthetic',
        primary_workspace: '/synthetic/computer-use',
        status: 'answered',
        created_at: date,
        updated_at: date,
        last_activity_at: date,
      }],
      source_errors: [],
    };
  } else if (request.method === 'open') {
    result = { session: snapshot() };
  } else if (request.method === 'snapshot') {
    result = snapshot();
  } else if (request.method === 'runtime_info') {
    result = { synthetic: true };
  } else if (request.method === 'deliver') {
    const command = params.envelope.command;
    const session = params.envelope.session_id;
    send({ id: request.id, ok: true, result: { ok: true } });
    if (command.type === 'query_session_history') {
      event(session, {
        type: 'session_history_loaded',
        query_id: command.query_id,
        session_id: session,
        entries: [...entries],
        omitted_turns: 0,
      });
    } else if (command.type === 'request_diff') {
      event(session, { type: 'diff_updated', query_id: command.query_id, diff: snapshot().diff });
    }
    return;
  } else if (request.method !== 'connect') {
    send({ id: request.id, ok: false, error: { message: 'Unsupported synthetic method', kind: 'invalid_request' } });
    return;
  }
  send({ id: request.id, ok: true, result });
});
