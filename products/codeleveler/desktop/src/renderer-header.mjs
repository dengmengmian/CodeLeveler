// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: header.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionUsable } from './connection-state.mjs';
import { botMessageText, botSessionTitle } from './bots.mjs';
import { BACKGROUND_FILTERS, selectBackgroundTasks } from './background-tab.mjs';
import { renameCommand, goalContinuationStopLabel, goalStatus } from './presentation.mjs';
import { settledJobState } from './state.mjs';
import { el, iconNode, iconButton, toast, openMenu, openPopover, copyText, trapTab, openDialog, wireTabs } from './ui.mjs';
export function createHeaderModule(deps) {
/* ---------------------------------------------------------------- header */

function formatJobDuration(ms) {
  const seconds = Math.max(0, Math.floor((ms ?? 0) / 1000));
  if (seconds < 60) return `${seconds}秒`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}分${seconds % 60}秒`;
  return `${Math.floor(minutes / 60)}小时${minutes % 60}分`;
}

// Cleared settled rows belong to one chat: switching sessions never hides
// another session's real history.
const clearedJobsBySession = new Map();
function clearedJobsFor(sessionId) {
  const key = sessionId || '';
  if (!clearedJobsBySession.has(key)) clearedJobsBySession.set(key, new Set());
  return clearedJobsBySession.get(key);
}
/** One armed stop at a time: a second press within the window confirms. */
let jobsArmed = null;
let jobsArmTimer = null;
let backgroundClockTimer = null;
let settledOpen = true;
const pendingJobStops = new Set();

function jobCommand(job) {
  return [job.program, ...(Array.isArray(job.args) ? job.args : [])].filter(Boolean).join(' ') || job.task_id;
}

function jobDuration(job, live) {
  // The live clock derives from the observed start; snapshot-provided rows carry
  // only Runtime-observed age, and event-provided rows carry started_at.
  if (live) return formatJobDuration(job.started_at ? Date.now() - job.started_at : (job.elapsed_ms ?? 0));
  return formatJobDuration(job.duration_ms ?? ((job.finished_at ?? 0) - (job.started_at ?? 0)));
}

function disarmJob() {
  if (jobsArmTimer) { clearTimeout(jobsArmTimer); jobsArmTimer = null; }
  jobsArmed = null;
}

function stopJob(job) {
  if (pendingJobStops.has(job.task_id)) return;
  if (jobsArmed !== job.task_id) {
    disarmJob();
    jobsArmed = job.task_id;
    jobsArmTimer = setTimeout(() => {
      jobsArmTimer = null;
      jobsArmed = null;
      refreshBackgroundTab();
    }, 3000);
    refreshBackgroundTab();
    return;
  }
  disarmJob();
  pendingJobStops.add(job.task_id);
  refreshBackgroundTab();
  if (!deps.current?.session) return;
  deps.deliver({ type: 'cancel_background_task', session_id: deps.current.session.id, task_id: job.task_id }).then(result => {
    if (result?.ok === false) throw new Error(result.error?.message ?? '停止请求未被 Runtime 接受');
    toast('已请求停止后台任务', { tone: 'info', holdMs: 2200 });
  }).catch(error => {
    pendingJobStops.delete(job.task_id);
    toast(error?.message ?? '停止后台任务失败', { tone: 'error', holdMs: 4000 });
  }).finally(() => {
    refreshBackgroundTab();
  });
}

function jobPanel(job) {
  const panel = el('div', 'job-panel');
  panel.dataset.task = job.task_id;
  const output = el('pre', 'job-output', job.output || '尚无输出');
  output.dataset.bgOutput = job.task_id;
  if (!job.output) output.dataset.empty = 'true';
  panel.append(output);
  return panel;
}

function updateBackgroundOutput(taskId) {
  const job = (deps.current?.backgroundTasks ?? []).find(candidate => candidate.task_id === taskId);
  if (!job) return;
  for (const output of document.querySelectorAll(`[data-bg-output="${CSS.escape(taskId)}"]`)) {
    const stick = output.scrollHeight - output.scrollTop - output.clientHeight < 40;
    output.textContent = job.output || '尚无输出';
    output.dataset.empty = job.output ? 'false' : 'true';
    if (stick) output.scrollTop = output.scrollHeight;
  }
}

function jobFocusKey(node) {
  const active = document.activeElement;
  return node.contains(active) ? active?.dataset?.jobFocus ?? active?.dataset?.bgFocus ?? null : null;
}

function restoreJobFocus(node, focusKey) {
  if (!focusKey) return;
  const target = [...node.querySelectorAll('[data-job-focus],[data-bg-focus]')].find(candidate =>
    (candidate.dataset.jobFocus ?? candidate.dataset.bgFocus) === focusKey);
  target?.focus({ preventScroll: true });
}

function updateBackgroundClock() {
  const live = deps.current?.backgroundTasks ?? [];
  const views = document.querySelectorAll('.background-tasks-view');
  if (!live.length || !views.length) {
    if (backgroundClockTimer) { clearInterval(backgroundClockTimer); backgroundClockTimer = null; }
    return;
  }
  for (const job of live) {
    for (const cell of document.querySelectorAll(`[data-live="${CSS.escape(job.task_id)}"]`)) {
      cell.textContent = jobDuration(job, true);
    }
  }
  if (backgroundClockTimer) return;
  backgroundClockTimer = setInterval(() => {
    const jobs = deps.current?.backgroundTasks ?? [];
    if (!jobs.length || !document.querySelector('.background-tasks-view')) {
      clearInterval(backgroundClockTimer); backgroundClockTimer = null; return;
    }
    for (const job of jobs) {
      for (const cell of document.querySelectorAll(`[data-live="${CSS.escape(job.task_id)}"]`)) {
        cell.textContent = jobDuration(job, true);
      }
    }
  }, 1000);
}

function backgroundTaskRows(tab) {
  const cleared = clearedJobsFor(deps.current?.session?.id);
  const active = deps.current?.backgroundTasks ?? [];
  const settled = (deps.current?.settledBackgroundTasks ?? []).filter(job => !cleared.has(job.task_id));
  return selectBackgroundTasks({ active, settled, filter: tab.filter ?? 'all', cleared });
}

function backgroundDetailJob(tab) {
  if (!tab.taskId) return null;
  const all = [...(deps.current?.backgroundTasks ?? []), ...(deps.current?.settledBackgroundTasks ?? [])];
  return all.find(job => job.task_id === tab.taskId) ?? null;
}

function jobStopButton(job) {
  const stop = el('button', 'job-stop');
  stop.type = 'button';
  stop.dataset.bgFocus = `stop:${job.task_id}`;
  stop.disabled = pendingJobStops.has(job.task_id);
  const armed = jobsArmed === job.task_id;
  stop.classList.toggle('job-stop-armed', armed);
  stop.setAttribute('aria-label', armed ? `确认停止 ${jobCommand(job)}` : `停止 ${jobCommand(job)}`);
  stop.title = armed ? '再次按下确认停止' : '停止后台任务';
  stop.append(el('span', 'job-stop-glyph'));
  if (armed) stop.append(el('span', 'job-stop-label', '确认停止'));
  stop.addEventListener('click', event => { event.stopPropagation(); stopJob(job); });
  return stop;
}

function backgroundRow(job, active, tab, host) {
  const state = active
    ? { label: pendingJobStops.has(job.task_id) ? '正在停止' : '运行中', dot: 'running' }
    : settledJobState(job);
  const card = el('div', active ? 'job-live-card' : 'job-settled-card');
  const row = el('button', active ? 'job-row' : 'job-row job-row-settled');
  row.type = 'button';
  row.dataset.bgFocus = `row:${job.task_id}`;
  row.setAttribute('aria-label', `查看任务详情：${jobCommand(job)}`);
  const dot = el('span', 'header-state-dot');
  dot.dataset.state = state.dot;
  const main = el('span', 'job-main');
  const primary = el('span', 'job-primary');
  primary.append(el('span', 'job-label', jobCommand(job)));
  const secondary = el('span', 'job-secondary');
  secondary.append(el('span', 'job-kind', '命令'));
  secondary.append(el('span', 'job-status', state.label));
  const duration = el('span', 'job-duration', jobDuration(job, active));
  duration.dataset.live = job.task_id;
  secondary.append(duration);
  main.append(primary, secondary);
  row.append(dot, main, iconNode('chevronRight', { size: 12 }));
  row.addEventListener('click', () => {
    tab.taskId = job.task_id;
    deps.persistRightbar();
    renderBackgroundTasksInto(host, tab);
  });
  card.append(row);
  if (active) card.append(jobStopButton(job));
  return card;
}

function backgroundListView(tab, host) {
  const list = el('div', 'background-task-list');
  const head = el('div', 'background-task-head');
  head.append(el('strong', 'background-task-title', '后台任务'));
  const filter = tab.filter ?? 'all';
  const filters = el('div', 'background-filters');
  filters.setAttribute('role', 'group');
  filters.setAttribute('aria-label', '按状态筛选后台任务');
  for (const item of BACKGROUND_FILTERS) {
    const button = el('button', 'background-filter', item.label);
    button.type = 'button';
    button.dataset.bgFocus = `filter:${item.id}`;
    button.setAttribute('aria-pressed', String(filter === item.id));
    button.addEventListener('click', () => {
      tab.filter = item.id;
      deps.persistRightbar();
      renderBackgroundTasksInto(host, tab);
    });
    filters.append(button);
  }
  head.append(filters);
  list.append(head);
  const rows = backgroundTaskRows(tab);
  if (!rows.active.length && !rows.settled.length) {
    list.append(el('p', 'background-task-empty', filter === 'all' ? '暂无后台任务' : '当前筛选下没有任务'));
    return list;
  }
  for (const job of rows.active) list.append(backgroundRow(job, true, tab, host));
  if (rows.settled.length) {
    const settledHead = el('div', 'job-section-label job-settled-head');
    const toggle = el('button', 'job-section-toggle');
    toggle.type = 'button';
    toggle.dataset.bgFocus = 'settled-toggle';
    toggle.setAttribute('aria-expanded', String(settledOpen));
    toggle.append(iconNode('chevronDown', { size: 12, className: settledOpen ? 'job-chevron open' : 'job-chevron' }));
    toggle.append(el('span', undefined, `已结束 ${rows.settled.length}`));
    toggle.addEventListener('click', () => { settledOpen = !settledOpen; renderBackgroundTasksInto(host, tab); });
    const clear = el('button', 'job-section-clear', '清除');
    clear.type = 'button';
    clear.dataset.bgFocus = 'settled-clear';
    clear.addEventListener('click', () => {
      const cleared = clearedJobsFor(deps.current?.session?.id);
      for (const job of deps.current?.settledBackgroundTasks ?? []) cleared.add(job.task_id);
      renderHeader();
      if (deps.summaryMode !== 'none') deps.renderSummary();
      renderBackgroundTasksInto(host, tab);
    });
    settledHead.append(toggle, clear);
    list.append(settledHead);
    if (settledOpen) {
      for (const job of [...rows.settled].reverse()) list.append(backgroundRow(job, false, tab, host));
    }
  }
  return list;
}

function backgroundDetailView(tab, job, host) {
  const active = (deps.current?.backgroundTasks ?? []).some(candidate => candidate.task_id === job.task_id);
  const state = active
    ? { label: pendingJobStops.has(job.task_id) ? '正在停止' : '运行中', dot: 'running' }
    : settledJobState(job);
  const view = el('div', 'background-task-detail');
  const head = el('div', 'background-detail-head');
  const back = el('button', 'background-detail-back');
  back.type = 'button';
  back.dataset.bgFocus = 'back';
  back.append(iconNode('chevronLeft', { size: 14 }), el('span', undefined, '返回列表'));
  back.addEventListener('click', () => {
    tab.taskId = null;
    deps.persistRightbar();
    renderBackgroundTasksInto(host, tab);
  });
  const status = el('span', 'background-detail-status');
  const dot = el('span', 'header-state-dot');
  dot.dataset.state = state.dot;
  status.append(dot, el('span', undefined, state.label));
  head.append(back, status);
  view.append(head);
  view.append(el('div', 'background-detail-command', jobCommand(job)));
  const meta = el('div', 'background-detail-meta');
  const duration = el('span', 'job-duration', jobDuration(job, active));
  duration.dataset.live = job.task_id;
  meta.append(el('span', undefined, '耗时'), duration);
  if (!active && job.exit_code !== undefined && job.exit_code !== null) {
    meta.append(el('span', undefined, `退出码 ${job.exit_code}`));
  }
  view.append(meta);
  if (active) view.append(jobStopButton(job));
  view.append(jobPanel(job));
  return view;
}

function renderBackgroundTasksInto(host, tab) {
  if (!host) return;
  const focusKey = jobFocusKey(host);
  host.replaceChildren();
  const detail = backgroundDetailJob(tab);
  if (tab.taskId && !detail) {
    tab.taskId = null;
    deps.persistRightbar();
  }
  host.append(detail ? backgroundDetailView(tab, detail, host) : backgroundListView(tab, host));
  restoreJobFocus(host, focusKey);
  if (host.isConnected) updateBackgroundClock();
}

function backgroundTasksView(tab) {
  const host = el('div', 'background-tasks-view');
  host.dataset.tabId = tab.id ?? '';
  renderBackgroundTasksInto(host, tab);
  return host;
}

function refreshBackgroundTab() {
  for (const host of document.querySelectorAll('.background-tasks-view')) {
    const tab = deps.rightbarTabs[host.dataset.tabId];
    if (tab?.kind === 'background') renderBackgroundTasksInto(host, tab);
  }
  updateBackgroundClock();
}

function ensureHeaderActions() {
  const sessionActions = deps.$('header-session-actions');
  const sideQuestionButton = iconButton('chat', '新建侧边聊天', {
    size: 15, className: 'icon-button header-side-question', tooltip: '新建侧边聊天',
  });
  sideQuestionButton.id = 'header-side-question';
  sideQuestionButton.addEventListener('click', () => { void deps.openSideQuestionTab(); });
  const terminalButton = iconButton('terminal', '打开终端', {
    size: 15, className: 'icon-button header-terminal', tooltip: '打开终端 (⌃ `)',
  });
  terminalButton.id = 'header-terminal';
  terminalButton.setAttribute('aria-keyshortcuts', 'Control+`');
  terminalButton.addEventListener('click', () => { deps.openTerminalEntry?.(); });
  sessionActions.append(sideQuestionButton, terminalButton);
  const sessionMenu = deps.$('header-session-menu');
  if (sessionMenu && sessionMenu.dataset.bound !== 'true') {
    sessionMenu.dataset.bound = 'true';
    sessionMenu.addEventListener('click', () => deps.openConversationMenu(sessionMenu));
  }
  installViewTabs();
  installGoalStatus();
  deps.installConversationPlan();
}

