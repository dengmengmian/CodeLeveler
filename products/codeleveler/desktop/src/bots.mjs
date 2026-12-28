/* global document */
// Desktop Bots page. Projection over the trusted-local `ManageBots` command;
// no Bot business state is stored here beyond view selection and form drafts.
import { iconNode, toast, confirmDialog } from './ui.mjs';

const esc = value => String(value ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
let language;
const stateLabel = (zh, en) => ((language || ctx.locale()) === 'en' ? en : zh);
const fmtTime = raw => {
  if (!raw) return '—';
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return String(raw);
  return date.toLocaleString(stateLabel('zh-CN', 'en-US'), { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
};
// Host-generated first messages can also be truncated into 40-character
// session titles. These labels are presentation only, never dispatch signals.
const runMarker = /^\[automation-run:brun_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-(?:[0-9a-f]{4}-[0-9a-f]{12}\]|$)/;
const attemptMarker = /^\[worker-attempt:bworker_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{2}(?:[0-9a-f]{2}-[0-9a-f]{4}-[0-9a-f]{12}-a\d+\]|$)/;
export function botSessionTitle(text, locale = 'zh') {
  if (runMarker.test(text)) return locale === 'en' ? 'Automation run' : '自动化运行';
  if (attemptMarker.test(text)) return locale === 'en' ? 'Worker task' : 'Worker 任务';
  return text;
}

export function botMessageText(text) {
  if (!runMarker.test(text) && !attemptMarker.test(text)) return text;
  const body = text.replace(runMarker, '').replace(attemptMarker, '');
  const display = body
    .replace(/^ Proactive Bot automation "(.+)" \(bauto_[\da-f-]+\) triggered by .+\n\n/, '自动化 · $1\n\n')
    .replace(/^\nWorker assignment \(attempt \d+\): /, 'Worker · ')
    .replace(/^\nWorker continuation \(attempt (\d+)\) for Worker bworker_[\da-f-]+ in workspace .+:\n\n/, 'Worker · 第 $1 次执行\n\n');
  // A user may be quoting a marker. Require the corresponding generated
  // message header before suppressing any part of the original message.
  if (display === body) return text;
  return display
    .replace(/\n\nWorkspace: [^\n]+\nExecute this assignment directly in the workspace\.[^\n]+$/, '')
    .replace(/\n\nContinue to work within this workspace and your granted permissions\.[^\n]+$/, '')
    .replace(/\n\nExecute autonomously within your configured permissions and workspace\.[^\n]+$/, '');
}

const TASK_STATE = {
  planned: ['待开始', 'Planned', 'muted'], working: ['执行中', 'Running', 'run'], waiting: ['等待中', 'Waiting', 'muted'],
  needs_user: ['需要你', 'Needs you', 'warn'], blocked: ['已阻塞', 'Blocked', 'warn'], done: ['已完成', 'Done', 'ok'],
  failed: ['已失败', 'Failed', 'danger'], cancelling: ['取消中', 'Cancelling', 'warn'], cancelled: ['已取消', 'Cancelled', 'muted'],
};
const WORKER_STATE = {
  created: ['准备中', 'Preparing', 'muted'], preparing: ['准备中', 'Preparing', 'muted'], running: ['执行中', 'Running', 'run'],
  waiting_user: ['等待你', 'Waiting for you', 'warn'], completed: ['已完成', 'Completed', 'ok'], failed: ['失败', 'Failed', 'danger'],
  cancelled: ['已取消', 'Cancelled', 'muted'], interrupted: ['已中断', 'Interrupted', 'warn'], unknown: ['状态未知', 'Unknown', 'warn'],
};
const RUN_STATE = {
  queued: ['排队中', 'Queued', 'muted'], paused: ['等待恢复', 'Paused', 'muted'], running: ['运行中', 'Running', 'run'],
  waiting_approval: ['等待审批', 'Waiting for approval', 'warn'], waiting_clarification: ['等待澄清', 'Waiting for clarification', 'warn'],
  waiting_workers: ['等待 Worker', 'Waiting for Workers', 'run'], completed: ['已完成', 'Completed', 'ok'], failed: ['失败', 'Failed', 'danger'],
  cancelled: ['已取消', 'Cancelled', 'muted'], interrupted: ['已中断', 'Interrupted', 'warn'], unknown: ['结果未知', 'Unknown', 'warn'],
};
let ctx = null;
let host = null;
let state = {};
let generation = 0;
let snapshot = 0;
let unsubscribe;
let refreshTimer;
let subscription = Promise.resolve();
// Keep the command identity only for an unresolved transport outcome.
const uncertain = new Map();
let fingerprint = '';

const ui = (zh, en) => stateLabel(zh, en);
const badge = (labels, tone) => `<span class="bot-badge ${esc(tone || labels[2] || 'muted')}">${esc(ui(labels[0], labels[1]))}</span>`;
const taskBadge = s => badge(TASK_STATE[s] || RUN_STATE.unknown);
const workspaceKind = kind => ({
  shared: ui('共享工作区', 'Shared workspace'), directory: ui('独立目录', 'Directory'), worktree: 'Git worktree',
}[kind] || ui('工作区', 'Workspace'));
const workspaceState = value => ({
  pending: ui('准备中', 'Preparing'), ready: ui('就绪', 'Ready'), released: ui('已释放', 'Released'), failed: ui('失败', 'Failed'),
}[value] || ui('状态未知', 'Unknown'));
const runtimeLabel = value => ({
  idle: ui('空闲', 'Idle'), running: ui('执行中', 'Running'), needs_user: ui('需要你', 'Needs you'),
}[value] || ui('状态未知', 'Unknown'));
const sourceLabel = value => ({
  manual: ui('手动', 'Manual'), schedule: ui('计划', 'Schedule'), event: ui('内部事件', 'Internal event'),
}[value] || ui('未知来源', 'Unknown source'));
const eventOptions = () => [
  ['worker_terminal', ui('Worker 结束', 'Worker finished')],
  ['worker_waiting_user', ui('Worker 等待你', 'Worker needs you')],
  ['task_state_changed', ui('任务状态变化', 'Task state changed')],
  ['interaction_resolved', ui('交互已处理', 'Interaction resolved')],
  ['automation_run_terminal', ui('自动化运行结束', 'Automation finished')],
];
const budgetNote = () => '<p class="bot-muted">' + esc(ui(
  '按主会话与所属 Worker 的已记录用量判断是否停止。在途请求可能使实际用量超过阈值。',
  'Stopping is based on recorded usage for the main session and its Workers. Requests in flight can exceed these thresholds.',
)) + '</p>';
const budgetStop = r => r.stop === 'budget_exhausted' || r.outcome === 'budget_exhausted';
const workerBadge = s => badge(WORKER_STATE[s] || WORKER_STATE.unknown);
const runBadge = r => budgetStop(r) ? `<span class="bot-badge danger">${esc(ui('预算耗尽', 'Budget exhausted'))}</span>` : badge(RUN_STATE[r.state] || RUN_STATE.unknown);
const needKind = k => k === 'approval' ? ui('人工审批', 'Approval') : k === 'clarification' ? ui('用户澄清', 'Clarification') : ui('待处理', 'Needs you');
const needState = s => ({ pending: ['等待你', 'Waiting', 'warn'], invalidated: ['已失效', 'Invalidated', 'muted'], approved: ['已批准', 'Approved', 'ok'], denied: ['已拒绝', 'Denied', 'danger'], answered: ['已回答', 'Answered', 'ok'], cancelled: ['已取消', 'Cancelled', 'muted'], skipped: ['已跳过', 'Skipped', 'muted'] }[s] || ['未知', 'Unknown', 'muted']);
const permLabel = p => p === 'assisted' ? ui('替我审批', 'Assisted') : p === 'full_access' ? ui('完全访问', 'Full') : ui('请求批准', 'Request approval');
const triggerLabel = t => {
  if (!t) return '—';
  if (t.kind === 'schedule') return [triggerLabel(t.trigger), t.trigger?.timezone].filter(Boolean).join(' · ');
  if (t.kind === 'daily') return ui(`每天 ${t.time}`, `Daily ${t.time}`);
  if (t.kind === 'weekly') return ui(`每周 ${t.weekdays} ${t.time}`, `Weekly ${t.weekdays} ${t.time}`);
  if (t.kind === 'once') return ui(`一次 ${fmtTime(t.at)}`, `Once ${fmtTime(t.at)}`);
  if (t.kind === 'every') return ui(`每 ${t.every_secs} 秒`, `Every ${t.every_secs}s`);
  if (t.kind === 'cron') return `Cron ${t.expression || ''}`;
  if (t.kind === 'event') {
    const labels = Object.fromEntries(eventOptions());
    return (t.rule?.kinds || []).map(kind => labels[kind] || ui('内部事件', 'Internal event')).join(', ');
  }
  return '—';
};
const ruleState = r => {
  if (!r.enabled) return ['已停用', 'Disabled', 'muted'];
  if (r.state === 'paused') return ['Bot 已暂停', 'Bot paused', 'muted'];
  if (r.state === 'archived') return ['Bot 已归档', 'Bot archived', 'muted'];
  if (r.state === 'needs_grant') return ['需要重新授权', 'Needs grant', 'warn'];
  if (r.state === 'backoff') return ['退避中', 'Backoff', 'warn'];
  return ['已启用', 'Active', 'ok'];
};

async function call(request) {
  const page = generation;
  const key = request.request_id && JSON.stringify({ ...request, request_id: undefined });
  if (key) {
    request.request_id = uncertain.get(key) || request.request_id;
    uncertain.set(key, request.request_id);
  }
  const response = await ctx.api.bots({ request, query_id: crypto.randomUUID() });
  if (key && response && response.code !== 'outcome_unknown') uncertain.delete(key);
  if (page !== generation) throw new Error('Page closed');
  if (!response || response.type === 'error') {
    const error = new Error(response?.message || ui('Bot 请求失败', 'Bot request failed'));
    error.code = response?.code; error.current_version = response?.current_version;
    throw error;
  }
  return response;
}
const selectedBot = () => state.bots.find(b => b.id === state.selectedBot) || null;
const statePending = bot => (bot?.pending || []).filter(item => bot.accessible_here && item.state === 'pending');
const allPending = () => state.bots.flatMap(bot => statePending(bot).map(item => ({ ...item, bot })));

function setState(patch) { state = { ...state, ...patch }; }
function settingsFor(bot) {
  const c = bot.config;
  return {
    name: bot.name, description: bot.description, workspace: c.workspace,
    permission: c.permission_mode, tools: (c.allowed_tools || []).join(', '),
    skills: (c.allowed_skills || []).join(', '), mcp: (c.allowed_mcp || []).join(', '),
    read: (c.knowledge_read || []).join(', '), write: (c.knowledge_write || []).join(', '),
    model: modelText(c.model), configVersion: bot.config_version,
    soul: bot.soul || '', soulBaseVersion: bot.config_version, soulSha: bot.soul_sha256,
  };
}

function resetViewForBot(bot) {
  setState({
    selectedBot: bot?.id || null, view: 'overview', taskId: null, ruleId: null,
    tasks: null, rules: null, runs: null, search: '', filter: '',
    modal: null, error: null, notice: null, settings: bot ? settingsFor(bot) : null,
    configDirty: false, soulDirty: false,
  });
}

function refreshSettings(bot) {
  const fresh = settingsFor(bot);
  // Both saves compare config_version. A SOUL draft also pins its original content hash.
  if (state.configDirty) {
    const { soul, soulSha, soulBaseVersion } = fresh;
    if (!state.soulDirty) Object.assign(state.settings, { soul, soulSha, soulBaseVersion });
  } else {
    if (state.soulDirty) {
      const { soul, soulSha, soulBaseVersion } = state.settings;
      Object.assign(fresh, { soul, soulSha, soulBaseVersion });
    }
    state.settings = fresh;
  }
}

async function load({ silent = false } = {}) {
  if (!host) return;
  const token = ++snapshot;
  try {
    const { bots } = await call({ type: 'list' });
    if (token !== snapshot) return;
    const selected = bots.find(b => b.id === state.selectedBot) || (state.selectedBot ? null : bots[0]);
    if (!selected && state.selectedBot) {
      resetViewForBot(null);
      setState({ bots, loading: false, error: ui('此 Bot 已不可用。', 'This Bot is no longer available.') });
      paint();
      return;
    }
    const scope = bots;
    const data = await Promise.all(scope.filter(b => b?.accessible_here).map(async b => {
      const bot_ref = b.id;
      const [tasks, rules, runs] = await Promise.all([
        call({ type: 'task_list', bot_ref, include_closed: true }),
        call({ type: 'automation_list', bot_ref }),
        (state.view === 'needs' || selected?.id === bot_ref) ? call({ type: 'automation_runs', bot_ref, limit: 50 }) : null,
      ]);
      return { bot: b, tasks: tasks.tasks || [], rules: rules.automations || [], runs: runs?.runs || [] };
    }));
    if (token !== snapshot) return;
    const { tasks = [], rules = [], runs = [] } = data.find(d => d.bot.id === selected?.id) || {};
    setState({ bots, tasks, rules, runs, data, selectedBot: selected?.id, loading: false, error: null,
      notice: selected && !selected.accessible_here ? ui('请在该 Bot 所属的工作区打开项目后再管理任务和自动化。', 'Open the Bot workspace to manage tasks and automations.') : null });
    if (selected) refreshSettings(selected);
    if (state.ruleId && state.view === 'automations' && !rules.some(rule => rule.id === state.ruleId)) {
      state.notice = ui('原规则已不可用。', 'This automation is no longer available.');
    }
    const workerId = state.modal?.worker?.id || state.workerId;
    const runId = state.modal?.run?.id || state.runId;
    if (workerId || runId) {
      const worker = tasks.flatMap(t => t.workers || []).find(w => w.id === workerId);
      const run = runs.find(r => r.id === runId);
      state.modal = worker ? { ...state.modal, type: 'worker', worker } : run ? { type: 'run', run } : null;
      state.workerId = state.runId = null;
    }
    paint(silent);
  } catch (error) {
    if (token !== snapshot) return;
    setState({ loading: false, error: error.message });
    paint();
  }
}

function paint(silent = false) {
  if (!host) return;
  const next = pageHtml();
  if (silent && fingerprint === next) return;
  fingerprint = next;
  const focused = document.activeElement;
  const field = host.contains(focused) && focused.dataset.botField;
  const positions = ['.bots-main-scroll', '.bot-rail', '.bot-task-list', '.bot-modal'].map(selector => [selector, host.querySelector(selector)?.scrollTop || 0]);
  host.innerHTML = next;
  const modal = host.querySelector('.bot-modal');
  const advanced = modal?.querySelector('details');
  if (advanced) {
    advanced.open = !!state.modal.advanced;
    advanced.addEventListener('toggle', () => { if (advanced.isConnected && state.modal) state.modal.advanced = advanced.open; });
  }
  for (const node of host.querySelectorAll('.bot-body, .bot-top')) node.inert = !!modal;
  if (modal) {
    if (state.error || state.disconnected) modal.prepend(host.querySelector('.bot-error').cloneNode(true));
    modal.setAttribute('role', 'dialog');
    modal.setAttribute('aria-modal', 'true');
    modal.setAttribute('aria-label', modal.querySelector('h3').textContent);
    for (const node of modal.querySelectorAll('[data-bot-field]')) {
      const key = node.dataset.botField;
      if (!Object.hasOwn(state.modal.draft || {}, key)) continue;
      if (node.type === 'checkbox') node.checked = state.modal.draft[key];
      else node.value = state.modal.draft[key];
    }
  }
  const restored = field && formNode(field);
  if (restored) {
    restored.focus({ preventScroll: true });
    if (focused.selectionStart != null) restored.setSelectionRange(focused.selectionStart, focused.selectionEnd);
    restored.scrollTop = focused.scrollTop;
  } else if (modal) (modal.querySelector('[autofocus]') || modal.querySelector('button'))?.focus({ preventScroll: true });
  for (const [selector, top] of positions) {
    const node = host.querySelector(selector);
    if (node) node.scrollTop = top;
  }
  const selected = selectedBot();
  if (selected && (!selected.accessible_here || selected.lifecycle !== 'active')) {
    const blocked = ['new-task', 'task-start', 'task-chat', 'chat-bot', 'new-worker', 'worker-continue', 'rule-trigger'];
    if (!selected.accessible_here) blocked.push('new-rule');
    for (const button of host.querySelectorAll('[data-bot-act]')) {
      if (blocked.includes(button.dataset.botAct)) button.disabled = true;
    }
  }
  if (state.error || state.disconnected) {
    for (const button of host.querySelectorAll('[data-bot-act]')) {
      if (!['refresh', 'close-bots', 'close-modal', 'select-bot', 'view', 'view-needs'].includes(button.dataset.botAct)) button.disabled = true;
    }
  }
}

function pageHtml() {
  if (state.loading && !state.bots.length) return `<div class="bot-page"><div class="bot-loading">${esc(ui('正在读取 Bot…', 'Loading Bots…'))}</div></div>`;
  const bot = selectedBot();
  const needs = needsList();
  return `<div class="bot-page">

    <header class="bot-top"><div><div class="bot-page-title">Bots</div><div class="bot-page-sub">${esc(ui('拥有职责、任务与自动化的长期成员', 'Long-lived members with duties, tasks and automations'))}</div></div>
      <div class="bot-top-actions"><button class="button secondary" data-bot-act="language">${ui('EN', '中文')}</button><button class="button secondary" data-bot-act="refresh">${esc(ui('刷新', 'Refresh'))}</button><button class="button secondary" data-bot-act="close-bots">${esc(ui('关闭', 'Close'))}</button></div></header>
    ${state.disconnected ? `<div class="bot-error warn">${esc(ui('连接中断，正在重新同步…', 'Disconnected. Resynchronizing…'))}</div>` : ''}
    ${state.error ? `<div class="bot-error"><span>${esc(state.error)}</span><button class="button secondary" data-bot-act="refresh">${esc(ui('重试', 'Retry'))}</button></div>` : ''}
    ${state.notice && !state.error ? `<div class="bot-error warn">${esc(state.notice)}</div>` : ''}
    <div class="bot-body">
      <aside class="bot-rail">
        <div class="bot-rail-head"><strong>Bots</strong><button class="button primary small" data-bot-act="new-bot">+ ${esc(ui('新建', 'New'))}</button></div>
        <button class="bot-needs-entry ${state.view === 'needs' ? 'active' : ''}" data-bot-act="view-needs"><span>${esc(ui('需要你', 'Needs You'))}</span><span class="bot-count ${needs.length ? '' : 'zero'}">${needs.length}</span></button>
        <div class="bot-list">${state.bots.length ? state.bots.map(b => {
          const summary = state.data?.find(item => item.bot.id === b.id);
          const focus = summary?.tasks.find(t => ['working', 'needs_user', 'waiting'].includes(t.state));
          const automation = summary?.rules.filter(rule => rule.enabled).length;
          const pending = needs.filter(n => n.bot.id === b.id).length; const working = (b.sessions || []).some(s => s.runtime_state === 'running');
          return `<button class="bot-list-row ${state.selectedBot === b.id && state.view !== 'needs' ? 'active' : ''}" data-bot-act="select-bot" data-id="${esc(b.id)}">
            <span class="bot-avatar">${esc((b.name || 'B').trim().slice(0, 1).toUpperCase())}</span>
            <span class="bot-list-copy"><span class="bot-list-name">${esc(b.name)}</span><span class="bot-list-desc">${esc(b.description || b.config.workspace || '')}</span>
            <span class="bot-list-meta"><i class="bot-dot ${b.lifecycle !== 'active' ? 'paused' : working ? 'working' : pending ? 'needs' : 'idle'}"></i>${esc(b.lifecycle === 'paused' ? ui('已暂停', 'Paused') : b.lifecycle === 'archived' ? ui('已归档', 'Archived') : working ? ui('工作中', 'Working') : pending ? ui('需要你', 'Needs you') : b.runtime_state === 'unknown' ? ui('未知', 'Unknown') : ui('空闲', 'Idle'))}</span>
            <span class="bot-list-desc">${esc(focus?.title || fmtTime(b.updated_at))}${summary ? ` · ${ui('自动化', 'Automation')} ${automation}/${summary.rules.length}` : ''}</span></span>
            ${pending ? `<span class="bot-mini warn">${pending}</span>` : ''}
          </button>`;
        }).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有 Bot', 'No Bots yet'))}</strong><p>${esc(ui('创建一个持续承担职责的成员。', 'Create a member that can own a responsibility.'))}</p><button class="button primary" data-bot-act="new-bot">${esc(ui('创建第一个 Bot', 'Create first Bot'))}</button></div>`}</div>
      </aside>
      <main class="bot-main-panel">${!bot && state.view !== 'needs' ? emptyBotsHtml() : state.view === 'needs' ? `<div class="bots-main-scroll">${needsHtml()}</div>` : botMainHtml(bot)}</main>
    </div>
    ${state.modal ? modalHtml() : ''}
  </div>`;
}
function emptyBotsHtml() {
  return `<div class="bot-empty bot-main-empty"><strong>${esc(ui('创建你的第一个 Bot', 'Create your first Bot'))}</strong><p>${esc(ui('Bot 拥有长期身份、职责、共享知识与任务能力。', 'A Bot has a persistent identity, duties, shared knowledge and tasks.'))}</p><button class="button primary" data-bot-act="new-bot">${esc(ui('创建第一个 Bot', 'Create first Bot'))}</button></div>`;
}
function botMainHtml(bot) {
  const tabs = [['overview', ui('概览', 'Overview')], ['tasks', ui('任务', 'Tasks')], ['automations', ui('自动化', 'Automations')], ['settings', ui('设置', 'Settings')]];
  return `<div class="bot-header"><div class="bot-header-top"><span class="bot-avatar large">${esc((bot.name || 'B').trim().slice(0, 1).toUpperCase())}</span><div class="bot-header-copy"><div class="bot-header-title"><h2>${esc(bot.name)}</h2>${bot.lifecycle === 'active' ? `<span class="bot-badge muted">${esc(permLabel(bot.config.permission_mode))}</span>` : `<span class="bot-badge muted">${esc(bot.lifecycle === 'paused' ? ui('已暂停', 'Paused') : ui('已归档', 'Archived'))}</span>`}</div><p>${esc(bot.description || '')}</p></div><div class="bot-header-actions">
    ${bot.lifecycle !== 'active' ? `<button class="button primary" data-bot-act="resume-bot" data-id="${esc(bot.id)}">${esc(ui('恢复', 'Resume'))}</button>` : `<button class="button primary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('开始对话', 'Start chat'))}</button><button class="button secondary" data-bot-act="pause-bot" data-id="${esc(bot.id)}">${esc(ui('暂停', 'Pause'))}</button>`}
    </div></div>
    <nav class="bot-tabs">${tabs.map(([id, label]) => `<button class="bot-tab ${state.view === id ? 'active' : ''}" data-bot-act="view" data-view="${id}">${esc(label)}</button>`).join('')}</nav></div>
    <div class="bots-main-scroll">${state.view === 'overview' ? overviewHtml(bot) : state.view === 'tasks' ? tasksHtml(bot) : state.view === 'automations' ? automationsHtml(bot) : settingsHtml(bot)}</div>`;
}


function overviewHtml(bot) {
  const pending = needsList().filter(item => item.bot.id === bot.id);
  const sessions = (bot.sessions || []).filter(s => !s.worker_id && !s.archived);
  const tasks = state.tasks || [];
  const workers = tasks.flatMap(t => t.workers || []).filter(w => ['created', 'preparing', 'running', 'waiting_user'].includes(w.state));
  const recent = tasks.filter(t => t.state === 'done' && t.completion).sort((a, b) => Date.parse(b.completed_at) - Date.parse(a.completed_at));
  const upcoming = (state.rules || []).filter(r => r.enabled && r.grant_valid !== false && r.next_run_at).sort((a, b) => Date.parse(a.next_run_at) - Date.parse(b.next_run_at));
  const active = tasks.find(t => t.state === 'working') || tasks.find(t => t.state === 'waiting' || t.state === 'needs_user');
  return `<div class="bot-pane">
    ${bot.lifecycle === 'paused' ? `<div class="bot-error warn">${esc(ui('这个 Bot 已暂停。暂停不会自动取消已运行的 Worker；新对话与自动化触发会被拒绝。', 'This Bot is paused. Running Workers stay active; new chats and triggers are refused.'))}</div>` : ''}
    <section class="bot-card focus"><div class="bot-kicker">${esc(ui('当前焦点', 'CURRENT FOCUS'))}</div>
      ${active ? `<h3>${esc(active.title)}</h3><p>${esc(active.description || '')}</p><div class="bot-inline">${taskBadge(active.state)}<span>${esc(ui('验收', 'Acceptance'))} ${active.acceptance?.length || 0}</span></div><div class="bot-actions"><button class="button secondary" data-bot-act="open-task" data-id="${esc(active.id)}">${esc(ui('查看任务', 'View task'))}</button><button class="button secondary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('继续对话', 'Continue in chat'))}</button></div>` : `<h3>${esc(ui('现在没有进行中的任务', 'No active task'))}</h3><p>${esc(ui('开始一段对话，或创建一个带明确验收条件的任务。', 'Start a conversation or create a task with clear acceptance criteria.'))}</p><div class="bot-actions"><button class="button primary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('开始对话', 'Start chat'))}</button><button class="button secondary" data-bot-act="new-task" data-id="${esc(bot.id)}">${esc(ui('创建任务', 'Create task'))}</button></div>`}
    </section>
    <div class="bot-grid">
      <section class="bot-card"><h3>${esc(ui('需要你处理', 'Needs you'))}</h3>
        ${pending.length ? pending.slice(0, 5).map(n => `<button class="bot-row" data-bot-act="view-needs"><span class="bot-row-icon warn">!</span><span class="bot-row-body"><strong>${esc(n.summary || needKind(n.kind))}</strong><small>${esc(n.label || needKind(n.kind))} · ${esc(fmtTime(n.created_at))}</small></span></button>`).join('') : `<div class="bot-muted">${esc(ui('现在没有需要你处理的事项。', 'Nothing needs your attention right now.'))}</div>`}
      </section>
      <section class="bot-card"><h3>${esc(ui('会话', 'Conversations'))}</h3>
        ${sessions.length ? sessions.slice(0, 5).map(s => `<button class="bot-row" data-bot-act="open-session" data-session="${esc(s.session_id)}"><span class="bot-row-icon">${iconNode('chat', { size: 14 }).outerHTML}</span><span class="bot-row-body"><strong>${esc(botSessionTitle(s.title || s.goal, ui('zh', 'en')) || ui('Bot 对话', 'Bot conversation'))}${s.worker_id ? ` · ${esc(s.worker_title || ui('Worker', 'Worker'))}` : ''}</strong><small>${esc(state.runs?.find(r => r.session_id === s.session_id)?.automation_name || ui('Bot 会话', 'Bot session'))} · ${esc(runtimeLabel(s.runtime_state))} · ${esc(fmtTime(s.updated_at))}</small></span></button>`).join('') : `<div class="bot-muted">${esc(ui('还没有会话。', 'No conversations yet.'))}</div>`}
      </section>
      ${workers.length ? `<section class="bot-card"><h3>${esc(ui('运行中的 Worker', 'Active Workers'))}</h3>${workers.map(workerRow).join('')}</section>` : ''}
      ${recent.length ? `<section class="bot-card"><h3>${esc(ui('最近交付', 'Recent deliveries'))}</h3>${recent.slice(0, 4).map(t => `<button class="bot-row" data-bot-act="open-task" data-id="${esc(t.id)}"><span class="bot-row-body"><strong>${esc(t.title)}</strong><small>${esc(fmtTime(t.completed_at))}</small></span></button>`).join('')}</section>` : ''}
      ${upcoming.length ? `<section class="bot-card"><h3>${esc(ui('即将运行', 'Upcoming'))}</h3>${upcoming.slice(0, 4).map(r => `<button class="bot-row" data-bot-act="open-rule" data-id="${esc(r.id)}"><span class="bot-row-body"><strong>${esc(r.name)}</strong><small>${esc(fmtTime(r.next_run_at))} · ${esc(triggerLabel(r.trigger))}</small></span></button>`).join('')}</section>` : ''}
      <section class="bot-card"><h3>${esc(ui('共享知识范围', 'Shared knowledge scope'))}</h3><p class="bot-muted">${esc((bot.config.knowledge_read || []).length ? bot.config.knowledge_read.join('、') : ui('未授予知识读取范围', 'No knowledge read scope'))}${(bot.config.knowledge_write || []).length ? ` · ${ui('可写', 'write')} ${bot.config.knowledge_write.join('、')}` : ''}</p></section>
      <section class="bot-card"><h3>${esc(ui('工作区与模型', 'Workspace & model'))}</h3><p class="bot-muted">${esc(bot.config.workspace)} · ${esc(bot.config.model?.model || bot.config.model?.provider || ui('默认模型', 'default model'))}</p></section>
    </div>
  </div>`;
}

function tasksHtml(bot) {
  if (!state.tasks) return `<div class="bot-pane"><div class="bot-muted">${esc(ui('正在读取任务…', 'Loading tasks…'))}</div></div>`;
  const query = state.search?.trim().toLowerCase();
  const tasks = state.tasks.filter(t => (!state.filter || t.state === state.filter)
    && (!query || [t.title, t.description, ...(t.workers || []).map(w => w.title)].join(' ').toLowerCase().includes(query)));
  const selected = tasks.find(t => t.id === state.taskId) || tasks[0] || null;
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('任务', 'Tasks'))}</h3><p>${esc(ui('任务完成由可信证据决定，不由是否创建过 Worker 决定。', 'Review progress, deliverables and acceptance results.'))}</p></div><button class="button primary" data-bot-act="new-task" data-id="${esc(bot.id)}">+ ${esc(ui('新建任务', 'New task'))}</button></div>
    <div class="bot-field-row">${field('search', ui('搜索任务或 Worker', 'Search tasks or Workers'), state.search, 'search')}
    ${select('filter', ui('任务状态', 'Task status'), [['', ui('全部', 'All')], ...Object.entries(TASK_STATE).map(([k, v]) => [k, ui(...v)])], state.filter)}</div>
    <div class="bot-task-grid"><div class="bot-task-list">${tasks.length ? tasks.map(t => `<button class="bot-task-row ${selected?.id === t.id ? 'active' : ''}" data-bot-act="open-task" data-id="${esc(t.id)}"><div><strong>${esc(t.title)}</strong>${taskBadge(t.state)}</div><p>${esc(t.description || '')}</p><small>${esc(fmtTime(t.updated_at))}${(t.workers || []).length ? ` · ${t.workers.length} ${ui('个 Worker', 'Workers')}` : ''}</small></button>`).join('') : `<div class="bot-empty"><strong>${esc(query || state.filter ? ui('没有符合条件的任务', 'No matching tasks') : ui('还没有任务', 'No tasks yet'))}</strong><p>${esc(ui('创建一个带验收条件的任务。', 'Create a task with acceptance criteria.'))}</p></div>`}</div>
      <div class="bot-detail">${selected ? taskDetailHtml(bot, selected) : ''}</div></div></div>`;
}
function taskBudgetHtml(task) {
  const budget = task.group_budget;
  const usage = task.group_budget_usage;
  if (!budget && !usage) return '';
  const en = (language || ctx.locale()) === 'en';
  const fmt = (value, unit) => value == null ? (en ? 'unset' : '未设') : `${value}${unit}`;
  const limits = budget
    ? `<div class="bot-kv"><span>${esc(ui('请求阈值', 'Request threshold'))}</span><b>${esc(fmt(budget.max_model_requests, ''))}</b><span>Token</span><b>${esc(fmt(budget.max_model_tokens, ''))}</b><span>${esc(ui('有效执行时长', 'Active duration'))}</span><b>${esc(fmt(budget.max_duration_secs, 's'))}</b></div>`
    : `<p class="bot-muted">${esc(ui('未设置显式群组业务预算。', 'No explicit group business budget.'))}</p>`;
  let detail = '';
  if (usage) {
    const u = usage.usage;
    const tokens = u.input_tokens + u.output_tokens + (u.estimated_tokens || 0);
    const dims = (usage.exhausted_dimensions || []).join(', ');
    detail = `<p class="bot-muted">${esc(ui('已观测用量', 'Observed usage'))}: ${u.requests} req · ${tokens} tokens · ${usage.elapsed_secs}s ${esc(ui('有效执行', 'active'))} (${usage.wall_secs}s ${esc(ui('总耗时', 'wall'))})${dims ? ` · ${esc(ui('耗尽维度', 'exhausted'))}: ${esc(dims)}` : ''}</p>`;
  }
  return `<section><h4>${esc(ui('群组预算', 'Group budget'))}</h4>${limits}${detail}</section>`;
}

function taskDetailHtml(bot, task) {
  const active = task.workers || [];
  return `<div class="bot-detail-head"><div><h3>${esc(task.title)} ${taskBadge(task.state)}</h3><small>${esc(ui('创建于', 'Created'))} ${esc(fmtTime(task.created_at))}</small></div></div>
    <p class="bot-prose">${esc(task.description || '')}</p>
    ${task.reason ? `<div class="bot-error ${task.state === 'failed' ? '' : 'warn'}">${esc(task.reason)}</div>` : ''}
    ${(task.completion_blockers || []).length ? `<div class="bot-error warn"><strong>${esc(ui('完成阻塞', 'Completion blockers'))}</strong>${(task.completion_blockers || []).map(item => `<div>· ${esc(item)}</div>`).join('')}</div>` : ''}
    ${taskBudgetHtml(task)}
    <div class="bot-actions">
      ${['planned', 'working'].includes(task.state) && !task.execution_session_id && !task.origin_run_id ? `<button class="button secondary" data-bot-act="task-chat" data-id="${esc(task.id)}">${esc(ui('开始并打开会话', 'Start in chat'))}</button>` : ''}
      ${task.state === 'planned' ? `<button class="button primary" data-bot-act="task-start" data-id="${esc(task.id)}">${esc(ui('开始', 'Start'))}</button>` : ''}
      ${task.execution_session_id ? `<button class="button secondary" data-bot-act="open-session" data-session="${esc(task.execution_session_id)}">${esc(ui('继续对话', 'Continue in chat'))}</button>` : ''}
      ${['planned', 'working', 'waiting', 'needs_user'].includes(task.state) && !task.cancel_requested && !task.origin_run_id ? `<button class="button secondary" data-bot-act="new-worker" data-id="${esc(task.id)}">${esc(ui('派发 Worker', 'Dispatch Worker'))}</button>` : ''}
      ${['working', 'waiting', 'needs_user'].includes(task.state) && !task.cancel_requested && !active.some(w => w.state === 'running' || w.state === 'waiting_user' || w.state === 'preparing' || w.state === 'created') ? `<button class="button primary" data-bot-act="task-accept" data-id="${esc(task.id)}">${esc(ui('人工验收', 'Accept'))}</button>` : ''}
      ${['working', 'planned', 'waiting', 'needs_user', 'blocked'].includes(task.state) && !task.cancel_requested ? `<button class="button danger" data-bot-act="task-cancel" data-id="${esc(task.id)}">${esc(ui('取消', 'Cancel'))}</button>` : ''}
      ${['done', 'failed'].includes(task.state) ? `<button class="button secondary" data-bot-act="task-reopen" data-id="${esc(task.id)}">${esc(ui('重新打开', 'Reopen'))}</button>` : ''}
      ${!task.origin_run_id && task.group_budget ? `<button class="button secondary" data-bot-act="task-budget" data-id="${esc(task.id)}">${esc(ui('调整预算', 'Adjust budget'))}</button>` : ''}
    </div>
    <section><h4>${esc(ui('验收条件', 'Acceptance'))}</h4>${(task.acceptance || []).length ? (task.acceptance || []).map(a => {
      const check = a.check || { kind: 'manual' };
      const who = check.worker_id ? ` (${check.worker_id})` : '';
      const label = check.kind === 'workspace_file' ? ui(`主工作区文件 ${check.path}`, `workspace file ${check.path}`)
        : check.kind === 'deliverable_file' ? ui(`Worker 文件 ${check.path}${who}`, `Worker file ${check.path}${who}`)
        : check.kind === 'worker_completed' ? ui(`Worker 完成${who}`, `Worker completed${who}`)
        : check.kind === 'verification_passed' ? ui(`结构化验证通过${who}${check.command ? ' · ' + check.command : ''}`, `Structured verification passed${who}${check.command ? ' · ' + check.command : ''}`)
        : ui('人工验收', 'Human acceptance');
      return `<div class="bot-check"><span>·</span><div><strong>${esc(a.description)}</strong><small>${esc(label)}</small>
        ${check.kind === 'workspace_file' && task.execution_session_id ? fileButton(task.execution_session_id, check.path) : ''}
        ${check.kind === 'deliverable_file' ? workerFileButton(active.find(w => w.id === check.worker_id), check.path) : ''}</div></div>`;
    }).join('') : `<p class="bot-muted">${esc(ui('没有结构化验收条件；需要人工验收或 Host 验证的文件证据。', 'No structured checks; completion needs human acceptance or host-verified file evidence.'))}</p>`}</section>
    <section><h4>Workers (${active.length})</h4>
    ${active.length ? active.map(workerRow).join('') : `<p class="bot-muted">${esc(ui('暂无 Worker，Bot 也可直接执行任务。', 'No Workers. The Bot can also work directly.'))}</p>`}</section>
    <section><h4>${esc(ui('证据与结果', 'Evidence & results'))}</h4>
    ${task.completion ? `<div class="bot-muted">${esc(fmtTime(task.completion.completed_at))} · ${esc(task.completion.user_acceptance ? ui('已人工验收', 'Accepted by user') : ui('已验证', 'Verified'))}</div>
      ${(task.completion.checks || []).map(c => `<div class="bot-check">${c.passed ? '✓' : '✗'} ${esc(c.description)} · ${esc(c.detail)}</div>`).join('')}
      ${(task.completion.evidence || []).map(e => {
        const worker = active.find(w => w.id === e.worker_id);
        const delivery = e.worker_id ? workerFileButton(worker, e.path) : fileButton(task.execution_session_id, e.path);
        return `<div class="bot-evidence">${e.verified ? '✓' : '✗'} ${e.path ? delivery : esc(worker?.title || ui('已记录证据', 'Recorded evidence'))}<small>${esc(e.detail)}</small></div>`;
      }).join('')}` : `<p class="bot-muted">${esc(ui('还没有完成证据。', 'No completion evidence yet.'))}</p>`}</section>`;
}

function workerFileButton(worker, path) {
  return fileButton(worker?.session_id, path, worker?.workspace?.kind !== 'shared');
}

function fileButton(session, path, isolated = false) {
  if (!session) return esc(path);
  return `<button class="button secondary small" data-bot-act="open-session" data-session="${esc(session)}" data-file="${esc(path)}"${isolated ? ' data-diff="1"' : ''}>${esc(path)}${isolated ? esc(ui(' · 历史变更', ' · Change history')) : ''}</button>`;
}

function workerRow(w) {
  return `<button class="bot-row" data-bot-act="open-worker" data-id="${esc(w.id)}">
    <span class="bot-row-body"><strong>${esc(w.title)} ${workerBadge(w.state)}</strong>
      <small>${esc(workspaceKind(w.workspace?.kind))} · ${esc(w.workspace?.branch || w.workspace?.path)}
      ${w.controlled_by && w.controlled_by !== 'bot' ? esc(ui(' · 你控制', ' · You control')) : ''}</small>
    </span><span>›</span></button>`;
}

function automationsHtml(bot) {
  if (!state.rules) return `<div class="bot-pane"><div class="bot-muted">${esc(ui('正在读取自动化…', 'Loading automations…'))}</div></div>`;
  const rules = state.rules; const runs = state.runs || [];
  const selected = state.ruleId ? rules.find(r => r.id === state.ruleId) : rules[0];
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('自动化', 'Automations'))}</h3><p>${esc(ui('管理触发条件、授权和运行记录。', 'Manage triggers, grants and run history.'))}</p></div><button class="button primary" data-bot-act="new-rule" data-id="${esc(bot.id)}">+ ${esc(ui('新建自动化', 'New automation'))}</button></div>
    <div class="bot-task-grid"><div class="bot-task-list">${rules.length ? rules.map(r => { const st = ruleState(r); return `<div class="bot-rule-row ${selected?.id === r.id ? 'active' : ''}"><button class="bot-toggle ${r.enabled ? 'on' : ''}" data-bot-act="rule-toggle" data-id="${esc(r.id)}" aria-label="${esc(ui('启停规则', 'Toggle rule'))}"></button><button class="bot-rule-main" data-bot-act="open-rule" data-id="${esc(r.id)}"><strong>${esc(r.name)} ${badge(st)}</strong><small>${esc(triggerLabel(r.trigger))}${r.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(r.next_run_at))}` : ''}</small></button></div>`; }).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有自动化', 'No automations yet'))}</strong><p>${esc(ui('例如：每天 9 点检查未完成工作并整理简报。', 'Example: every day at 9:00 review unfinished work.'))}</p></div>`}</div>
    <div class="bot-detail">${selected ? ruleDetailHtml(bot, selected, runs.filter(r => r.automation_id === selected.id)) : ''}</div></div></div>`;
}
function ruleDetailHtml(bot, rule, runs) {
  const st = ruleState(rule); const isSchedule = rule.trigger?.kind === 'schedule';
  return `<div class="bot-detail-head"><div><h3>${esc(rule.name)} ${badge(st)}</h3><small>${esc(triggerLabel(rule.trigger))}${rule.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(rule.next_run_at))}` : ''}</small></div>
    <div class="bot-actions"><button class="button secondary small" data-bot-act="edit-rule" data-id="${esc(rule.id)}">${esc(ui('编辑', 'Edit'))}</button><button class="button secondary small" data-bot-act="rule-trigger" data-id="${esc(rule.id)}">${esc(ui('立即运行', 'Run now'))}</button>${isSchedule && (rule.state === 'needs_grant' || !rule.enabled) ? `<button class="button primary small" data-bot-act="rule-grant" data-id="${esc(rule.id)}">${esc(ui('授权', 'Grant'))}</button>` : ''}<button class="button danger small" data-bot-act="rule-delete" data-id="${esc(rule.id)}">${esc(ui('删除', 'Delete'))}</button></div></div>
    <p class="bot-prose">${esc(rule.prompt)}</p>
    ${isSchedule && rule.state === 'needs_grant' ? `<div class="bot-error warn">${esc(ui('规则或 Bot 范围变化后旧授权失效；重新授权前不会按计划触发。', 'The old grant was invalidated; scheduled triggers stay blocked until re-granted.'))}</div>` : ''}
    <section><h4>${esc(ui('执行范围', 'Execution scope'))}</h4><div class="bot-kv"><span>${esc(ui('权限', 'Permission'))}</span><b>${esc(permLabel(bot.config.permission_mode))}</b><span>${esc(ui('共享知识', 'Knowledge'))}</span><b>${esc((bot.config.knowledge_read || []).join('、') || ui('无', 'none'))}</b><span>${esc(ui('工具', 'Tools'))}</span><b>${esc((bot.config.allowed_tools || []).join('、'))}</b></div></section>
    <section><h4>${esc(ui('预算', 'Budget'))}</h4><div class="bot-kv"><span>${esc(ui('时长', 'Duration'))}</span><b>${rule.budget.max_duration_secs}s</b><span>${esc(ui('请求', 'Requests'))}</span><b>${rule.budget.max_model_requests}</b><span>Token</span><b>${Number(rule.budget.max_model_tokens).toLocaleString()}</b></div>${rule.last_run?.usage ? `<p class="bot-muted">${esc(ui('最近用量', 'Last usage'))}: ${rule.last_run.usage.requests} req · ${Number(rule.last_run.usage.input_tokens + rule.last_run.usage.output_tokens + (rule.last_run.usage.estimated_tokens || 0)).toLocaleString()} tokens${(rule.last_run.usage.unmeasured_requests || 0) + (rule.last_run.usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</p>` : ''}${budgetNote()}</section>
    <section><h4>${esc(ui('运行历史', 'Run history'))} (${runs.length})</h4>${runs.length ? runs.map(r => `<button class="bot-row" data-bot-act="open-run" data-id="${esc(r.id)}"><span class="bot-row-body"><strong>${runBadge(r)} ${esc(fmtTime(r.created_at))}</strong><small>${esc(ui('触发', 'Source'))}: ${esc(sourceLabel(r.source?.kind))} · ${r.usage ? `${r.usage.requests} req` : ''}${r.stop === 'budget_exhausted' ? ` · ${esc(ui('预算耗尽', 'budget exhausted'))}` : ''}</small></span></button>`).join('') : `<p class="bot-muted">${esc(ui('还没有运行记录。', 'No runs yet.'))}</p>`}</section>
  `;
}

function field(name, label, value = '', type = 'text') {
  return `<div class="bot-field"><label>${esc(label)}<input type="${type}" data-bot-field="${name}" value="${esc(value)}"${type === 'number' ? ' min="1" step="1"' : ''}></label></div>`;
}

function select(name, label, options, current) {
  return `<div class="bot-field"><label>${esc(label)}<select data-bot-field="${name}">${options.map(([key, text]) => `<option value="${esc(key)}" ${key === current ? 'selected' : ''}>${esc(text)}</option>`).join('')}</select></label></div>`;
}

function modelText(model) {
  return model ? `${model.provider}/${model.model}` : '';
}

function modelField(value = '') {
  const options = (ctx.models?.() || []).map(model => `<option value="${esc(modelText(model))}"></option>`).join('');
  return `<div class="bot-field"><label>${esc(ui('模型（提供商/模型，留空使用默认）', 'Model (provider/model, blank for default)'))}<input data-bot-field="model" list="bot-models" value="${esc(value)}"></label><datalist id="bot-models">${options}</datalist></div>`;
}

function modelInput() {
  const value = input('model').trim();
  if (!value) return null;
  const split = value.indexOf('/');
  if (split <= 0 || split === value.length - 1) throw new Error(ui('请使用 提供商/模型 格式。', 'Use provider/model.'));
  return { provider: value.slice(0, split), model: value.slice(split + 1) };
}

function confirmFull() {
  return confirmDialog({ title: ui('允许完全访问（Full）？', 'Allow Full access?'), body: ui('Full 会跳过所有权限和沙箱限制，显式运行级限制仍然生效。', 'Full skips permissions and sandbox restrictions except explicit run-level limits.'), confirm: ui('确认 Full', 'Confirm Full'), danger: true });
}

function settingsHtml(bot) {
  const s = state.settings || {};
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('设置', 'Settings'))}</h3><p>${esc(ui('保存使用版本号校验，避免覆盖其他客户端的更新。', 'Saves use version checks so updates from other clients are never overwritten.'))}</p></div></div>
    ${(state.configDirty && s.configVersion !== bot.config_version) || (state.soulDirty && (s.soulBaseVersion !== bot.config_version || s.soulSha !== bot.soul_sha256)) ? `<div class="bot-error warn">${esc(ui('其他客户端已更新此 Bot，当前草稿仍基于旧版本。', 'This draft is based on an earlier version.'))}<button class="button secondary small" data-bot-act="reload-settings">${esc(ui('重新读取', 'Reload'))}</button></div>` : ''}
    <section class="bot-card"><h4>${esc(ui('基本', 'Basics'))}</h4>
      <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="name" value="${esc(s.name)}"></div>
      <div class="bot-field"><label>${esc(ui('职责描述', 'Responsibility'))}</label><textarea rows="2" data-bot-field="description">${esc(s.description)}</textarea></div>
      <div class="bot-field-row"><div class="bot-field"><label>${esc(ui('工作区', 'Workspace'))}</label><input data-bot-field="workspace" value="${esc(s.workspace)}"></div><div class="bot-field"><label>${esc(ui('权限模式', 'Permission'))}</label><select data-bot-field="permission"><option value="request_approval" ${s.permission === 'request_approval' ? 'selected' : ''}>${esc(permLabel('request_approval'))}</option><option value="assisted" ${s.permission === 'assisted' ? 'selected' : ''}>${esc(permLabel('assisted'))}</option><option value="full_access" ${s.permission === 'full_access' ? 'selected' : ''}>${esc(permLabel('full_access'))}</option></select><small>${esc(ui('Full 需显式确认，Bot 不能自行修改权限。', 'Full requires explicit confirmation; a Bot cannot change its permission mode.'))}</small></div></div>
      ${modelField(s.model)}
      <div class="bot-actions"><button class="button primary" data-bot-act="save-config" data-id="${esc(bot.id)}">${esc(ui('保存配置', 'Save configuration'))}</button></div></section>
    <section class="bot-card"><h4>SOUL</h4>${bot.soul_error ? `<p class="bot-error">${esc(bot.soul_error)}</p>` : ''}<div class="bot-field"><textarea rows="8" class="bot-code" data-bot-field="soul">${esc(s.soul)}</textarea><small>${esc(ui('SOUL 修改后下一 Turn 生效；进行中的 Turn 保持冻结版本。', 'SOUL changes apply to the next Turn; a running Turn keeps its frozen version.'))}</small></div><div class="bot-actions"><button class="button primary" data-bot-act="save-soul" data-id="${esc(bot.id)}">${esc(ui('保存 SOUL', 'Save SOUL'))}</button></div></section>
    <section class="bot-card"><h4>${esc(ui('能力与共享知识', 'Capabilities & shared knowledge'))}</h4>
      <div class="bot-field"><label>${esc(ui('能力工具（逗号分隔）', 'Tools (comma separated)'))}</label><input data-bot-field="tools" value="${esc(s.tools)}"></div>
      <div class="bot-field"><label>Skills</label><input data-bot-field="skills" value="${esc(s.skills)}"></div>
      <div class="bot-field"><label>MCP</label><input data-bot-field="mcp" value="${esc(s.mcp)}"></div>
      <div class="bot-field"><label>${esc(ui('共享 MindSpace 读取前缀', 'Shared MindSpace read prefixes'))}</label><input data-bot-field="read" value="${esc(s.read)}"><small>${esc(ui('所有 Bot 共用同一个 MindSpace；留空表示无读取权限。', 'All Bots share one MindSpace; empty means no read access.'))}</small></div>
      <div class="bot-field"><label>${esc(ui('共享 MindSpace 写入前缀', 'Shared MindSpace write prefixes'))}</label><input data-bot-field="write" value="${esc(s.write)}"></div>
      <div class="bot-actions"><button class="button primary" data-bot-act="save-config" data-id="${esc(bot.id)}">${esc(ui('保存配置', 'Save configuration'))}</button></div></section>
    <p class="bot-muted">${esc(ui('Worker 并发上限由宿主控制，每个 Bot 和任务最多 4 个，全局最多 8 个。', 'Worker limits are managed by the host. Up to 4 per Bot and task, 8 globally.'))}</p>
    <section class="bot-card danger"><h4>${esc(ui('危险区', 'Danger zone'))}</h4><div class="bot-danger-row"><div><strong>${esc(ui('删除 Bot', 'Delete Bot'))}</strong><small>${esc(ui('删除 Bot 记录与 SOUL，不删除 Workspace。', 'Deletes Bot records and SOUL, never the workspace.'))}</small></div><button class="button danger" data-bot-act="delete-bot" data-id="${esc(bot.id)}">${esc(ui('删除', 'Delete'))}</button></div></section>
  </div>`;
}

function needsList() {
  const rows = allPending();
  for (const { bot, tasks, rules } of state.data || []) {
    for (const task of tasks) {
      if (task.state === 'needs_user' && !task.pending?.some(p => p.state === 'pending') && !task.workers?.some(w => w.state === 'waiting_user')) {
        rows.push({ bot, task, kind: 'review', summary: task.title, created_at: task.updated_at, label: ui('任务待处理', 'Review task') });
      }
      for (const worker of task.workers || []) {
        if (!worker.dismissed && ['unknown', 'interrupted'].includes(worker.state) && !['done', 'cancelled'].includes(task.state)) {
          rows.push({ bot, task, worker, kind: 'worker', summary: worker.title, created_at: worker.updated_at, label: ui('检查或接管 Worker', 'Review or take over Worker') });
        }
      }
    }
    for (const rule of rules) {
      if (rule.state === 'needs_grant') {
        rows.push({ bot, rule, kind: 'grant', summary: rule.name, created_at: rule.updated_at, label: ui('需重新授权', 'Regrant required') });
      }
    }
  }
  return rows;
}

function needsHtml() {
  const rows = needsList();
  const history = state.bots.filter(b => b.accessible_here).flatMap(bot => (bot.pending || []).filter(n => n.state !== 'pending').map(n => ({ ...n, bot })));
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('需要你', 'Needs You'))}</h3><p>${esc(ui('在原会话中审批或回答问题。在任务详情中检查证据、接管或验收。', 'Respond in the original session. Review evidence, take control or accept delivery from task details.'))}</p></div></div>
    ${rows.length ? rows.map(n => {
      const data = state.data.find(d => d.bot.id === n.bot.id);
      const task = n.task || data?.tasks.find(t => t.execution_session_id === n.session_id || t.workers?.some(w => w.session_id === n.session_id));
      const worker = n.worker || task?.workers?.find(w => n.session_id && w.session_id === n.session_id);
      const run = data?.runs.find(r => (n.session_id && r.session_id === n.session_id) || (task && r.task_id === task.id));
      const detail = [n.bot.name, task?.title, worker?.title, run?.automation_name, n.label || needKind(n.kind), fmtTime(n.created_at)].filter(Boolean).join(' · ');
      const action = n.session_id ? 'open-session' : n.rule ? 'select-bot-rule' : 'select-bot-task';
      return `<div class="bot-need-row"><div class="bot-row-icon warn">!</div>
        <div class="bot-row-body"><strong>${esc(n.summary || needKind(n.kind))}</strong><small>${esc(detail)}</small></div>
        <button class="button secondary small" data-bot-act="${action}" data-bot="${esc(n.bot.id)}" data-id="${esc(n.rule?.id || task?.id)}" data-worker="${esc(worker?.id)}" data-session="${esc(n.session_id)}">${esc(n.session_id ? ui('打开会话', 'Open conversation') : ui('查看', 'Review'))}</button></div>`;
    }).join('') : `<p class="bot-muted">${esc(ui('暂无待处理事项。', 'Nothing needs your attention.'))}</p>`}
    ${history.length ? `<section><h4>${esc(ui('历史记录', 'History'))}</h4>${history.map(n => `<div class="bot-need-row"><span class="bot-row-body">${esc(n.bot.name)} · ${esc(n.summary || needKind(n.kind))}</span>${badge(needState(n.state))}</div>`).join('')}</section>` : ''}
  </div>`;
}

