// Trajectory projection: durable runtime events become a turn-aware ledger.
// This module is presentation-only. It never invents timing, token usage, or
// system-prompt content that the runtime did not record; absent data is
// represented as `null` and surfaced by the view as unavailable.

import { goalContinuationStopLabel, planActiveSteps, receiptMarker, receiptStats, toolStatusFromOutcome } from './presentation.mjs';
import { skillDeliveryNotice } from './skills-settings.mjs';
import { terminalEvents } from './state.mjs';
import { safeToolArguments, safeToolText } from './tool-text.mjs';

const LABELS = {
  user: '用户',
  assistant: '助手',
  tool: '工具',
  context: '上下文',
  compaction: '压缩',
  shell: '用户命令',
  subagent: '子智能体',
};

const LIVE_OBSERVATIONS = new Set(['agent_activity', 'command_progress', 'turn_progress', 'notification']);

function turnEventIdentity(entry) {
  const event = entry.event ?? entry;
  if (event.type === 'assistant_message_started' && event.message_id) return `assistant:${event.message_id}`;
  if (event.type === 'tool_call_started' && event.id) return `tool:${event.id}`;
  return null;
}

/** The same settled turn can arrive through the live stream and a snapshot's
 * durable history. A runtime id, plus an equal terminal boundary, proves the
 * overlap even when replay reassigns the seed user's id. Keep observations
 * the history protocol excludes for as long as this live tail is attached. */
export function mergeTrajectoryEntries(history, live) {
  const liveEnd = live.findLastIndex(entry => terminalEvents.has(entry.event?.type ?? entry.type));
  const historyEnd = history.findLastIndex(entry => terminalEvents.has(entry.event?.type ?? entry.type));
  if (liveEnd < 0 || historyEnd < 0) return [...history, ...live];
  const liveTerminal = live[liveEnd].event ?? live[liveEnd];
  const replayedTerminal = history[historyEnd].event ?? history[historyEnd];
  if (liveTerminal.type !== replayedTerminal.type) return [...history, ...live];
  const historyStart = history.slice(0, historyEnd + 1).findLastIndex(entry => entry.turn_start);
  const replayedIdentities = new Set(history.slice(Math.max(0, historyStart), historyEnd).map(turnEventIdentity).filter(Boolean));
  if (!live.slice(0, liveEnd).some(entry => replayedIdentities.has(turnEventIdentity(entry)))) return [...history, ...live];
  const observations = live.slice(0, liveEnd)
    .filter(entry => LIVE_OBSERVATIONS.has(entry.event?.type ?? entry.type))
    .map(entry => ({ ...entry, turn_start: false }));
  return [...history.slice(0, historyEnd), ...observations, ...history.slice(historyEnd), ...live.slice(liveEnd + 1)];
}

function runtimeObservation(event) {
  switch (event.type) {
    case 'agent_activity':
      return { kind: 'progress', label: '运行活动', text: safeToolText(event.label), status: 'running' };
    case 'command_progress':
      return { kind: 'progress', label: '命令进度', text: safeToolText(event.label), status: 'running', durationMs: number(event.elapsed_ms, null) };
    case 'turn_progress': {
      const parts = [textOf(event.phase)];
      if (event.no_progress_streak > 0) parts.push(`未推进计数 ${event.no_progress_streak}`);
      return { kind: 'progress', label: event.closing ? '收尾进度' : '执行进度', text: parts.filter(Boolean).join(' · '), status: 'recorded' };
    }
    case 'notification':
      return { kind: 'notice', label: '运行通知', text: textOf(event.message), status: event.level ?? 'unknown' };
    case 'turn_yielded':
      return { kind: 'progress', label: '执行窗口已交接', text: textOf(event.reason), status: 'yielded' };
    case 'goal_continuation_stopped':
      return { kind: 'progress', label: '自动续跑已停止', text: goalContinuationStopLabel(event.consecutive_windows_without_work), status: 'stopped' };
    case 'plan_updated': {
      const steps = planActiveSteps(event.plan?.steps ?? []);
      const done = steps.filter(step => step.status === 'done').length;
      return { kind: 'progress', label: '计划更新', text: steps.length ? `${done}/${steps.length} 步` : '', status: 'recorded' };
    }
    case 'skill_delivery':
      return { kind: 'notice', label: '技能', text: skillDeliveryNotice(event.delivery) ?? '', status: 'recorded' };
    case 'goal_recap_created':
      return { kind: 'notice', label: '目标回顾', text: textOf(event.recap?.display_summary), status: 'recorded' };
    case 'away_summary':
      return { kind: 'notice', label: '回合回顾', text: textOf(event.text), status: 'recorded' };
    default:
      return null;
  }
}