/** One delegated handler owns both tabs. It survives any header re-render and
 * gives arrow/Home/End navigation the same activation path as a click. */
function installViewTabs() {
  const host = deps.$('view-tabs');
  if (!host || host.dataset.bound === 'true') return;
  host.dataset.bound = 'true';
  const activate = view => {
    const next = view === 'trajectory' ? 'trajectory' : 'chat';
    if (!deps.current || deps.isHome()) return;
    const scroller = deps.$('conversation-scroll');
    const previousScroll = scroller.scrollTop;
    if (next === deps.activeView) {
      host.querySelector(`[data-view="${next}"]`)?.focus({ preventScroll: true });
      return;
    }
    deps.activeView = next;
    renderHeader();
    deps.renderConversation();
    deps.renderTrajectory();
    if (next === 'chat') scroller.scrollTop = previousScroll;
    deps.controls();
    host.querySelector(`[data-view="${next}"]`)?.focus({ preventScroll: true });
  };
  host.addEventListener('click', event => {
    const tab = event.target.closest('[data-view]');
    if (!tab) return;
    event.preventDefault();
    activate(tab.dataset.view);
  });
  host.addEventListener('keydown', event => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const tabs = [...host.querySelectorAll('[data-view]')];
    const at = tabs.indexOf(document.activeElement);
    if (at < 0) return;
    event.preventDefault();
    activate(tabs[at].dataset.view);
  });
  wireTabs(host);
}