function ruleFields(m) {
  const old = m.rule?.trigger;
  const prior = old?.kind === 'schedule' ? old.trigger : old;
  const t = prior?.kind === m.kind ? prior : {};
  const options = [
    ['daily', ui('每天', 'Daily')], ['weekly', ui('每周', 'Weekly')], ['once', ui('一次', 'Once')],
    ['every', ui('固定周期', 'Interval')], ['cron', 'Cron'], ['event', ui('内部事件', 'Internal event')],
  ];
  let value;
  if (m.kind === 'event') {
    const kinds = eventOptions();
    if (t.rule) kinds.unshift(['keep', ui('保留原事件和筛选条件', 'Keep original events and filters')]);
    value = select('ruleEvent', ui('事件', 'Event'), kinds, kinds[0][0]);
  } else if (m.kind === 'once') {
    const date = t.at && new Date(t.at);
    const local = date && new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 19);
    value = field('ruleValue', ui('本地时间', 'Local time'), local || '', 'datetime-local');
  } else if (m.kind === 'every') value = field('ruleValue', ui('间隔秒数', 'Interval seconds'), t.every_secs ?? 3600, 'number');
  else if (m.kind === 'cron') value = field('ruleValue', ui('五段表达式', 'Five-field expression'), t.expression || '0 9 * * 1-5');
  else value = field('ruleValue', ui('时间', 'Time'), t.time || '09:00', 'time');
  return `<div class="bot-field-row">${select('ruleKind', ui('触发方式', 'Trigger'), options, m.kind)}${value}</div>
    ${m.kind === 'weekly' ? field('ruleWeekdays', ui('星期（如 mon,fri）', 'Weekdays (e.g. mon,fri)'), t.weekdays || 'mon-fri') : ''}
    ${['daily', 'weekly', 'cron'].includes(m.kind) ? field('ruleZone', ui('时区（留空使用本地时区）', 'Time zone (blank for local)'), t.timezone) : ''}
    <div class="bot-field-row">${field('ruleRequests', ui('请求阈值', 'Request threshold'), m.rule?.budget.max_model_requests ?? 40, 'number')}
    ${field('ruleDuration', ui('时长上限（秒）', 'Duration limit (s)'), m.rule?.budget.max_duration_secs ?? 900, 'number')}</div>
    ${field('ruleTokens', ui('Token 阈值', 'Token threshold'), m.rule?.budget.max_model_tokens ?? 1500000, 'number')}
    ${budgetNote()}`;
}

