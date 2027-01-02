// Pure session-summary projection. Every item comes from structured Runtime
// snapshot/state fields; nothing here parses model prose or invents a status.

import {
  confirmedChangeFiles, confirmedDiffOf, conversationPlan, goalStatus, planActiveSteps,
  safeToolText, sessionWorkspaceRoot, toolPresentationKind, validDiffPath, workspaceLabel,
} from './presentation.mjs';
import { settledJobState } from './state.mjs';
import { selectBackgroundTasks } from './background-tab.mjs';

export const SUMMARY_PREVIEW_LIMIT = 4;
export const SUMMARY_DOCK_WIDTH = 300;
export const SUMMARY_CHAT_MIN = 640;
export const SUMMARY_HYSTERESIS = 32;

/**
 * Pick how the summary panel is shown. `availableWidth` is the real room left
 * for chat + summary after the left sidebar and the actual right workspace.
 * A docked panel keeps its space across a 32px hysteresis band; once hidden
 * by width the preference is still remembered by the caller.
 */
export function summaryPresentation({
  meaningful = false,
  summaryOpen = meaningful,
  workspaceOpen = false,
  availableWidth = Infinity,
  previousMode = 'none',
  temporaryOpen = false,
  sideMode = false,
} = {}) {
  if (sideMode) return 'none';
  if (workspaceOpen) return temporaryOpen ? 'float' : 'none';
  const required = SUMMARY_CHAT_MIN + SUMMARY_DOCK_WIDTH;
  if (temporaryOpen && availableWidth < required) return 'float';
  if (!summaryOpen) return 'none';
  if (previousMode === 'dock') return availableWidth >= required - SUMMARY_HYSTERESIS ? 'dock' : 'none';
  return availableWidth >= required ? 'dock' : 'none';
}

function section(id, title, items, extra = {}) {
  if (!items.length) return null;
  return { id, title, items, preview: items.slice(0, SUMMARY_PREVIEW_LIMIT), total: items.length, ...extra };
}

function sortPriority(items, rank) {
  return items
    .map((item, index) => ({ item, index, priority: rank(item) }))
    .sort((a, b) => a.priority - b.priority || a.index - b.index)
    .map(entry => entry.item);
}

function toneRank(item) {
  if (item.tone === 'error') return 0;
  if (item.tone === 'running') return 1;
  if (item.tone === 'warning') return 2;
  return 3;
}

export const GOAL_PHASE = {
  running: '执行中', queued: '待继续', waiting: '需要处理', budget: '预算停止',
  completed: '已完成', cancelled: '已取消', failed: '执行失败', unknown: '状态未知',
};

function goalSection(goal) {
  if (!goal?.objective?.trim()) return null;
  return section('goal', '当前目标', [{
    id: goal.goalId, kind: 'goal', label: goal.objective, detail: goal.detail,
  }], { phase: goal.phase, status: GOAL_PHASE[goal.phase] });
}

function planSection(state) {
  const progress = conversationPlan(state);
  if (!progress?.total) return null;
  const items = planActiveSteps(state.plan.steps).map((step, index) => ({
    id: index, kind: 'step', label: step.description, status: step.status,
  }));
  return section('plan', '执行计划', items, { progress });
}

function childItem(child) {
  const settled = child.done === true || child.state === 'settled';
  const [status, tone] = child.outcome === 'cancelled' || child.state === 'cancelled' ? ['已取消', 'warning']
    : child.state === 'interrupted' ? ['已中断', 'warning']
    : settled && child.ok === false ? ['失败', 'error']
    : settled ? ['已完成', 'done']
    : child.state === 'running' || child.done === false ? ['运行中', 'running'] : ['状态未知', 'warning'];
  const label = child.nickname || child.title || child.id;
  const detail = child.purpose || child.summary || child.phase || '';
  return { id: child.id, kind: 'child', label, detail, status, tone };
}