function showHelpDialog(className, title, closeLabel, body, initialFocus) {
  if (document.querySelector(`dialog.${className}[open]`)) return;
  const dialog = el('dialog', `modal ${className}`);
  dialog.setAttribute('aria-label', title);
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  const close = iconButton('close', closeLabel, { size: 16, tooltip: '关闭' });
  close.addEventListener('click', () => dialog.close());
  head.append(el('h2', undefined, title), close);
  card.append(head, ...body);
  dialog.append(card);
  dialog.addEventListener('keydown', event => {
    trapTab(dialog, event);
    event.stopPropagation();
  });
  openDialog(dialog, { initialFocus, removeOnClose: true, closeOnBackdrop: true });
  initialFocus?.focus();
}

function feedbackCategories() {
  return ['任务结果', '指令理解与遵循', '产品功能与交互', '稳定性和速度', '资源使用与费用', '安全隐私与权限', '其他'];
}

function openFeedbackDialog(options = {}) {
  const presetCategory = typeof options?.category === 'string' ? options.category : null;
  const presetDetail = typeof options?.detail === 'string' ? options.detail : '';
  const notice = el('p', undefined, '反馈通过 GitHub Issues 提交。下方内容将复制到剪贴板，再由你粘贴提交；不会自动上传对话日志。');
  const chips = el('div', 'feedback-chips');
  const selected = new Set(presetCategory ? [presetCategory] : []);
  for (const category of feedbackCategories()) {
    const chip = el('button', 'feedback-chip', category);
    chip.type = 'button';
    chip.setAttribute('aria-pressed', String(selected.has(category)));
    chip.addEventListener('click', () => {
      if (selected.has(category)) selected.delete(category); else selected.add(category);
      chip.setAttribute('aria-pressed', String(selected.has(category)));
    });
    chips.append(chip);
  }
  const detail = el('textarea', 'feedback-detail');
  detail.rows = 5;
  detail.value = presetDetail;
  detail.placeholder = '描述问题现象、复现步骤和预期结果';
  detail.setAttribute('aria-label', '反馈详情');
  const submit = el('button', 'button primary feedback-submit', '复制反馈并打开 GitHub');
  submit.type = 'button';
  submit.addEventListener('click', () => deps.action(async () => {
    const text = [...selected, detail.value.trim()].filter(Boolean).join('\n\n');
    if (text && !(await copyText(deps.api, text))) return;
    await deps.api.openExternal('https://github.com/dengmengmian/CodeLeveler/issues/new/choose');
  }));
  showHelpDialog('feedback-modal', '准备反馈', '关闭反馈', [notice, chips, detail, submit], detail);
}

