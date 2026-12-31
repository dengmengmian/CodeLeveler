// Synthetic JSONL bridge for windowed transcript performance/interaction acceptance.
// No Runtime, provider, or real execution evidence is claimed by this fixture.
const readline = require('node:readline');
if (process.argv.includes('--version')) { console.log('0.0.0-audit'); process.exit(0); }
if (process.argv.includes('skills')) { console.log(JSON.stringify({ skills: [] })); process.exit(0); }
const date = '2026-12-30T01:00:00Z';
const send = frame => process.stdout.write(JSON.stringify(frame) + '\n');
function buildHistory(turns, toolsTotal) {
  const entries = [];
  const toolEvery = Math.max(1, Math.floor(turns / toolsTotal));
  let toolSeq = 0;
  for (let t = 0; t < turns; t += 1) {
    entries.push({ event: { type: 'user_message_added', message: { id: `u${t}`, role: 'user', text: `第 ${t + 1} 轮请求：检查并继续。` } }, turn_start: true, turn_elapsed_ms: 1200, at: date });
    entries.push({ event: { type: 'assistant_message_started', message_id: `a${t}` } });
    entries.push({ event: { type: 'assistant_text_delta', message_id: `a${t}`, delta: `第 ${t + 1} 轮回答：已完成检查并继续下一步。` } });
    entries.push({ event: { type: 'assistant_message_completed', message_id: `a${t}` } });
    if (t % toolEvery === 0 && toolSeq < toolsTotal) {
      const id = `tool-${toolSeq}`;
      entries.push({ event: { type: 'tool_call_started', id, name: 'read', arguments: JSON.stringify({ path: `src/file-${toolSeq}.ts` }), model_step: 1, answer_effect: 'bookkeeping' } });
      entries.push({ event: { type: 'tool_call_completed', id, ok: true, preview: `export const value = ${toolSeq};` } });
      toolSeq += 1;
    }
    entries.push({ event: { type: 'turn_answered' } });
  }
  return { entries, tools: toolSeq };
}
const datasets = { big: buildHistory(500, 300), huge: buildHistory(2500, 1000), mid: buildHistory(100, 50) };
// Deterministic live turn for the 5000-message huge session. The acceptance
// script mirrors these constants and asserts the exact concatenated answer.
const hugeStream = {
  userId: 'u-huge-live-1',
  messageId: 'a-huge-live-1',
  userText: '第 2501 轮请求：继续检查大会话流式输出。',
  count: 120,
  intervalMs: 100,
  delta: index => `流式片段${String(index).padStart(3, '0')}：继续检查进度；`,
};
hugeStream.fullText = Array.from({ length: hugeStream.count }, (_, index) => hugeStream.delta(index)).join('');
const snapshots = {
  big: { id: 'big', title: '1000 条消息', goal: 'large transcript', repository: null, task_status: 'answered', last_sequence: datasets.big.entries.length, messages: [], pending_interactions: [], active_tools: [] },
  huge: { id: 'huge', title: '5000 条消息', goal: 'huge transcript', repository: null, task_status: 'answered', last_sequence: datasets.huge.entries.length, messages: [], pending_interactions: [], active_tools: [] },
  mid: { id: 'mid', title: '200 条消息', goal: 'medium transcript', repository: null, task_status: 'answered', last_sequence: datasets.mid.entries.length, messages: [], pending_interactions: [], active_tools: [] },
};
const tasks = [];
for (let i = 0; i < 1000; i += 1) {
  const id = i === 0 ? 'big' : i === 1 ? 'huge' : i === 2 ? 'mid' : `filler-${i}`;
  tasks.push({ id, title: i === 0 ? '1000 条消息' : i === 1 ? '5000 条消息' : i === 2 ? '200 条消息' : `会话 ${i}`, source_id: 'synthetic', primary_workspace: null, status: 'answered', created_at: date, updated_at: date, last_activity_at: date });
}
readline.createInterface({ input: process.stdin }).on('line', line => {
  let request; try { request = JSON.parse(line); } catch { return; }
  const params = request.params ?? {};
  const reply = result => send({ id: request.id, ok: true, result });
  if (request.method === 'list_tasks') return reply({ tasks, source_errors: [] });
  if (request.method === 'open') return reply({ session: snapshots[params.session_id] ?? snapshots.mid });
  if (request.method === 'snapshot') return reply(snapshots[params.session_id] ?? snapshots.mid);
  if (request.method === 'runtime_info') return reply({ synthetic: true });
  if (request.method === 'deliver') {
    const command = params.envelope.command; const session = params.envelope.session_id;
    reply({ ok: true });
    if (command.type === 'query_session_history') {
      const data = datasets[session] ?? datasets.mid;
      setImmediate(() => send({ event: 'runtime', session_id: session, data: { type: 'session_history_loaded', query_id: command.query_id, session_id: session, entries: data.entries, omitted_turns: 0 } }));
    } else if (command.type === 'submit_message') {
      if (session === 'huge') {
        // A genuinely new turn: new user row, new assistant id, many deltas,
        // then completion, delivery commit and the answered terminal.
        send({ event: 'runtime', session_id: session, data: { type: 'user_message_added', message: { id: hugeStream.userId, role: 'user', text: hugeStream.userText } } });
        send({ event: 'runtime', session_id: session, data: { type: 'assistant_message_started', message_id: hugeStream.messageId } });
        let index = 0;
        const timer = setInterval(() => {
          send({ event: 'runtime', session_id: session, data: { type: 'assistant_text_delta', message_id: hugeStream.messageId, delta: hugeStream.delta(index) } });
          index += 1;
          if (index < hugeStream.count) return;
          clearInterval(timer);
          send({ event: 'runtime', session_id: session, data: { type: 'assistant_message_completed', message_id: hugeStream.messageId } });
          send({ event: 'runtime', session_id: session, data: { type: 'delivery_committed', text: hugeStream.fullText } });
          send({ event: 'runtime', session_id: session, data: { type: 'turn_answered' } });
        }, hugeStream.intervalMs);
      } else {
        let tick = 0;
        const timer = setInterval(() => {
          send({ event: 'runtime', session_id: session, data: { type: 'assistant_text_delta', message_id: 'a99', delta: ` streaming ${tick}` } });
          if (++tick === 100) clearInterval(timer);
        }, 20);
      }
    }
    return;
  }
  reply({ ok: true });
});
