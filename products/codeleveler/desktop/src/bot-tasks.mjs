/* global document */
// Task views belong to a chat's rightbar. Only route IDs are persisted.
import { el, iconNode, toast } from './ui.mjs';
import { esc, field, select, botDisplay } from './bot-display.mjs';
import { workspaceLabel } from './presentation.mjs';

export function canAcceptTask(task) {
  return ['working', 'waiting', 'needs_user'].includes(task.state) && !task.cancel_requested &&
    !task.pending.some(p => p.state === 'pending') &&
    !task.workers.some(w => !w.dismissed && w.state !== 'completed');
}

export const taskLabels = {
  planned: ['待开始', 'Planned', 'muted'], working: ['正在处理', 'Working', 'run'], waiting: ['等待中', 'Waiting', 'muted'],
  needs_user: ['需要你', 'Needs you', 'warn'], blocked: ['已阻塞', 'Blocked', 'warn'], done: ['已完成', 'Done', 'ok'],
  failed: ['已失败', 'Failed', 'danger'], cancelling: ['取消中', 'Cancelling', 'warn'], cancelled: ['已取消', 'Cancelled', 'muted'],
};
export const workerLabels = {
  created: ['准备中', 'Preparing', 'muted'], preparing: ['准备中', 'Preparing', 'muted'], running: ['执行中', 'Running', 'run'],
  waiting_user: ['等待你', 'Waiting for you', 'warn'], completed: ['已执行', 'Execution finished', 'muted'], failed: ['失败', 'Failed', 'danger'],
  cancelled: ['已取消', 'Cancelled', 'muted'], interrupted: ['已中断', 'Interrupted', 'warn'], unknown: ['状态未知', 'Unknown', 'warn'],
};
export const verificationLabels = {
  verified: ['本次验证通过', 'Verified at completion', 'ok'],
  reported: ['仅提交报告', 'Reported only', 'muted'],
  unverified: ['未验证', 'Unverified', 'warn'],
};

export function chatTasks(tasks, sessionId, group, source, workerId) {
  if (!sessionId || (group && !Object.values(group.sessions).includes(sessionId))) return [];
  const matches = tasks.filter(task => {
    if (!group && task.workers?.some(w => w.session_id === sessionId && (!source || (workerId && workerId === w.id)))) return true;
    if (source && task.execution_session_source && source !== task.execution_session_source) return false;
    return group ? task.execution_session_id && group.sessions[task.bot_id] === task.execution_session_id
      : task.execution_session_id === sessionId;
  });
  return [...new Map(matches.map(t => [t.id, t])).values()];
}

// Never attribute the previous settlement to a continuation still in flight.
export function currentResult(worker) {
  const result = worker.result;
  return result && result.worker_id === worker.id && result.task_id === worker.task_id &&
    result.attempt === worker.attempt ? result : null;
}

// Settlement digests describe Worker files only. A root can legitimately
// finish with no main-project delivery at all.
export function projectFiles(task) {
  if (task.state !== 'done' || !task.completion) return [];
  const paths = new Set((task.completion.evidence || []).filter(e =>
    e.kind === 'workspace_file' && e.verified && e.path).map(e => e.path));
  for (const item of task.acceptance || []) {
    if (item.check?.kind === 'workspace_file' && item.check.path &&
        task.completion.checks?.some(check => check.id === item.id && check.passed)) paths.add(item.check.path);
  }
  return [...paths];
}

// A waiting task is highlighted for acceptance only when it still accepts a
// result, has no blockers, and every non-dismissed worker has a verified
// result for its current attempt; dismissed workers do not count.
export function acceptanceReady(task) {
  if (task.state !== 'waiting' || !canAcceptTask(task)) return false;
  if (task.reason || (task.completion_blockers || []).length) return false;
  const workers = (task.workers || []).filter(w => !w.dismissed);
  return workers.length > 0 &&
    workers.every(w => currentResult(w)?.verification?.status === 'verified');
}

/**
 * Keep only the handoff attribution fields. A handoff is attributable only
 * when its sender, task, Worker and recipient are all present.
 * @param {any} item
 * @returns {{sender:string,task_id:string,worker_id:string,recipient:string}|null}
 */
export function handoffHint(item) {
  if (!item || typeof item !== 'object') return null;
  const { sender, task_id, worker_id, recipient } = item;
  return [sender, task_id, worker_id, recipient].every(value => typeof value === 'string' && value)
    ? { sender, task_id, worker_id, recipient } : null;
}

/** Build the manager task route while preserving the selected handoff identity. */
export function managerTaskRoute(route = {}) {
  return { ...route, handoff: handoffHint(route.handoff) };
}

/**
 * Resolve the recipient attributed to one Worker. Group handoffs and route
 * hints must match the current sender, task and Worker; a mismatched explicit
 * handoff never falls back to a stale bare recipient.
 */
export function handoffRecipient({ handoffs, route, sender, taskId, workerId }) {
  const matches = item => !!item && item.sender === sender && item.task_id === taskId &&
    item.worker_id === workerId && typeof item.recipient === 'string' && item.recipient !== '';
  const recorded = Array.isArray(handoffs) ? handoffs.find(matches) : null;
  if (recorded) return recorded.recipient;
  const hint = handoffHint(route?.handoff);
  if (hint) return matches(hint) ? hint.recipient : null;
  if (route?.recipient && route.selectedBot === sender && route.taskId === taskId && route.workerId === workerId) return route.recipient;
  return null;
}