/**
 * Scheduled-task cards open the automation page: definitions, runs and grants
 * live only there. The projection carries no definition id, so the page cannot
 * preselect a task without inventing one.
 */

function beginTitleEdit() {
  if (!deps.current || deps.loading || deps.uncertain || deps.titleEditing) return;
  deps.titleEditing = true;
  const title = deps.$('conversation-title');
  const input = el('input', 'title-input');
  const initial = botSessionTitle(deps.current.session.title || deps.current.session.goal) ?? '';
  input.value = initial;
  input.maxLength = 256;
  input.setAttribute('aria-label', '会话标题');
  title.replaceWith(input);
  input.focus();
  input.select();
  let finished = false;
  const finish = async commit => {
    if (finished) return;
    if (commit && !deps.titleComposing && input.value.trim() !== initial) {
      try {
        const command = renameCommand(deps.current?.session.id, input.value);
        await deps.action(async () => {
          await deps.deliver(command);
          await deps.refreshMetadata();
          if ((deps.current.session.title || deps.current.session.goal) !== command.name) throw new Error('Runtime 尚未返回更新后的标题');
          await deps.refreshTasks();
          toast('标题已更新', { tone: 'success', holdMs: 1600 });
        });
      } catch (error) { toast(error.message, { tone: 'error' }); }
    }
    finished = true;
    deps.titleEditing = false;
    input.replaceWith(title);
    renderHeader();
  };
  input.addEventListener('compositionstart', () => { deps.titleComposing = true; });
  input.addEventListener('compositionend', () => { deps.titleComposing = false; });
  input.addEventListener('keydown', event => {
    if (event.isComposing) return;
    if (event.key === 'Enter') { event.preventDefault(); finish(true); }
    else if (event.key === 'Escape') { event.preventDefault(); finish(false); }
  });
  input.addEventListener('blur', () => { if (deps.titleEditing) finish(false); });
}

