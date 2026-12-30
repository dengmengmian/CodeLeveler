// Pure session-summary projection. Every item comes from structured Runtime
// snapshot/state fields; nothing here parses model prose or invents a status.

export const SUMMARY_PREVIEW_LIMIT = 4;
export const SUMMARY_DOCK_WIDTH = 300;
export const SUMMARY_CHAT_MIN = 640;
export const SUMMARY_HYSTERESIS = 32;

const TASK_STATUS = {
  running: ['运行中', 'running'],
  failed: ['失败', 'error'],
  completed: ['已完成', 'done'],
  cancelled: ['已停止', 'warning'],
  unknown: ['状态未知', 'error'],
  lost: ['已丢失', 'error'],
  conflict: ['记录冲突', 'error'],
};

const CHILD_STATUS = {
  running: ['运行中', 'running'],
  interrupted: ['已中断', 'warning'],
  settled: ['已完成', 'done'],
};

/**
 * Pick how the summary panel is shown. `availableWidth` is the real room left
 * for chat + summary after the left sidebar and the actual right workspace.
 * A docked panel keeps its space across a 32px hysteresis band; once hidden
 * by width the preference is still remembered by the caller.
 */
export function summaryPresentation({
  summaryOpen = false,
  availableWidth = Infinity,
  previousMode = 'none',
  temporaryOpen = false,
  sideMode = false,
} = {}) {
  if (sideMode) return 'none';
  const required = SUMMARY_CHAT_MIN + SUMMARY_DOCK_WIDTH;
  if (temporaryOpen && availableWidth < required) return 'float';
  if (!summaryOpen) return 'none';
  if (previousMode === 'dock') return availableWidth >= required - SUMMARY_HYSTERESIS ? 'dock' : 'none';
  return availableWidth >= required ? 'dock' : 'none';
}

function formatElapsed(ms) {
  if (!Number.isFinite(ms) || ms < 0) return '';
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds} 秒`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} 分 ${seconds % 60} 秒`;
  return `${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分`;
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

function aggregateItem(kind, items) {
  if (!items.length) return null;
  return {
    id: 'settled-success',
    label: `已完成 ${items.length}`,
    title: items.map(item => item.label).join('、'),
    detail: items.slice(0, 3).map(item => item.label).join('、'),
    status: String(items.length),
    tone: 'done',
    kind: 'aggregate',
    count: items.length,
    children: items,
    raw: { kind, items },
  };
}

function environmentSection(session) {
  const items = [];
  const workspace = session.repository || session.execution_workspace || null;
  items.push({ id: 'workspace', label: '工作区', detail: workspace || '未绑定工作区', title: workspace || '未绑定工作区' });
  if (session.repository && session.execution_workspace && session.execution_workspace !== session.repository) {
    items.push({ id: 'execution-workspace', label: '执行目录', detail: session.execution_workspace, title: session.execution_workspace });
  }
  if (session.branch) items.push({ id: 'branch', label: '分支', detail: session.branch, title: session.branch });
  else if (session.repository) items.push({ id: 'branch', label: '分支', detail: '未检测到 Git 分支', tone: 'warning' });
  return section('environment', '环境', items);
}

function goalSection(session, plan) {
  const items = [];
  if (session.execution_task?.objective) {
    const task = session.execution_task;
    items.push({
      id: 'goal', label: `目标：${task.objective}`, title: task.objective,
      detail: task.user_paused ? '已暂停' : task.running ? '执行中' : '待继续',
      tone: task.running ? 'running' : task.user_paused ? 'warning' : 'idle',
    });
  } else if (session.collaboration === 'goal' && session.goal) {
    items.push({ id: 'goal', label: `目标：${session.goal}`, title: session.goal, detail: '目标模式', tone: 'running' });
  }
  const steps = plan?.steps ?? [];
  if (steps.length) {
    const done = steps.filter(step => step.status === 'done').length;
    const current = steps.find(step => step.status === 'running') || steps.find(step => step.status === 'pending');
    const detail = `${done}/${steps.length}${current ? ` · ${current.description}` : ''}`;
    items.push({
      id: 'plan', label: '计划', detail, title: detail, kind: 'plan',
      tone: plan.state === 'interrupted' ? 'warning' : plan.state === 'completed' ? 'done' : 'running',
    });
  }
  return section('goal', '目标与计划', items);
}

function childItem(child) {
  const settled = child.done === true || child.state === 'settled';
  const failed = settled && child.ok === false;
  const statusKey = failed ? 'failed' : settled ? 'settled' : child.state === 'interrupted' ? 'interrupted' : 'running';
  const [status, tone] = failed ? ['失败', 'error'] : (CHILD_STATUS[statusKey] ?? ['状态未知', 'warning']);
  const name = child.nickname || child.title || child.id;
  const detail = child.purpose || child.summary || child.phase || '';
  return {
    id: child.id, label: name, title: name,
    detail, status, tone,
    kind: 'child', raw: child,
  };
}

function collaborationSection(children) {
  const all = (children ?? []).map(childItem);
  const priority = sortPriority(all.filter(item => item.tone !== 'done'), toneRank);
  const settled = all.filter(item => item.tone === 'done');
  const group = aggregateItem('collaboration', settled);
  const items = group ? [...priority, group] : priority;
  const result = section('collaboration', '协作分工', items, { action: 'collab' });
  if (result) result.total = all.length;
  return result;
}