function positive(name) {
  const n = Number(input(name));
  if (!Number.isSafeInteger(n) || n <= 0) throw new Error(ui('预算与间隔需为正整数。', 'Budgets and intervals must be positive integers.'));
  return n;
}

function readTrigger(m) {
  const kind = input('ruleKind');
  const old = m.rule?.trigger;
  if (kind === 'event') {
    const event = input('ruleEvent');
    return event === 'keep' ? old : { kind, rule: { kinds: [event] } };
  }
  const value = input('ruleValue').trim();
  if (!value) throw new Error(ui('请填写触发条件。', 'Enter the trigger condition.'));
  const trigger = { kind };
  if (kind === 'once') trigger.at = new Date(value).toISOString();
  else if (kind === 'every') {
    trigger.every_secs = positive('ruleValue');
    if (old?.trigger?.anchor) trigger.anchor = old.trigger.anchor;
  } else {
    if (input('ruleZone').trim()) trigger.timezone = input('ruleZone').trim();
    if (kind === 'cron') trigger.expression = value;
    else trigger.time = value;
    if (kind === 'weekly') trigger.weekdays = input('ruleWeekdays').trim();
  }
  return { kind: 'schedule', trigger };
}

function workerContext(worker) {
  const task = state.tasks?.find(t => t.id === worker.task_id);
  const handoff = state.handoff;
  const rows = [];
  if (task) rows.push([ui('所属任务', 'Task'), task.title]);
  if (handoff?.worker_id === worker.id && handoff.task_id === worker.task_id && handoff.sender === worker.bot_id) {
    const member = id => {
      const bot = state.bots.find(b => b.id === id);
      return bot ? bot.name + ' · ' + id.slice(-6) : id;
    };
    rows.push([ui('群内协作', 'Group handoff'), member(handoff.sender) + ' → ' + member(handoff.recipient)]);
  }
  const base = worker.result?.base_commit || worker.workspace?.base_commit;
  if (base) rows.push([ui('起始提交', 'Base commit'), base]);
  if (worker.result?.head_commit) rows.push([ui('结束时的提交', 'Final HEAD'), worker.result.head_commit]);
  if (worker.result?.workspace_dirty) rows.push([ui('工作区状态', 'Workspace state'), ui('结束时有未提交变更', 'Uncommitted changes at finish')]);
  return rows.map(([key, value]) => `<span>${esc(key)}</span><b>${esc(value)}</b>`).join('');
}