export function createBotTasks(ctx) {
  const ui = (zh, en) => ctx.locale() === 'en' ? en : zh;
  const pendingLabels = {
    approval: ['待审批', 'Approval pending', 'warn'],
    clarification: ['待回答', 'Clarification pending', 'warn'],
    pending: ['待处理', 'Pending', 'warn'],
  };
  const activePending = task => (task.pending || []).filter(p => p.state === 'pending');
  const pendingKindLabel = pending => pending.some(p => p.kind === 'approval') ? pendingLabels.approval
    : pending.some(p => p.kind === 'clarification' || p.kind === 'question') ? pendingLabels.clarification
    : pendingLabels.pending;
  function taskBadgeLabels(task) {
    const pending = activePending(task);
    if (pending.length) return pendingKindLabel(pending);
    if (task.state === 'needs_user') return pendingLabels.pending;
    return taskLabels[task.state] || workerLabels.unknown;
  }
  function pendingHint(pending) {
    if (pending.some(p => p.kind === 'approval')) return ui('有操作需要你批准', 'An action needs your approval');
    if (pending.some(p => p.kind === 'clarification' || p.kind === 'question')) return ui('有问题需要你回答', 'A question needs your answer');
    return '';
  }
  function taskHint(task, pending = activePending(task)) {
    let hint = '';
    if (pending.length) {
      hint = pendingHint(pending);
    } else if (task.state === 'needs_user') {
      hint = task.execution_session_id
        ? ui('回到对话查看并回复', 'Return to the chat to view and reply')
        : ui('查看说明', 'View the description');
    } else if (task.state === 'working') {
      const active = (task.workers || []).filter(w => !w.dismissed && w.title && ['running', 'preparing', 'created'].includes(w.state));
      const current = active.find(w => w.state === 'running') || active[0];
      hint = current ? current.title : '';
    }
    const labels = taskBadgeLabels(task);
    return hint && hint !== ui(labels[0], labels[1]) ? hint : '';
  }
  const { badge, fmtTime, permLabel, confirm: confirmDialog } = botDisplay(ui);
  const cards = el('div', 'bot-task-cards');
  const uncertain = new Map();
  let scope = {};
  let lists = new Map();
  let panel;
  let cardRevision = 0;
  const getBot = id => scope.bots?.find(bot => bot.id === id);
  const activeGroup = () => scope.group && Object.values(scope.group.sessions).includes(ctx.session()) ? scope.group : null;
  const unavailable = () => ui('此项目中的任务不可用。', 'Task unavailable in this project.');

  async function call(request) {
    const key = request.request_id && JSON.stringify({ ...request, request_id: undefined });
    if (key) {
      request.request_id = uncertain.get(key) || request.request_id;
      uncertain.set(key, request.request_id);
    }
    const response = await ctx.api.bots({ request, query_id: crypto.randomUUID() });
    if (key && response && response.code !== 'outcome_unknown') uncertain.delete(key);
    if (!response || response.type === 'error') {
      throw new Error(response?.message || unavailable());
    }
    return response;
  }

  // Share a list read between the active chat and its open tab, only for
  // this directory revision. No subscriptions or timers belong to a tab.
  function list(botId, options = {}) {
    const cache = options.lists || lists;
    if (!cache.has(botId)) {
      const pending = call({ type: 'task_list', bot_ref: botId, include_closed: true })
        .then(result => result.tasks.filter(t => t.bot_id === botId));
      cache.set(botId, pending);
    }
    return cache.get(botId);
  }
  function groupTasks(group, options = {}) {
    const owner = options.owner || getBot;
    const sessionId = options.session !== undefined ? options.session : ctx.session();
    const source = options.source !== undefined ? options.source : scope.sourceId;
    const owners = group.members.filter(id => group.sessions[id] && owner(id));
    return Promise.all(owners.map(id => list(id, options))).then(results => chatTasks(results.flat(), sessionId, group, source));
  }
  async function updateCards() {
    const token = ++cardRevision;
    const session = ctx.session();
    const valid = () => token === cardRevision && ctx.session() === session;
    const group = activeGroup();
    const bound = s => s.session_id === session && s.source_id === scope.sourceId;
    const bot = session && scope.bots?.find(b => b.sessions?.some(bound));
    if (!session || session !== scope.sessionId || (!group && !bot)) {
      cards.replaceChildren();
      return;
    }
    try {
      const tasks = group ? await groupTasks(group) : chatTasks(await list(bot.id), session, null, scope.sourceId, bot.sessions.find(bound)?.worker_id);
      if (!valid()) return;
      const existing = new Map([...cards.children].map(node => [node.dataset.id, node]));
      const rows = tasks.filter(task => !['done', 'cancelled'].includes(task.state)).slice(0, 4).reverse().map(task => {
        const node = existing.get(task.id) || el('button', 'bot-task-card');
        const hint = taskHint(task);
        const contents = iconNode('list', { size: 15 }).outerHTML +
          '<span class="bot-task-copy"><span class="bot-quick-name">' + esc(task.title) + '</span>' +
          (hint ? '<span class="bot-task-hint">' + esc(hint) + '</span>' : '') + '</span>' + taskBadge(task) +
          iconNode('chevronRight', { size: 14 }).outerHTML;
        node.type = 'button';
        node.dataset.id = task.id;
        node.dataset.state = task.state;
        if (node.innerHTML !== contents) node.innerHTML = contents;
        node.onclick = () => open({ selectedBot: task.bot_id, taskId: task.id, groupId: group?.id });
        return node;
      });
      const scroll = cards.closest('#conversation-scroll');
      const pinned = scroll && scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop <= 2;
      if (rows.length !== cards.children.length || rows.some((node, i) => node !== cards.children[i])) cards.replaceChildren(...rows);
      if (pinned) scroll.scrollTop = scroll.scrollHeight;
    } catch (error) {
      if (!valid()) return;
      const retry = el('button', 'bot-task-card', ui('任务读取失败，重试', 'Tasks unavailable. Retry'));
      retry.dataset.tooltip = error.message;
      retry.onclick = () => sync(scope);
      cards.replaceChildren(retry);
    }
  }
  function sync(next) {
    if (next.sessionId !== scope.sessionId || next.sourceId !== scope.sourceId || next.group?.id !== scope.group?.id) cards.replaceChildren();
    scope = next;
    lists = new Map();
    void updateCards();
    if (panel?.visible()) void panel.load();
  }
  function open({ selectedBot, taskId, workerId, groupId, handoff, recipient, source }) {
    const hint = handoffHint(handoff);
    ctx.openTab('bot-tasks', {
      title: ui('任务', 'Tasks'),
      taskRoute: {
        selectedBot, taskId, workerId, groupId, source,
        recipient: hint ? hint.recipient : recipient,
        ...(hint ? { handoff: hint } : {}),
      },
    });
  }
  function view(tab) {
    if (!panel || panel.tab !== tab || panel.route !== tab.taskRoute) {
      panel = taskPanel(tab);
      void panel.load();
    } else if (panel.stale()) void panel.load();
    return panel.host;
  }
  const taskBadge = task => badge(taskBadgeLabels(task));
  const workspaceKind = kind => ({
    shared: ui('共享工作区', 'Shared workspace'), directory: ui('独立目录', 'Directory'), worktree: 'Git worktree',
  }[kind] || ui('工作区', 'Workspace'));
  const workspaceState = value => ({
    pending: ui('准备中', 'Preparing'), ready: ui('就绪', 'Ready'), released: ui('已释放', 'Released'), failed: ui('失败', 'Failed'),
  }[value] || ui('状态未知', 'Unknown'));
  const workerBadge = s => badge(workerLabels[s] || workerLabels.unknown);
  const taskTargetLabel = t => t.workspace_kind === 'projectless' || (!t.workspace && t.workspace_kind !== 'project')
    ? ui('无项目', 'No project')
    : t.workspace_kind === 'managed' ? ui('会话工作目录', 'Session folder') + ' · ' + (t.workspace || '')
    : workspaceLabel(t.workspace || '');
  const workerTargetLabel = (w, t) => w.task_target?.kind === 'projectless' ? ui('无项目', 'No project')
    : workspaceLabel(w.task_target?.path || t.workspace || '');

  function taskBudgetHtml(task) {
    const budget = task.group_budget;
    const usage = task.group_budget_usage;
    if (!budget && !usage) return '';
    const en = ctx.locale() === 'en';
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

  function taskPanel(tab, options = {}) {
    const route = tab.taskRoute || {};
    const split = !!options.split;
    const currentScope = () => (typeof options.scope === 'function' ? options.scope() : options.scope) || scope;
    const findBot = id => currentScope().bots?.find(bot => bot.id === id);
    const session = options.session !== undefined ? options.session : ctx.session();
    const host = options.host || el('div', 'bot-task-panel');
    const visible = () => options.isVisible ? options.isVisible() : panel?.host === host && host.isConnected && !host.closest('[hidden]') && ctx.session() === session;
    const listCache = () => options.lists || lists;
    const listOptions = () => ({
      lists: listCache(), owner: findBot,
      session: options.session !== undefined ? options.session : ctx.session(),
      source: currentScope().sourceId,
    });
    let revision = 0;
    let rendered = '';
    let snapshot;
    let busy = false;
    let bot;
    let task;
    let worker;
    let rows = [];
    let form;
    const draft = {};
    const back = (name, label) => '<button class="button ghost small" data-bot-act="' + name + '">‹ ' + esc(label) + '</button>';
    const fieldNode = name => host.querySelector('[data-bot-field="' + name + '"]');
    const input = name => fieldNode(name)?.value || '';
    const checked = name => !!fieldNode(name)?.checked;
    const group = () => {
      const g = split ? currentScope().group : activeGroup();
      return g && g.id === route.groupId && g.members.includes(route.selectedBot) ? g : null;
    };
    const memberName = id => {
      const owner = findBot(id);
      return owner ? owner.name + (currentScope().bots.some(b => b.name === owner.name && b.id !== id) ? ' · ' + id.slice(-6) : '')
        : ui('已移除成员', 'Removed member');
    };
    const chatTarget = () => {
      if (options.target) return options.target(bot);
      const current = bot?.sessions?.find(item => item.session_id === ctx.session());
      if (current?.workspace_kind === 'project' && current.workspace) return { workspace: current.workspace, workspace_kind: 'project' };
      return { workspace: null, workspace_kind: 'projectless' };
    };
    async function load() {
      const token = ++revision;
      snapshot = listCache();
      const valid = () => token === revision && (options.valid ? options.valid() : session === ctx.session() && panel?.host === host);
      try {
        const owner = findBot(route.selectedBot);
        if (!owner) throw new Error(currentScope().bots ? unavailable() : ui('正在重新连接…', 'Reconnecting…'));
        if (route.groupId && !group()) throw new Error(unavailable());
        let detail, result;
        if (route.taskId) {
          const [response, listed] = await Promise.all([
            call({ type: 'task_get', bot_ref: owner.id, task_id: route.taskId }),
            split ? (group() ? groupTasks(group(), listOptions()) : list(owner.id, listOptions())) : null,
          ]);
          detail = response.task;
          if (detail?.id !== route.taskId || detail.bot_id !== owner.id) throw new Error(unavailable());
          if (route.groupId && group()?.sessions[owner.id] !== detail.execution_session_id) throw new Error(unavailable());
          if (listed) result = listed;
        } else {
          result = group() ? await groupTasks(group(), listOptions()) : await list(owner.id, listOptions());
        }
        if (!valid()) return;
        bot = owner;
        if (result) rows = result;
        task = detail;
        worker = task?.workers?.find(w => w.id === route.workerId && w.task_id === task.id && w.bot_id === bot.id);
        if (route.workerId && !worker) throw new Error(ui('此执行记录已不可用。', 'Execution unavailable.'));
        paint();
      } catch (error) {
        if (!valid()) return;
        paint('<div class="bot-muted" role="status">' + esc(error.message) + '</div><button class="button secondary small" data-bot-act="retry">' + esc(ui('重试', 'Retry')) + '</button>');
      }
    }

    function paint(error = '') {
      const detail = () => error || (form ? formHtml(form) : worker ? workerHtml() : task ? detailHtml() : '');
      const html = split
        ? `<div class="bot-task-grid"><div class="bot-task-list">${listHtml()}</div><div class="bot-detail">${detail() || `<p class="bot-muted">${esc(ui('选择任务查看执行详情与进度', 'Select a task to view execution details and progress'))}</p>`}</div></div>`
        : detail() || listHtml();
      if (html === rendered) return;
      rendered = html;
      const active = document.activeElement;
      const focused = host.contains(active) && active.dataset.botField;
      const scroll = host.scrollTop;
      const expanded = new Set([...host.querySelectorAll('details[open]')].map(node => node.dataset.item));
      host.innerHTML = html;
      for (const node of host.querySelectorAll('[data-bot-field]')) {
        if (!Object.hasOwn(draft, node.dataset.botField)) continue;
        const value = draft[node.dataset.botField];
        if (node.type === 'checkbox') node.checked = value;
        else node.value = value;
      }
      for (const node of host.querySelectorAll('details[data-item]')) node.open = expanded.has(node.dataset.item);
      if (form && bot.lifecycle !== 'active') {
        const submit = host.querySelector('[data-bot-act="create-worker"],[data-bot-act="create-task"]');
        if (submit) submit.disabled = true;
      }
      const restored = focused && fieldNode(focused);
      if (restored) {
        restored.focus({ preventScroll: true });
        if (active.selectionStart != null) restored.setSelectionRange(active.selectionStart, active.selectionEnd);
      }
      host.scrollTop = scroll;
    }

    function listHtml() {
      const query = draft.search?.trim().toLowerCase();
      const matches = rows.filter(t => (!draft.filter || draft.filter === t.state)
        && (!query || [t.title, t.description, ...(t.workers || []).map(w => w.title)].join(' ').toLowerCase().includes(query)));
      return `<div class="bot-pane-head"><h3>${esc(group()?.name || bot.name)}</h3>
        ${bot.lifecycle === 'active' ? `<button class="button primary small" data-bot-act="new-task" data-id="${esc(bot.id)}">+ ${esc(ui('新建任务', 'New task'))}</button>` : ''}</div>
        <div class="bot-field-row">${field('search', ui('搜索任务或执行记录', 'Search tasks or work'), draft.search, 'search')}
        ${select('filter', ui('任务状态', 'Status'), [['', ui('全部', 'All')], ...Object.entries(taskLabels).map(([k, v]) => [k, ui(...v)])], draft.filter)}</div>
        ${matches.length ? matches.map(t => `<button class="bot-task-row${route.taskId === t.id ? ' active' : ''}" data-bot-act="open-task" data-id="${esc(t.id)}" data-bot="${esc(t.bot_id)}">
          <div><strong>${esc(t.title)}</strong>${taskBadge(t)}</div><p>${esc(t.description)}</p>
          <small>${esc(memberName(t.bot_id))} · ${esc(fmtTime(t.updated_at))}</small></button>`).join('') :
          `<p class="bot-muted">${esc(query || draft.filter ? ui('没有符合条件的任务', 'No matching tasks') : ui('还没有任务', 'No tasks yet'))}</p>`}`;
    }

    function fileButton(path, executor) {
      const target = executor ? executor.session_id : task.execution_session_id;
      const isolated = executor && executor.workspace.kind !== 'shared';
      if (!target || (!isolated && !task.workspace)) return esc(path);
      return `<button class="button secondary small" data-bot-act="open-session" data-session="${esc(target)}" data-file="${esc(path)}"${isolated ? ' data-diff="1"' : ''}>
        ${esc(path)}${isolated ? esc(ui(' · 历史变更', ' · Change history')) : ''}</button>`;
    }

    function criteriaHtml(item) {
      const check = item.check || { kind: 'manual' };
      const executor = task.workers.find(w => w.id === check.worker_id);
      const label = check.kind === 'workspace_file' ? ui('主项目文件', 'Main project file')
        : check.kind === 'deliverable_file' ? ui('执行工作区文件', 'Execution workspace file')
        : check.kind === 'worker_completed' ? ui('执行已结束', 'Execution finished')
        : check.kind === 'verification_passed' ? ui('验证要求', 'Verification required')
        : ui('人工验收', 'Human acceptance');
      const result = task.completion?.checks?.find(c => c.id === item.id);
      const file = check.path && (executor || check.kind === 'workspace_file') ? fileButton(check.path, executor) : esc(check.path);
      const description = check.path === item.description ? '' : `<strong>${esc(item.description)}</strong>`;
      return `<div class="bot-check"><span>${result ? result.passed ? '✓' : '✗' : '·'}</span>
        <div>${description}<small>${esc([label, executor?.title, check.command].filter(Boolean).join(' · '))}</small>${file}</div></div>`;
    }

    function evidenceHtml() {
      const completion = task.completion;
      const files = projectFiles(task);
      const list = completion?.evidence || [];
      const facts = completion
        ? `<p class="bot-muted">${esc(fmtTime(completion.completed_at))} · ${esc(completion.user_acceptance ? ui('已人工验收', 'Accepted by user') : ui('已验收', 'Accepted'))}</p>`
        : '';
      if (!files.length && !list.length) return facts ? `<section>${facts}</section>` : '';
      const evidence = list.map(e => {
        const executor = task.workers.find(w => w.id === e.worker_id);
        const path = e.path ? executor || e.kind === 'workspace_file' ? fileButton(e.path, executor) : esc(e.path) : esc(executor?.title);
        return `<div class="bot-evidence">${e.verified ? '✓' : '✗'} ${esc(e.kind === 'workspace_file' ? ui('主项目', 'Main project') : ui('执行记录', 'Execution'))} · ${path}</div>`;
      }).join('');
      return `<section><h4>${esc(ui('文件与交付', 'Files and delivery'))}</h4>${facts}
        ${files.length ? `<p class="bot-muted">${esc(ui('验收时主项目已确认的文件', 'Confirmed in the main project at acceptance'))} · ${files.length}</p>` : ''}${evidence}</section>`;
    }

    function action(name, label, tone = 'secondary', extra = '') {
      return `<button class="button small ${tone}" data-bot-act="${name}" data-id="${esc(worker?.id || task.id)}" ${extra}>${esc(label)}</button>`;
    }
    function taskActions() {
      const runnable = bot.lifecycle === 'active' && !task.cancel_requested;
      const started = ['working', 'waiting', 'needs_user'].includes(task.state);
      const planned = task.state === 'planned';
      const buttons = [];
      if (runnable && (planned || task.state === 'working') && !task.execution_session_id && !task.origin_run_id) {
        buttons.push(action('task-chat', ui('在对话中开始', 'Start in chat'), 'primary'));
      }
      if (runnable && planned) buttons.push(action('task-start', ui('开始', 'Start')));
      if (task.execution_session_id && task.execution_session_id !== session && task.state !== 'needs_user') {
        buttons.push(action('open-session', ui('继续对话', 'Continue in chat'), 'secondary', `data-session="${esc(task.execution_session_id)}"`));
      }
      if (runnable && (planned || started) && !task.origin_run_id && task.workspace_kind !== 'projectless') {
        buttons.push(action('new-worker', ui('分派工作', 'Delegate work')));
      }
      if (['done', 'failed'].includes(task.state)) buttons.push(action('task-reopen', ui('重新打开', 'Reopen')));
      const boundToGroup = task.execution_session_id && group()?.sessions[bot.id] === task.execution_session_id;
      if (!task.origin_run_id && (task.group_budget || boundToGroup)) {
        buttons.push(action('task-budget', ui('调整预算', 'Adjust budget')));
      }
      if ((started || planned || task.state === 'blocked') && !task.cancel_requested) buttons.push(action('task-cancel', ui('取消任务', 'Cancel task'), 'secondary'));
      return buttons.join('');
    }
    function handoff(w) {
      const recipient = handoffRecipient({
        handoffs: currentScope().group?.handoffs,
        route,
        sender: bot.id,
        taskId: task.id,
        workerId: w.id,
      });
      return recipient ? memberName(bot.id) + ' → ' + memberName(recipient) : '';
    }
    function pendingFor(target = worker) {
      return (task.pending || []).filter(p => p.state === 'pending' && p.bot_id === bot.id &&
        (task.workers || []).some(w => w.session_id === p.session_id && (!target || w === target)));
    }
    function pendingActions(pending = pendingFor()) {
      return pending.map(p => action('open-session', p.kind === 'approval' ? ui('处理审批', 'Review approval') : ui('回答问题', 'Answer question'),
        'primary', `data-pending="${esc(p.kind)}" data-session="${esc(p.session_id)}"`)).join('');
    }
    function nextHintHtml(hint) {
      return hint ? `<span class="bot-task-next-label">${esc(hint)}</span>` : '';
    }
    function nextStepHtml() {
      const pending = pendingFor();
      const hint = taskHint(task, pending);
      const parts = [nextHintHtml(hint)];
      if (pending.length) {
        parts.push(pendingActions(pending));
      } else if (task.state === 'needs_user' && task.execution_session_id) {
        parts.push(task.execution_session_id === session && !split
          ? `<button class="button primary small" data-bot-act="reply-task">${esc(ui('回到对话', 'Return to chat'))}</button>`
          : action('open-session', ui('继续对话', 'Continue in chat'), 'primary', `data-session="${esc(task.execution_session_id)}"`));
      }
      if (acceptanceReady(task)) parts.push(action('task-accept', ui('人工验收', 'Accept'), 'primary'));
      const html = parts.join('');
      return html ? `<div class="bot-task-next">${html}</div>` : '';
    }
    function workerNextHtml() {
      const pending = pendingFor(worker);
      if (!pending.length) return '';
      const hint = pendingHint(pending);
      return `<div class="bot-task-next">${nextHintHtml(hint)}${pendingActions(pending)}</div>`;
    }
    function detailHtml() {
      const start = task.started_at ? ui('开始于', 'Started') : ui('创建于', 'Created');
      const reason = task.reason === 'group_budget_exhausted' ? ui('已达到预算上限，请调整任务预算。', 'Budget reached. Review the task budget.')
        : task.state === 'blocked' ? ui('请检查执行记录与验收条件，阻塞原因见技术详情。', 'Review executions and acceptance. See technical details for blockers.')
        : task.state === 'failed' ? ui('请查看技术详情，解决问题后可重新打开。', 'Review technical details and reopen after resolving the issue.') : null;
      const extras = [
        task.workspace || taskTargetLabel(task),
        ...(task.reason ? [task.reason] : []),
        ...task.completion_blockers || [],
        ...(task.completion?.checks || []).map(c => c.description + ' · ' + c.detail),
        ...(task.completion?.evidence || []).map(e => [e.detail, e.sha256].filter(Boolean).join(' · ')),
      ];
      const ready = acceptanceReady(task);
      const more = canAcceptTask(task) && !ready
        ? `<details data-item="more"><summary>${esc(ui('更多操作', 'More actions'))}</summary>
            <div class="bot-actions">${action('task-accept', ui('人工验收', 'Accept'))}</div></details>`
        : '';
      return `<div class="bot-detail bot-task-detail" data-id="${esc(task.id)}" data-state="${esc(task.state)}">
        ${back('task-list', ui('全部任务', 'All tasks'))}
        <div class="bot-detail-head"><div><h3>${esc(task.title)} ${taskBadge(task)}</h3>
          <small>${esc(memberName(bot.id))} · ${esc(start)} ${esc(fmtTime(task.started_at || task.created_at))}</small>
          <small>${esc(taskTargetLabel(task))}</small></div></div>
        ${nextStepHtml()}
        ${task.description ? `<details data-item="description"><summary>${esc(ui('任务说明', 'Task description'))}</summary>
          <p class="bot-prose">${esc(task.description)}</p></details>` : ''}
        ${reason ? `<p class="bot-error warn">${esc(reason)}</p>` : ''}
        <div class="bot-actions">${taskActions()}</div>
        ${more}
        ${task.workers.length ? `<section><h4>${esc(ui('执行记录', 'Executions'))} · ${task.workers.length}</h4>
          ${task.workers.map(w => {
            const result = currentResult(w);
            const status = result?.verification?.status;
            const progress = [handoff(w), workspaceKind(w.workspace.kind), w.controlled_by !== 'bot' && ui('你控制', 'You control'),
              w.dismissed && ui('已排除', 'Dismissed'),
              status && verificationLabels[status] ? ui(verificationLabels[status][0], verificationLabels[status][1]) : '']
              .filter(Boolean).join(' · ');
            return `<button class="bot-row" data-bot-act="open-worker" data-id="${esc(w.id)}">
            <span class="bot-row-body"><strong>${esc(w.title)} ${workerBadge(w.state)}</strong>
            <small>${esc(progress)}</small></span>›</button>`;
          }).join('')}</section>` : ''}
        ${evidenceHtml()}
        ${(task.acceptance || []).length ? `<section><h4>${esc(ui('验收条件', 'Acceptance'))}</h4>${task.acceptance.map(criteriaHtml).join('')}</section>` : ''}
        ${taskBudgetHtml(task)}
        <details data-item="task"><summary>${esc(ui('技术详情', 'Technical details'))}</summary>
          <p>${esc(task.id)} · v${esc(task.version)}</p>${extras.map(text => `<p>${esc(text)}</p>`).join('')}</details></div>`;
    }

    function verificationHtml(result) {
      const report = result?.verification;
      const status = report?.status || 'unknown';
      const records = Array.isArray(report?.records) ? report.records : [];
      return `<section class="bot-verification" data-status="${esc(status)}">
        <h4>${esc(ui('验证记录', 'Verification'))} ${badge(verificationLabels[status] || ['暂无记录', 'No report'])}</h4>
        ${records.map(r => `<div class="bot-evidence">${esc(r.command || r.requirement_text || ui('验收项', 'Requirement'))}
          ${verificationLabels[r.state] ? badge(verificationLabels[r.state]) : ''}
          ${r.exit_code != null ? ' · ' + esc(ui('退出码', 'Exit code')) + ' ' + esc(r.exit_code) : ''}
          <small>${esc(r.detail)}</small></div>`).join('')}</section>`;
    }

    function workerHtml() {
      const w = worker;
      const result = currentResult(w);
      const active = ['created', 'preparing', 'running', 'waiting_user'].includes(w.state);
      const resume = !active && !w.dismissed && w.session_id && w.workspace.state === 'ready' && !w.pending_count &&
        bot.lifecycle === 'active' && (!task.origin_run_id || w.controlled_by !== 'bot');
      const shared = w.workspace.kind === 'shared';
      const usage = (u, label) => u ? `<p>${esc(label)} · ${esc(u.requests)} req · ${esc(u.input_tokens + u.output_tokens + (u.estimated_tokens || 0))} tokens
        ${(u.unmeasured_requests || 0) + (u.unknown_requests || 0) > 0 ? esc(ui('用量不完整', 'Usage incomplete')) : ''}</p>` : '';
      const files = [...new Set([...(result?.modified_files || []), ...Object.keys(result?.delivery_sha256 || {})])];
      const target = `data-session="${esc(w.session_id)}"`;
      return `<div class="bot-detail bot-worker-detail" data-id="${esc(w.id)}" data-state="${esc(w.state)}">
        ${back('back-task', task.title)}
        <div class="bot-detail-head"><div><h3>${esc(w.title)} ${workerBadge(w.state)}</h3>
          <small>${esc(handoff(w) || memberName(w.bot_id))} · ${esc(ui('第 ' + w.attempt + ' 次执行', 'Attempt ' + w.attempt))} · ${esc(fmtTime(w.finished_at || w.started_at || w.created_at))}</small>
          <small>${esc([workspaceKind(w.workspace.kind), workspaceState(w.workspace.state), workerTargetLabel(w, task), permLabel(w.permission_mode), w.read_only && ui('只读', 'Read only'), w.controlled_by !== 'bot' && ui('你控制', 'You control')].filter(Boolean).join(' · '))}</small>
        </div></div>
        ${workerNextHtml()}
        <p class="bot-prose">${esc(w.brief)}</p>
        ${w.cancel_requested && active ? `<p class="bot-muted">${esc(ui('已请求取消，等待执行结束。', 'Cancellation requested. Waiting for settlement.'))}</p>` : ''}
        ${w.dismissed ? `<p class="bot-error warn">${esc(ui('此记录已排除，不能用于验收。', 'Dismissed. This result cannot satisfy acceptance.'))} ${esc(w.dismissed_reason)}</p>` : ''}
        <div class="bot-actions">
          ${w.session_id ? action('open-session', ui('查看工作过程', 'Open conversation'), 'primary', target) + action('open-session', ui('查看变更', 'View diff'), 'secondary', target + ' data-diff="1"') : ''}
          ${w.controlled_by === 'bot' ? action('worker-takeover', ui('接管', 'Take over'), 'secondary', 'data-release="0"') : action('worker-takeover', ui('释放控制', 'Release'), 'secondary', 'data-release="1"')}
          ${active && !w.cancel_requested ? action('worker-cancel', ui('取消执行', 'Cancel work'), 'secondary') : ''}
        </div>
        ${result?.summary ? `<section><h4>${esc(ui('执行摘要', 'Execution summary'))}</h4><p class="bot-prose bot-result-summary">${esc(result.summary)}</p></section>` : ''}
        ${result?.error || result?.workspace_error || result?.warnings?.length ? `<p class="bot-error warn">${esc(ui('执行有异常或提示，请查看技术详情。', 'Review execution warnings in technical details.'))}</p>` : ''}
        ${verificationHtml(result)}
        ${files.length ? `<section><h4>${esc(shared ? ui('共享工作区变更', 'Shared workspace changes') : ui('独立工作区成果', 'Isolated workspace results'))}</h4>
          <div class="bot-actions">${files.map(file => fileButton(file, w)).join('')}</div></section>` : ''}
        ${evidenceHtml()}
        ${resume ? `<section><div class="bot-field"><label>${esc(ui('继续执行的说明', 'Continuation instructions'))}<textarea data-bot-field="workerContinue" rows="3"></textarea></label></div>
          ${action('worker-continue', ui('继续', 'Continue'))}</section>` : ''}
        <details data-item="worker"><summary>${esc(ui('技术详情', 'Technical details'))}</summary>
          <p>Worker · ${esc(w.id)} · v${esc(w.version)}</p><p>${esc(result?.attempt_id)}</p>
          ${[result?.error, result?.reason, result?.workspace_error, ...(result?.warnings || []), ...(result?.verification?.notes || [])].filter(Boolean).map(text => `<p>${esc(text)}</p>`).join('')}
          <p>${esc([w.workspace.path, w.workspace.branch, result?.base_commit || w.workspace.base_commit, result?.head_commit].filter(Boolean).join(' · '))}</p>
          ${result?.workspace_dirty ? esc(ui('结束时有未提交变更', 'Uncommitted changes at finish')) : ''}
          ${Object.entries(result?.delivery_sha256 || {}).map(([path, hash]) => `<p>${esc(path)} · ${esc(hash)}</p>`).join('')}
          ${usage(w.usage, ui('累计用量', 'Total usage'))}${usage(w.attributed_usage, ui('计入自动化', 'Charged to run'))}
        </details></div>`;
    }

    function formHtml(m) {
      if (m.type === 'new-task') return `<div class="bot-work-form"><div class="bot-modal-head"><h3>${esc(ui('新建任务', 'New task'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
        <div class="bot-field"><label>${esc(ui('标题', 'Title'))}</label><input data-bot-field="taskTitle" value="${esc(m.title || '')}" autofocus></div>
        <div class="bot-field"><label>${esc(ui('描述', 'Description'))}</label><textarea rows="3" data-bot-field="taskDescription">${esc(m.description || '')}</textarea></div>
        <div class="bot-field"><label>${esc(ui('验收条件（每行一条；留空表示人工验收）', 'Acceptance (one per line; empty means human acceptance)'))}</label><textarea rows="2" data-bot-field="taskAcceptance">${esc(m.acceptance || '')}</textarea></div>
        <div class="bot-field"><label>${esc(ui('工作区交付文件（每行一个相对路径，至少 1 字节）', 'Workspace files (one relative path per line, minimum 1 byte)'))}<textarea rows="2" data-bot-field="taskFiles"></textarea></label></div>
        <p class="bot-muted">${esc(ui('执行范围', 'Execution scope') + ': ' + taskTargetLabel(chatTarget()))}</p>
        <div class="bot-actions"><button class="button primary" data-bot-act="create-task" data-id="${esc(m.botId)}">${esc(ui('创建任务', 'Create task'))}</button></div></div>`;
      if (m.type === 'task-budget') { const t = m.task; const b = t.group_budget || {}; return `<div class="bot-work-form">
        <div class="bot-modal-head"><h3>${esc(ui('调整任务预算', 'Adjust task budget'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
        <p class="bot-muted">${esc(ui('只调整此任务，不影响群组默认或其他任务。历史真实用量不会清零；新的预算仍不足以覆盖已观测用量时任务不会恢复。清除预算后按无显式预算继续。', 'Adjusts this task only, not the group default or other tasks. Recorded usage is never reset; a new budget still below observed usage does not resume the task. Clearing removes the explicit limit.'))}</p>
        ${field('taskBudgetRequests', ui('请求阈值（留空不设）', 'Request threshold (blank = none)'), b.max_model_requests ?? '', 'number')}
        ${field('taskBudgetTokens', ui('Token 阈值（留空不设）', 'Token threshold (blank = none)'), b.max_model_tokens ?? '', 'number')}
        ${field('taskBudgetDuration', ui('有效执行时长限制（秒，留空不设）', 'Active duration limit (s, blank = none)'), b.max_duration_secs ?? '', 'number')}
        <label class="bot-check-line"><input type="checkbox" data-bot-field="taskBudgetClear">${esc(ui('清除预算', 'Clear budget'))}</label>
        <div class="bot-actions"><button class="button primary" data-bot-act="save-task-budget">${esc(ui('保存预算', 'Save budget'))}</button></div>
      </div>`; }
      if (m.type === 'new-worker') return `<div class="bot-work-form">
        <div class="bot-modal-head"><h3>${esc(ui('分派工作', 'Delegate work'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
        ${m.task.workspace_kind === 'projectless' ? `<p class="bot-error warn">${esc(ui('此任务没有项目工作区，不能分派 Worker。请先为任务选择项目或直接在无项目会话中处理。', 'This task has no project workspace and cannot dispatch a Worker. Run it in the projectless chat or start a task in a project.'))}</p>` : `
        ${field('workerTitle', ui('标题', 'Title'), m.task.title)}
        <div class="bot-field"><label>${esc(ui('执行说明', 'Instructions'))}<textarea rows="5" data-bot-field="workerBrief">${esc(m.task.description)}</textarea></label></div>
        ${select('workerWorkspace', ui('隔离方式', 'Workspace'), [['default', ui('自动选择隔离工作区', 'Automatic isolation')], ['worktree', 'Git worktree']], 'default')}
        <label class="bot-check-line"><input type="checkbox" data-bot-field="workerReadOnly" checked>${esc(ui('只读', 'Read only'))}</label>
        <div class="bot-field"><label>${esc(ui('必需工具（可选，逗号分隔）', 'Required tools (optional, comma-separated)'))}<input type="text" data-bot-field="workerRequiredTools" value="${esc(Array.isArray(draft.workerRequiredTools) ? draft.workerRequiredTools.join(', ') : (draft.workerRequiredTools || ''))}"></label></div>
        <p class="bot-muted">${esc(ui('分派后将使用模型额度。工具使用范围受普通 Agent 能力、任务要求和权限模式共同限制。', 'Delegation uses model credits. Tools follow the ordinary Agent capabilities, task requirements and permission mode.'))}</p>
        <div class="bot-actions"><button class="button primary" data-bot-act="create-worker">${esc(ui('确认分派', 'Dispatch'))}</button></div>`}
      </div>`;
    }


    async function navigate(taskId, workerId, selectedBot = route.selectedBot) {
      if (!visible()) return;
      const previous = route.taskId;
      if (previous !== taskId || workerId !== route.workerId) {
        delete draft.workerContinue;
        delete route.recipient;
        delete route.handoff;
      }
      Object.assign(route, { taskId, workerId, selectedBot });
      (options.persist || ctx.persist)();
      form = null;
      host.scrollTop = 0;
      host.textContent = ui('正在读取…', 'Loading…');
      rendered = '';
      await load();
    }
    const refresh = () => {
      if (options.onRefresh) options.onRefresh();
      else if (split) { listCache().clear(); void load(); }
      else sync(scope);
    };

    async function showSession(id, request = {}) {
      if (!visible() || !id) return;
      if (session === id && !split) {
        if (request.diff === '1') ctx.openTab('changes', { source: 'confirmed', workerSessionId: id, workerFile: request.file, title: ui('历史变更', 'Change history') });
        else if (request.file) ctx.preview(request.file);
        else ctx.close();
        return;
      }
      const diff = request.diff === '1';
      const targetSource = task.execution_session_source || route.source || currentScope().sourceId;
      const sessionView = bot.sessions?.find(s => s.session_id === id &&
        (worker?.session_id === id ? s.worker_id === worker.id : s.source_id === targetSource));
      const workspace = sessionView ? (sessionView.workspace ?? null) : (task.workspace ?? null);
      const kind = sessionView?.workspace_kind || (task.workspace_kind === 'projectless' ? 'projectless' : 'project');
      const source = sessionView?.source_id || targetSource;
      const view = split
        ? { selectedBot: route.selectedBot, view: 'tasks', taskId: route.taskId, workerId: route.workerId, groupId: route.groupId }
        : { ...route, view: 'tasks', returnSession: session, returnWorkspace: ctx.workspace(), returnWorkspaceKind: kind, returnSource: currentScope().sourceId };
      await (options.openSession || ctx.openSession)(id, workspace, {
        shortcut: true, valid: visible, view, label: worker?.title || task.title,
        kind, source, diff, preview: diff ? undefined : request.file, workerFile: diff ? request.file : undefined,
      });
    }

    async function act(name, data) {
      if (name === 'retry') { if (split) await load(); else sync(scope); return; }
      if (name === 'open-task') return navigate(data.id, null, data.bot);
      if (name === 'task-list') return navigate(null, null, group() ? currentScope().member : bot.id);
      if (name === 'open-worker') return navigate(task.id, data.id);
      if (name === 'back-task') return navigate(task.id);
      if (name === 'reply-task') {
        ctx.close();
        document.getElementById('message')?.focus();
        return;
      }
      if (name === 'open-session') return showSession(data.session, data);
      if (name === 'close-modal') {
        form = null;
        paint();
        return;
      }
      if (['new-task', 'new-worker', 'task-budget'].includes(name)) {
        for (const key of Object.keys(draft)) if (key !== 'search' && key !== 'filter') delete draft[key];
        form = { type: name, task };
        paint();
        host.scrollTop = 0;
        host.querySelector('input')?.focus();
        return;
      }

      // Keep the version the user saw, including across a confirmation.
      const bot_ref = bot.id;
      const root = { bot_ref, task_id: task?.id, expected_version: task?.version };
      const request_id = crypto.randomUUID();
      if (name === 'create-task') {
        const title = input('taskTitle').trim();
        if (!title) throw new Error(ui('请填写标题。', 'Enter a title.'));
        const lines = input('taskAcceptance').split('\n').map(s => s.trim()).filter(Boolean);
        const acceptance = lines.map((text, i) => ({ id: `req-${i + 1}`, description: text, check: { kind: 'manual', description: text } }));
        for (const path of input('taskFiles').split('\n').map(p => p.trim()).filter(Boolean)) {
          if (/^(?:[\\/]|[a-z]:)/i.test(path) || path.split(/[\\/]/).includes('..')) throw new Error(ui('请填写工作区内的相对路径。', 'Use a relative workspace path.'));
          acceptance.push({ id: `req-${acceptance.length + 1}`, description: path, check: { kind: 'workspace_file', path, min_bytes: 1 } });
        }
        const target = chatTarget();
        const create = { title, description: input('taskDescription').trim(), acceptance, workspace: target.workspace };
        if (group()) create.session_id = group().sessions[bot.id];
        const response = await call({ type: 'task_create', bot_ref, request_id, create });
        draft.search = draft.filter = '';
        listCache().delete(bot_ref);
        return navigate(response.task.id);
      }
      if (name === 'task-chat') {
        const bound = bot.sessions.find(s => s.session_id === session && s.source_id === currentScope().sourceId && !s.worker_id && !s.archived);
        const chat = bound && !group() ? bound : await call({ type: 'open_chat', bot_ref, new_session: false, request_id });
        if (!visible()) return;
        await call({ type: 'task_start', ...root, session_id: chat.session_id });
        refresh();
        return showSession(chat.session_id);
      }
      if (name === 'create-worker') {
        if (task.workspace_kind === 'projectless') throw new Error(ui('此任务没有项目工作区，不能分派 Worker。', 'This task has no project workspace and cannot dispatch a Worker.'));
        const title = input('workerTitle').trim();
        const brief = input('workerBrief').trim();
        if (!title || !brief) throw new Error(ui('请输入标题和执行说明。', 'Enter a title and instructions.'));
        const create = { task_id: form.task.id, title, brief, read_only: checked('workerReadOnly'), workspace: { kind: input('workerWorkspace') } };
        const requiredTools = (Array.isArray(draft.workerRequiredTools) ? draft.workerRequiredTools : String(draft.workerRequiredTools || '').split(','))
          .map(name => name.trim()).filter(Boolean);
        if (requiredTools.length) create.required_tools = requiredTools;
        const response = await call({ type: 'worker_create', bot_ref, request_id, create });
        return navigate(create.task_id, response.worker.id);
      }
      if (name === 'task-start') await call({ type: 'task_start', ...root });
      if (name === 'task-reopen') await call({ type: 'task_reopen', ...root, reason: 'reopened from Desktop' });
      if (name === 'task-cancel') {
        if (!await confirmDialog({ title: ui('取消任务？', 'Cancel task?'),
          body: ui(`将取消“${task.title}”及其正在执行的工作。已产生的文件变更会保留。`, `Cancel “${task.title}” and its active work. Existing files will remain.`),
          confirm: ui('取消任务', 'Cancel task'), danger: true }) || !visible()) return;
        await call({ type: 'task_cancel', ...root, reason: 'cancelled from Desktop' });
      }
      if (name === 'save-task-budget') {
        const clear = checked('taskBudgetClear');
        const budget = {};
        if (!clear) {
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
          if (!Object.keys(budget).length) throw new Error(ui('请设置预算或勾选清除。', 'Set a limit or select Clear budget.'));
        }
        await call({ type: 'task_budget_update', ...root, expected_version: form.task.version, clear, ...(clear ? {} : { budget }) });
        form = null;
      }
      if (name === 'task-accept') {
        const evidence = task.acceptance.filter(a => a.check?.kind === 'workspace_file').map(a => ({ kind: 'workspace_file', path: a.check.path }));
        if (!await confirmDialog({ title: ui('人工验收并完成任务？', 'Accept and complete task?'),
          body: ui(`你确认“${task.title}”的交付物满足验收条件。系统会记录你的验收。`, `You confirm the deliverables for “${task.title}” meet the criteria. This decision will be recorded.`),
          confirm: ui('确认验收', 'Accept and complete'), danger: true }) || !visible()) return;
        await call({ type: 'task_complete', ...root, evidence, user_acceptance: true, session_id: null });
      }
      if (name === 'worker-cancel') {
        if (!await confirmDialog({ title: ui('取消执行？', 'Cancel work?'),
          body: ui(`请求取消“${worker.title}”。`, `Request cancellation of “${worker.title}”.`),
          confirm: ui('取消执行', 'Cancel work'), danger: true }) || !visible()) return;
        await call({ type: 'worker_cancel', bot_ref, worker_id: data.id, request_id });
      }
      if (name === 'worker-takeover') {
        const release = data.release === '1';
        const expected_version = worker.version;
        if (!release && !await confirmDialog({ title: ui('接管这项工作？', 'Take control?'),
          body: ui('接管后由你控制后续执行。自动化此前的消耗仍然计入预算，接管后的工作不受该预算约束。', 'You will control subsequent work. Prior usage stays attributed to the automation and future work is detached from its budget.'),
          confirm: ui('接管', 'Take over') })) return;
        if (!visible()) return;
        await call({ type: 'worker_takeover', bot_ref, worker_id: data.id, release, expected_version });
      }
      if (name === 'worker-continue') {
        const content = input('workerContinue').trim();
        if (!content) throw new Error(ui('请填写继续执行的说明。', 'Enter continuation instructions.'));
        await call({ type: 'worker_continue', bot_ref, worker_id: data.id, request_id, content });
        delete draft.workerContinue;
      }
      if (visible()) refresh();
    }

    function readDraft(event) {
      const node = event.target;
      const key = node.dataset.botField;
      if (!key) return;
      draft[key] = node.type === 'checkbox' ? node.checked : node.value;
      if (key === 'taskBudgetClear') {
        for (const field of host.querySelectorAll('input[type="number"]')) field.disabled = node.checked;
      }
      if (!event.isComposing && (key === 'search' || key === 'filter')) paint();
    }
    host.addEventListener('input', readDraft);
    host.addEventListener('keydown', event => {
      if (event.key !== 'Escape' || event.isComposing || busy) return;
      event.preventDefault();
      event.stopPropagation();
      if (form) { form = null; paint(); }
      else if (worker) void navigate(task.id);
      else if (task) void navigate(null);
      else ctx.close();
    });
    host.addEventListener('click', event => {
      const button = event.target.closest('[data-bot-act]');
      if (!button || button.disabled || busy || !visible()) return;
      event.preventDefault();
      event.stopPropagation();
      busy = true;
      button.disabled = true;
      void act(button.dataset.botAct, button.dataset).catch(error => {
        toast(error.message, { tone: 'error', holdMs: 4500 });
        if (visible()) void load();
      }).finally(() => {
        busy = false;
        button.disabled = false;
      });
    });
    host.textContent = ui('正在读取任务…', 'Loading tasks…');
    return { host, tab, route, load, visible, stale: () => snapshot !== listCache() };
  }

  function boardView(tab, options = {}) {
    if (!panel || panel.tab !== tab || panel.route !== tab.taskRoute) {
      panel = taskPanel(tab, { ...options, split: true });
      void panel.load();
    }
    return panel.host;
  }
  function reloadBoard() { if (panel) void panel.load(); }
  return { sync, open, view, boardView, reloadBoard, cards: () => cards };
}
