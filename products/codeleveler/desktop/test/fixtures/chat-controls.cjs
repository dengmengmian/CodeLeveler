// Synthetic JSONL runtime peer for Desktop chat control layout regressions.
// It returns fixture transcripts only and claims no provider or tool work.
const readline = require('node:readline');
const shortText = 'Frontmatter 编辑体验进行可靠改进。完成真实产品验收后安全合入本地 main，不进入 R6，不启动其他大型功能开发。';
const mediumAnswer = Array.from({ length: 10 }, (_, index) => `中等长度回答第 ${index + 1} 段：用于验证滚动按钮在窗口变化、滚动位置和点击到底后的显示与隐藏。`).join('\n\n');
const railTurns = [
  {
    id: '1',
    question: '检查构建日志，解释为什么界面上的轮次导航不显示。',
    answer: [
      '第一轮回答：轮次导航需要至少两轮对话才会出现，并且应当贴着对话区左边缘垂直居中。',
      '它的当前轮要加深加长，随滚动和点击同步更新，方便在长对话里确认阅读位置。',
      '这一段的长度用于让三轮对话超过窗口高度，从而验证滚动时的当前轮切换和点击跳转。',
    ].join('\n\n'),
  },
  {
    id: '2',
    question: '把预览卡改成粗体问题加浅色回复摘录。',
    answer: [
      '第二轮回答：预览卡展示当前轮的用户问题，并在下方给出助手回复的两行浅色摘录。',
      '预览只在悬停或键盘聚焦时出现在短横线右方，不包含收藏按钮。',
      '同时不能把内部思考或工具调用数据带进预览，也不能串到相邻轮次。',
    ].join('\n\n'),
  },
  {
    id: '3',
    question: '确认长对话也能跳到最后一轮。',
    answer: [
      '第三轮回答：滚动时当前轮会加深加长，点击任意短横线会平滑跳转到对应轮次。',
      '第三轮还有足够的正文高度，保证点击中间轮次后能真实滚动到目标位置。',
      '最后一段用于验证长会话的末尾轮次仍然可达。',
    ].join('\n\n'),
  },
];
const railEntries = railTurns.flatMap(turn => [
  { at: '2026-12-24T03:30:00Z', event: { type: 'user_message_added', message: { id: `u-rail-${turn.id}`, role: 'user', text: turn.question } } },
  { event: { type: 'reasoning_started' } },
  { event: { type: 'reasoning_delta', delta: `INTERNAL-THOUGHT-SECRET-${turn.id}：只属于内部思考，不能进入预览` } },
  { event: { type: 'reasoning_completed', elapsed_ms: 18 } },
  { event: { type: 'tool_call_started', id: `call-rail-${turn.id}`, name: 'read_file', arguments: JSON.stringify({ path: `TOOL-PATH-SECRET-${turn.id}.rs` }) } },
  { event: { type: 'tool_call_completed', id: `call-rail-${turn.id}`, ok: true, preview: `TOOL-OUTPUT-SECRET-${turn.id}` } },
  { at: '2026-12-24T03:30:01Z', event: { type: 'assistant_message_started', message_id: `a-rail-${turn.id}` } },
  { at: '2026-12-24T03:30:02Z', event: { type: 'assistant_text_delta', message_id: `a-rail-${turn.id}`, delta: turn.answer } },
  { at: '2026-12-24T03:30:03Z', event: { type: 'assistant_message_completed', message_id: `a-rail-${turn.id}` } },
  { event: { type: 'turn_answered' } },
]);
const longEntries = [];
for (let index = 1; index <= 48; index += 1) {
  longEntries.push(
    { at: '2026-12-24T04:00:00Z', event: { type: 'user_message_added', message: { id: `u-long-${index}`, role: 'user', text: `长会话第 ${index} 轮问题` } } },
    { at: '2026-12-24T04:00:01Z', event: { type: 'assistant_message_started', message_id: `a-long-${index}` } },
    { at: '2026-12-24T04:00:02Z', event: { type: 'assistant_text_delta', message_id: `a-long-${index}`, delta: `长会话第 ${index} 轮回答：用于确认大量轮次时导航仍然可达。` } },
    { at: '2026-12-24T04:00:03Z', event: { type: 'assistant_message_completed', message_id: `a-long-${index}` } },
    { event: { type: 'turn_answered' } },
  );
}
const sessions = {
  awaiting: {
    entries: [{ event: { type: 'user_message_added', message: { id: 'u-wait', role: 'user', text: '等待授权' } } }],
    status: 'running',
    pending: ['a', 'b'].map(id => ({ type: 'approval', request: {
      id, call_id: id, tool: 'write_file', summary: '写入同名文件', risks: [], requires_human_consent: true,
    } })),
  },
  'short-cancel': {
    entries: [
      { at: '2026-12-24T03:27:00Z', event: { type: 'user_message_added', message: { id: 'u-short', role: 'user', text: shortText } } },
      { event: { type: 'turn_cancelled' } },
    ],
    status: 'cancelled',
  },
  medium: {
    entries: [
      { at: '2026-12-24T03:28:00Z', event: { type: 'user_message_added', message: { id: 'u-medium', role: 'user', text: '中等问题' } } },
      { at: '2026-12-24T03:28:01Z', event: { type: 'assistant_message_started', message_id: 'a-medium' } },
      { at: '2026-12-24T03:28:02Z', event: { type: 'assistant_text_delta', message_id: 'a-medium', delta: mediumAnswer } },
      { at: '2026-12-24T03:28:03Z', event: { type: 'assistant_message_completed', message_id: 'a-medium' } },
      { event: { type: 'turn_answered' } },
    ],
    status: 'answered',
  },
  rail: { entries: railEntries, status: 'answered' },
  'rail-long': { entries: longEntries, status: 'answered' },
};
const snapshotOf = id => ({ id, goal: id, repository: null, model: null, task_status: sessions[id].status, messages: [], pending_interactions: sessions[id].pending ?? [], active_tools: [], history: { entries: sessions[id].entries } });
let selected = null;
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  const params = request.params ?? {};
  const reply = result => send({ id: request.id, ok: true, result });
  if (request.method === 'list_tasks') reply({
    tasks: Object.keys(sessions).map(id => ({ id, title: id, source_id: 'layout-fixture', primary_workspace: null, status: sessions[id].status })),
    source_errors: [],
  });
  else if (request.method === 'open') { selected = params.session_id; reply({ session: snapshotOf(selected), source_id: 'layout-fixture' }); }
  else if (request.method === 'snapshot') reply(snapshotOf(params.session_id));
  else if (request.method === 'providers') reply({ providers: [], models: [], resolved_default_model: null });
  else if (request.method === 'search_settings' || request.method === 'search_save') reply({
    enabled: false, defaults: [{ id: 'local', label: 'Local' }],
    runtime_reload: { reason: 'request_failed', message: 'reload unavailable' },
  });
  else if (request.method === 'secret_scan') reply({ findings: [], use_targets: [], use_fields: [] });
  else if (request.method === 'deliver') {
    reply({ ok: true });
    const command = params.envelope.command;
    const session = params.envelope.session_id;
    if (command.type === 'query_memory') {
      send({ event: 'runtime', session_id: session, data: { type: 'memory_loaded', query_id: command.query_id,
        status: { enabled: true, rollout: 'on', global: { scope: 'global', files: [] }, workspace: { scope: 'workspace', files: [] } } } });
    } else if (command.type === 'toggle_memory') {
      send({ event: 'runtime', session_id: session, data: { type: 'memory_action_finished', query_id: command.query_id,
        result: { ok: false, message: 'toggle rejected' } } });
    } else if (command.type === 'query_session_history') {
      send({ event: 'runtime', session_id: session, data: { type: 'session_history_loaded', query_id: command.query_id, entries: sessions[session]?.entries ?? [] } });
    }
  } else reply({});
});