function modalHtml() {
  const m = state.modal;
  if (m.type === 'new-bot') return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('创建 Bot', 'Create Bot'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="newName" value="${esc(m.name || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('职责描述', 'Responsibility'))}</label><textarea rows="2" data-bot-field="newDescription">${esc(m.description || '')}</textarea></div>
    <div class="bot-field"><label>${esc(ui('工作区', 'Workspace'))}</label><input data-bot-field="newWorkspace" value="${esc(m.workspace || '')}"></div>
    ${modelField()}
    <details><summary>${esc(ui('高级设置', 'Advanced settings'))}</summary>
    ${select('newPermission', ui('权限', 'Permission'), ['request_approval', 'assisted', 'full_access'].map(key => [key, permLabel(key)]), 'request_approval')}
    <div class="bot-field"><label>SOUL<textarea rows="4" data-bot-field="newSoul"></textarea></label></div>
    <h4>${esc(ui('能力与共享知识（逗号分隔）', 'Capabilities and shared knowledge (comma-separated)'))}</h4>
      ${field('newTools', ui('工具（留空使用默认）', 'Tools (blank for default)'))}
      <div class="bot-field-row">${field('newSkills', 'Skills')}${field('newMcp', 'MCP')}</div>
      <div class="bot-field-row">${field('newRead', ui('知识读取前缀', 'Knowledge read prefixes'))}${field('newWrite', ui('知识写入前缀', 'Knowledge write prefixes'))}</div>
    </details>
    <p class="bot-muted">${esc(ui('默认不授予共享知识读写权限。', 'Shared knowledge is inaccessible by default.'))}</p>
    <div class="bot-actions"><button class="button primary" data-bot-act="create-bot">${esc(ui('创建', 'Create'))}</button></div></div></div>`;
  if (m.type === 'new-task') return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('新建任务', 'New task'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('标题', 'Title'))}</label><input data-bot-field="taskTitle" value="${esc(m.title || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('描述', 'Description'))}</label><textarea rows="3" data-bot-field="taskDescription">${esc(m.description || '')}</textarea></div>
    <div class="bot-field"><label>${esc(ui('验收条件（每行一条；留空表示人工验收）', 'Acceptance (one per line; empty means human acceptance)'))}</label><textarea rows="2" data-bot-field="taskAcceptance">${esc(m.acceptance || '')}</textarea></div>
    <div class="bot-field"><label>${esc(ui('工作区交付文件（每行一个相对路径，至少 1 字节）', 'Workspace files (one relative path per line, minimum 1 byte)'))}<textarea rows="2" data-bot-field="taskFiles"></textarea></label></div>
    <div class="bot-actions"><button class="button primary" data-bot-act="create-task" data-id="${esc(m.botId)}">${esc(ui('创建任务', 'Create task'))}</button></div></div></div>`;
  if (m.type === 'new-rule') return `<div class="bot-modal-backdrop"><div class="bot-modal wide"><div class="bot-modal-head"><h3>${esc(m.rule ? ui('编辑自动化', 'Edit automation') : ui('新建自动化', 'New automation'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="ruleName" value="${esc(m.name || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('任务指令', 'Instruction'))}</label><textarea rows="3" data-bot-field="rulePrompt">${esc(m.prompt || '')}</textarea></div>
    ${ruleFields(m)}
    <p class="bot-muted">${esc(selectedBot().config.workspace)} · ${esc(permLabel(selectedBot().config.permission_mode))}</p>
    <p class="bot-muted">${esc(ui('工具', 'Tools'))} · ${esc([...(selectedBot().config.allowed_tools || []), ...(selectedBot().config.allowed_skills || []), ...(selectedBot().config.allowed_mcp || [])].join(', ') || ui('无', 'None'))}</p>
    <div class="bot-field"><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleTask" ${m.createTask ? 'checked' : ''}> ${esc(ui('每次运行创建一个任务', 'Create a task for each run'))}</label></div>
    ${m.kind !== 'event' ? `<div class="bot-grant"><strong>${esc(ui('无人值守授权（必须显式勾选）', 'Unattended authorization (explicit)'))}</strong><p class="bot-muted">${esc(ui('定时任务不保证只读。须同时允许无人值守和外部操作，可能修改文件或调用外部服务。修改规则或 Bot 范围后需重新授权。', 'Schedules are not read-only. Both grants are required and can allow file changes or calls to external services. Changes to the rule or Bot scope require a new grant.'))}</p><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleGrant" ${m.grant ? 'checked' : ''}> ${esc(ui('允许无人在场时按计划运行', 'Allow scheduled runs without anyone present'))}</label><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleExternal" ${m.external ? 'checked' : ''}> ${esc(ui('允许执行有外部副作用的操作', 'Allow actions with external side effects'))}</label></div>` : `<p class="bot-muted">${esc(ui('事件触发不需要计划授权；仍受权限、并发与预算约束。', 'Event triggers need no schedule grant; permissions, concurrency and budget still apply.'))}</p>`}
    <div class="bot-actions"><button class="button primary" data-bot-act="create-rule" data-id="${esc(m.botId)}">${esc(m.rule ? ui('保存修改', 'Save changes') : ui('创建自动化', 'Create automation'))}</button></div></div></div>`;
  if (m.type === 'run') { const run = m.run; if (!run) return ''; return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('运行详情', 'Run details'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('关闭', 'Close'))}</button></div>
    <div class="bot-inline">${runBadge(run)}<span>${esc(sourceLabel(run.source?.kind))}</span><span>${esc(fmtTime(run.created_at))}</span></div>
    <div class="bot-kv"><span>${esc(ui('任务', 'Task'))}</span><b>${run.task_id ? `<button class="button secondary small" data-bot-act="open-task" data-id="${esc(run.task_id)}">${esc(state.tasks.find(t => t.id === run.task_id)?.title || ui('查看任务', 'View task'))}</button>` : esc(ui('未创建任务', 'No task'))}</b>${run.usage ? `<span>${esc(ui('已观测用量', 'Observed usage'))}</span><b>${run.usage.requests} req · ${Number(run.usage.input_tokens + run.usage.output_tokens + (run.usage.estimated_tokens || 0)).toLocaleString()} tokens${(run.usage.unmeasured_requests || 0) + (run.usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</b>` : ''}</div>
    ${run.budget ? `<p class="bot-muted">${esc(ui('本次预算', 'Run budget'))} · ${run.budget.max_model_requests} req · ${run.budget.max_model_tokens} tokens · ${run.budget.max_duration_secs}s</p>${budgetNote()}` : ''}
    <p class="bot-prose">${esc(run.error || (budgetStop(run) ? ui('运行已停止，请检查预算和用量。', 'Run stopped. Review the budget and usage.') : run.reason || run.summary || ''))}</p>
    ${run.cancel_requested && !run.finished_at ? `<p class="bot-muted">${esc(ui('已请求取消，等待结算。', 'Cancellation requested. Waiting for settlement.'))}</p>` : ''}
    <div class="bot-actions">${!run.cancel_requested && ['queued', 'paused', 'running', 'waiting_approval', 'waiting_clarification', 'waiting_workers'].includes(run.state) ? `<button class="button danger" data-bot-act="run-cancel" data-id="${esc(run.id)}">${esc(ui('取消运行', 'Cancel run'))}</button>` : ''}${run.session_id ? `<button class="button secondary" data-bot-act="open-session" data-session="${esc(run.session_id)}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}</div></div></div>`; }
  if (m.type === 'task-budget') { const t = m.task; const b = t.group_budget || {}; return `<div class="bot-modal-backdrop"><div class="bot-modal">
    <div class="bot-modal-head"><h3>${esc(ui('调整任务预算', 'Adjust task budget'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <p class="bot-muted">${esc(ui('只调整此任务，不影响群组默认或其他任务。历史真实用量不会清零；新的预算仍不足以覆盖已观测用量时任务不会恢复。清除预算后按无显式预算继续。', 'Adjusts this task only, not the group default or other tasks. Recorded usage is never reset; a new budget still below observed usage does not resume the task. Clearing removes the explicit limit.'))}</p>
    ${field('taskBudgetRequests', ui('请求阈值（留空不设）', 'Request threshold (blank = none)'), b.max_model_requests ?? '', 'number')}
    ${field('taskBudgetTokens', ui('Token 阈值（留空不设）', 'Token threshold (blank = none)'), b.max_model_tokens ?? '', 'number')}
    ${field('taskBudgetDuration', ui('有效执行时长限制（秒，留空不设）', 'Active duration limit (s, blank = none)'), b.max_duration_secs ?? '', 'number')}
    <label class="bot-check-line"><input type="checkbox" data-bot-field="taskBudgetClear">${esc(ui('清除显式预算（忽略上面字段）', 'Clear explicit budget (ignore fields above)'))}</label>
    <div class="bot-actions"><button class="button primary" data-bot-act="save-task-budget">${esc(ui('保存预算', 'Save budget'))}</button></div>
  </div></div>`; }
  if (m.type === 'new-worker') return `<div class="bot-modal-backdrop"><div class="bot-modal">
    <div class="bot-modal-head"><h3>${esc(ui('派发 Worker', 'Dispatch Worker'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    ${field('workerTitle', ui('标题', 'Title'), m.task.title)}
    <div class="bot-field"><label>${esc(ui('执行说明', 'Instructions'))}<textarea rows="5" data-bot-field="workerBrief">${esc(m.task.description)}</textarea></label></div>
    ${select('workerWorkspace', ui('隔离方式', 'Workspace'), [['default', ui('自动选择隔离工作区', 'Automatic isolation')], ['worktree', 'Git worktree']], 'default')}
    <label class="bot-check-line"><input type="checkbox" data-bot-field="workerReadOnly" checked>${esc(ui('只读', 'Read only'))}</label>
    <div class="bot-field"><label>${esc(ui('必需工具（逗号分隔，启动前预检；留空不要求）', 'Required tools (comma separated; prechecked before launch; blank = none)'))}<input data-bot-field="workerRequiredTools" placeholder="read, write"></label></div>
    <p class="bot-muted">${esc(ui('派发会启动 Worker，使用模型额度。Worker 的有效工具与权限取自身授权、委派请求与三档权限模式的最严格交集。', 'Dispatch starts a Worker and uses model credits. A Worker’s effective tools and permission are the strictest intersection of its own grant, the delegation request and the three permission modes.'))}</p>
    <div class="bot-actions"><button class="button primary" data-bot-act="create-worker">${esc(ui('确认派发', 'Dispatch'))}</button></div>
  </div></div>`;
  if (m.type === 'worker') { const w = m.worker; return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(w.title)} ${workerBadge(w.state)}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('关闭', 'Close'))}</button></div>
    <p class="bot-prose">${esc(w.brief || '')}</p><div class="bot-kv">${workerContext(w)}<span>${esc(ui('工作区', 'Workspace'))}</span><b>${esc(w.workspace?.path || '')}</b>${w.workspace?.branch ? `<span>${esc(ui('分支', 'Branch'))}</span><b>${esc(w.workspace.branch)}</b>` : ''}<span>${esc(ui('控制者', 'Controlled by'))}</span><b>${esc(w.controlled_by && w.controlled_by !== 'bot' ? ui('你', 'You') : 'Bot')}</b>${w.result ? `<span>${esc(ui('执行结果', 'Execution result'))}</span><b>${esc(w.result.summary || ui(...(WORKER_STATE[w.state] || WORKER_STATE.unknown)))}</b>` : ''}</div>
    ${w.usage ? `<p class="bot-muted">${esc(ui('已用', 'Used'))} · ${w.usage.requests} req · ${w.usage.input_tokens + w.usage.output_tokens + (w.usage.estimated_tokens || 0)} tokens${(w.usage.unmeasured_requests || 0) + (w.usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</p>` : ''}
    ${w.attributed_usage ? `<p class="bot-muted">${esc(ui('计入自动化', 'Charged to run'))} · ${w.attributed_usage.requests} req · ${w.attributed_usage.input_tokens + w.attributed_usage.output_tokens + (w.attributed_usage.estimated_tokens || 0)} tokens${(w.attributed_usage.unmeasured_requests || 0) + (w.attributed_usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</p>` : ''}
    <p class="bot-muted">${esc(workspaceKind(w.workspace.kind))} · ${esc(workspaceState(w.workspace.state))} · ${esc(permLabel(w.permission_mode))} ${esc(w.read_only ? ui('只读', 'Read only') : '')}</p>
    ${w.cancel_requested && !w.finished_at ? `<p class="bot-muted">${esc(ui('正在取消', 'Cancelling'))}</p>` : ''}
    ${w.result ? `<p class="bot-prose">${esc([w.result.error || w.result.reason, w.result.workspace_error].filter(Boolean).join('\n'))}</p>
      ${w.result.verification ? `<p class="bot-muted">${esc(ui('结构化验证', 'Structured verification'))}: ${esc(w.result.verification.status || 'unknown')}${w.result.verification.workspace_version ? ` · ${esc(w.result.verification.workspace_version.slice(0, 12))}` : ''}</p>` : ''}
      <div class="bot-actions">${(w.result.modified_files || []).map(path => workerFileButton(w, path)).join('')}</div>` : ''}
    ${['completed', 'failed', 'cancelled', 'interrupted', 'unknown'].includes(w.state) ? `<div class="bot-field"><label>${esc(ui('继续执行的说明', 'Continuation instructions'))}<textarea data-bot-field="workerContinue" rows="3"></textarea></label></div>` : ''}
    <div class="bot-actions">${w.session_id ? `<button class="button secondary" data-bot-act="open-session" data-session="${esc(w.session_id)}" data-diff="1">${esc(ui('查看变更', 'View diff'))}</button>` : ''}${w.session_id ? `<button class="button primary" data-bot-act="open-session" data-session="${esc(w.session_id)}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}${!w.cancel_requested && ['created', 'preparing', 'running', 'waiting_user'].includes(w.state) ? `<button class="button danger" data-bot-act="worker-cancel" data-id="${esc(w.id)}">${esc(ui('取消', 'Cancel'))}</button>` : ''}${['completed', 'failed', 'cancelled', 'interrupted', 'unknown'].includes(w.state) ? `<button class="button secondary" data-bot-act="worker-continue" data-id="${esc(w.id)}">${esc(ui('继续', 'Continue'))}</button>` : ''}${!w.controlled_by || w.controlled_by === 'bot' ? `<button class="button secondary" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="0">${esc(ui('接管', 'Take over'))}</button>` : `<button class="button secondary" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="1">${esc(ui('释放控制', 'Release'))}</button>`}</div></div></div>`; }
  return '';
}
function modalError(error) { toast(error.message || String(error), { tone: 'error', holdMs: 4500 }); }
function closeModal() { setState({ modal: null }); paint(false); }
function formNode(name) {
  return (host.querySelector('.bot-modal') || host).querySelector(`[data-bot-field="${name}"]`);
}
function input(name) { return formNode(name)?.value ?? ''; }
function checked(name) { return !!formNode(name)?.checked; }