function backgroundItem(task, active) {
  const key = task.stopped ? 'cancelled' : (task.status || task.state || (active ? 'running' : 'unknown'));
  const [status, tone] = TASK_STATUS[key] ?? ['状态未知', 'warning'];
  const startedAt = Number.isFinite(task.started_at) ? task.started_at : null;
  const elapsedMs = active
    ? (startedAt ? Math.max(0, (task.now ?? Date.now()) - startedAt) : task.elapsed_ms)
    : task.duration_ms ?? (startedAt && Number.isFinite(task.finished_at) ? task.finished_at - startedAt : null);
  const elapsed = formatElapsed(elapsedMs);
  const command = [task.program, ...(Array.isArray(task.args) ? task.args : [])].filter(Boolean).join(' ') || task.task_id;
  const detail = [status, elapsed].filter(Boolean).join(' · ');
  return { id: task.task_id, label: command, title: command, detail, status, tone, kind: 'background', raw: task };
}

function backgroundSection(activeTasks, settledTasks) {
  const active = (activeTasks ?? []).map(task => backgroundItem(task, true));
  const settled = (settledTasks ?? []).map(task => backgroundItem(task, false));
  const successful = settled.filter(item => item.tone === 'done');
  const priority = sortPriority([...active, ...settled.filter(item => item.tone !== 'done')], toneRank);
  const group = aggregateItem('background', successful);
  const items = group ? [...priority, group] : priority;
  const result = section('background', '后台任务', items, { action: 'background' });
  if (result) result.total = active.length + settled.length;
  return result;
}

function changeItem(file, kind) {
  const label = file.path;
  const detail = `+${file.added ?? 0} -${file.removed ?? 0}`;
  return { id: `${kind}:${file.path}`, label, title: label, detail, kind, raw: file };
}

function changesSection(diff, diffError, confirmedChanges) {
  const items = [];
  if (diffError) {
    items.push({ id: 'workspace-error', label: '工作区变更', detail: String(diffError), title: String(diffError), tone: 'error', kind: 'workspace' });
  } else {
    for (const file of diff?.files ?? []) items.push(changeItem(file, 'workspace'));
  }
  for (const file of confirmedChanges ?? []) items.push(changeItem(file, 'session'));
  return section('changes', '变更', items);
}

function artifactsSection(completionReport, userShells) {
  const items = [];
  if (completionReport) {
    const detail = `${completionReport.files_changed ?? 0} 个文件 · +${completionReport.added ?? 0} -${completionReport.removed ?? 0}`;
    items.push({
      id: 'completion-report', label: '完成报告', detail, title: detail,
      tone: completionReport.success ? 'done' : 'error', kind: 'completion',
    });
  }
  for (const shell of userShells ?? []) {
    if (!shell.full_output && shell.status !== 'failed') continue;
    const detail = [shell.command, shell.exit_code !== undefined && shell.exit_code !== null ? `退出码 ${shell.exit_code}` : shell.status]
      .filter(Boolean).join(' · ');
    const tone = shell.status === 'failed' ? 'error' : shell.status === 'running' ? 'running' : 'done';
    items.push({ id: `shell:${shell.id}`, label: '终端输出', detail, title: detail, tone, kind: 'shell', raw: shell });
  }
  return section('artifacts', '产物', items);
}

function sourcesSection(sources) {
  const items = (sources ?? []).map(source => {
    const available = source.available !== false;
    const detail = available ? (source.detail || '可用') : (source.error || '不可用');
    return {
      id: source.id, label: source.label || source.id, title: source.label || source.id,
      detail, tone: available ? 'done' : 'error', kind: 'source', raw: source,
    };
  });
  return section('sources', '来源', items);
}

export function buildSummary(input = {}) {
  const { session, plan, diff, diffError, confirmedChanges, children, backgroundTasks, settledBackgroundTasks, completionReport, userShells, sources, now } = input;
  if (!session || typeof session !== 'object') return [];
  const activeTasks = (backgroundTasks ?? []).map(task => ({ ...task, now }));
  return [
    environmentSection(session),
    goalSection(session, plan),
    collaborationSection(children),
    backgroundSection(activeTasks, settledBackgroundTasks),
    changesSection(diff, diffError, confirmedChanges),
    artifactsSection(completionReport, userShells),
    sourcesSection(sources),
  ].filter(Boolean);
}

const ERROR_STATUSES = new Set(['failed', 'error', 'unknown', 'lost', 'conflict', 'blocked', 'incomplete']);

/** Running/error indicator for the one header summary entry. */
export function summaryIndicator({ session, children, backgroundTasks, settledBackgroundTasks, userShells } = {}) {
  const activeChildren = (children ?? []).some(child => !(child.done === true || child.state === 'settled'));
  const failedChild = (children ?? []).some(child => (child.done === true || child.state === 'settled') && child.ok === false);
  const activeJobs = (backgroundTasks ?? []).length > 0;
  const failedJob = (settledBackgroundTasks ?? []).some(job =>
    !job.stopped && (ERROR_STATUSES.has(job.status) || job.status === 'failed')
    || (backgroundTasks ?? []).some(active => active.task_id === job.task_id && ERROR_STATUSES.has(active.status)));
  const failedShell = (userShells ?? []).some(shell => shell.status === 'failed');
  const failedSession = ERROR_STATUSES.has(session?.status);
  const runningSession = ['running', 'waiting_user'].includes(session?.status);
  const runningActiveJobs = (backgroundTasks ?? []).some(job => !ERROR_STATUSES.has(job.status) && job.status !== 'failed');
  if (failedSession || failedChild || failedJob || failedShell || (backgroundTasks ?? []).some(job => ERROR_STATUSES.has(job.status))) {
    return { state: 'error', label: '会话摘要，有异常' };
  }
  if (runningSession || activeChildren || activeJobs || runningActiveJobs) {
    return { state: 'running', label: '会话摘要，正在运行' };
  }
  return { state: null, label: '打开会话摘要' };
}
