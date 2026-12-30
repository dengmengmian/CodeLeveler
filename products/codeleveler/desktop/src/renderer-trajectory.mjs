// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: trajectory.
// Factory with explicit live-binding accessors passed through `deps`.
import { renderMarkdown } from './markdown.mjs';
import { terminalEvents } from './state.mjs';
import {
  projectTrajectory, searchTrajectory, buildTimeline, formatDuration, mergeTrajectoryEntries, settledTrajectoryActivity, trajectoryWindow,
} from './trajectory.mjs';
import { el, iconNode, iconButton } from './ui.mjs';
export function createTrajectoryModule(deps) {
/* ------------------------------------------------------------- trajectory */

const TRAJECTORY_IGNORED_EVENTS = new Set([
  'token_usage', 'context_usage', 'context_loaded', 'budget_loaded',
  'session_opened', 'session_updated', 'session_history_loaded',
  'skills_loaded', 'skill_loaded', 'global_tasks_loaded',
  'observability_loaded', 'session_list', 'runtime_ready', 'model_retrying',
  'turn_finalizing', 'diff_updated', 'diff_failed', 'attachment_added',
  'attachment_processing_failed', 'prompt_suggestion', 'project_rules_loaded',
  'context_updated', 'background_tasks_reconciled',
  'unfinished_goals_loaded', 'child_contribution_loaded',
  'child_history_loaded', 'child_history_appended', 'child_input_accepted',
  'child_followup_started', 'child_followup_finished',
]);

/**
 * A frame without `last_sequence` is UNKNOWN, not older: the client protocol
 * says the anchor is absent when unknown. Discarding such a frame silently
 * drops the runtime's settled status. Only a KNOWN, older anchor is stale.
 * @param {unknown} sequence
 */
function staleSequence(sequence) {
  return typeof sequence === 'number' && sequence < deps.lastEventSeq;
}

function recordLiveTrajectory(event) {
  if (!deps.current || !event) return;
  if (event.type === 'session_history_loaded') { deps.liveTrajectory = []; deps.liveTurnStartAt = null; deps.liveTurnClosed = false; return; }
  if (TRAJECTORY_IGNORED_EVENTS.has(event.type)) return;
  const seed = event.type === 'user_message_added' && event.message?.kind == null;
  const startsTurn = seed && (deps.liveTurnClosed || !deps.liveTrajectory.some(entry => entry.turn_start));
  if (seed && deps.liveTurnClosed) {
    deps.liveTrajectory = [];
    deps.liveTurnStartAt = null;
    deps.liveTurnClosed = false;
  }
  if (deps.liveTurnStartAt === null) deps.liveTurnStartAt = Date.now();
  deps.liveTrajectory.push({
    turn_elapsed_ms: Math.max(0, Date.now() - deps.liveTurnStartAt),
    turn_start: startsTurn,
    event,
  });
  if (terminalEvents.has(event.type) || event.type === 'session_completed') deps.liveTurnClosed = true;
  if (deps.activeView === 'trajectory') scheduleTrajectory();
}

let trajectoryPaintPending = false;
function scheduleTrajectory() {
  if (trajectoryPaintPending) return;
  trajectoryPaintPending = true;
  requestAnimationFrame(() => {
    trajectoryPaintPending = false;
    if (deps.activeView === 'trajectory') renderTrajectory();
  });
}

function trajectoryProjection() {
  return projectTrajectory(mergeTrajectoryEntries(deps.history, deps.liveTrajectory), { usage: deps.current?.usage });
}

let activityProjection = null;
function conversationActivity() {
  const id = deps.current.session.id;
  const settled = deps.liveTurnClosed;
  const liveLength = settled ? deps.liveTrajectory.length : 0;
  if (activityProjection?.id === id && activityProjection.history === deps.history
    && activityProjection.live === deps.liveTrajectory && activityProjection.liveLength === liveLength) return activityProjection.value;
  const entries = settled ? mergeTrajectoryEntries(deps.history, deps.liveTrajectory) : deps.history;
  const value = settledTrajectoryActivity(projectTrajectory(entries).records);
  activityProjection = { id, history: deps.history, live: deps.liveTrajectory, liveLength, value };
  return value;
}

function trajectorySummary(record) {
  if (record.kind === 'tool') {
    const args = String(record.arguments ?? '').replace(/\s+/g, ' ').trim();
    const result = String(record.preview ?? '').replace(/\s+/g, ' ').trim();
    return `${record.toolName || '工具'} ${args}`.trim() + (result ? `  →  ${result}` : '');
  }
  if (record.kind === 'assistant') return record.text;
  return record.text;
}

function ensureTrajectoryDom() {
  const root = deps.$('trajectory-root');
  if (root.dataset.ready === '1') return root;
  root.replaceChildren();
  const toolbar = el('div', 'trajectory-toolbar');
  toolbar.setAttribute('role', 'toolbar');
  toolbar.setAttribute('aria-label', '轨迹工具栏');
  const actions = el('div', 'trajectory-actions');
  const duration = el('button', 'trajectory-toggle');
  duration.type = 'button';
  duration.dataset.trajectoryAction = 'duration';
  duration.setAttribute('aria-label', '使用实际时长');
  duration.append(iconNode('clock', { size: 16 }), el('span', undefined, '时长'));
  duration.addEventListener('click', () => {
    deps.trajectoryActualDuration = !deps.trajectoryActualDuration;
    renderTrajectory();
  });
  const turns = el('button', 'trajectory-action');
  turns.type = 'button';
  turns.dataset.trajectoryAction = 'turns';
  turns.addEventListener('click', () => {
    deps.trajectoryCollapseTurns = !deps.trajectoryCollapseTurns;
    renderTrajectory();
  });
  const calls = el('button', 'trajectory-action');
  calls.type = 'button';
  calls.dataset.trajectoryAction = 'calls';
  calls.addEventListener('click', () => {
    deps.trajectoryCollapseCalls = !deps.trajectoryCollapseCalls;
    renderTrajectory();
  });
  actions.append(duration, turns, calls);
  const search = el('label', 'trajectory-search');
  search.append(iconNode('search', { size: 12 }));
  const input = el('input');
  input.type = 'search';
  input.id = 'trajectory-search';
  input.placeholder = '搜索';
  input.setAttribute('aria-label', '搜索轨迹');
  input.addEventListener('input', () => { deps.trajectoryQuery = input.value; renderTrajectory(); });
  search.append(input);
  toolbar.append(actions, search);
  const timeline = el('div', 'trajectory-timeline');
  timeline.setAttribute('aria-label', '时间线概览；水平拖动可聚焦事件');
  const range = el('div', 'trajectory-range');
  range.hidden = true;
  const timeCursor = el('span', 'trajectory-time-cursor');
  timeCursor.hidden = true;
  timeline.append(range, timeCursor);
  const fractionAt = clientX => {
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return 0;
    const rect = track.getBoundingClientRect();
    return Math.max(0, Math.min(1, (clientX - rect.left) / Math.max(1, rect.width)));
  };
  const updateRange = (startFraction, endFraction) => {
    const domain = timelineDomain(timeline);
    const low = Math.min(startFraction, endFraction);
    const high = Math.max(startFraction, endFraction);
    deps.trajectoryRange = high - low < 0.002 ? null : { start: domain.start + low * domain.duration, end: domain.start + high * domain.duration };
    range.hidden = deps.trajectoryRange === null;
    if (deps.trajectoryRange) {
      const track = timeline.querySelector('.trajectory-lane-track');
      const trackRect = track.getBoundingClientRect();
      const hostRect = timeline.getBoundingClientRect();
      range.style.left = `${trackRect.left - hostRect.left + low * trackRect.width}px`;
      range.style.width = `${Math.max(2, (high - low) * trackRect.width)}px`;
    }
    applyTrajectoryRange();
  };
  timeline.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    if (event.target.closest('.trajectory-range')) return;
    event.preventDefault();
    deps.trajectoryRangeDrag = fractionAt(event.clientX);
    timeline.setPointerCapture(event.pointerId);
    updateRange(deps.trajectoryRangeDrag, deps.trajectoryRangeDrag);
  });
  timeline.addEventListener('pointermove', event => {
    if (deps.trajectoryRangeDrag === null) return;
    updateRange(deps.trajectoryRangeDrag, fractionAt(event.clientX));
  });
  const endDrag = event => {
    if (deps.trajectoryRangeDrag === null) return;
    updateRange(deps.trajectoryRangeDrag, fractionAt(event.clientX));
    deps.trajectoryRangeDrag = null;
  };
  timeline.addEventListener('pointerup', endDrag);
  timeline.addEventListener('pointercancel', endDrag);
  timeline.addEventListener('contextmenu', event => {
    event.preventDefault();
    if (deps.trajectoryPanMoved) { deps.trajectoryPanMoved = false; return; }
    if (deps.trajectoryViewport) return;
    deps.trajectoryRange = null;
    range.hidden = true;
    applyTrajectoryRange();
  });
  timeline.addEventListener('pointerdown', event => {
    if (event.button !== 2 || !deps.trajectoryViewport || !deps.trajectoryActualDuration) return;
    event.preventDefault();
    deps.trajectoryPanDrag = { pointerId: event.pointerId, anchorX: event.clientX, anchorStart: timelineDomain(timeline).start };
    deps.trajectoryPanMoved = false;
    timeline.setPointerCapture(event.pointerId);
    timeline.classList.add('panning');
  });
  timeline.addEventListener('pointermove', event => {
    if (deps.trajectoryActualDuration) {
      const domain = timelineDomain(timeline);
      const track = timeline.querySelector('.trajectory-lane-track');
      if (track) {
        const trackRect = track.getBoundingClientRect();
        const fraction = Math.max(0, Math.min(1, (event.clientX - trackRect.left) / Math.max(1, trackRect.width)));
        timeCursor.textContent = formatDuration(domain.start + fraction * domain.duration) ?? '';
        timeCursor.style.left = `${trackRect.left - timeline.getBoundingClientRect().left + fraction * trackRect.width}px`;
        timeCursor.hidden = false;
      }
    }
    if (!deps.trajectoryPanDrag) return;
    deps.trajectoryPanMoved = true;
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return;
    const domain = timelineDomain(timeline);
    const delta = (event.clientX - deps.trajectoryPanDrag.anchorX) / Math.max(1, track.getBoundingClientRect().width);
    const fullStart = domain.fullStart;
    const maxStart = domain.fullStart + domain.fullDuration - domain.duration;
    const start = Math.min(Math.max(deps.trajectoryPanDrag.anchorStart - delta * domain.duration, fullStart), maxStart);
    deps.trajectoryViewport = { start, end: start + domain.duration };
    renderTrajectoryTimeline(timeline, timeline._records ?? []);
    applyTrajectoryRange();
  });
  const endPan = event => {
    if (!deps.trajectoryPanDrag || deps.trajectoryPanDrag.pointerId !== event.pointerId) return;
    deps.trajectoryPanDrag = null;
    timeline.classList.remove('panning');
  };
  timeline.addEventListener('pointerup', endPan);
  timeline.addEventListener('pointercancel', endPan);
  timeline.addEventListener('pointerleave', () => { timeCursor.hidden = true; });
  timeline.addEventListener('wheel', event => {
    if (!deps.trajectoryActualDuration || !timeline._records?.length) return;
    event.preventDefault();
    const domain = timelineDomain(timeline);
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return;
    const trackRect = track.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - trackRect.left) / Math.max(1, trackRect.width)));
    const nextDuration = Math.min(domain.fullDuration, Math.max(Math.min(20, domain.fullDuration), domain.duration * Math.exp(event.deltaY * 0.0015)));
    if (nextDuration >= domain.fullDuration * 0.999) {
      deps.trajectoryViewport = null;
      renderTrajectoryTimeline(timeline, timeline._records);
      applyTrajectoryRange();
      return;
    }
    const anchorTime = domain.start + fraction * domain.duration;
    const start = Math.min(Math.max(anchorTime - fraction * nextDuration, domain.fullStart), domain.fullStart + domain.fullDuration - nextDuration);
    deps.trajectoryViewport = { start, end: start + nextDuration };
    renderTrajectoryTimeline(timeline, timeline._records);
    applyTrajectoryRange();
  }, { passive: false });
  const body = el('div', 'trajectory-body');
  const ledger = el('div', 'trajectory-ledger');
  ledger.tabIndex = 0;
  ledger.addEventListener('scroll', () => {
    deps.trajectoryPinned = ledger.scrollHeight - ledger.scrollTop - ledger.clientHeight < 80;
  });
  ledger.addEventListener('keydown', event => {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End', 'Enter'].includes(event.key)) return;
    const rows = [...ledger.querySelectorAll('.trajectory-row[data-id]')];
    if (!rows.length) return;
    if (event.key === 'Enter') {
      if (deps.trajectorySelectedId) { event.preventDefault(); renderTrajectory(); }
      return;
    }
    event.preventDefault();
    const currentIndex = rows.findIndex(row => row.dataset.id === deps.trajectorySelectedId);
    const index = event.key === 'Home' ? 0
      : event.key === 'End' ? rows.length - 1
      : Math.max(0, Math.min(rows.length - 1, (currentIndex < 0 ? 0 : currentIndex) + (event.key === 'ArrowDown' ? 1 : -1)));
    deps.trajectorySelectedId = rows[index].dataset.id;
    deps.trajectoryDetailTab = 'overview';
    renderTrajectory();
    requestAnimationFrame(() => deps.$('trajectory-root')?.querySelector(`.trajectory-row[data-id="${deps.trajectorySelectedId}"]`)?.focus());
  });
  const separator = el('div', 'trajectory-detail-resize');
  separator.setAttribute('role', 'separator');
  separator.setAttribute('aria-label', '调整事件详情宽度');
  separator.setAttribute('aria-orientation', 'vertical');
  separator.tabIndex = 0;
  separator.hidden = true;
  const detail = el('div', 'trajectory-detail');
  detail.hidden = true;
  body.append(ledger, separator, detail);
  root.append(toolbar, timeline, body);
  separator.addEventListener('pointerdown', event => {
    if (detail.hidden) return;
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = deps.trajectoryDetailWidth;
    separator.setPointerCapture(event.pointerId);
    const move = moveEvent => {
      deps.trajectoryDetailWidth = Math.max(240, Math.min(Math.round(root.clientWidth * 0.6), startWidth + startX - moveEvent.clientX));
      detail.style.width = `${deps.trajectoryDetailWidth}px`;
    };
    const up = () => {
      separator.removeEventListener('pointermove', move);
      separator.removeEventListener('pointerup', up);
    };
    separator.addEventListener('pointermove', move);
    separator.addEventListener('pointerup', up);
  });
  root.dataset.ready = '1';
  return root;
}