async function verifySoul(text) {
  if (!text) return;
  const page = generation;
  const result = await ctx.api.scanSecrets(text);
  if (page !== generation) throw new Error(ui('页面已关闭。', 'Page closed.'));
  if (!Array.isArray(result?.findings)) throw new Error(ui('无法检查凭据，已保留草稿。', 'Credential check unavailable. Draft kept.'));
  if (result.findings.length) throw new Error(ui('请先从 SOUL 中移除凭据。已保留草稿。', 'Remove credentials from SOUL. Draft kept.'));
}
function csv(value) { return String(value || '').split(',').map(s => s.trim()).filter(Boolean); }


async function openSession(bot, sessionId, options = {}) {
  if (!sessionId || !bot) throw new Error(ui('此会话不可用。', 'Session unavailable.'));
  const scope = state.data?.find(d => d.bot.id === bot.id);
  const worker = state.modal?.worker || scope?.tasks.flatMap(t => t.workers || []).find(w => w.session_id === sessionId);
  const run = state.modal?.run || scope?.runs.find(r => r.session_id === sessionId);
  const task = scope?.tasks.find(t => t.id === (options.taskId || worker?.task_id || run?.task_id) || t.execution_session_id === sessionId);
  const taskId = options.taskId || state.modal?.worker?.task_id || state.taskId || task?.id;
  const view = { selectedBot: bot.id, view: state.view, taskId, ruleId: run?.automation_id || state.ruleId, runId: state.modal?.run?.id, workerId: state.modal?.worker?.id, filter: state.filter, search: state.search };
  const label = [bot.name, task?.title, worker && 'Worker · ' + worker.title,
    run && [run.automation_name, fmtTime(run.created_at)].join(' · '),
    !worker && !run && !task && (state.view === 'needs' ? ui('需要你', 'Needs You') : ui('主会话', 'Home chat'))].filter(Boolean).join(' / ');
  // The file bridge is rooted in the parent repository. Never open a
  // same-named parent file for an isolated Worker deliverable.
  const diff = options.diff === '1';
  await ctx.openSession(sessionId, bot.config.workspace, {
    label, view, diff, preview: diff ? undefined : options.file, workerFile: diff ? options.file : undefined,
  });
}