function groupedSection(id, title, items, action) {
  const priority = sortPriority(items.filter(item => item.tone !== 'done'), toneRank);
  const completed = items.filter(item => item.tone === 'done');
  if (completed.length) priority.push({
    id: 'settled-success', kind: 'aggregate', label: `${completed.length} 已完成`,
    count: completed.length, children: completed, tone: 'done',
  });
  return section(id, title, priority, { action, total: items.length });
}

function backgroundItem(task, active) {
  const { label, dot } = active && (!task.status || task.status === 'running')
    ? { label: '运行中', dot: 'running' } : settledJobState(task);
  const command = [task.program, ...(Array.isArray(task.args) ? task.args : [])].filter(Boolean).join(' ');
  return { id: task.task_id, kind: 'background', label: safeToolText(command) || task.task_id,
    status: label, tone: dot === 'failed' ? 'error' : dot };
}

function backgroundSection({ backgroundTasks, settledBackgroundTasks, cleared, terminals = [] }) {
  const { active, settled } = selectBackgroundTasks({ active: backgroundTasks, settled: settledBackgroundTasks, cleared });
  const rows = new Map();
  for (const job of settled) if (job?.task_id) rows.set(job.task_id, backgroundItem(job, false));
  for (const job of active) if (job?.task_id) rows.set(job.task_id, backgroundItem(job, true));
  const shells = terminals.filter(tab => tab.terminalId).map(tab => ({
    id: tab.terminalId, kind: 'terminal', label: tab.title || '终端', status: '运行中', tone: 'running',
  }));
  return groupedSection('background', '后台进程', [...rows.values(), ...shells], 'background');
}

// Session totals describe edits at application time. The independent Git
// snapshot can include other writers, old edits, and later reversions.
function changesSection({ session, tools = [], projectName }) {
  const toolIds = tools.filter(tool => confirmedDiffOf(tool)).map(tool => tool.id);
  if (!toolIds.length) return null;
  const files = confirmedChangeFiles(toolIds, tools, session);
  if (!files.length) return null;
  const root = sessionWorkspaceRoot(session);
  const project = projectName || (root ? workspaceLabel(root) : '当前会话');
  const tree = session.repository && root !== session.repository ? workspaceLabel(root) : '';
  const label = [...new Set([project, tree, session.branch].filter(Boolean))].join(' · ');
  const known = files.every(file => (file.added || file.removed) && !/^Binary files |^GIT binary patch/m.test(file.patch));
  return section('changes', '更改', [{
    id: 'confirmed', kind: 'changes', label, title: [root, '会话工具确认的累计修改，不代表当前工作树净差异'].filter(Boolean).join('\n'),
    added: known ? files.reduce((sum, file) => sum + file.added, 0) : null,
    removed: known ? files.reduce((sum, file) => sum + file.removed, 0) : null,
    count: files.length, toolIds,
  }]);
}

// A successful read is a single file, never a directory listing. Keep only
// its structured path. Opening it still goes through the workspace authority.
function readSourcePath(tool, root) {
  if (!root || typeof root !== 'string') return null;
  let args = tool.arguments;
  if (typeof args === 'string') {
    try { args = JSON.parse(args); } catch { return null; }
  }
  let path = args?.path;
  if (typeof path !== 'string') return null;
  if (path.startsWith('/')) {
    const prefix = root.endsWith('/') ? root : root + '/';
    if (!path.startsWith(prefix)) return null;
    path = path.slice(prefix.length);
  }
  if (path.startsWith('./')) path = path.slice(2);
  return path;
}