function renderHeaderCrumbs(text) {
  const nav = deps.$('header-crumbs');
  if (!nav) return;
  for (const node of [...nav.querySelectorAll('.header-crumb:not(#conversation-title), .agent-crumbs, .agent-crumb-back, .agent-sibling-button, .agent-crumb-separator')]) node.remove();
  const title = deps.$('conversation-title');
  title.textContent = text;
  const controls = deps.$('bot-controls');
  const drilldown = !!(deps.agentDrilldown && deps.current && deps.agentDrilldown.parentSessionId === deps.current.session.id);
  if (drilldown) {
    title.hidden = true;
    controls.hidden = true;
    controls.replaceChildren();
    const child = deps.drilldownChild();
    const parentTitle = deps.agentDrilldown.parentTitle || deps.current.session.title || deps.current.session.goal || '会话';
    const back = el('button', 'agent-crumb-back header-crumb');
    back.type = 'button';
    back.textContent = parentTitle;
    back.title = `返回父会话：${parentTitle}`;
    back.setAttribute('aria-label', `返回父会话 ${parentTitle}`);
    back.addEventListener('click', deps.closeAgentDrilldown);
    const separator = el('span', 'agent-crumb-separator', '/');
    separator.setAttribute('aria-hidden', 'true');
    const siblings = deps.current.children ?? [];
    const currentName = child ? (child.nickname || child.title || child.id) : '已不可用';
    const siblingButton = el('button', 'agent-sibling-button header-crumb-current');
    siblingButton.type = 'button';
    siblingButton.append(el('span', 'agent-sibling-name', currentName), iconNode('chevronDown', { size: 12 }));
    siblingButton.title = currentName;
    siblingButton.setAttribute('aria-haspopup', 'menu');
    siblingButton.setAttribute('aria-label', `切换同级子智能体，当前：${currentName}`);
    siblingButton.addEventListener('click', () => {
      if (!siblings.length) return;
      openMenu({
        anchor: siblingButton, width: 280,
        items: siblings.map(item => {
          const name = item.nickname || item.title || item.id;
          const settled = deps.childIsSettled(item);
          return {
            label: name,
            icon: 'bot',
            badge: settled ? (item.ok === false ? '失败' : '已完成') : (item.phase || '运行中'),
            checked: item.id === deps.agentDrilldown?.childId,
            onSelect: () => deps.openAgentDrilldown(item.id),
          };
        }),
      });
    });
    nav.append(back, separator, siblingButton);
    return;
  }
  title.hidden = false;
  const binding = deps.botNav.active();
  const owner = deps.botNav.owner();
  const route = deps.current && deps.botReturn?.sessionId === deps.current.session.id && deps.botReturn.source === deps.currentSource ? deps.botReturn : null;
  controls.hidden = !!deps.openingTask || (!owner && !route);
  const add = (id, icon, label, handler) => {
    const button = deps.$(id) || iconButton(icon, label, { size: 15 });
    button.id = id;
    button.dataset.tooltip = label;
    button.setAttribute('aria-label', label);
    button.onclick = handler;
    return button;
  };
  const buttons = [];
  if (route?.origin || route?.view?.returnSession || route?.view?.view === 'needs' || route?.view?.view === 'tasks') {
    buttons.push(add('bot-back', 'arrowLeft', deps.botText('返回', 'Back'), () => deps.action(async () => {
      if (route.origin) {
        await deps.openTask(route.origin);
        if (!deps.selectedTask(route.origin)) return;
        if (route.origin.rightbarOpen) deps.openRightbar(); else deps.closeRightbar();
        // A successful history request may still be showing the loading row.
        // Restore only after the real transcript has a scroll range.
        if (deps.current.historyPending) deps.pendingReturnScroll = route.origin;
        else deps.$('conversation-scroll').scrollTop = route.origin.scroll;
      } else if (route.view.returnSession) {
        const view = route.view;
        const restored = await deps.openBotSession(view.returnSession, view.returnWorkspace, {
          label: route.label, view: { selectedBot: view.selectedBot }, shortcut: true,
          kind: view.returnWorkspaceKind, source: view.returnSource,
          valid: () => deps.current?.session.id === route.sessionId,
        });
        if (restored) {
          if (route.parent?.sessionId === view.returnSession) {
            deps.botReturn = route.parent;
            renderHeader();
          }
          deps.botTasks.open(view);
        }
      } else deps.openPage('bots', route.view);
    })));
  }
  if (owner) {
    const manage = view => deps.botNav.manage({ selectedBot: owner.id, view });
    const edit = () => binding ? deps.botNav.edit(binding.group) : manage('settings');
    const name = deps.botNav.entryName(binding?.group || owner);
    const back = el('button', 'header-crumb bot-return', name);
    back.type = 'button';
    const project = deps.current.session.repository;
    const managed = deps.current.session.execution_workspace;
    const scope = project ? deps.workspaceDisplayName(project)
      : managed || deps.currentExecutionKind === 'managed' ? deps.botText('会话工作目录', 'Session folder') : deps.botText('无项目', 'No project');
    back.title = [name, project || managed || scope].join(' · ');
    back.onclick = edit;
    nav.insertBefore(back, title);
    const mode = { leader: deps.botText('负责人协调', 'Leader'), collaborative: deps.botText('自主协作', 'Collaborative'), manual: deps.botText('手动指定', 'Manual') };
    title.textContent = binding ? binding.group.members.length + ' · ' + mode[binding.group.mode]
      : [scope, owner.lifecycle === 'paused' ? deps.botText('已暂停', 'Paused')
        : deps.current.status === 'running' ? deps.botText('正在处理', 'Working')
        : deps.current.approvals.length || deps.current.clarifications.length ? deps.botText('待我处理', 'Needs you') : ''].filter(Boolean).join(' · ');
    buttons.push(add('bot-tasks', 'list', deps.botText('任务', 'Tasks'), () => deps.botNav.manage({
      selectedBot: owner.id, view: 'tasks', groupId: binding?.group.id,
    })));
    if (!binding) buttons.push(add('bot-history', 'history', deps.botText('历史会话', 'History'), () => manage('history')));
    buttons.push(add('bot-edit', 'settings', binding ? deps.botText('群组设置', 'Group settings') : deps.botText('管理助手', 'Manage assistant'), edit));
  }
  if (buttons.length !== controls.children.length || buttons.some((b, i) => b !== controls.children[i])) controls.replaceChildren(...buttons);
  title.className = 'header-crumb header-crumb-current';
  title.setAttribute('aria-current', 'page');
}