async function act(name, data) {
  try {
    const bot = selectedBot();
    if (name === 'language') { language = ui('en', 'zh'); ctx.onLanguage?.(language); paint(); return; }
    if (name === 'refresh') { await subscribe(); await load(); return; }
    if (name === 'close-bots') { ctx.close(); return; }
    if (name === 'view' || name === 'view-needs') {
      setState({ view: data.view || 'needs', error: null, modal: null });
      await load(); return;
    }
    if (['select-bot', 'select-bot-task', 'select-bot-rule'].includes(name)) {
      resetViewForBot(state.bots.find(b => b.id === (data.bot || data.id)));
      if (name === 'select-bot-task') setState({ view: 'tasks', taskId: data.id, workerId: data.worker });
      if (name === 'select-bot-rule') setState({ view: 'automations', ruleId: data.id });
      paint(); await load(); return;
    }
    if (name === 'new-bot') { setState({ modal: { type: 'new-bot', workspace: ctx.workspace?.() || bot?.config.workspace || '' } }); paint(false); return; }
    if (name === 'close-modal') { closeModal(); return; }
    if (name === 'create-bot') {
      const req = state.modal; req.name = input('newName'); req.description = input('newDescription'); req.workspace = input('newWorkspace');
      if (!req.name.trim()) { toast(ui('请填写名称。', 'Enter a name.'), { tone: 'error' }); return; }
      const create = {
        name: req.name.trim(), description: req.description.trim(), workspace: req.workspace.trim() || undefined,
        model: modelInput(), permission_mode: input('newPermission'), soul: input('newSoul') || undefined,
        allowed_tools: input('newTools').trim() ? csv(input('newTools')) : undefined,
        allowed_skills: csv(input('newSkills')), allowed_mcp: csv(input('newMcp')),
        knowledge_read: csv(input('newRead')), knowledge_write: csv(input('newWrite')),
      };
      await verifySoul(create.soul);
      if (create.permission_mode === 'full_access' && !await confirmFull()) return;
      const response = await call({ type: 'create', request_id: crypto.randomUUID(), create });
      resetViewForBot(response.bot);
      await load();
      toast(ui('Bot 已创建', 'Bot created'), { tone: 'success' }); return;
    }
    if (name === 'chat-bot') {
      const response = await call({ type: 'open_chat', bot_ref: data.id, session_id: null, new_session: false, request_id: crypto.randomUUID() });
      await openSession(bot, response.session_id); return;
    }
    if (name === 'open-session') { await openSession(data.bot ? state.bots.find(b => b.id === data.bot) : bot, data.session, data); return; }
    if (name === 'pause-bot') {
      const target = state.bots.find(b => b.id === data.id);
      const ok = await confirmDialog({ title: ui('暂停这个 Bot？', 'Pause this Bot?'), body: ui(`暂停“${target?.name || ''}”会阻止新对话、任务派发和自动化触发。已运行的 Worker 默认保留。`, `Pausing “${target?.name || ''}” blocks new chats, dispatch and triggers. Running Workers stay active.`), confirm: ui('暂停 Bot', 'Pause Bot') });
      if (!ok) return;
      await call({ type: 'pause', bot_ref: data.id, cancel_active: false }); toast(ui('Bot 已暂停', 'Bot paused'), { tone: 'success' }); await load(); return;
    }
    if (name === 'resume-bot') { await call({ type: 'resume', bot_ref: data.id }); toast(ui('Bot 已恢复', 'Bot resumed'), { tone: 'success' }); await load(); return; }
    if (name === 'open-task') {
      setState({ view: 'tasks', taskId: data.id, modal: null });
      await load(); return;
    }
    if (name === 'new-task') { setState({ modal: { type: 'new-task', botId: data.id } }); paint(false); return; }
    if (name === 'create-task') {
      const req = state.modal; const title = input('taskTitle').trim(); if (!title) { toast(ui('请填写标题。', 'Enter a title.'), { tone: 'error' }); return; }
      const lines = input('taskAcceptance').split('\n').map(s => s.trim()).filter(Boolean);
      const acceptance = lines.length ? lines.map((text, i) => ({ id: `req-${i + 1}`, description: text, check: { kind: 'manual', description: text } })) : [];
      for (const path of input('taskFiles').split('\n').map(p => p.trim()).filter(Boolean)) {
        if (/^(?:[\\/]|[a-z]:)/i.test(path) || path.split(/[\\/]/).includes('..')) throw new Error(ui('请填写工作区内的相对路径。', 'Use a relative workspace path.'));
        acceptance.push({ id: `req-${acceptance.length + 1}`, description: path, check: { kind: 'workspace_file', path, min_bytes: 1 } });
      }
      const response = await call({ type: 'task_create', bot_ref: req.botId, request_id: crypto.randomUUID(), create: { title, description: input('taskDescription').trim(), acceptance, workspace: null } });
      setState({ modal: null, view: 'tasks', filter: '', search: '', taskId: response.task?.id || state.taskId }); await load(); toast(ui('任务已创建', 'Task created'), { tone: 'success' }); return;
    }
    if (name === 'task-chat') {
      const task = state.tasks.find(t => t.id === data.id);
      const chat = await call({ type: 'open_chat', bot_ref: bot.id, new_session: false, request_id: crypto.randomUUID() });
      await call({ type: 'task_start', bot_ref: bot.id, task_id: task.id, expected_version: task.version, session_id: chat.session_id });
      await openSession(bot, chat.session_id, { taskId: task.id }); return;
    }
    if (name === 'new-worker') {
      setState({ modal: { type: 'new-worker', task: state.tasks.find(t => t.id === data.id) } });
      paint(); return;
    }
    if (name === 'create-worker') {
      const title = input('workerTitle').trim();
      const brief = input('workerBrief').trim();
      if (!title || !brief) throw new Error(ui('请输入标题和执行说明。', 'Enter a title and instructions.'));
      const task_id = state.modal.task.id;
      const required_tools = csv(input('workerRequiredTools'));
      const create = { task_id, title, brief, read_only: checked('workerReadOnly'), workspace: { kind: input('workerWorkspace') } };
      if (required_tools.length) create.required_tools = required_tools;
      const response = await call({ type: 'worker_create', bot_ref: bot.id, request_id: crypto.randomUUID(), create });
      setState({ modal: null, workerId: response.worker?.id, taskId: task_id }); await load(); return;
    }
    if (name === 'open-worker') {
      const task = state.tasks.find(t => t.workers?.some(w => w.id === data.id));
      const worker = task.workers.find(w => w.id === data.id);
      setState({ modal: { type: 'worker', worker }, taskId: task.id });
      paint(); return;
    }
    if (name === 'task-start') { const task = (state.tasks || []).find(t => t.id === data.id); await call({ type: 'task_start', bot_ref: bot.id, task_id: data.id, expected_version: task.version }); await load(); return; }
    if (name === 'task-cancel') {
      const task = (state.tasks || []).find(t => t.id === data.id);
      if (!await confirmDialog({ title: ui('取消任务？', 'Cancel task?'), body: ui(`将取消“${task?.title || ''}”及其活动 Worker。已产生的文件副作用不会被撤销。`, `Cancels “${task?.title || ''}” and active Workers. Existing file effects are not undone.`), confirm: ui('取消任务', 'Cancel task'), danger: true })) return;
      await call({ type: 'task_cancel', bot_ref: bot.id, task_id: data.id, expected_version: task.version, reason: 'cancelled from Desktop' }); await load(); return;
    }
    if (name === 'task-reopen') { const task = (state.tasks || []).find(t => t.id === data.id); await call({ type: 'task_reopen', bot_ref: bot.id, task_id: data.id, expected_version: task.version, reason: 'reopened from Desktop' }); await load(); return; }
    if (name === 'task-budget') { const task = (state.tasks || []).find(t => t.id === data.id); if (!task) return; setState({ modal: { type: 'task-budget', task } }); paint(); return; }
    if (name === 'save-task-budget') {
      const task = state.modal.task;
      const clear = checked('taskBudgetClear');
      const budget = {};
      for (const [fieldName, key, max] of [
        ['taskBudgetRequests', 'max_model_requests', 400],
        ['taskBudgetTokens', 'max_model_tokens', 50000000],
        ['taskBudgetDuration', 'max_duration_secs', 86400],
      ]) {
        const raw = input(fieldName).trim();
        if (!raw) continue;
        const value = Number(raw);
        if (!Number.isInteger(value) || value < 1 || value > max) throw new Error(ui(`请输入 1 到 ${max} 之间的整数，或留空表示不设该维度。`, `Enter a whole number from 1 to ${max}, or leave blank for no limit.`));
        budget[key] = value;
      }
      if (clear) { if (Object.keys(budget).length) throw new Error(ui('清除预算时请忽略上面的字段。', 'Leave the fields above empty when clearing.')); }
      else if (!Object.keys(budget).length) throw new Error(ui('请至少设置一个预算维度，或勾选清除显式预算。', 'Set at least one budget dimension or clear the explicit budget.'));
      await call({ type: 'task_budget_update', bot_ref: bot.id, task_id: task.id, expected_version: task.version, clear, ...(clear ? {} : { budget }) });
      setState({ modal: null }); await load(); toast(clear ? ui('已清除任务预算', 'Task budget cleared') : ui('已更新任务预算', 'Task budget updated'), { tone: 'success' }); return;
    }
    if (name === 'task-accept') {
      const task = (state.tasks || []).find(t => t.id === data.id);
      if (!await confirmDialog({ title: ui('人工验收并完成任务？', 'Accept and complete task?'), body: ui(`你将确认“${task?.title || ''}”的交付物满足验收条件。Host 会记录你的显式验收。`, `You confirm deliverables for “${task?.title || ''}” meet the criteria. The host records your explicit acceptance.`), confirm: ui('确认验收', 'Accept and complete'), danger: true })) return;
      const evidence = (task.acceptance || []).filter(a => a.check?.kind === 'workspace_file')
        .map(a => ({ kind: 'workspace_file', path: a.check.path }));
      await call({ type: 'task_complete', bot_ref: bot.id, task_id: data.id, expected_version: task.version, evidence, user_acceptance: true, session_id: null }); await load(); toast(ui('已记录人工验收', 'Human acceptance recorded'), { tone: 'success' }); return;
    }
    if (name === 'worker-cancel') { const task = (state.tasks || []).find(t => (t.workers || []).some(w => w.id === data.id)); const w = task?.workers.find(w => w.id === data.id); if (!await confirmDialog({ title: ui('取消 Worker？', 'Cancel Worker?'), body: ui(`请求取消 Worker“${w?.title || ''}”。`, `Requests cancellation of Worker “${w?.title || ''}”.`), confirm: ui('取消 Worker', 'Cancel Worker'), danger: true })) return; await call({ type: 'worker_cancel', bot_ref: bot.id, worker_id: data.id, request_id: crypto.randomUUID() }); setState({ modal: null }); await load(); return; }
    if (name === 'worker-takeover') {
      const release = data.release === '1';
      const version = state.modal.worker.version;
      if (!release && !await confirmDialog({ title: ui('接管这个 Worker？', 'Take over this Worker?'), body: ui('接管是仅限本地用户的操作。接管前的消耗仍归自动化运行；接管后它不再受自动化预算约束。', 'Takeover is human-only. Prior consumption stays attributed to the automation run; future work is detached from its budget.'), confirm: ui('接管', 'Take over') })) return;
      await call({ type: 'worker_takeover', bot_ref: bot.id, worker_id: data.id, release, expected_version: version }); toast(release ? ui('已释放控制', 'Control released') : ui('已接管', 'Taken over'), { tone: 'success' }); setState({ modal: null }); await load(); return;
    }
    if (name === 'worker-continue') {
      const content = input('workerContinue');
      if (!content.trim()) throw new Error(ui('请填写继续执行的说明。', 'Enter continuation instructions.'));
      await call({ type: 'worker_continue', bot_ref: bot.id, worker_id: data.id, request_id: crypto.randomUUID(), content: content.trim() }); toast(ui('已提交继续请求', 'Continuation submitted'), { tone: 'success' }); setState({ modal: null }); await load(); return;
    }
    if (name === 'new-rule' || name === 'edit-rule') {
      const rule = name === 'edit-rule' ? state.rules.find(r => r.id === data.id) : null;
      const kind = rule?.trigger?.trigger?.kind || rule?.trigger?.kind || 'daily';
      setState({ modal: { type: 'new-rule', rule, botId: bot.id, kind, name: rule?.name, prompt: rule?.prompt, createTask: rule?.create_task ?? true } });
      paint(); return;
    }
    if (name === 'create-rule') {
      const m = state.modal;
      const title = input('ruleName').trim();
      const prompt = input('rulePrompt').trim();
      if (!title || !prompt) throw new Error(ui('请填写名称和任务指令。', 'Enter a name and instruction.'));
      const trigger = readTrigger(m);
      const schedule = trigger.kind === 'schedule';
      if (schedule && !(checked('ruleGrant') && checked('ruleExternal'))) throw new Error(ui('请明确确认计划的无人值守授权和外部副作用。', 'Confirm both unattended execution and external side effects.'));
      const fields = {
        name: title, prompt, trigger, create_task: checked('ruleTask'),
        task_title: m.rule && m.rule.task_title !== m.rule.name ? m.rule.task_title : title,
        budget: { max_duration_secs: positive('ruleDuration'), max_model_requests: positive('ruleRequests'), max_model_tokens: positive('ruleTokens') },
        grant_unattended: schedule, allow_external_side_effects: schedule,
      };
      const response = await call(m.rule
        ? { type: 'automation_update', bot_ref: m.botId, automation_id: m.rule.id, expected_version: m.rule.version, update: fields }
        : { type: 'automation_create', bot_ref: m.botId, request_id: crypto.randomUUID(), create: { ...fields, description: '', enabled: true } });
      setState({ modal: null, ruleId: response.automation?.id || state.ruleId });
      await load(); toast(ui('自动化已保存', 'Automation saved'), { tone: 'success' }); return;
    }
    if (name === 'open-rule') { setState({ view: 'automations', ruleId: data.id }); await load(); return; }
    if (name === 'rule-toggle') {
      const rule = (state.rules || []).find(r => r.id === data.id); if (!rule) return;
      await call({ type: 'automation_set_enabled', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version, enabled: !rule.enabled }); await load(); return;
    }
    if (name === 'rule-grant') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!await confirmDialog({ title: ui('授权无人值守计划？', 'Grant unattended schedule?'), body: ui(`规则“${rule?.name || ''}”将在无人在场时运行，并可在其权限范围内执行有外部副作用的操作。授权仅适用于你正在查看的版本。`, `Rule “${rule?.name || ''}” will run unattended and may perform external-side-effect actions within its scope. The grant binds the current revision.`), confirm: ui('明确授权', 'Grant explicitly') })) return;
      if (selectedBot()?.config_version !== bot.config_version) throw new Error(ui('授权范围已变更，请重新查看。', 'The Bot scope changed. Review it again.'));
      // The dedicated grant request has no revision precondition. The update
      // command can reissue a grant under the same lock as the version check.
      await call({
        type: 'automation_update', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version,
        update: { grant_unattended: true, allow_external_side_effects: true },
      });
      await load(); toast(ui('已授权', 'Granted'), { tone: 'success' }); return;
    }
    if (name === 'rule-trigger') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      const response = await call({ type: 'automation_trigger', bot_ref: bot.id, automation_id: rule.id, request_id: crypto.randomUUID(), origin: { kind: 'manual' } });
      setState({ modal: { type: 'run', run: response.run } }); paint(false); return;
    }
    if (name === 'open-run') {
      const run = (state.runs || []).find(r => r.id === data.id);
      setState({ modal: { type: 'run', run } }); paint(false); return;
    }
    if (name === 'run-cancel') {
      const run = state.modal?.run; if (!await confirmDialog({ title: ui('取消这次运行？', 'Cancel this run?'), body: ui('运行会收到取消请求；只有真实终态结算后才显示已取消。', 'The run receives a cancel request; Cancelled appears only after real settlement.'), confirm: ui('取消运行', 'Cancel run'), danger: true })) return;
      await call({ type: 'automation_cancel_run', bot_ref: bot.id, run_id: run.id, request_id: crypto.randomUUID(), reason: 'cancelled from Desktop' });
      setState({ modal: null }); await load(); return;
    }
    if (name === 'rule-delete') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!await confirmDialog({ title: ui('删除规则？', 'Delete rule?'), body: ui(`将删除“${rule?.name || ''}”及其计划关联。`, `Deletes “${rule?.name || ''}” and its schedule link.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      await call({ type: 'automation_delete', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version }); setState({ ruleId: null }); await load(); return;
    }
    if (name === 'reload-settings') {
      if (!await confirmDialog({ title: ui('放弃未保存的草稿？', 'Discard unsaved edits?'), body: ui('会重新读取最新的设置和 SOUL。', 'Reload the latest configuration and SOUL.'), confirm: ui('重新读取', 'Reload'), danger: true })) return;
      state.configDirty = state.soulDirty = false;
      await load(); return;
    }
    if (name === 'save-config') {
      const s = state.settings; const target = state.bots.find(b => b.id === data.id) || bot;
      s.name = input('name'); s.description = input('description'); s.workspace = input('workspace'); s.permission = host.querySelector('[data-bot-field="permission"]')?.value || s.permission;
      s.tools = input('tools'); s.skills = input('skills'); s.mcp = input('mcp'); s.read = input('read'); s.write = input('write');
      if (s.permission !== target.config.permission_mode && s.permission === 'full_access' && !await confirmFull()) return;
      const update = { name: s.name.trim(), description: s.description.trim(), config: { model: modelInput(), workspace: s.workspace.trim(), permission_mode: s.permission, allowed_tools: csv(s.tools), allowed_skills: csv(s.skills), allowed_mcp: csv(s.mcp), knowledge_read: csv(s.read), knowledge_write: csv(s.write) } };
      try {
        const saved = await call({ type: 'update', bot_ref: target.id, expected_version: s.configVersion, update });
        if (saved.bot && s.soulSha === saved.bot.soul_sha256) s.soulBaseVersion = saved.bot.config_version;
        toast(ui('配置已保存', 'Configuration saved'), { tone: 'success' }); state.configDirty = false; await load();
      } catch (error) {
        if (error.code === 'conflict') { await load(); toast(ui(`版本冲突（当前 v${error.current_version ?? '?'}）；已保留草稿，刷新后再保存。`, `Version conflict (current v${error.current_version ?? '?'}); draft kept, refresh before saving.`), { tone: 'error', holdMs: 5000 }); }
        else modalError(error);
      }
      return;
    }
    if (name === 'save-soul') {
      const s = state.settings;
      const soul = input('soul');
      await verifySoul(soul);
      const saved = await call({ type: 'set_soul', bot_ref: data.id, expected_version: s.soulBaseVersion, expected_soul_sha256: s.soulSha, soul });
      if (saved.bot && s.configVersion === s.soulBaseVersion) s.configVersion = saved.bot.config_version;
      toast(ui('SOUL 已保存；下一 Turn 生效。', 'SOUL saved; applies to the next Turn.'), { tone: 'success' }); state.soulDirty = state.settings.soul !== soul; await load(); return;
    }
    if (name === 'delete-bot') {
      const target = state.bots.find(b => b.id === data.id) || bot;
      if (!await confirmDialog({ title: ui('删除 Bot？', 'Delete Bot?'), body: ui(`将删除“${target.name}”的记录与 SOUL，不删除 Workspace。有活动工作时 Host 会拒绝。`, `Deletes “${target.name}” records and SOUL without touching the workspace. Host refuses while work is active.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      await call({ type: 'delete', bot_ref: target.id }); toast(ui('Bot 已删除', 'Bot deleted'), { tone: 'success' }); state.settings = null; resetViewForBot(null); await load(); return;
    }
  } catch (error) {
    if (error.code === 'conflict') { await load(); toast(ui(`版本冲突（当前 v${error.current_version ?? '?'}），请刷新后重试。`, `Version conflict (current v${error.current_version ?? '?'}); refresh and retry.`), { tone: 'error', holdMs: 5000 });
    } else modalError(error);
  }
}

