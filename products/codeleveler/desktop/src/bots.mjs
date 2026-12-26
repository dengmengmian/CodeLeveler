/* global window, document */
// Desktop Bots page. Projection over the trusted-local `ManageBots` command;
// no Bot business state is stored here beyond view selection and form drafts.
import { el, iconNode, toast, confirmDialog } from './ui.mjs';

const esc = value => String(value ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const stateLabel = (zh, en) => (ctx.locale() === 'en' ? en : zh);
const fmtTime = raw => {
  if (!raw) return '—';
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return String(raw);
  return date.toLocaleString(ctx.locale() === 'en' ? 'en-US' : 'zh-CN', { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
};
const TASK_STATE = {
  planned: ['待开始', 'Planned', 'muted'], working: ['执行中', 'Running', 'run'], waiting: ['等待你', 'Waiting for you', 'warn'],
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
let poll = null;
let fingerprint = '';

const ui = (zh, en) => stateLabel(zh, en);
const badge = (labels, tone) => `<span class="bot-badge ${esc(tone || labels[2] || 'muted')}">${esc(ui(labels[0], labels[1]))}</span>`;
const taskBadge = s => badge(TASK_STATE[s] || TASK_STATE.planned);
const workerBadge = s => badge(WORKER_STATE[s] || WORKER_STATE.unknown);
const runBadge = r => r.stop === 'budget_exhausted' ? `<span class="bot-badge danger">${esc(ui('预算耗尽', 'Budget exhausted'))}</span>` : badge(RUN_STATE[r.state] || RUN_STATE.unknown);
const needKind = k => k === 'approval' ? ui('人工审批', 'Approval') : k === 'clarification' ? ui('用户澄清', 'Clarification') : ui('待处理', 'Needs you');
const needState = s => ({ pending: ['等待你', 'Waiting', 'warn'], invalidated: ['已失效', 'Invalidated', 'muted'], approved: ['已批准', 'Approved', 'ok'], denied: ['已拒绝', 'Denied', 'danger'], answered: ['已回答', 'Answered', 'ok'], cancelled: ['已取消', 'Cancelled', 'muted'], skipped: ['已跳过', 'Skipped', 'muted'] }[s] || ['未知', 'Unknown', 'muted']);
const permLabel = p => p === 'assisted' ? ui('替我审批', 'Assisted') : p === 'full' ? ui('完全访问', 'Full') : ui('请求批准', 'Request approval');
const triggerLabel = t => {
  if (!t) return '—';
  if (t.kind === 'daily') return ui(`每天 ${t.time}`, `Daily ${t.time}`);
  if (t.kind === 'weekly') return ui(`每周 ${t.weekday} ${t.time}`, `Weekly ${t.weekday} ${t.time}`);
  if (t.kind === 'once') return ui(`一次 ${t.at || ''}`, `Once ${t.at || ''}`);
  if (t.kind === 'every') return ui(`每 ${t.every_secs} 秒`, `Every ${t.every_secs}s`);
  if (t.kind === 'cron') return `Cron ${t.expression || ''}`;
  if (t.kind === 'event') return ui(`事件 ${(t.rule?.kinds || []).join(', ')}`, `Event ${(t.rule?.kinds || []).join(', ')}`);
  return '—';
};
const ruleState = r => !r.enabled ? ['已暂停', 'Paused', 'muted'] : r.state === 'needs_grant' ? ['需要重新授权', 'Needs grant', 'warn'] : r.state === 'backoff' ? ['退避中', 'Backoff', 'warn'] : ['已启用', 'Active', 'ok'];

async function call(request) {
  const response = await ctx.api.bots({ request, query_id: crypto.randomUUID() });
  if (!response || response.type === 'error') {
    const error = new Error(response?.message || ui('Bot 请求失败', 'Bot request failed'));
    error.code = response?.code; error.current_version = response?.current_version;
    throw error;
  }
  return response;
}
const selectedBot = () => state.bots.find(b => b.id === state.selectedBot) || state.bots[0] || null;
const statePending = bot => (bot?.pending || []).filter(item => item.state === 'pending');
const allPending = () => state.bots.flatMap(bot => statePending(bot).map(item => ({ ...item, bot })));

function setState(patch) { state = { ...state, ...patch }; }
function resetViewForBot(bot) {
  setState({
    selectedBot: bot?.id || null, view: 'overview', taskId: null, ruleId: null, runId: null,
    worker: null, modal: null, error: null, notice: null,
    settings: bot ? {
      name: bot.name, description: bot.description, workspace: bot.config.workspace,
      permission: bot.config.permission_mode, tools: (bot.config.allowed_tools || []).join(', '),
      skills: (bot.config.allowed_skills || []).join(', '), mcp: (bot.config.allowed_mcp || []).join(', '),
      read: (bot.config.knowledge_read || []).join(', '), write: (bot.config.knowledge_write || []).join(', '),
      soul: bot.soul || '', configVersion: bot.config_version, soulVersion: bot.soul_version, soulSha: bot.soul_sha256,
    } : null,
  });
}

async function load({ silent = false } = {}) {
  if (!host) return;
  try {
    if (!silent) setState({ loading: true, error: null });
    const list = await call({ type: 'list' });
    const bots = list.bots || [];
    let selected = bots.find(b => b.id === state.selectedBot) || bots[0] || null;
    if (selected) {
      try { selected = (await call({ type: 'get', bot_ref: selected.id })).bot; } catch { /* List view is still a valid projection. */ }
    }
    const next = { bots, selectedBot: selected?.id || null, loading: false, error: null };
    if (state.view === 'needs') next.tasksByBot = await loadTasksFor(bots);
    if ((state.view === 'tasks' || state.view === 'overview') && selected) {
      try { next.tasks = (await call({ type: 'task_list', bot_ref: selected.id, include_closed: true })).tasks || []; next.notice = selected.accessible_here ? null : ui('此 Runtime 尚未服务该 Bot 的工作区；打开对应项目后才能管理任务与 Worker。', 'This Runtime does not serve the Bot workspace yet; open that project to manage tasks and Workers.'); }
      catch (error) { next.tasks = []; next.notice = error.message; }
    }
    if (state.view === 'automations' && selected) {
      const rules = (await call({ type: 'automation_list', bot_ref: selected.id })).automations || [];
      next.rules = rules;
      next.runs = (await call({ type: 'automation_runs', bot_ref: selected.id, limit: 50 })).runs || [];
    }
    state = { ...state, ...next };
    if (selected && (!state.settings || state.settings.configVersion !== selected.config_version || state.settingsFor !== selected.id)) {
      if (!state.settings || state.settingsFor !== selected.id) resetViewForBot(selected);
      else state.settings = { ...state.settings, soul: selected.soul || '', soulVersion: selected.soul_version, soulSha: selected.soul_sha256, configVersion: selected.config_version };
      state.settingsFor = selected.id;
    }
    paint(silent);
  } catch (error) {
    setState({ loading: false, error: error.message });
    paint(silent);
  }
}
async function loadTasksFor(bots) {
  const entries = await Promise.all(bots.map(async bot => {
    try { return [bot.id, (await call({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks || []]; }
    catch { return [bot.id, []]; }
  }));
  return Object.fromEntries(entries);
}
async function loadBotData(bot) {
  const tasks = (await call({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks || [];
  if (state.view === 'automations') {
    const rules = (await call({ type: 'automation_list', bot_ref: bot.id })).automations || [];
    const runs = (await call({ type: 'automation_runs', bot_ref: bot.id, limit: 50 })).runs || [];
    setState({ tasks, rules, runs });
  } else if (state.view === 'needs') {
    setState({ tasksByBot: await loadTasksFor(state.bots) });
  } else setState({ tasks });
}

function paint(silent = false) {
  if (!host) return;
  const nextFingerprint = JSON.stringify({ bots: state.bots, tasks: state.tasks, rules: state.rules, runs: state.runs, tasksByBot: state.tasksByBot, view: state.view, selected: state.selectedBot, taskId: state.taskId, ruleId: state.ruleId, modal: state.modal, error: state.error, settings: state.settings, worker: state.worker, runId: state.runId });
  if (silent && nextFingerprint === fingerprint) return;
  fingerprint = nextFingerprint;
  const scroll = host.querySelector('.bots-main-scroll')?.scrollTop || 0;
  host.innerHTML = pageHtml();
  const scroller = host.querySelector('.bots-main-scroll');
  if (scroller) scroller.scrollTop = scroll;
}

function pageHtml() {
  if (state.loading && !state.bots.length) return `<div class="bot-page"><div class="bot-loading">${esc(ui('正在读取 Bot…', 'Loading Bots…'))}</div></div>`;
  const bot = selectedBot();
  return `<div class="bot-page">
    <header class="bot-top"><div><div class="bot-page-title">Bots</div><div class="bot-page-sub">${esc(ui('拥有职责、任务与自动化的长期成员', 'Long-lived members with duties, tasks and automations'))}</div></div>
      <div class="bot-top-actions"><button class="button secondary" data-bot-act="refresh">${esc(ui('刷新', 'Refresh'))}</button><button class="button secondary" data-bot-act="close-bots">${esc(ui('关闭', 'Close'))}</button></div></header>
    ${state.error ? `<div class="bot-error"><span>${esc(state.error)}</span><button class="button secondary" data-bot-act="refresh">${esc(ui('重试', 'Retry'))}</button></div>` : ''}
    ${state.notice && !state.error ? `<div class="bot-error warn">${esc(state.notice)}</div>` : ''}
    <div class="bot-body">
      <aside class="bot-rail">
        <div class="bot-rail-head"><strong>Bots</strong><button class="button primary small" data-bot-act="new-bot">+ ${esc(ui('新建', 'New'))}</button></div>
        <button class="bot-needs-entry ${state.view === 'needs' ? 'active' : ''}" data-bot-act="view-needs"><span>${esc(ui('Needs You', 'Needs You'))}</span><span class="bot-count ${allPending().length ? '' : 'zero'}">${allPending().length}</span></button>
        <div class="bot-list">${state.bots.length ? state.bots.map(b => {
          const pending = statePending(b).length; const working = (b.sessions || []).some(s => s.runtime_state === 'running');
          return `<button class="bot-list-row ${state.selectedBot === b.id && state.view !== 'needs' ? 'active' : ''}" data-bot-act="select-bot" data-id="${esc(b.id)}">
            <span class="bot-avatar">${esc((b.name || 'B').trim().slice(0, 1).toUpperCase())}</span>
            <span class="bot-list-copy"><span class="bot-list-name">${esc(b.name)}</span><span class="bot-list-desc">${esc(b.description || b.config.workspace || '')}</span>
            <span class="bot-list-meta"><i class="bot-dot ${b.lifecycle !== 'active' ? 'paused' : working ? 'working' : pending ? 'needs' : 'idle'}"></i>${esc(b.lifecycle === 'paused' ? ui('已暂停', 'Paused') : b.lifecycle === 'archived' ? ui('已归档', 'Archived') : working ? ui('工作中', 'Working') : pending ? ui('需要你', 'Needs you') : ui('空闲', 'Idle'))}</span></span>
            ${pending ? `<span class="bot-mini warn">${pending}</span>` : ''}
          </button>`;
        }).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有 Bot', 'No Bots yet'))}</strong><p>${esc(ui('创建一个持续承担职责的成员。', 'Create a member that can own a responsibility.'))}</p><button class="button primary" data-bot-act="new-bot">${esc(ui('创建第一个 Bot', 'Create first Bot'))}</button></div>`}</div>
      </aside>
      <main class="bot-main-panel">${!bot && state.view !== 'needs' ? emptyBotsHtml() : state.view === 'needs' ? needsHtml() : botMainHtml(bot)}</main>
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
    ${bot.lifecycle === 'paused' ? `<button class="button primary" data-bot-act="resume-bot" data-id="${esc(bot.id)}">${esc(ui('恢复', 'Resume'))}</button>` : `<button class="button primary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('开始对话', 'Start chat'))}</button><button class="button secondary" data-bot-act="pause-bot" data-id="${esc(bot.id)}">${esc(ui('暂停', 'Pause'))}</button>`}
    </div></div>
    <nav class="bot-tabs">${tabs.map(([id, label]) => `<button class="bot-tab ${state.view === id ? 'active' : ''}" data-bot-act="view" data-view="${id}">${esc(label)}</button>`).join('')}</nav></div>
    <div class="bots-main-scroll">${state.view === 'overview' ? overviewHtml(bot) : state.view === 'tasks' ? tasksHtml(bot) : state.view === 'automations' ? automationsHtml(bot) : settingsHtml(bot)}</div>`;
}
function botErrorText(error) { return `${error.message || error}`; }

function overviewHtml(bot) {
  const pending = statePending(bot);
  const sessions = (bot.sessions || []).filter(s => !s.worker_id);
  const tasks = state.tasks || [];
  const active = tasks.find(t => t.state === 'working') || tasks.find(t => t.state === 'waiting' || t.state === 'needs_user');
  return `<div class="bot-pane">
    ${bot.lifecycle === 'paused' ? `<div class="bot-error warn">${esc(ui('这个 Bot 已暂停。暂停不会自动取消已运行的 Worker；新对话与自动化触发会被拒绝。', 'This Bot is paused. Running Workers stay active; new chats and triggers are refused.'))}</div>` : ''}
    <section class="bot-card focus"><div class="bot-kicker">${esc(ui('当前焦点', 'CURRENT FOCUS'))}</div>
      ${active ? `<h3>${esc(active.title)}</h3><p>${esc(active.description || '')}</p><div class="bot-inline">${taskBadge(active.state)}<span>${esc(ui('验收', 'Acceptance'))} ${(active.acceptance || []).filter(a => a.check).length ? '' : ''}</span></div><div class="bot-actions"><button class="button secondary" data-bot-act="open-task" data-id="${esc(active.id)}">${esc(ui('查看任务', 'View task'))}</button><button class="button secondary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('继续对话', 'Continue in chat'))}</button></div>` : `<h3>${esc(ui('现在没有进行中的任务', 'No active task'))}</h3><p>${esc(ui('开始一段对话，或创建一个带明确验收条件的任务。', 'Start a conversation or create a task with clear acceptance criteria.'))}</p><div class="bot-actions"><button class="button primary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('开始对话', 'Start chat'))}</button><button class="button secondary" data-bot-act="new-task" data-id="${esc(bot.id)}">${esc(ui('创建任务', 'Create task'))}</button></div>`}
    </section>
    <div class="bot-grid">
      <section class="bot-card"><h3>${esc(ui('需要你处理', 'Needs you'))}</h3>
        ${pending.length ? pending.slice(0, 5).map(n => `<button class="bot-row" data-bot-act="view-needs"><span class="bot-row-icon warn">!</span><span class="bot-row-body"><strong>${esc(n.summary || needKind(n.kind))}</strong><small>${esc(needKind(n.kind))} · ${esc(fmtTime(n.created_at))}</small></span></button>`).join('') : `<div class="bot-muted">${esc(ui('现在没有需要你处理的事项。', 'Nothing needs your attention right now.'))}</div>`}
      </section>
      <section class="bot-card"><h3>${esc(ui('会话', 'Conversations'))}</h3>
        ${sessions.length ? sessions.slice(0, 5).map(s => `<button class="bot-row" data-bot-act="open-session" data-session="${esc(s.session_id)}"><span class="bot-row-icon">${iconNode('chat', { size: 14 }).outerHTML}</span><span class="bot-row-body"><strong>${esc(s.title || s.goal || ui('Bot 对话', 'Bot conversation'))}${s.worker_id ? ` · ${esc(s.worker_title || ui('Worker', 'Worker'))}` : ''}</strong><small>${esc(s.runtime_state)} · ${esc(fmtTime(s.updated_at))}</small></span></button>`).join('') : `<div class="bot-muted">${esc(ui('还没有会话。', 'No conversations yet.'))}</div>`}
      </section>
      <section class="bot-card"><h3>${esc(ui('共享知识范围', 'Shared knowledge scope'))}</h3><p class="bot-muted">${esc((bot.config.knowledge_read || []).length ? bot.config.knowledge_read.join('、') : ui('未授予知识读取范围', 'No knowledge read scope'))}${(bot.config.knowledge_write || []).length ? ` · ${ui('可写', 'write')} ${bot.config.knowledge_write.join('、')}` : ''}</p></section>
      <section class="bot-card"><h3>${esc(ui('工作区与模型', 'Workspace & model'))}</h3><p class="bot-muted">${esc(bot.config.workspace)} · ${esc(bot.config.model?.model || bot.config.model?.provider || ui('默认模型', 'default model'))}</p></section>
    </div>
  </div>`;
}

function tasksHtml(bot) {
  if (!state.tasks) return `<div class="bot-pane"><div class="bot-muted">${esc(ui('正在读取任务…', 'Loading tasks…'))}</div></div>`;
  const tasks = state.tasks;
  const selected = tasks.find(t => t.id === state.taskId) || tasks[0] || null;
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('任务', 'Tasks'))}</h3><p>${esc(ui('任务完成由可信证据决定，不由是否创建过 Worker 决定。', 'Completion is decided by trusted evidence, not by whether a Worker was created.'))}</p></div><button class="button primary" data-bot-act="new-task" data-id="${esc(bot.id)}">+ ${esc(ui('新建任务', 'New task'))}</button></div>
    <div class="bot-task-grid"><div class="bot-task-list">${tasks.length ? tasks.map(t => `<button class="bot-task-row ${selected?.id === t.id ? 'active' : ''}" data-bot-act="open-task" data-id="${esc(t.id)}"><div><strong>${esc(t.title)}</strong>${taskBadge(t.state)}</div><p>${esc(t.description || '')}</p><small>${esc(fmtTime(t.updated_at))}${(t.workers || []).length ? ` · ${t.workers.length} ${ui('个 Worker', 'Workers')}` : ''}</small></button>`).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有任务', 'No tasks yet'))}</strong><p>${esc(ui('创建一个带验收条件的任务。', 'Create a task with acceptance criteria.'))}</p></div>`}</div>
      <div class="bot-detail">${selected ? taskDetailHtml(bot, selected) : ''}</div></div></div>`;
}
function taskDetailHtml(bot, task) {
  const active = task.workers || [];
  return `<div class="bot-detail-head"><div><h3>${esc(task.title)} ${taskBadge(task.state)}</h3><small>${esc(ui('创建于', 'Created'))} ${esc(fmtTime(task.created_at))} · v${task.version}</small></div></div>
    <p class="bot-prose">${esc(task.description || '')}</p>
    ${task.reason ? `<div class="bot-error ${task.state === 'failed' ? '' : 'warn'}">${esc(task.reason)}</div>` : ''}
    <div class="bot-actions">
      ${task.state === 'planned' ? `<button class="button primary" data-bot-act="task-start" data-id="${esc(task.id)}">${esc(ui('开始', 'Start'))}</button>` : ''}
      ${['working', 'waiting', 'needs_user', 'blocked'].includes(task.state) ? `<button class="button secondary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('继续对话', 'Continue in chat'))}</button>` : ''}
      ${['working', 'waiting', 'needs_user'].includes(task.state) && !active.some(w => w.state === 'running' || w.state === 'waiting_user' || w.state === 'preparing' || w.state === 'created') ? `<button class="button primary" data-bot-act="task-accept" data-id="${esc(task.id)}">${esc(ui('人工验收', 'Accept'))}</button>` : ''}
      ${['working', 'planned', 'waiting', 'needs_user', 'blocked'].includes(task.state) && !task.cancel_requested ? `<button class="button danger" data-bot-act="task-cancel" data-id="${esc(task.id)}">${esc(ui('取消', 'Cancel'))}</button>` : ''}
      ${['done', 'failed', 'cancelled'].includes(task.state) ? `<button class="button secondary" data-bot-act="task-reopen" data-id="${esc(task.id)}">${esc(ui('重新打开', 'Reopen'))}</button>` : ''}
    </div>
    <section><h4>${esc(ui('验收条件', 'Acceptance'))}</h4>${(task.acceptance || []).length ? (task.acceptance || []).map(a => {
      const check = a.check || { kind: 'manual' };
      const label = check.kind === 'workspace_file' ? ui(`主工作区文件 ${check.path}`, `workspace file ${check.path}`) : check.kind === 'deliverable_file' ? ui(`Worker 文件 ${check.path}`, `Worker file ${check.path}`) : check.kind === 'worker_completed' ? ui('Worker 完成', 'Worker completed') : ui('人工验收', 'Human acceptance');
      return `<div class="bot-check"><span>·</span><div><strong>${esc(a.description)}</strong><small>${esc(label)}</small></div></div>`;
    }).join('') : `<p class="bot-muted">${esc(ui('没有结构化验收条件；需要人工验收或 Host 验证的文件证据。', 'No structured checks; completion needs human acceptance or host-verified file evidence.'))}</p>`}</section>
    <section><h4>Workers (${active.length})</h4>${active.length ? active.map(w => `<div class="bot-worker-row"><div><strong>${esc(w.title)}</strong> ${workerBadge(w.state)} ${w.controlled_by && w.controlled_by !== 'bot' ? `<span class="bot-badge run">${esc(ui('你控制', 'You control'))}</span>` : ''}<small>${esc(w.workspace?.kind || '')} · ${esc(w.workspace?.branch || w.workspace?.path || '')}</small></div><div class="bot-actions">${w.session_id ? `<button class="button secondary small" data-bot-act="open-session" data-session="${esc(w.session_id)}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}${w.state === 'running' || w.state === 'waiting_user' || w.state === 'preparing' || w.state === 'created' ? `<button class="button secondary small" data-bot-act="worker-cancel" data-id="${esc(w.id)}">${esc(ui('取消', 'Cancel'))}</button>` : ''}${['completed', 'failed', 'cancelled', 'interrupted', 'unknown'].includes(w.state) ? `<button class="button secondary small" data-bot-act="worker-continue" data-id="${esc(w.id)}">${esc(ui('继续', 'Continue'))}</button>` : ''}${w.controlled_by === 'bot' || !w.controlled_by ? `<button class="button secondary small" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="0">${esc(ui('接管', 'Take over'))}</button>` : `<button class="button secondary small" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="1">${esc(ui('释放控制', 'Release'))}</button>`}</div></div>`).join('') : `<p class="bot-muted">${esc(ui('这个任务没有 Worker；Bot 可以直接执行并提交主工作区证据。', 'No Workers; the Bot can execute directly with main-workspace evidence.'))}</p>`}</section>
    <section><h4>${esc(ui('证据与结果', 'Evidence & results'))}</h4>${task.completion ? `<div class="bot-muted">${esc(ui('由', 'By'))} ${esc(task.completion.completed_by)} · ${esc(fmtTime(task.completion.completed_at))}${task.completion.user_acceptance ? ` · ${ui('人工验收', 'human accepted')}` : ''}</div>${(task.completion.evidence || []).map(e => `<div class="bot-evidence">${esc(e.kind)} ${esc(e.path || '')} ${e.verified ? '✓' : '✗'}<small>${esc(e.sha256 || e.detail || '')}</small></div>`).join('')}` : `<p class="bot-muted">${esc(ui('还没有完成证据。', 'No completion evidence yet.'))}</p>`}</section>`;
}

function automationsHtml(bot) {
  if (!state.rules) return `<div class="bot-pane"><div class="bot-muted">${esc(ui('正在读取自动化…', 'Loading automations…'))}</div></div>`;
  const rules = state.rules; const runs = state.runs || [];
  const selected = rules.find(r => r.id === state.ruleId) || rules[0] || null;
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('自动化', 'Automations'))}</h3><p>${esc(ui('规则、授权与运行账本由 Bot 领域管理；Scheduler 提供计划触发。', 'Rules, grants and runs live in the Bot domain; Scheduler provides time triggers.'))}</p></div><button class="button primary" data-bot-act="new-rule" data-id="${esc(bot.id)}">+ ${esc(ui('新建自动化', 'New automation'))}</button></div>
    <div class="bot-task-grid"><div class="bot-task-list">${rules.length ? rules.map(r => { const st = ruleState(r); return `<div class="bot-rule-row ${selected?.id === r.id ? 'active' : ''}"><button class="bot-toggle ${r.enabled ? 'on' : ''}" data-bot-act="rule-toggle" data-id="${esc(r.id)}" aria-label="${esc(ui('启停规则', 'Toggle rule'))}"></button><button class="bot-rule-main" data-bot-act="open-rule" data-id="${esc(r.id)}"><strong>${esc(r.name)} ${badge(st)}</strong><small>${esc(triggerLabel(r.trigger))}${r.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(r.next_run_at))}` : ''}</small></button></div>`; }).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有自动化', 'No automations yet'))}</strong><p>${esc(ui('例如：每天 9 点检查未完成工作并整理简报。', 'Example: every day at 9:00 review unfinished work.'))}</p></div>`}</div>
    <div class="bot-detail">${selected ? ruleDetailHtml(bot, selected, runs.filter(r => r.automation_id === selected.id)) : ''}</div></div></div>`;
}
function ruleDetailHtml(bot, rule, runs) {
  const st = ruleState(rule); const isSchedule = ['once', 'every', 'daily', 'weekly', 'cron'].includes(rule.trigger?.kind);
  return `<div class="bot-detail-head"><div><h3>${esc(rule.name)} ${badge(st)}</h3><small>${esc(triggerLabel(rule.trigger))}${rule.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(rule.next_run_at))}` : ''}</small></div>
    <div class="bot-actions"><button class="button secondary small" data-bot-act="rule-trigger" data-id="${esc(rule.id)}">${esc(ui('立即运行', 'Run now'))}</button>${isSchedule && (!rule.grant_valid) ? `<button class="button primary small" data-bot-act="rule-grant" data-id="${esc(rule.id)}">${esc(ui('授权', 'Grant'))}</button>` : ''}<button class="button danger small" data-bot-act="rule-delete" data-id="${esc(rule.id)}">${esc(ui('删除', 'Delete'))}</button></div></div>
    <p class="bot-prose">${esc(rule.prompt)}</p>
    ${isSchedule && rule.grant_valid === false ? `<div class="bot-error warn">${esc(ui('规则或 Bot 范围变化后旧授权失效；重新授权前不会按计划触发。', 'The old grant was invalidated; scheduled triggers stay blocked until re-granted.'))}</div>` : ''}
    <section><h4>${esc(ui('执行范围', 'Execution scope'))}</h4><div class="bot-kv"><span>${esc(ui('权限', 'Permission'))}</span><b>${esc(permLabel(bot.config.permission_mode))}</b><span>${esc(ui('共享知识', 'Knowledge'))}</span><b>${esc((bot.config.knowledge_read || []).join('、') || ui('无', 'none'))}</b><span>${esc(ui('工具', 'Tools'))}</span><b>${esc((bot.config.allowed_tools || []).join('、'))}</b></div></section>
    <section><h4>${esc(ui('预算', 'Budget'))}</h4><div class="bot-kv"><span>${esc(ui('时长', 'Duration'))}</span><b>${rule.budget.max_duration_secs}s</b><span>${esc(ui('请求', 'Requests'))}</span><b>${rule.budget.max_model_requests}</b><span>Token</span><b>${Number(rule.budget.max_model_tokens).toLocaleString()}</b></div>${rule.last_run?.usage ? `<p class="bot-muted">${esc(ui('最近用量', 'Last usage'))}: ${rule.last_run.usage.requests} req · ${Number(rule.last_run.usage.input_tokens + rule.last_run.usage.output_tokens).toLocaleString()} tokens</p>` : ''}</section>
    <section><h4>${esc(ui('运行历史', 'Run history'))} (${runs.length})</h4>${runs.length ? runs.map(r => `<button class="bot-row" data-bot-act="open-run" data-id="${esc(r.id)}"><span class="bot-row-body"><strong>${runBadge(r)} ${esc(fmtTime(r.created_at))}</strong><small>${esc(ui('触发', 'Source'))}: ${esc(r.source?.kind || '')} · ${r.usage ? `${r.usage.requests} req` : ''}${r.stop === 'budget_exhausted' ? ` · ${esc(ui('预算耗尽', 'budget exhausted'))}` : ''}</small></span></button>`).join('') : `<p class="bot-muted">${esc(ui('还没有运行记录。', 'No runs yet.'))}</p>`}</section>
  `;
}

function settingsHtml(bot) {
  const s = state.settings || {};
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('设置', 'Settings'))}</h3><p>${esc(ui('保存使用版本号校验，避免覆盖其他客户端的更新。', 'Saves use version checks so updates from other clients are never overwritten.'))}</p></div></div>
    <section class="bot-card"><h4>${esc(ui('基本', 'Basics'))}</h4>
      <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="name" value="${esc(s.name)}"></div>
      <div class="bot-field"><label>${esc(ui('职责描述', 'Responsibility'))}</label><textarea rows="2" data-bot-field="description">${esc(s.description)}</textarea></div>
      <div class="bot-field-row"><div class="bot-field"><label>${esc(ui('工作区', 'Workspace'))}</label><input data-bot-field="workspace" value="${esc(s.workspace)}"></div><div class="bot-field"><label>${esc(ui('权限模式', 'Permission'))}</label><select data-bot-field="permission"><option value="request_approval" ${s.permission === 'request_approval' ? 'selected' : ''}>${esc(permLabel('request_approval'))}</option><option value="assisted" ${s.permission === 'assisted' ? 'selected' : ''}>${esc(permLabel('assisted'))}</option><option value="full" ${s.permission === 'full' ? 'selected' : ''}>${esc(permLabel('full'))}</option></select><small>${esc(ui('Full 需显式确认，Bot 不能自行修改权限。', 'Full requires explicit confirmation; a Bot cannot change its permission mode.'))}</small></div></div>
      <div class="bot-actions"><button class="button primary" data-bot-act="save-config" data-id="${esc(bot.id)}">${esc(ui('保存配置', 'Save configuration'))}</button></div></section>
    <section class="bot-card"><h4>SOUL</h4><div class="bot-field"><textarea rows="8" class="bot-code" data-bot-field="soul">${esc(s.soul)}</textarea><small>${esc(ui('SOUL 修改后下一 Turn 生效；进行中的 Turn 保持冻结版本。', 'SOUL changes apply to the next Turn; a running Turn keeps its frozen version.'))}</small></div><div class="bot-actions"><button class="button primary" data-bot-act="save-soul" data-id="${esc(bot.id)}">${esc(ui('保存 SOUL', 'Save SOUL'))}</button></div></section>
    <section class="bot-card"><h4>${esc(ui('能力与共享知识', 'Capabilities & shared knowledge'))}</h4>
      <div class="bot-field"><label>${esc(ui('能力工具（逗号分隔）', 'Tools (comma separated)'))}</label><input data-bot-field="tools" value="${esc(s.tools)}"></div>
      <div class="bot-field"><label>Skills</label><input data-bot-field="skills" value="${esc(s.skills)}"></div>
      <div class="bot-field"><label>MCP</label><input data-bot-field="mcp" value="${esc(s.mcp)}"></div>
      <div class="bot-field"><label>${esc(ui('共享 MindSpace 读取前缀', 'Shared MindSpace read prefixes'))}</label><input data-bot-field="read" value="${esc(s.read)}"><small>${esc(ui('所有 Bot 共用同一个 MindSpace；留空表示无读取权限。', 'All Bots share one MindSpace; empty means no read access.'))}</small></div>
      <div class="bot-field"><label>${esc(ui('共享 MindSpace 写入前缀', 'Shared MindSpace write prefixes'))}</label><input data-bot-field="write" value="${esc(s.write)}"></div>
      <div class="bot-actions"><button class="button primary" data-bot-act="save-config" data-id="${esc(bot.id)}">${esc(ui('保存配置', 'Save configuration'))}</button></div></section>
    <section class="bot-card danger"><h4>${esc(ui('危险区', 'Danger zone'))}</h4><div class="bot-danger-row"><div><strong>${esc(ui('删除 Bot', 'Delete Bot'))}</strong><small>${esc(ui('删除 Bot 记录与 SOUL，不删除 Workspace。', 'Deletes Bot records and SOUL, never the workspace.'))}</small></div><button class="button danger" data-bot-act="delete-bot" data-id="${esc(bot.id)}">${esc(ui('删除', 'Delete'))}</button></div></section>
  </div>`;
}

function needsHtml() {
  const pending = allPending();
  const tasksWithAcceptance = Object.entries(state.tasksByBot || {}).flatMap(([botId, tasks]) => tasks.filter(t => ['waiting', 'needs_user'].includes(t.state)).map(t => ({ botId, task: t })));
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>Needs You</h3><p>${esc(ui('所有等待你批准、澄清或验收的事项；已失效的请求不能再次批准。', 'Everything waiting for approval, clarification or acceptance; invalidated requests cannot be approved again.'))}</p></div></div>
    <section><h4>${esc(ui('审批与澄清', 'Approvals & clarifications'))}</h4>${pending.length ? pending.map(n => {
      const st = needState(n.state);
      return `<div class="bot-need-row"><div class="bot-row-icon ${n.state === 'pending' ? 'warn' : ''}">!</div><div class="bot-row-body"><strong>${esc(n.summary || needKind(n.kind))}</strong><small>${esc(n.bot?.name || '')} · ${esc(needKind(n.kind))} · ${esc(fmtTime(n.created_at))} ${badge(st)}</small></div>${n.state === 'pending' ? `<button class="button secondary small" data-bot-act="open-session" data-session="${esc(n.session_id)}">${esc(ui('打开会话', 'Open conversation'))}</button>` : ''}</div>`;
    }).join('') : `<p class="bot-muted">${esc(ui('没有等待中的审批或澄清。', 'No pending approvals or clarifications.'))}</p>`}</section>
    <section><h4>${esc(ui('任务验收', 'Task acceptance'))}</h4>${tasksWithAcceptance.length ? tasksWithAcceptance.map(({ botId, task }) => `<div class="bot-need-row"><div class="bot-row-icon warn">✓</div><div class="bot-row-body"><strong>${esc(task.title)}</strong><small>${esc(state.bots.find(b => b.id === botId)?.name || '')} · ${esc(task.state)}</small></div><button class="button secondary small" data-bot-act="select-bot-task" data-bot="${esc(botId)}" data-id="${esc(task.id)}">${esc(ui('去验收', 'Review'))}</button></div>`).join('') : `<p class="bot-muted">${esc(ui('没有等待验收的任务。', 'No tasks waiting for acceptance.'))}</p>`}</section>
    <section><h4>${esc(ui('历史记录', 'History'))}</h4><p class="bot-muted">${esc(ui('失效的审批不会显示可操作按钮；其他客户端处理后，本页刷新即可同步。', 'Invalidated approvals have no action; refresh syncs decisions from other clients.'))}</p></section>
  </div>`;
}

function modalHtml() {
  const m = state.modal;
  if (m.type === 'new-bot') return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('创建 Bot', 'Create Bot'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="newName" value="${esc(m.name || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('职责描述', 'Responsibility'))}</label><textarea rows="2" data-bot-field="newDescription">${esc(m.description || '')}</textarea></div>
    <div class="bot-field"><label>${esc(ui('工作区', 'Workspace'))}</label><input data-bot-field="newWorkspace" value="${esc(m.workspace || '')}"></div>
    <div class="bot-actions"><button class="button primary" data-bot-act="create-bot">${esc(ui('创建', 'Create'))}</button></div></div></div>`;
  if (m.type === 'new-task') return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('新建任务', 'New task'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('标题', 'Title'))}</label><input data-bot-field="taskTitle" value="${esc(m.title || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('描述', 'Description'))}</label><textarea rows="3" data-bot-field="taskDescription">${esc(m.description || '')}</textarea></div>
    <div class="bot-field"><label>${esc(ui('验收条件（每行一条；留空表示人工验收）', 'Acceptance (one per line; empty means human acceptance)'))}</label><textarea rows="2" data-bot-field="taskAcceptance">${esc(m.acceptance || '')}</textarea></div>
    <div class="bot-actions"><button class="button primary" data-bot-act="create-task" data-id="${esc(m.botId)}">${esc(ui('创建任务', 'Create task'))}</button></div></div></div>`;
  if (m.type === 'new-rule') return `<div class="bot-modal-backdrop"><div class="bot-modal wide"><div class="bot-modal-head"><h3>${esc(ui('新建自动化', 'New automation'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="ruleName" value="${esc(m.name || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('任务指令', 'Instruction'))}</label><textarea rows="3" data-bot-field="rulePrompt">${esc(m.prompt || '')}</textarea></div>
    <div class="bot-field-row"><div class="bot-field"><label>${esc(ui('何时触发', 'Trigger'))}</label><select data-bot-field="ruleKind"><option value="daily" ${m.kind === 'daily' ? 'selected' : ''}>${esc(ui('每天', 'Every day'))}</option><option value="every" ${m.kind === 'every' ? 'selected' : ''}>${esc(ui('自定义周期', 'Custom interval'))}</option><option value="event" ${m.kind === 'event' ? 'selected' : ''}>${esc(ui('内部事件', 'Internal event'))}</option></select></div><div class="bot-field"><label>${esc(m.kind === 'daily' ? ui('时间', 'Time') : m.kind === 'every' ? ui('间隔秒数', 'Interval seconds') : ui('事件', 'Event'))}</label>${m.kind === 'event' ? `<select data-bot-field="ruleEvent"><option value="worker_terminal">worker_terminal</option><option value="task_state_changed">task_state_changed</option><option value="worker_waiting_user">worker_waiting_user</option></select>` : `<input data-bot-field="ruleValue" value="${esc(m.value || (m.kind === 'every' ? '60' : '09:00'))}">`}</div></div>
    <div class="bot-field-row"><div class="bot-field"><label>${esc(ui('请求预算', 'Request budget'))}</label><input type="number" data-bot-field="ruleRequests" value="${esc(m.requests || 40)}"></div><div class="bot-field"><label>${esc(ui('时长预算（秒）', 'Duration budget (s)'))}</label><input type="number" data-bot-field="ruleDuration" value="${esc(m.duration || 900)}"></div></div>
    <div class="bot-field"><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleTask" ${m.createTask ? 'checked' : ''}> ${esc(ui('每次运行创建一个任务', 'Create a task for each run'))}</label></div>
    ${m.kind !== 'event' ? `<div class="bot-grant"><strong>${esc(ui('无人值守授权（必须显式勾选）', 'Unattended authorization (explicit)'))}</strong><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleGrant" ${m.grant ? 'checked' : ''}> ${esc(ui('允许无人在场时按计划运行', 'Allow scheduled runs without anyone present'))}</label><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleExternal" ${m.external ? 'checked' : ''}> ${esc(ui('允许执行有外部副作用的操作', 'Allow actions with external side effects'))}</label></div>` : `<p class="bot-muted">${esc(ui('事件触发不需要计划授权；仍受权限、并发与预算约束。', 'Event triggers need no schedule grant; permissions, concurrency and budget still apply.'))}</p>`}
    <div class="bot-actions"><button class="button primary" data-bot-act="create-rule" data-id="${esc(m.botId)}">${esc(ui('创建自动化', 'Create automation'))}</button></div></div></div>`;
  if (m.type === 'run') { const run = m.run; if (!run) return ''; return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('运行详情', 'Run details'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('关闭', 'Close'))}</button></div>
    <div class="bot-inline">${runBadge(run)}<span>${esc(run.source?.kind || '')}</span><span>${esc(fmtTime(run.created_at))}</span></div>
    ${run.stop === 'budget_exhausted' ? `<div class="bot-error">${esc(ui('预算耗尽，不是成功：', 'Budget exhausted, not success: '))}${esc(run.reason || '')}</div>` : ''}
    <div class="bot-kv"><span>${esc(ui('状态', 'State'))}</span><b>${esc(run.state)}</b><span>${esc(ui('触发来源', 'Trigger'))}</span><b>${esc(run.trigger_detail || run.source?.kind || '')}</b><span>${esc(ui('任务', 'Task'))}</span><b>${esc(run.task_id || ui('未创建任务', 'no task'))}</b>${run.usage ? `<span>${esc(ui('已观测用量', 'Observed usage'))}</span><b>${run.usage.requests} req · ${Number(run.usage.input_tokens + run.usage.output_tokens).toLocaleString()} tokens</b>` : ''}</div>
    <div class="bot-actions">${['queued', 'paused', 'running', 'waiting_approval', 'waiting_clarification', 'waiting_workers'].includes(run.state) ? `<button class="button danger" data-bot-act="run-cancel" data-id="${esc(run.id)}">${esc(ui('取消运行', 'Cancel run'))}</button>` : ''}${run.session_id ? `<button class="button secondary" data-bot-act="open-session" data-session="${esc(run.session_id)}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}</div></div></div>`; }
  if (m.type === 'worker') { const w = m.worker; return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(w.title)} ${workerBadge(w.state)}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('关闭', 'Close'))}</button></div>
    <p class="bot-prose">${esc(w.brief || '')}</p><div class="bot-kv"><span>${esc(ui('Workspace', 'Workspace'))}</span><b>${esc(w.workspace?.path || '')}</b>${w.workspace?.branch ? `<span>${esc(ui('分支', 'Branch'))}</span><b>${esc(w.workspace.branch)}</b>` : ''}<span>${esc(ui('控制者', 'Controlled by'))}</span><b>${esc(w.controlled_by || 'bot')}</b>${w.result ? `<span>${esc(ui('结果', 'Result'))}</span><b>${esc(w.result.summary || w.result.outcome || '')}</b>` : ''}</div>
    <div class="bot-actions">${w.session_id ? `<button class="button primary" data-bot-act="open-session" data-session="${esc(w.session_id)}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}${['created', 'preparing', 'running', 'waiting_user'].includes(w.state) ? `<button class="button danger" data-bot-act="worker-cancel" data-id="${esc(w.id)}">${esc(ui('取消', 'Cancel'))}</button>` : ''}${['completed', 'failed', 'cancelled', 'interrupted', 'unknown'].includes(w.state) ? `<button class="button secondary" data-bot-act="worker-continue" data-id="${esc(w.id)}">${esc(ui('继续', 'Continue'))}</button>` : ''}${!w.controlled_by || w.controlled_by === 'bot' ? `<button class="button secondary" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="0">${esc(ui('接管', 'Take over'))}</button>` : `<button class="button secondary" data-bot-act="worker-takeover" data-id="${esc(w.id)}" data-release="1">${esc(ui('释放控制', 'Release'))}</button>`}</div></div></div>`; }
  return '';
}
function modalError(error) { toast(error.message || String(error), { tone: 'error', holdMs: 4500 }); }
function closeModal() { setState({ modal: null }); paint(false); }
function input(name) { return host.querySelector(`[data-bot-field="${name}"]`)?.value ?? ''; }
function checked(name) { return !!host.querySelector(`[data-bot-field="${name}"]`)?.checked; }
function csv(value) { return String(value || '').split(',').map(s => s.trim()).filter(Boolean); }
function formFromModal(type) { return state.modal || {}; }

async function act(name, data, button) {
  try {
    const bot = selectedBot();
    if (name === 'refresh') { await load(); return; }
    if (name === 'close-bots') { ctx.close(); return; }
    if (name === 'view') { setState({ view: data.view, error: null }); if (bot) await loadBotData(bot); paint(false); return; }
    if (name === 'select-bot') { const next = state.bots.find(b => b.id === data.id); resetViewForBot(next); setState({ tasks: null, rules: null, runs: null, tasksByBot: null }); await loadBotData(next); paint(false); return; }
    if (name === 'view-needs') { setState({ view: 'needs', tasksByBot: await loadTasksFor(state.bots), error: null }); paint(false); return; }
    if (name === 'new-bot') { setState({ modal: { type: 'new-bot', workspace: bot?.config.workspace || '' } }); paint(false); return; }
    if (name === 'close-modal') { closeModal(); return; }
    if (name === 'create-bot') {
      const req = state.modal; req.name = input('newName'); req.description = input('newDescription'); req.workspace = input('newWorkspace');
      if (!req.name.trim()) { toast(ui('请填写名称。', 'Enter a name.'), { tone: 'error' }); return; }
      const response = await call({ type: 'create', request_id: crypto.randomUUID(), create: { name: req.name.trim(), description: req.description.trim(), workspace: req.workspace.trim() || undefined, knowledge_read: [], knowledge_write: [], allowed_skills: [], allowed_mcp: [] } });
      setState({ modal: null }); await load(); if (response.bot) { resetViewForBot(response.bot); paint(false); }
      toast(ui('Bot 已创建', 'Bot created'), { tone: 'success' }); return;
    }
    if (name === 'chat-bot') {
      const response = await call({ type: 'open_chat', bot_ref: data.id, session_id: null, new_session: false, request_id: crypto.randomUUID() });
      ctx.openSession(response.session_id, bot.config.workspace); return;
    }
    if (name === 'open-session') { ctx.openSession(data.session, bot?.config?.workspace); return; }
    if (name === 'pause-bot') {
      const target = state.bots.find(b => b.id === data.id);
      const ok = await confirmDialog({ title: ui('暂停这个 Bot？', 'Pause this Bot?'), body: ui(`暂停“${target?.name || ''}”会阻止新对话、任务派发和自动化触发。已运行的 Worker 默认保留。`, `Pausing “${target?.name || ''}” blocks new chats, dispatch and triggers. Running Workers stay active.`), confirm: ui('暂停 Bot', 'Pause Bot') });
      if (!ok) return;
      await call({ type: 'pause', bot_ref: data.id, cancel_active: false }); toast(ui('Bot 已暂停', 'Bot paused'), { tone: 'success' }); await load(); return;
    }
    if (name === 'resume-bot') { await call({ type: 'resume', bot_ref: data.id }); toast(ui('Bot 已恢复', 'Bot resumed'), { tone: 'success' }); await load(); return; }
    if (name === 'open-task') {
      setState({ view: 'tasks', taskId: data.id });
      if (!state.tasks) await loadBotData(bot); else paint(false);
      return;
    }
    if (name === 'select-bot-task') {
      const next = state.bots.find(b => b.id === data.bot);
      resetViewForBot(next); setState({ tasks: null }); await loadBotData(next); setState({ view: 'tasks', taskId: data.id }); paint(false); return;
    }
    if (name === 'new-task') { setState({ modal: { type: 'new-task', botId: data.id } }); paint(false); return; }
    if (name === 'create-task') {
      const req = state.modal; const title = input('taskTitle').trim(); if (!title) { toast(ui('请填写标题。', 'Enter a title.'), { tone: 'error' }); return; }
      const lines = input('taskAcceptance').split('\n').map(s => s.trim()).filter(Boolean);
      const acceptance = lines.length ? lines.map((text, i) => ({ id: `req-${i + 1}`, description: text, check: { kind: 'manual', description: text } })) : [];
      const response = await call({ type: 'task_create', bot_ref: req.botId, request_id: crypto.randomUUID(), create: { title, description: input('taskDescription').trim(), acceptance, workspace: null } });
      setState({ modal: null, view: 'tasks', taskId: response.task?.id || state.taskId }); await loadBotData(selectedBot()); paint(false); toast(ui('任务已创建', 'Task created'), { tone: 'success' }); return;
    }
    if (name === 'task-start') { const task = (state.tasks || []).find(t => t.id === data.id); await call({ type: 'task_start', bot_ref: bot.id, task_id: data.id, expected_version: task.version }); await loadBotData(bot); paint(false); return; }
    if (name === 'task-cancel') {
      const task = (state.tasks || []).find(t => t.id === data.id);
      if (!await confirmDialog({ title: ui('取消任务？', 'Cancel task?'), body: ui(`将取消“${task?.title || ''}”及其活动 Worker。已产生的文件副作用不会被撤销。`, `Cancels “${task?.title || ''}” and active Workers. Existing file effects are not undone.`), confirm: ui('取消任务', 'Cancel task'), danger: true })) return;
      await call({ type: 'task_cancel', bot_ref: bot.id, task_id: data.id, expected_version: task.version, reason: 'cancelled from Desktop' }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'task-reopen') { const task = (state.tasks || []).find(t => t.id === data.id); await call({ type: 'task_reopen', bot_ref: bot.id, task_id: data.id, expected_version: task.version, reason: 'reopened from Desktop' }); await loadBotData(bot); paint(false); return; }
    if (name === 'task-accept') {
      const task = (state.tasks || []).find(t => t.id === data.id);
      if (!await confirmDialog({ title: ui('人工验收并完成任务？', 'Accept and complete task?'), body: ui(`你将确认“${task?.title || ''}”的交付物满足验收条件。Host 会记录你的显式验收。`, `You confirm deliverables for “${task?.title || ''}” meet the criteria. The host records your explicit acceptance.`), confirm: ui('确认验收', 'Accept and complete'), danger: true })) return;
      const evidence = [];
      await call({ type: 'task_complete', bot_ref: bot.id, task_id: data.id, expected_version: task.version, evidence, user_acceptance: true, session_id: null }); await loadBotData(bot); paint(false); toast(ui('已记录人工验收', 'Human acceptance recorded'), { tone: 'success' }); return;
    }
    if (name === 'worker-cancel') { const task = (state.tasks || []).find(t => (t.workers || []).some(w => w.id === data.id)); const w = task?.workers.find(w => w.id === data.id); if (!await confirmDialog({ title: ui('取消 Worker？', 'Cancel Worker?'), body: ui(`请求取消 Worker“${w?.title || ''}”。`, `Requests cancellation of Worker “${w?.title || ''}”.`), confirm: ui('取消 Worker', 'Cancel Worker'), danger: true })) return; await call({ type: 'worker_cancel', bot_ref: bot.id, worker_id: data.id, request_id: crypto.randomUUID() }); setState({ modal: null }); await loadBotData(bot); paint(false); return; }
    if (name === 'worker-takeover') {
      const release = data.release === '1';
      if (!release && !await confirmDialog({ title: ui('接管这个 Worker？', 'Take over this Worker?'), body: ui('接管是仅限本地用户的操作。接管前的消耗仍归自动化运行；接管后它不再受自动化预算约束。', 'Takeover is human-only. Prior consumption stays attributed to the automation run; future work is detached from its budget.'), confirm: ui('接管', 'Take over') })) return;
      await call({ type: 'worker_takeover', bot_ref: bot.id, worker_id: data.id, release, expected_version: null }); toast(release ? ui('已释放控制', 'Control released') : ui('已接管', 'Taken over'), { tone: 'success' }); setState({ modal: null }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'worker-continue') {
      const content = window.prompt(ui('继续这个 Worker 的说明：', 'Instruction to continue this Worker:'));
      if (!content?.trim()) return;
      await call({ type: 'worker_continue', bot_ref: bot.id, worker_id: data.id, request_id: crypto.randomUUID(), content: content.trim() }); toast(ui('已提交继续请求', 'Continuation submitted'), { tone: 'success' }); setState({ modal: null }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'new-rule') { setState({ modal: { type: 'new-rule', botId: data.id, kind: 'daily', value: '09:00', requests: 40, duration: 900, createTask: true } }); paint(false); return; }
    if (name === 'create-rule') {
      const req = state.modal; const nameValue = input('ruleName').trim(); const prompt = input('rulePrompt').trim();
      if (!nameValue || !prompt) { toast(ui('请填写名称和任务指令。', 'Enter a name and instruction.'), { tone: 'error' }); return; }
      const kind = host.querySelector('[data-bot-field="ruleKind"]')?.value || 'daily';
      const value = input('ruleValue'); const event = host.querySelector('[data-bot-field="ruleEvent"]')?.value || 'worker_terminal';
      const trigger = kind === 'daily' ? { kind: 'daily', time: value || '09:00' } : kind === 'every' ? { kind: 'every', every_secs: Math.max(10, Number(value) || 60) } : { kind: 'event', rule: { kinds: [event] } };
      const schedule = kind !== 'event';
      if (schedule && !(checked('ruleGrant') && checked('ruleExternal'))) { toast(ui('计划触发必须显式勾选无人值守与外部副作用授权。', 'Scheduled triggers require explicit unattended and external-side-effect grants.'), { tone: 'error', holdMs: 4200 }); return; }
      const create = { name: nameValue, description: '', trigger, prompt, task_title: nameValue, create_task: checked('ruleTask'), budget: { max_duration_secs: Number(input('ruleDuration')) || 900, max_model_requests: Number(input('ruleRequests')) || 40, max_model_tokens: 1500000 }, enabled: true, grant_unattended: schedule ? checked('ruleGrant') : false, allow_external_side_effects: schedule ? checked('ruleExternal') : false };
      const response = await call({ type: 'automation_create', bot_ref: req.botId, request_id: crypto.randomUUID(), create });
      setState({ modal: null, ruleId: response.automation?.id || state.ruleId }); await loadBotData(bot); paint(false); toast(ui('自动化已创建', 'Automation created'), { tone: 'success' }); return;
    }
    if (name === 'open-rule') { setState({ ruleId: data.id }); paint(false); return; }
    if (name === 'rule-toggle') {
      const rule = (state.rules || []).find(r => r.id === data.id); if (!rule) return;
      await call({ type: 'automation_set_enabled', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version, enabled: !rule.enabled }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'rule-grant') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!await confirmDialog({ title: ui('授权无人值守计划？', 'Grant unattended schedule?'), body: ui(`规则“${rule?.name || ''}”将在无人在场时运行，并可在其权限范围内执行有外部副作用的操作。授权绑定当前 revision。`, `Rule “${rule?.name || ''}” will run unattended and may perform external-side-effect actions within its scope. The grant binds the current revision.`), confirm: ui('明确授权', 'Grant explicitly') })) return;
      await call({ type: 'automation_grant', bot_ref: bot.id, automation_id: rule.id, allow_external_side_effects: true }); await loadBotData(bot); paint(false); toast(ui('已授权', 'Granted'), { tone: 'success' }); return;
    }
    if (name === 'rule-trigger') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      const response = await call({ type: 'automation_trigger', bot_ref: bot.id, automation_id: rule.id, request_id: crypto.randomUUID(), origin: { kind: 'manual' } });
      setState({ runId: response.run?.id || null }); setState({ modal: { type: 'run', run: response.run } }); paint(false); return;
    }
    if (name === 'open-run') {
      const run = (state.runs || []).find(r => r.id === data.id);
      setState({ modal: { type: 'run', run } }); paint(false); return;
    }
    if (name === 'run-cancel') {
      const run = state.modal?.run; if (!await confirmDialog({ title: ui('取消这次运行？', 'Cancel this run?'), body: ui('运行会收到取消请求；只有真实终态结算后才显示已取消。', 'The run receives a cancel request; Cancelled appears only after real settlement.'), confirm: ui('取消运行', 'Cancel run'), danger: true })) return;
      await call({ type: 'automation_cancel_run', bot_ref: bot.id, run_id: run.id, request_id: crypto.randomUUID(), reason: 'cancelled from Desktop' });
      setState({ modal: null }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'rule-delete') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!await confirmDialog({ title: ui('删除规则？', 'Delete rule?'), body: ui(`将删除“${rule?.name || ''}”及其计划关联。`, `Deletes “${rule?.name || ''}” and its schedule link.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      await call({ type: 'automation_delete', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version }); setState({ ruleId: null }); await loadBotData(bot); paint(false); return;
    }
    if (name === 'save-config') {
      const s = state.settings; const target = state.bots.find(b => b.id === data.id) || bot;
      s.name = input('name'); s.description = input('description'); s.workspace = input('workspace'); s.permission = host.querySelector('[data-bot-field="permission"]')?.value || s.permission;
      s.tools = input('tools'); s.skills = input('skills'); s.mcp = input('mcp'); s.read = input('read'); s.write = input('write');
      if (s.permission !== target.config.permission_mode && s.permission === 'full') {
        if (!await confirmDialog({ title: ui('切换到完全访问（Full）？', 'Switch to Full access?'), body: ui('Full 会跳过 CodeLeveler 所有权限与沙箱限制（显式运行级限制除外）。只有可信本地用户可以确认。', 'Full skips all CodeLeveler permission and sandbox limits except explicit run-level restrictions. Only the trusted local user can confirm.'), confirm: ui('确认 Full', 'Confirm Full'), danger: true })) return;
      }
      const update = { name: s.name.trim(), description: s.description.trim(), config: { model: target.config.model || null, workspace: s.workspace.trim(), permission_mode: s.permission, allowed_tools: csv(s.tools), allowed_skills: csv(s.skills), allowed_mcp: csv(s.mcp), knowledge_read: csv(s.read), knowledge_write: csv(s.write) } };
      try {
        await call({ type: 'update', bot_ref: target.id, expected_version: s.configVersion, update });
        toast(ui('配置已保存', 'Configuration saved'), { tone: 'success' }); state.settings = null; await load();
      } catch (error) {
        if (error.code === 'conflict') { toast(ui(`版本冲突（当前 v${error.current_version ?? '?'}）；已保留草稿，刷新后再保存。`, `Version conflict (current v${error.current_version ?? '?'}); draft kept, refresh before saving.`), { tone: 'error', holdMs: 5000 }); }
        else modalError(error);
      }
      return;
    }
    if (name === 'save-soul') {
      const s = state.settings; s.soul = input('soul');
      await call({ type: 'set_soul', bot_ref: data.id, expected_version: s.soulVersion, expected_soul_sha256: s.soulSha, soul: s.soul });
      toast(ui('SOUL 已保存；下一 Turn 生效。', 'SOUL saved; applies to the next Turn.'), { tone: 'success' }); state.settings = null; await load(); return;
    }
    if (name === 'delete-bot') {
      const target = state.bots.find(b => b.id === data.id) || bot;
      if (!await confirmDialog({ title: ui('删除 Bot？', 'Delete Bot?'), body: ui(`将删除“${target.name}”的记录与 SOUL，不删除 Workspace。有活动工作时 Host 会拒绝。`, `Deletes “${target.name}” records and SOUL without touching the workspace. Host refuses while work is active.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      await call({ type: 'delete', bot_ref: target.id }); toast(ui('Bot 已删除', 'Bot deleted'), { tone: 'success' }); state.settings = null; resetViewForBot(null); await load(); return;
    }
  } catch (error) {
    if (error.code === 'conflict') toast(ui(`版本冲突（当前 v${error.current_version ?? '?'}），请刷新后重试。`, `Version conflict (current v${error.current_version ?? '?'}); refresh and retry.`), { tone: 'error', holdMs: 5000 });
    else modalError(error);
    if (name === 'refresh') return;
  }
}

export function createBotsPage(context) {
  ctx = context;
  return {
    async open(targetHost) {
      host = targetHost;
      if (!state.bots) state = { bots: [], selectedBot: null, view: 'overview', loading: true, error: null, tasks: null, rules: null, runs: null, tasksByBot: null, modal: null, settings: null };
      state.view = 'overview'; state.error = null;
      if (!host.dataset.botListeners) {
        host.dataset.botListeners = '1';
        host.addEventListener('click', event => {
          const target = event.target.closest?.('[data-bot-act]');
          if (!target || !host.contains(target)) return;
          event.preventDefault(); event.stopPropagation();
          void act(target.dataset.botAct, target.dataset, target);
        });
        host.addEventListener('change', event => {
          const target = event.target.closest?.('[data-bot-field]');
          if (!target) return;
          if (target.dataset.botField === 'ruleKind' && state.modal?.type === 'new-rule') {
            const keep = { name: input('ruleName'), prompt: input('rulePrompt'), requests: input('ruleRequests'), duration: input('ruleDuration'), createTask: checked('ruleTask'), grant: checked('ruleGrant'), external: checked('ruleExternal') };
            state.modal = { ...state.modal, ...keep, kind: target.value, value: input('ruleValue') };
            paint(false);
          }
        });
      }
      await load();
      if (poll) clearInterval(poll);
      poll = setInterval(() => { if (!document.hidden && host?.isConnected) void load({ silent: true }); }, 5000);
    },
    close() { if (poll) { clearInterval(poll); poll = null; } fingerprint = ''; state = {}; host = null; },
    refresh() { return load({ silent: true }); },
  };
}