const GOAL_PHASE = {
  running: '执行中', queued: '待继续', waiting: '需要处理', budget: '预算停止',
  completed: '已完成', cancelled: '已取消', failed: '执行失败', unknown: '状态未知',
};

function currentGoalStatus() {
  if (deps.openingTask || deps.isHome() || !deps.$('entry-page').hidden) return null;
  const { id, execution_task: execution, latest_turn_ordinal: turn } = deps.current.session;
  const belongsToTurn = fact => fact?.goalId === execution?.goal_id
    && !(Number.isFinite(turn) && Number.isFinite(fact.turn) && turn > fact.turn);
  const stop = deps.goalStops.get(id);
  return goalStatus(deps.current, {
    connected: connectionUsable(deps.connectionState),
    stop: stop && belongsToTurn(stop) ? goalContinuationStopLabel(stop.windows) : null,
    terminal: deps.displayedGoalTerminal?.sessionId === id && belongsToTurn(deps.displayedGoalTerminal) ? deps.displayedGoalTerminal : null,
  });
}

function renderGoalStatus() {
  const bar = deps.$('goal-status');
  const model = currentGoalStatus();
  bar.hidden = !model || !!deps.agentDrilldown;
  if (!model || deps.agentDrilldown) return;
  bar.dataset.phase = model.phase;
  const objective = deps.$('goal-status-objective');
  const display = botMessageText(model.objective, deps.botLocale());
  const title = deps.botText('目标：', 'Goal · ') + display;
  if (objective.textContent !== title) objective.textContent = title;
  objective.title = display;
  const phase = deps.$('goal-status-phase');
  if (phase.textContent !== GOAL_PHASE[model.phase]) phase.textContent = GOAL_PHASE[model.phase];
  phase.title = model.detail ?? '';
}