function readDraft(event) {
  const node = event.target.closest?.('[data-bot-field]');
  if (!node || !host) return;
  const key = node.dataset.botField;
  if (state.modal) {
    state.modal.draft ??= {};
    state.modal.draft[key] = node.type === 'checkbox' ? node.checked : node.value;
    if (key === 'ruleKind' && event.type === 'change') {
      state.modal.kind = node.value;
      for (const item of ['ruleValue', 'ruleGrant', 'ruleExternal']) delete state.modal.draft[item];
      paint();
    }
  } else if (key === 'search' || key === 'filter') {
    state[key] = node.value;
    if (event.type === 'input' && !event.isComposing) paint();
  } else if (state.view === 'settings') {
    state.settings[key] = node.value;
    state[key === 'soul' ? 'soulDirty' : 'configDirty'] = true;
  }
}

function subscribe() {
  const page = generation;
  subscription = subscription.then(async () => {
    if (generation !== page || !host) return;
    try {
      if (!ctx.sharedSubscription) await ctx.api.botsSubscribe();
      if (generation === page) state.disconnected = false;
    } catch (error) {
      if (generation === page) {
        state.disconnected = true;
        modalError(error);
      }
    }
  });
  return subscription;
}

function changed(frame) {
  if (!host || !['bots_changed', 'connection'].includes(frame.event)) return;
  const reason = frame.data?.reason || frame.state;
  if (reason === 'disconnected' || reason === 'connecting' || reason === 'reconnecting') {
    ++snapshot;
    clearTimeout(refreshTimer);
    refreshTimer = null;
    state.disconnected = true;
    paint();
    return;
  }
  if (frame.event === 'connection') {
    // The bridge can be connected while its chat stream is reconnecting.
    // Only a new bridge loses our subscription. Otherwise wait for the
    // independent Bot stream to confirm it can deliver answers again.
    if (reason === 'connected' && (frame.resumed || !frame.runtime || frame.runtime.state === 'unverified')) {
      const page = generation;
      void subscribe().then(() => {
        if (page === generation && !state.disconnected) return load();
      });
    }
    return;
  }
  if (reason === 'reconnected' || reason === 'resync') state.disconnected = false;
  if (refreshTimer || state.disconnected) return;
  refreshTimer = setTimeout(() => {
    refreshTimer = null;
    void load({ silent: true });
  }, 80);
}