function renderTrajectoryTimeline(host, records) {
  for (const child of [...host.querySelectorAll('.trajectory-lane')]) child.remove();
  const timeline = buildTimeline(records, deps.trajectoryActualDuration);
  host._records = records;
  let fullStart = Infinity;
  let fullEnd = 0;
  for (const item of timeline.items) {
    fullStart = Math.min(fullStart, item.start);
    fullEnd = Math.max(fullEnd, item.end);
  }
  if (!timeline.items.length || !Number.isFinite(fullStart)) { fullStart = 0; fullEnd = timeline.total; }
  const fullDuration = Math.max(1, fullEnd - fullStart);
  host.dataset.fullStart = String(fullStart);
  host.dataset.fullDuration = String(fullDuration);
  host.dataset.total = String(timeline.total);
  if (deps.trajectoryActualDuration && deps.trajectoryViewport) {
    const start = Math.max(fullStart, Math.min(deps.trajectoryViewport.start, fullEnd - 1));
    const end = Math.min(fullEnd, Math.max(start + 1, deps.trajectoryViewport.end));
    if (end - start >= fullDuration * 0.999) deps.trajectoryViewport = null;
    else deps.trajectoryViewport = { start, end };
  }
  const domainStart = deps.trajectoryActualDuration && deps.trajectoryViewport ? deps.trajectoryViewport.start : fullStart;
  const domainDuration = deps.trajectoryActualDuration && deps.trajectoryViewport ? deps.trajectoryViewport.end - deps.trajectoryViewport.start : fullDuration;
  host.dataset.domainStart = String(domainStart);
  host.dataset.domainDuration = String(domainDuration);
  const lanes = [['input', '输入'], ['model', '模型'], ['tool', '工具']];
  for (const [laneId, label] of lanes) {
    const row = el('div', 'trajectory-lane');
    row.append(el('span', 'trajectory-lane-label', label));
    const track = el('div', 'trajectory-lane-track');
    for (const item of timeline.items.filter(entry => entry.lane === laneId)) {
      if (item.end < domainStart || item.start > domainStart + domainDuration) continue;
      const bar = el('span', 'trajectory-bar');
      bar.dataset.kind = item.kind;
      bar.dataset.start = String(item.start);
      bar.dataset.end = String(item.end);
      bar.style.left = `${((item.start - domainStart) / domainDuration) * 100}%`;
      bar.style.width = `max(2px, calc(${((item.end - item.start) / domainDuration) * 100}% - 2px))`;
      const record = records.find(entry => entry.id === item.id);
      bar.title = record ? `${record.label} · ${formatDuration(record.startedMs) ?? '计时不可用'}` : '';
      track.append(bar);
    }
    row.append(track);
    host.append(row);
  }
}