function installGoalStatus() {
  deps.$('goal-status-icon').append(iconNode('compass', {size: 16}));
  const objective = deps.$('goal-status-objective');
  objective.addEventListener('click', () => {
    const model = currentGoalStatus();
    if (!model) return;
    openPopover({anchor: objective, width: 360, render: node => {
      node.setAttribute('aria-label', '完整目标');
      const detail = el('div', 'goal-objective-detail', botMessageText(model.objective, deps.botLocale()));
      detail.tabIndex = 0;
      node.append(el('div', 'header-popover-title', '完整目标'), detail);
    }});
  });
}

/** User-facing text for a structured live-switch rejection reason. */
function modelRejectionLabel(reason) {
  switch (reason) {
    case 'tool_calling_unsupported': return '所选模型不支持工具调用';
    case 'images_unsupported': return '所选模型无法接收当前对话中的图片';
    case 'profile_unavailable': return '无法解析所选模型的配置';
    case 'execution_overrides_unavailable': return '无法解析所选模型的执行配置';
    case 'context_window_insufficient': return '所选模型的上下文窗口无法安全容纳当前对话';
    default: return '本轮切换未生效';
  }
}

function renderTaskIndicator() {
  if (!deps.current || deps.sideMode) return;
  const status = deps.displayedTaskStatus();
  const indicator = deps.$('conversation-status');
  indicator.dataset.status = status;
  const label = deps.openingTask ? '连接 Runtime…' : deps.stateSyncing ? '正在同步状态…'
    : deps.LABELS[status] ?? deps.LABELS.unknown;
  if (indicator.textContent !== label) indicator.textContent = label;
  indicator.dataset.tone = deps.stateSyncing || status === 'waiting_user' ? 'waiting'
    : status === 'failed' ? 'error' : status === 'running' ? 'active' : '';
  indicator.hidden = !deps.stateSyncing && !['running', 'waiting_user', 'failed', 'interrupted', 'cancelled'].includes(status);
}