function number(value, fallback = 0) {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function messageKind(event) {
  return event?.message?.kind === 'runtime_notice' ? 'context' : 'user';
}

function textOf(value) {
  return typeof value === 'string' ? value : '';
}

function usageOf(usage) {
  if (!usage || typeof usage !== 'object') return null;
  const input = Number(usage.input_tokens);
  const output = Number(usage.output_tokens);
  const cached = Number(usage.cached_input_tokens);
  const reasoning = Number(usage.reasoning_tokens);
  return {
    input: Number.isFinite(input) ? input : null,
    output: Number.isFinite(output) ? output : null,
    cached: Number.isFinite(cached) ? cached : 0,
    // Absent or null means the provider sent no breakdown. Zero is a measurement.
    ...(usage.reasoning_tokens == null || !Number.isFinite(reasoning) ? {} : { reasoning }),
  };
}

/**
 * Project the runtime's durable history entries into observation records.
 * @param {readonly {turn_elapsed_ms?:number,turn_start?:boolean,event:object}[]} entries
 * @param {{usage?:object}} [options] live token usage for the latest request
 */
export function projectTrajectory(entries, options = {}) {
  const records = [];
  const tools = new Map();
  const turnCalls = new Set();
  let turn = 1;
  let request = 0;
  let lastModelStep = 0;
  let reasoning = null;
  let assistant = null;

  const closeReasoning = status => {
    if (!reasoning) return;
    reasoning.status = status;
    if (status === 'interrupted' && reasoning.text.trim() === '') {
      const index = records.indexOf(reasoning);
      if (index >= 0) records.splice(index, 1);
    }
    reasoning = null;
  };

  const findTool = id => tools.get(`tool:${id}`);
  // The first invocation retains the existing selection/search identity.
  const recordKey = (id, index) => findTool(id) ? `tool-occurrence:${index}:${id}` : `tool:${id || index}`;
  const finishTurnCalls = () => {
    for (const call of turnCalls) if (call.status === 'running') call.status = 'unknown';
  };

  for (const [index, entry] of (entries ?? []).entries()) {
    const event = entry?.event ?? entry;
    if (!event || typeof event !== 'object') continue;
    const at = number(entry.turn_elapsed_ms, 0);
    if (entry.turn_start) {
      closeReasoning('interrupted');
      if (records.length > 0) turn += 1;
      request = 0;
      lastModelStep = 0;
      assistant = null;
      finishTurnCalls();
      turnCalls.clear();
    }
    const type = event.type;
    const observation = runtimeObservation(event);
    if (observation) {
      records.push({
        id: `${type}:${index}`, turn, request, subtype: type,
        startedMs: at, endedMs: at, durationMs: null, usage: null, ttftMs: null, seq: index,
        ...observation,
      });
      if (type === 'turn_yielded') { request = 0; lastModelStep = 0; }
    } else if (type === 'user_message_added') {
      const message = event.message ?? {};
      records.push({
        id: `user:${message.id ?? index}`,
        turn, request: 0, kind: messageKind(event),
        label: LABELS[messageKind(event)],
        subtype: 'message',
        text: textOf(message.text),
        images: Number(message.images) || 0,
        startedMs: at, endedMs: at, durationMs: null,
        status: 'completed',
        usage: null, ttftMs: null, seq: index,
      });
    } else if (type === 'reasoning_started') {
      closeReasoning('interrupted');
      request = Math.max(request, lastModelStep + 1);
      reasoning = {
        id: `reasoning:${turn}:${request}:${index}`,
        turn, request, kind: 'assistant', label: LABELS.assistant,
        subtype: 'reasoning', text: '',
        startedMs: at, endedMs: at, durationMs: null,
        status: 'running', usage: null, ttftMs: null, seq: index,
      };
      records.push(reasoning);
    } else if (type === 'reasoning_delta' && reasoning) {
      reasoning.text += textOf(event.delta);
      reasoning.endedMs = at;
    } else if (type === 'reasoning_completed' && reasoning) {
      reasoning.endedMs = at;
      reasoning.durationMs = Number.isFinite(Number(event.elapsed_ms)) ? Number(event.elapsed_ms) : null;
      closeReasoning('completed');
    } else if (type === 'assistant_message_started') {
      const id = String(event.message_id ?? '');
      assistant = {
        id: `assistant:${id || index}`,
        turn, request: Math.max(request, lastModelStep + 1),
        kind: 'assistant', label: LABELS.assistant, subtype: 'text', text: '',
        startedMs: at, endedMs: at, firstDeltaMs: null, durationMs: null,
        status: 'running', usage: null, ttftMs: null, seq: index,
      };
      request = assistant.request;
      records.push(assistant);
    } else if (type === 'assistant_text_delta') {
      if (!assistant) {
        const id = String(event.message_id ?? '');
        assistant = {
          // Continued chunks share a message id in Conversation. Trajectory
          // keeps each generation segment addressable.
          id: `assistant:${id}:${index}`,
          turn, request: Math.max(request, lastModelStep + 1),
          kind: 'assistant', label: LABELS.assistant, subtype: 'text', text: '',
          startedMs: at, endedMs: at, firstDeltaMs: at, durationMs: null,
          status: 'running', usage: null, ttftMs: null, seq: index,
        };
        request = assistant.request;
        records.push(assistant);
      }
      if (assistant.firstDeltaMs === null) {
        assistant.firstDeltaMs = at;
        assistant.ttftMs = Math.max(0, at - assistant.startedMs);
      }
      assistant.text += textOf(event.delta);
      assistant.endedMs = at;
    } else if (type === 'assistant_message_completed') {
      if (assistant) {
        assistant.endedMs = at;
        assistant.durationMs = assistant.firstDeltaMs === null
          ? null
          : Math.max(0, at - assistant.firstDeltaMs);
        assistant.status = 'completed';
        assistant = null;
      }
    } else if (type === 'assistant_attempt_reset') {
      if (assistant) {
        assistant.status = 'interrupted';
        assistant.endedMs = at;
        assistant = null;
      }
    } else if (type === 'tool_call_started') {
      closeReasoning('completed');
      const id = String(event.id ?? '');
      const prior = findTool(id);
      if (id && prior?.turn === turn && (prior.status === 'running' || prior.modelStep == null
          || !(event.model_step > prior.modelStep))) continue;
      if (Number.isFinite(Number(event.model_step))) {
        lastModelStep = Math.max(lastModelStep, Number(event.model_step));
        request = Number(event.model_step);
      } else {
        request = Math.max(request, 1);
      }
      const record = {
        id: recordKey(id, index),
        turn, request, kind: 'tool', label: LABELS.tool, subtype: 'call',
        callId: id, modelStep: event.model_step ?? null, toolName: safeToolText(event.name),
        arguments: safeToolArguments(event, {preserveFormatting:true}), preview: '',
        startedMs: at, endedMs: null, durationMs: null,
        status: 'running', ok: null, exitCode: null, appliedDiff: null,
        usage: null, ttftMs: null, seq: index,
      };
      tools.set(`tool:${id}`, record);
      turnCalls.add(record);
      records.push(record);
    } else if (type === 'tool_task_outcome') {
      const record = findTool(String(event.id ?? ''));
      if (record?.turn === turn) record.taskOutcome = event.outcome;
    } else if (type === 'tool_call_completed') {
      const id = String(event.id ?? '');
      let record = findTool(id);
      if (record?.turn === turn && record.ok !== null) continue;
      if (record?.turn !== turn) {
        record = {
          id: recordKey(id, index),
          turn, request: Math.max(request, 1), kind: 'tool', label: LABELS.tool, subtype: 'call',
          callId: id, toolName: '', arguments: '', preview: '',
          startedMs: null, endedMs: at, durationMs: null,
          status: 'unknown', ok: null, exitCode: null, appliedDiff: null,
          usage: null, ttftMs: null, seq: index,
        };
        tools.set(`tool:${id}`, record);
        turnCalls.add(record);
        records.push(record);
      }
      record.endedMs = at;
      record.durationMs = Number.isFinite(Number(event.duration_ms)) ? Number(event.duration_ms) : null;
      record.preview = safeToolText(event.preview);
      record.ok = event.ok === true;
      const status = toolStatusFromOutcome(event.ok, event.stop, record.taskOutcome);
      record.status = status === 'cancelled' ? 'stopped' : status;
      record.exitCode = Number.isFinite(Number(event.exit_code)) ? Number(event.exit_code) : null;
      record.appliedDiff = typeof event.applied_diff === 'string' ? safeToolText(event.applied_diff) : null;
    } else if (type === 'context_compacted') {
      records.push({
        id: `compaction:${index}`, turn, request: 0, kind: 'compaction', label: LABELS.compaction,
        subtype: 'compaction', text: `上下文已压缩 ${Number(event.from) || 0} → ${Number(event.to) || 0} 条`,
        startedMs: at, endedMs: at, durationMs: null, status: 'completed',
        usage: null, ttftMs: null, seq: index,
      });
    } else if (type === 'user_shell_started') {
      const id = String(event.execution_id ?? index);
      const record = {
        id: `shell:${id}`, turn, request: 0, kind: 'shell', label: LABELS.shell,
        subtype: 'shell', text: textOf(event.command), preview: '',
        startedMs: at, endedMs: null, durationMs: null, status: 'running',
        usage: null, ttftMs: null, seq: index,
      };
      tools.set(`shell:${id}`, record);
      records.push(record);
    } else if (type === 'user_shell_output' && tools.has(`shell:${String(event.execution_id)}`)) {
      const record = tools.get(`shell:${String(event.execution_id)}`);
      record.preview += textOf(event.chunk);
    } else if (type === 'user_shell_exited' && tools.has(`shell:${String(event.execution_id)}`)) {
      const record = tools.get(`shell:${String(event.execution_id)}`);
      record.endedMs = at;
      record.durationMs = Number.isFinite(Number(event.duration_ms)) ? Number(event.duration_ms) : null;
      record.status = textOf(event.status) || (event.exit_code === 0 ? 'success' : 'failed');
      record.exitCode = Number.isFinite(Number(event.exit_code)) ? Number(event.exit_code) : null;
    } else if (terminalEvents.has(type)) {
      finishTurnCalls();
      const status = type.replace(/^(turn|task)_/, '');
      const detail = textOf(event.failure?.summary) || textOf(event.reason) || textOf(event.error);
      const requirements = Array.isArray(event.requirements) ? event.requirements.filter(value => typeof value === 'string') : [];
      const elapsedMs = number(entry.turn_elapsed_ms, null);
      const stats = receiptStats({ elapsedMs, rounds: request, toolCalls: turnCalls.size });
      records.push({
        id: `terminal:${index}`, turn, request, kind: status === 'failed' ? 'failure' : 'terminal',
        label: receiptMarker(status).label, subtype: type,
        text: [stats.join(' · '), detail || (status === 'failed' ? 'Runtime 执行失败' : ''), ...requirements].filter(Boolean).join('\n'),
        startedMs: elapsedMs, endedMs: elapsedMs, durationMs: elapsedMs, status,
        usage: null, ttftMs: null, seq: index,
      });
    } else if (type === 'sub_agent_updated' || type === 'sub_agent_state_changed') {
      const id = String(event.id ?? index);
      let record = records.find(item => item.kind === 'subagent' && item.subagentId === id);
      if (!record) {
        record = {
          id: `subagent:${id}`, turn, request, kind: 'subagent', label: LABELS.subagent,
          subtype: 'subagent', subagentId: id, text: '',
          startedMs: at, endedMs: at, durationMs: null, status: 'running',
          usage: null, ttftMs: null, seq: index,
        };
        records.push(record);
      }
      record.text = textOf(event.title) || textOf(event.nickname) || record.text;
      if (event.done === true) record.status = event.ok === true ? 'completed' : 'failed';
      record.endedMs = at;
    } else if (type === 'sub_agent_activity') {
      const id = String(event.id ?? '');
      const record = records.find(item => item.kind === 'subagent' && item.subagentId === id);
      if (record) {
        record.text = [safeToolText(event.tool), safeToolText(event.preview)].filter(Boolean).join(' · ') || record.text;
        record.endedMs = at;
      }
    }
  }
  closeReasoning('running');
  if (assistant) assistant.status = 'running';

  // Attach live token usage to the latest assistant record only. Historical
  // requests remain unavailable rather than inheriting a later measurement.
  const usage = usageOf(options.usage);
  if (usage) {
    const target = [...records].reverse().find(record => record.kind === 'assistant' && record.subtype === 'text');
    if (target) target.usage = usage;
  }

  const turns = [];
  for (const record of records) {
    let bucket = turns.find(item => item.index === record.turn);
    if (!bucket) {
      bucket = { index: record.turn, records: [] };
      turns.push(bucket);
    }
    bucket.records.push(record);
  }
  for (const bucket of turns) {
    const starts = bucket.records.map(record => record.startedMs).filter(value => value !== null);
    const ends = bucket.records.map(record => record.endedMs ?? record.startedMs).filter(value => value !== null);
    bucket.startMs = starts.length ? Math.min(...starts) : null;
    bucket.endMs = ends.length ? Math.max(...ends) : null;
  }

  return {
    records,
    turns,
    system: { available: false, reason: 'Runtime 未记录系统提示词' },
    usageAvailable: usage !== null,
  };
}

/** Return the tail window of a ledger, anchored at the newest record. */
export function trajectoryWindow(records, limit) {
  const total = records.length;
  const size = Number.isInteger(limit) && limit > 0 ? limit : 50;
  if (total <= size) return { records, total, hasOlder: false };
  return { records: records.slice(-size), total, hasOlder: true };
}

/** Count turns with a settled model step, in the trajectory's request units. */
export function settledTrajectoryActivity(records) {
  const turns = new Map();
  let yieldedSteps = 0;
  for (const record of records) {
    if (record.request <= 0) continue;
    if (record.subtype === 'turn_yielded') yieldedSteps += record.request;
    else if (terminalEvents.has(record.subtype)) turns.set(record.turn, Math.max(turns.get(record.turn) ?? 0, record.request));
  }
  return { rounds: turns.size, steps: [...turns.values()].reduce((total, steps) => total + steps, yieldedSteps) };
}

/** Return the ids whose recorded text, arguments, result, or tool name match the query. */
export function searchTrajectory(records, query) {
  const needle = String(query ?? '').trim().toLowerCase();
  if (!needle) return new Set();
  const matches = new Set();
  for (const record of records) {
    const haystack = [
      record.label, record.toolName, record.arguments, record.text, record.preview,
    ].filter(Boolean).join('\n').toLowerCase();
    if (haystack.includes(needle)) matches.add(record.id);
  }
  return matches;
}

/** Project records into three timeline lanes, using recorded spans or equal slots. */
export function buildTimeline(records, actualDuration = false) {
  const laneOf = record => record.kind === 'tool' || record.kind === 'shell'
    ? 'tool'
    : record.kind === 'assistant' ? 'model' : 'input';
  if (actualDuration) {
    let total = 0;
    const items = records.map(record => {
      const start = number(record.startedMs, 0);
      const end = Math.max(start, number(record.endedMs ?? record.startedMs, start));
      total = Math.max(total, end);
      return { id: record.id, kind: record.kind, lane: laneOf(record), start, end };
    });
    return { items, total: Math.max(1, total) };
  }
  // Equal-width mode lays each lane out contiguously; actual-duration mode
  // keeps the recorded turn-relative positions and spans.
  const counts = { input: 0, model: 0, tool: 0 };
  const items = [];
  for (const record of records) {
    const lane = laneOf(record);
    const start = counts[lane];
    counts[lane] += 1;
    items.push({ id: record.id, kind: record.kind, lane, start, end: start + 1 });
  }
  return { items, total: Math.max(1, counts.input, counts.model, counts.tool) };
}

/** Compact duration text for the ledger; null/negative values stay unavailable. */
export function formatDuration(ms) {
  if (ms === null || ms === undefined || !Number.isFinite(Number(ms)) || Number(ms) < 0) return null;
  const value = Number(ms);
  if (value < 1000) return `${Math.round(value)} 毫秒`;
  if (value < 60_000) return `${(value / 1000).toFixed(value < 10_000 ? 1 : 0)} 秒`;
  return `${Math.floor(value / 60_000)} 分 ${Math.round((value % 60_000) / 1000)} 秒`;
}