function timelineDomain(timeline) {
  return {
    start: Number(timeline?.dataset.domainStart) || 0,
    duration: Math.max(1, Number(timeline?.dataset.domainDuration) || 1),
    fullStart: Number(timeline?.dataset.fullStart) || 0,
    fullDuration: Math.max(1, Number(timeline?.dataset.fullDuration) || 1),
  };
}

function applyTrajectoryRange() {
  const root = deps.$('trajectory-root');
  if (!root) return;
  const timelineEl = root.querySelector('.trajectory-timeline');
  const domain = timelineDomain(timelineEl);
  const overlay = root.querySelector('.trajectory-range');
  if (overlay) {
    overlay.hidden = deps.trajectoryRange === null;
    if (deps.trajectoryRange) {
      const timeline = timelineEl;
      const track = timeline?.querySelector('.trajectory-lane-track');
      if (timeline && track) {
        const trackRect = track.getBoundingClientRect();
        const hostRect = timeline.getBoundingClientRect();
        const low = Math.max(0, Math.min((deps.trajectoryRange.start - domain.start) / domain.duration, (deps.trajectoryRange.end - domain.start) / domain.duration));
        const high = Math.min(1, Math.max((deps.trajectoryRange.start - domain.start) / domain.duration, (deps.trajectoryRange.end - domain.start) / domain.duration));
        overlay.style.left = `${trackRect.left - hostRect.left + low * trackRect.width}px`;
        overlay.style.width = `${Math.max(2, (high - low) * trackRect.width)}px`;
      }
    }
  }
  for (const row of root.querySelectorAll('.trajectory-row[data-start]')) {
    const start = Number(row.dataset.start);
    const end = Number(row.dataset.end);
    row.toggleAttribute('data-outside', !!deps.trajectoryRange && (end < deps.trajectoryRange.start || start > deps.trajectoryRange.end));
  }
  for (const bar of root.querySelectorAll('.trajectory-bar')) {
    const start = Number(bar.dataset.start);
    const end = Number(bar.dataset.end);
    bar.toggleAttribute('data-outside', !!deps.trajectoryRange && (end < deps.trajectoryRange.start || start > deps.trajectoryRange.end));
  }
}