function sourcesSection({ session, messages = [], tools = [], attachments = [], presentedFiles = [] }) {
  const root = sessionWorkspaceRoot(session);
  const items = new Map();
  const image = ref => {
    if (!/^[a-f0-9]{64}$/.test(ref?.sha256)) return;
    const id = 'image:' + ref.sha256;
    if (!items.has(id)) items.set(id, { id, kind: 'image', label: ref.name || '图片', ref });
  };
  const resource = ref => {
    if (typeof ref?.url === 'string') {
      if (ref.url.includes('[已脱敏]')) return;
      let url;
      try { url = new URL(ref.url); } catch { return; }
      if (!['https:', 'http:'].includes(url.protocol) || url.username || url.password) return;
      const id = 'url:' + url.href;
      items.set(id, { id, kind: 'url', label: ref.title || ref.label || url.host, url: url.href, title: url.href });
    } else if (validDiffPath(ref?.path)) {
      const id = 'file:' + ref.path;
      if (items.has(id) || ref.path.split('/').some(part => !part || part === '.')
          || ref.path.includes('[已脱敏]') || safeToolText(ref.path) !== ref.path) return;
      items.set(id, { id, kind: 'file', label: ref.name || workspaceLabel(ref.path), title: ref.path, path: ref.path });
    } else if (ref?.id && ref.name) {
      const id = 'attachment:' + ref.id;
      items.set(id, { id, kind: 'attachment', label: ref.name, status: '无预览' });
    }
  };
  for (const item of attachments) {
    if (item.status !== 'ready') continue;
    if (item.attachment?.kind === 'image') image(item.attachment);
    else resource(item.attachment);
  }
  for (const message of messages) {
    for (const ref of message.image_refs ?? []) image(ref);
    for (const file of message.files ?? []) resource(file);
    for (const ref of message.references ?? []) resource(ref);
  }
  for (const file of presentedFiles) if (file.status === 'success') resource(file);
  for (const tool of tools) {
    for (const ref of tool.images ?? []) image(ref);
    if (tool.status !== 'success') continue;
    const kind = toolPresentationKind(tool.name);
    if (kind === 'read') {
      const path = readSourcePath(tool, root);
      if (path) resource({ path });
    }
    if (kind !== 'web') continue;
    let data;
    try { data = JSON.parse(safeToolText(tool.preview)); } catch { continue; }
    if (Array.isArray(data?.sources)) for (const source of data.sources) if (source?.url) resource(source);
  }
  return section('sources', '来源', [...items.values()]);
}

export function buildSummary(input = {}) {
  const { session, child, children = [], goal = goalStatus(input) } = input;
  if (!session) return [];
  if (child) {
    const info = { ...childItem(child), kind: 'child-info', detail: child.purpose || child.phase };
    const items = [info];
    if (child.summary) items.push({ id: 'result', kind: 'result', label: child.summary });
    return [section('agent', '子智能体', items)];
  }
  const unique = new Map(children.filter(item => item?.id).map(item => [item.id, childItem(item)]));
  return [
    goalSection(goal),
    planSection(input),
    changesSection(input),
    groupedSection('collaboration', '子智能体', [...unique.values()], 'collab'),
    backgroundSection(input),
    sourcesSection(input),
  ].filter(Boolean);
}

export function summaryIndicator({ session, plan, children = [], backgroundTasks = [], settledBackgroundTasks = [] } = {}) {
  const progress = conversationPlan({ plan, status: session?.status });
  const failed = selectBackgroundTasks({ active: backgroundTasks, settled: settledBackgroundTasks, filter: 'failed' });
  const agents = children.map(childItem);
  if (['blocked', 'failed'].includes(progress?.phase) || plan?.steps.some(step => step.status === 'failed')
      || agents.some(item => item.tone === 'error') || failed.active.length || failed.settled.length) {
    return { state: 'error', label: '会话摘要，有异常' };
  }
  if (progress?.phase === 'running') return { state: 'running', label: `执行计划，${progress.done}/${progress.total}` };
  if (agents.some(item => item.tone === 'running') || backgroundTasks.length) {
    return { state: 'running', label: '会话摘要，正在运行' };
  }
  return { state: null, label: '打开会话摘要' };
}