function click(event) {
  const target = event.target.closest?.('[data-bot-act]');
  if (!target || !host?.contains(target) || target.disabled) return;
  event.preventDefault();
  event.stopPropagation();
  // Navigation uses load's snapshot guard. A newer selection can supersede
  // an older read, while a mutation must remain exclusive until it settles.
  const navigation = ['view', 'view-needs', 'select-bot', 'select-bot-task', 'select-bot-rule', 'open-task', 'open-rule'].includes(target.dataset.botAct);
  if (state.busy && !(navigation && state.busy.navigation)) return;
  const page = generation;
  const pending = { navigation };
  state.busy = pending;
  target.disabled = true;
  void act(target.dataset.botAct, target.dataset).finally(() => {
    if (page === generation && state.busy === pending) state.busy = null;
    target.disabled = false;
  });
}

function keyboard(event) {
  if (host && state.modal && event.key === 'Escape' && !state.busy && !event.isComposing) {
    event.preventDefault(); event.stopPropagation();
    closeModal();
  }
}

export function createBotsPage(context) {
  ctx = context;
  return {
    async open(targetHost, route = {}) {
      if (host) this.close();
      const page = ++generation;
      host = targetHost;
      state = { bots: [], selectedBot: null, view: 'overview', loading: true, ...route };
      host.addEventListener('click', click);
      host.addEventListener('keydown', keyboard);
      host.addEventListener('input', readDraft);
      host.addEventListener('change', readDraft);
      unsubscribe = ctx.api.onEvent(changed);
      paint();
      await subscribe();
      if (page === generation) await load();
    },
    close() {
      ++generation;
      ++snapshot;
      clearTimeout(refreshTimer);
      refreshTimer = null;
      unsubscribe?.();
      if (!ctx.sharedSubscription) subscription = subscription.then(() => ctx.api.botsUnsubscribe()).catch(modalError);
      host?.removeEventListener('click', click);
      host?.removeEventListener('keydown', keyboard);
      host?.removeEventListener('input', readDraft);
      host?.removeEventListener('change', readDraft);
      fingerprint = '';
      state = {};
      host?.replaceChildren();
      host = null;
      uncertain.clear();
      return subscription;
    },
    refresh() { return load({ silent: true }); },
  };
}