function trajectoryDetailTabs(record) {
  if (record.kind === 'tool') {
    const tabs = [['overview', '概述'], ['payload', '参数'], ['result', '结果']];
    if (record.appliedDiff) tabs.push(['diff', '差异']);
    tabs.push(['schema', 'Schema'], ['timing', '计时']);
    return tabs;
  }
  if (record.kind === 'assistant') {
    const tabs = [['overview', '概述'], ['preview', '预览']];
    if (record.usage) tabs.push(['usage', '用量']);
    tabs.push(['raw', '原始内容']);
    return tabs;
  }
  return [['overview', '概述'], ['raw', '原始内容']];
}

function detailCodeBlock(text, { empty = '不可用' } = {}) {
  if (!text) return el('div', 'trajectory-detail-empty', empty);
  const pre = el('pre', 'trajectory-code');
  pre.textContent = text;
  return pre;
}

function detailRow(label, value, { tone = '' } = {}) {
  const row = el('div', 'trajectory-detail-row');
  row.append(el('span', 'trajectory-detail-label', label));
  const cell = el('span', 'trajectory-detail-value', value);
  if (tone) cell.dataset.tone = tone;
  row.append(cell);
  return row;
}

function renderTrajectoryDetail(host, record, projection) {
  if (!record) { host.hidden = true; return; }
  const root = deps.$('trajectory-root');
  host.hidden = false;
  host.style.width = `${deps.trajectoryDetailWidth}px`;
  const separator = root.querySelector('.trajectory-detail-resize');
  if (separator) separator.hidden = false;
  const head = el('div', 'trajectory-detail-head');
  const title = el('div', 'trajectory-detail-title');
  title.append(el('span', 'trajectory-detail-kind', record.label));
  title.append(el('span', 'trajectory-detail-context', `第 ${record.turn} 轮${record.request ? ` · 第 ${record.request} 步` : ''}`));
  const close = iconButton('close', '关闭详情', { size: 15, tooltip: '关闭详情' });
  close.addEventListener('click', () => {
    deps.trajectorySelectedId = null;
    renderTrajectory();
  });
  head.append(title, close);
  const tabs = el('div', 'trajectory-detail-tabs');
  const tabsSpec = trajectoryDetailTabs(record);
  if (!tabsSpec.some(([id]) => id === deps.trajectoryDetailTab)) deps.trajectoryDetailTab = 'overview';
  for (const [id, label] of tabsSpec) {
    const button = el('button', 'trajectory-detail-tab', label);
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', String(deps.trajectoryDetailTab === id));
    button.addEventListener('click', () => { deps.trajectoryDetailTab = id; renderTrajectory(); });
    tabs.append(button);
  }
  const body = el('div', 'trajectory-detail-body');
  const usage = record.usage;
  if (deps.trajectoryDetailTab === 'overview') {
    const layer = record.kind === 'user' ? '用户消息' : record.kind === 'tool' || record.kind === 'assistant' ? '助手消息' : record.kind === 'context' ? '上下文' : record.label;
    body.append(detailRow('层级', layer));
    body.append(detailRow('状态', trajectoryStatusLabel(record.status)));
    if (record.kind === 'tool') {
      body.append(trajectorySection('参数', detailCodeBlock(record.arguments, { empty: '参数不可用' })));
      body.append(trajectorySection('结果', detailCodeBlock(record.preview, { empty: '结果不可用' })));
      body.append(trajectorySection('Schema', el('div', 'trajectory-detail-empty', 'Schema 不可用：Runtime 未记录工具 schema')));
    } else {
      if (record.kind === 'user') body.append(detailRow('图片', String(record.images ?? 0)));
      body.append(detailRow('Token 用量', usage ? `输入 ${usage.input ?? '?'} · 输出 ${usage.output ?? '?'}${usage.cached ? ` · 缓存 ${usage.cached}` : ''}` : '不可用（Runtime 未持久化用量）'));
      body.append(detailRow('时长', formatDuration(record.durationMs) ?? '不可用'));
      const markdown = el('div', 'markdown trajectory-detail-markdown');
      renderMarkdown(markdown, record.text || '（无文本）', { onLink: deps.openMessageLink });
      body.append(trajectorySection('预览', markdown));
    }
    const timing = el('div', 'trajectory-detail-timing');
    timing.append(
      detailRow('轮内偏移', formatDuration(record.startedMs) ?? '不可用'),
      detailRow('总时长', formatDuration(record.durationMs) ?? '不可用'),
      detailRow('首 token 延迟', record.kind === 'assistant' ? (formatDuration(record.ttftMs) ?? '不可用') : '不适用于此记录'),
      detailRow('生成', record.kind === 'assistant' ? (formatDuration(record.durationMs) ?? '不可用') : '不适用于此记录'),
      detailRow('吞吐量', usage && record.durationMs ? '不可用（Runtime 未记录生成 token 时间）' : '不可用'),
    );
    body.append(trajectorySection('请求计时', timing));
  } else if (deps.trajectoryDetailTab === 'payload') {
    body.append(detailCodeBlock(record.arguments, { empty: '参数不可用' }));
  } else if (deps.trajectoryDetailTab === 'result') {
    body.append(detailCodeBlock(record.preview, { empty: '结果不可用' }));
  } else if (deps.trajectoryDetailTab === 'diff') {
    body.append(detailCodeBlock(record.appliedDiff, { empty: '差异不可用' }));
  } else if (deps.trajectoryDetailTab === 'usage') {
    const value = record.usage;
    if (!value) body.append(el('div', 'trajectory-detail-empty', 'Token 用量不可用：Runtime 未持久化该请求的用量'));
    else {
      body.append(
        detailRow('输入', value.input === null ? '未知' : String(value.input)),
        detailRow('输出', value.output === null ? '未知' : String(value.output)),
        detailRow('缓存读', String(value.cached ?? 0)),
        ...(value.reasoning === undefined ? [] : [detailRow('推理', String(value.reasoning))]),
      );
    }
  } else if (deps.trajectoryDetailTab === 'schema') {
    body.append(el('div', 'trajectory-detail-empty', 'Schema 不可用：Runtime 未记录工具 schema'));
  } else if (deps.trajectoryDetailTab === 'timing') {
    body.append(
      detailRow('开始时间', `${formatDuration(record.startedMs) ?? '不可用'}（轮内偏移）`),
      detailRow('总时长', formatDuration(record.durationMs) ?? '不可用'),
      detailRow('首 token 延迟', formatDuration(record.ttftMs) ?? '不可用'),
      detailRow('生成', record.kind === 'assistant' ? (formatDuration(record.durationMs) ?? '不可用') : '不适用'),
    );
  } else if (deps.trajectoryDetailTab === 'preview') {
    const markdown = el('div', 'markdown trajectory-detail-markdown');
    renderMarkdown(markdown, record.text || '（无文本）', { onLink: deps.openMessageLink });
    body.append(markdown);
  } else if (deps.trajectoryDetailTab === 'raw') {
    body.append(detailCodeBlock(JSON.stringify({
      kind: record.kind, subtype: record.subtype, status: record.status,
      text: record.text, tool: record.toolName, arguments: record.arguments,
      result: record.preview, usage: record.usage, timing: {
        startedMs: record.startedMs, durationMs: record.durationMs, ttftMs: record.ttftMs,
      },
    }, null, 2), { empty: '原始内容不可用' }));
  }
  host.replaceChildren(head, tabs, body);
}