function renderHeader() {
  if (deps.sideMode) return;
  deps.publishMindspaceSession();
  deps.paintSettingsRuntime();
  const home = deps.isHome();
  const pageOpen = !deps.$('entry-page').hidden;
  deps.releaseSideChatOnOwnerChange();
  const drilldown = !!(deps.agentDrilldown && deps.current && deps.agentDrilldown.parentSessionId === deps.current.session.id);
  renderGoalStatus();
  document.body.classList.toggle('home', home && !pageOpen);
  document.body.classList.toggle('blank-session', home);
  deps.$('conversation-header').hidden = pageOpen || (home && !(deps.botReturn && deps.current?.session.id === deps.botReturn.sessionId));
  deps.$('floating-right-toggle').hidden = !home || pageOpen || deps.rightbarOpen;
  const tabs = deps.$('view-tabs');
  if (tabs) {
    tabs.hidden = home || pageOpen || !deps.current || drilldown;
    for (const tab of tabs.querySelectorAll('[data-view]')) {
      const selected = tab.dataset.view === deps.activeView;
      tab.setAttribute('aria-selected', String(selected));
      tab.tabIndex = selected ? 0 : -1;
    }
  }
  if (!deps.current) {
    if (!deps.titleEditing) renderHeaderCrumbs('新建会话');
    deps.$('conversation-status').textContent = '';
    delete deps.$('conversation-status').dataset.status;
    deps.updateSummaryButtons();
    deps.renderOpenInAppControls();
    return;
  }
  if (!deps.titleEditing) renderHeaderCrumbs(botSessionTitle(deps.current.session.title || deps.current.session.goal) || '新建会话');
  renderTaskIndicator();
  const sideQuestionButton = deps.$('header-side-question');
  if (sideQuestionButton) sideQuestionButton.hidden = home || pageOpen || !deps.current;
  const terminalButton = deps.$('header-terminal');
  if (terminalButton) {
    terminalButton.hidden = home || pageOpen || !deps.current || deps.sideMode;
    const hasWs = Boolean(deps.hasWorkspace?.());
    terminalButton.dataset.tooltip = hasWs ? '打开终端 (⌃ `)' : '当前会话没有工作区';
    terminalButton.setAttribute('aria-disabled', String(!hasWs));
    terminalButton.classList.toggle('is-unavailable', !hasWs);
    const termOpen = Boolean(deps.rightbarOpen && Object.values(deps.rightbarTabs ?? {}).some(tab => tab?.kind === 'terminal'));
    terminalButton.classList.toggle('active', termOpen);
  }
  deps.updateSummaryButtons();
  for (const id of ['header-mode-slot', 'header-session-actions', 'header-session-menu', 'open-in-app']) {
    const node = deps.$(id);
    if (node) node.hidden = drilldown;
  }
  deps.renderOpenInAppControls();
}
  return {
    clearedJobsFor,
    get jobsArmed() { return jobsArmed; },
    set jobsArmed(nextValue) { jobsArmed = nextValue; },
    get pendingJobStops() { return pendingJobStops; },
    disarmJob,
    updateBackgroundOutput,
    updateBackgroundClock,
    backgroundTasksView,
    refreshBackgroundTab,
    ensureHeaderActions,
    showHelpDialog,
    openFeedbackDialog,
    beginTitleEdit,
    currentGoalStatus,
    renderGoalStatus,
    modelRejectionLabel,
    renderTaskIndicator,
    renderHeader,
  };
}