function trajectoryStatusLabel(status) {
  return {
    success: '已完成', completed: '已完成', failed: '失败', running: '进行中',
    stopped: '已停止', unknown: '结果未知', interrupted: '已中断', recorded: '已记录', yielded: '已交接',
    info: '信息', warning: '警告', error: '错误',
  }[status] ?? status ?? '未知';
}

function trajectorySection(title, content) {
  const section = el('section', 'trajectory-detail-section');
  const heading = el('h3', 'trajectory-detail-heading');
  heading.append(el('span', undefined, title), iconNode('chevronRight', { size: 12 }));
  section.append(heading, content);
  return section;
}

function renderTrajectory() {
  const root = ensureTrajectoryDom();
  const active = !!deps.current && !deps.isHome() && deps.$('entry-page').hidden && deps.activeView === 'trajectory' && !deps.agentDrilldown;
  root.hidden = !active;
  deps.$('conversation-viewport').hidden = active;
  if (!active) {
    const separator = root.querySelector('.trajectory-detail-resize');
    if (separator) separator.hidden = true;
    return;
  }
  const projection = trajectoryProjection();
  const records = projection.records;
  const windowed = trajectoryWindow(records, deps.trajectoryNodeLimit);
  const windowIds = new Set(windowed.records.map(record => record.id));
  const duration = root.querySelector('[data-trajectory-action="duration"]');
  duration.setAttribute('aria-pressed', String(deps.trajectoryActualDuration));
  duration.title = deps.trajectoryActualDuration ? '使用等宽时长' : '使用实际时长';
  const turns = root.querySelector('[data-trajectory-action="turns"]');
  turns.setAttribute('aria-label', deps.trajectoryCollapseTurns ? '展开所有轮次' : '收起所有轮次');
  turns.setAttribute('aria-pressed', String(deps.trajectoryCollapseTurns));
  turns.replaceChildren(iconNode(deps.trajectoryCollapseTurns ? 'plus' : 'minus', { size: 12 }), el('span', undefined, '轮次'));
  const calls = root.querySelector('[data-trajectory-action="calls"]');
  calls.setAttribute('aria-label', deps.trajectoryCollapseCalls ? '展开所有调用' : '收起所有调用');
  calls.setAttribute('aria-pressed', String(deps.trajectoryCollapseCalls));
  calls.replaceChildren(iconNode(deps.trajectoryCollapseCalls ? 'plus' : 'minus', { size: 12 }), el('span', undefined, '调用'));
  const search = root.querySelector('#trajectory-search');
  if (search.value !== deps.trajectoryQuery) search.value = deps.trajectoryQuery;
  renderTrajectoryTimeline(root.querySelector('.trajectory-timeline'), records);
  const ledger = root.querySelector('.trajectory-ledger');
  const matches = searchTrajectory(records, deps.trajectoryQuery);
  const filtering = deps.trajectoryQuery.trim() !== '';
  const table = el('table', 'trajectory-table');
  table.setAttribute('role', 'grid');
  const colgroup = el('colgroup');
  const eventCol = el('col', 'trajectory-event-column');
  const contentCol = el('col');
  colgroup.append(eventCol, contentCol);
  table.append(colgroup);
  const tbody = el('tbody');
  const selected = records.find(record => record.id === deps.trajectorySelectedId) ?? null;
  if (!selected && deps.trajectorySelectedId) deps.trajectorySelectedId = null;
  let rendered = 0;
  if (!filtering && windowed.hasOlder) {
    const row = el('tr', 'trajectory-history-row');
    const cell = el('td');
    cell.colSpan = 2;
    const button = el('button', 'trajectory-history-button');
    button.type = 'button';
    button.append(iconNode('chevronUp', { size: 12 }), el('span', undefined, `加载更早（已显示最近 ${windowed.records.length} / ${windowed.total} 条）`));
    button.addEventListener('click', () => {
      deps.trajectoryPinned = false;
      deps.trajectoryNodeLimit += 50;
      renderTrajectory();
    });
    cell.append(button);
    row.append(cell);
    tbody.append(row);
  }
  const systemVisible = !filtering;
  if (systemVisible) {
    const row = el('tr', 'trajectory-row trajectory-system-row');
    row.dataset.kind = 'system';
    const typeCell = el('td', 'trajectory-type-cell');
    const chip = el('span', 'trajectory-kind', '系统');
    chip.dataset.kind = 'system';
    typeCell.append(chip);
    const contentCell = el('td', 'trajectory-content-cell');
    contentCell.append(el('span', 'trajectory-summary', '初始系统提示词 · 不可用：Runtime 未记录系统提示词'));
    row.append(typeCell, contentCell);
    tbody.append(row);
  }
  for (const turn of projection.turns) {
    const visible = turn.records.filter(record => filtering ? matches.has(record.id) : windowIds.has(record.id));
    if (filtering && visible.length === 0) continue;
    if (deps.trajectoryCollapseTurns) {
      // Collapsed turns keep one summary row; the expanded ledger carries the
      // turn label inside the first row's gutter like the reference.
      const group = el('tr', 'trajectory-group-row');
      const groupCell = el('td');
      groupCell.colSpan = 2;
      const groupButton = el('button', 'trajectory-group-toggle');
      groupButton.type = 'button';
      groupButton.setAttribute('aria-expanded', 'false');
      groupButton.append(el('span', 'trajectory-turn-label', `第 ${turn.index} 轮`));
      groupButton.append(el('span', 'trajectory-turn-summary', `${visible.length} 条记录`));
      groupButton.addEventListener('click', () => { deps.trajectoryCollapseTurns = false; renderTrajectory(); });
      groupCell.append(groupButton);
      group.append(groupCell);
      tbody.append(group);
      rendered += 1;
      continue;
    }
    let firstShown = true;
    let priorRequest = null;
    for (const record of visible) {
      if (deps.trajectoryCollapseCalls && record.kind === 'tool') continue;
      const row = el('tr', 'trajectory-row');
      row.tabIndex = record.id === deps.trajectorySelectedId ? 0 : -1;
      row.setAttribute('role', 'row');
      row.dataset.id = record.id;
      row.dataset.kind = record.kind;
      row.dataset.start = String(record.startedMs ?? 0);
      row.dataset.end = String(record.endedMs ?? record.startedMs ?? 0);
      if (record.id === deps.trajectorySelectedId) row.setAttribute('aria-selected', 'true');
      const typeCell = el('td', 'trajectory-type-cell');
      if (firstShown) {
        typeCell.append(el('span', 'trajectory-turn-label', `第 ${turn.index} 轮`));
      } else if (record.request && record.request !== priorRequest) {
        const requestButton = el('button', 'trajectory-request-button', `#${record.request}`);
        requestButton.type = 'button';
        requestButton.setAttribute('aria-label', `请求 #${record.request}`);
        requestButton.title = `请求 #${record.request}`;
        requestButton.addEventListener('click', event => {
          event.stopPropagation();
          deps.trajectorySelectedId = record.id;
          deps.trajectoryDetailTab = 'overview';
          renderTrajectory();
        });
        typeCell.append(requestButton);
      }
      priorRequest = record.request || priorRequest;
      const chip = el('span', 'trajectory-kind', record.label);
      chip.dataset.kind = record.kind;
      typeCell.append(chip);
      const contentCell = el('td', 'trajectory-content-cell');
      contentCell.append(el('span', 'trajectory-summary', trajectorySummary(record) || '（空）'));
      if (record.kind === 'user' && record.images > 0) contentCell.append(el('span', 'trajectory-status', `图片 × ${record.images}`));
      if (record.kind === 'tool' && record.status !== 'success') contentCell.append(el('span', 'trajectory-status', record.status === 'running' ? '运行中' : record.status === 'failed' ? '失败' : record.status === 'stopped' ? '已停止' : '未知'));
      row.append(typeCell, contentCell);
      row.addEventListener('click', () => {
        deps.trajectorySelectedId = record.id;
        deps.trajectoryDetailTab = 'overview';
        renderTrajectory();
      });
      tbody.append(row);
      firstShown = false;
      rendered += 1;
    }
  }
  if (filtering && rendered === 0) {
    const row = el('tr', 'trajectory-empty-row');
    const cell = el('td');
    cell.colSpan = 2;
    cell.textContent = '无匹配记录';
    row.append(cell);
    tbody.append(row);
  }
  if (!records.length) {
    const row = el('tr', 'trajectory-empty-row');
    const cell = el('td');
    cell.colSpan = 2;
    cell.textContent = '暂无轨迹记录。Runtime 还没有为这个会话记录事件。';
    row.append(cell);
    tbody.append(row);
  }
  table.append(tbody);
  const scrollTop = ledger.scrollTop;
  ledger.replaceChildren(table);
  applyTrajectoryRange();
  if (deps.trajectoryPinned) ledger.scrollTop = ledger.scrollHeight;
  else ledger.scrollTop = scrollTop;
  const detailHost = root.querySelector('.trajectory-detail');
  renderTrajectoryDetail(detailHost, selected, projection);
  if (!selected) {
    detailHost.hidden = true;
    const separator = root.querySelector('.trajectory-detail-resize');
    if (separator) separator.hidden = true;
  }
}
  return {
    staleSequence,
    recordLiveTrajectory,
    conversationActivity,
    renderTrajectory,
  };
}