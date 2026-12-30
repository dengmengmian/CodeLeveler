// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: scheduled tasks, automation view, schedule editor.
// Factory with explicit live-binding accessors passed through `deps`.
import { commandEnvelope } from './state.mjs';
import {
  runState, triggerLabel, filterLabel, formatDateTime, runUsage, attentionLabel, modeLabel, policyLabel, overlapLabel, misfireLabel, intentLabel,
  localInputValue, doctorCheckLabel, severityLabel, wakeupLine, scheduleBadges, scheduleSummary, scheduleListMeta, matchesScheduleFilter,
  automationRows, actionKindLabel, actionBody, boundedPreview, isNotify, isEmail, notificationPermissionLabel, notificationDeliveryLabel,
  notificationChannelLabel, notificationResultText,
} from './schedules.mjs';
import { el, iconNode, iconButton, toast, openMenu, confirmDialog, trapTab, openDialog, wireTabs } from './ui.mjs';
export function createAutomationModule(deps) {
/* ------------------------------------------------------- scheduled tasks */

// The runtime's schedule store is the only authority. This page holds a
// projection: every read carries a query id on the selected session's stream,
// and only this client's own answers may update it.

const SCHEDULE_FILTERS = ['all', 'enabled', 'paused', 'running', 'needs_attention', 'recent_failure'];
const SCHEDULE_WEEKDAYS = [['mon', '一'], ['tue', '二'], ['wed', '三'], ['thu', '四'], ['fri', '五'], ['sat', '六'], ['sun', '日']];

function emptyScheduleView() {
  return {
    items: [], rules: [], owner: 'all', filter: 'all', status: null, doctor: null, doctorPending: false,
    selected: null, detail: null, runs: [], runsLoaded: false,
    loading: false, loaded: false, busy: false, error: null, notice: null,
    revealActionId: null, wakeupOpen: false, emailAccounts: null,
  };
}

function scheduleSession() {
  return deps.current?.session.id ?? null;
}

function resetScheduleProjection() {
  deps.scheduleBoard = emptyScheduleView();
  deps.schedulePending.clear();
  deps.scheduleMutation = null;
  deps.scheduleBulkOutstanding = 0;
  deps.scheduleRefreshQueued = false;
}

function paintSchedules() {
  if (deps.entryPage === 'automation') deps.renderEntryPage();
}

function scheduleSendFailure(queryId, message) {
  deps.schedulePending.delete(queryId);
  const mutation = deps.scheduleMutation?.queryId === queryId ? deps.scheduleMutation : null;
  if (mutation) {
    deps.scheduleMutation = null;
    deps.scheduleBoard.busy = false;
    mutation.reject(new Error(message));
  }
  if (deps.scheduleBulkOutstanding > 0) deps.scheduleBulkOutstanding -= 1;
  deps.scheduleBoard.loading = false;
  deps.scheduleBoard.error = message;
  paintSchedules();
}

async function sendScheduleRequest(request, { kind, id = null, queryId = crypto.randomUUID(), callback = null } = {}) {
  const sessionId = scheduleSession();
  if (!sessionId) {
    deps.scheduleBoard.error = '先打开一个会话：定时任务通过该会话所属的运行时管理。';
    paintSchedules();
    return;
  }
  deps.schedulePending.set(queryId, { kind, id, queryId, callback });
  if (kind === 'list' || kind === 'status') deps.scheduleBulkOutstanding += 1;
  const command = {
    type: 'manage_schedule',
    requester_session_id: sessionId,
    query_id: queryId,
    request,
  };
  try {
    const result = await deps.api.deliver(commandEnvelope(sessionId, command, deps.current.session.last_sequence ?? 0));
    if (!result?.ok) scheduleSendFailure(queryId, result?.error?.message ?? '运行时拒绝了这次请求');
  } catch (error) {
    scheduleSendFailure(queryId, error.message);
  }
}

function readSchedules({ silent = false } = {}) {
  if (!scheduleSession()) return;
  if (!silent) {
    deps.scheduleBoard.loading = true;
    deps.scheduleBoard.error = null;
    paintSchedules();
  }
  // The page filters locally so the census stays the full runtime list.
  sendScheduleRequest({ action: 'list' }, { kind: 'list' });
  sendScheduleRequest({ action: 'status' }, { kind: 'status' });
}

function refreshSchedules() {
  if (!scheduleSession()) return;
  if (deps.scheduleBoard.busy || deps.scheduleBulkOutstanding > 0) {
    deps.scheduleRefreshQueued = true;
    return;
  }
  readSchedules({ silent: deps.scheduleBoard.loaded });
}

let ruleRead = 0;
async function readBotRules() {
  const token = ++ruleRead;
  const target = deps.scheduleBoard;
  if (deps.entryPage !== 'automation') return;
  const owners = deps.botNav.bots().filter(b => b.lifecycle !== 'archived');
  try {
    const rows = await Promise.all(owners.map(async bot => {
      const answer = await deps.botNav.request({ type: 'automation_list', bot_ref: bot.id });
      return answer.automations.map(rule => ({ ...rule, bot_id: bot.id }));
    }));
    if (token !== ruleRead || target !== deps.scheduleBoard || deps.entryPage !== 'automation') return;
    target.rules = rows.flat();
    target.rulesError = null;
  } catch (error) {
    if (token !== ruleRead || target !== deps.scheduleBoard || deps.entryPage !== 'automation') return;
    target.rules = [];
    target.rulesError = error.message;
  }
  paintSchedules();
}

function openSchedulesPage() {
  void readBotRules();
  if (!scheduleSession()) return;
  if (!deps.schedulePollTimer) {
    deps.schedulePollTimer = setInterval(() => {
      if (deps.entryPage !== 'automation' || document.hidden || deps.scheduleBoard.busy) return;
      if (deps.scheduleBulkOutstanding > 0) return;
      readSchedules({ silent: true });
      // Run state changes asynchronously. The list poll alone would leave an
      // open detail showing "正在派发" forever after the run has finished.
      if (deps.scheduleBoard.selected) loadScheduleDetail(deps.scheduleBoard.selected);
    }, 5000);
  }
  if (!deps.scheduleBoard.loaded && deps.scheduleBulkOutstanding === 0) readSchedules({ silent: true });
  else refreshSchedules();
}

function stopSchedulePolling() {
  if (!deps.schedulePollTimer) return;
  clearInterval(deps.schedulePollTimer);
  deps.schedulePollTimer = null;
}

function setScheduleFilter(filter) {
  if (!SCHEDULE_FILTERS.includes(filter) || deps.scheduleBoard.filter === filter) return;
  deps.scheduleBoard.filter = filter;
  const selected = deps.scheduleBoard.items.find(item => item.id === deps.scheduleBoard.selected);
  if (deps.scheduleBoard.selected && (!selected || !matchesScheduleFilter(filter, selected))) {
    closeScheduleDetail();
    return;
  }
  paintSchedules();
}

function closeScheduleDetail() {
  deps.scheduleBoard.selected = null;
  deps.scheduleBoard.detail = null;
  deps.scheduleBoard.runs = [];
  deps.scheduleBoard.runsLoaded = false;
  deps.scheduleBoard.revealActionId = null;
  deps.scheduleBoard.emailAccounts = null;
  paintSchedules();
}

function selectSchedule(id) {
  if (deps.scheduleBoard.selected === id) {
    closeScheduleDetail();
    return;
  }
  deps.scheduleBoard.selected = id;
  deps.scheduleBoard.detail = deps.scheduleBoard.items.find(item => item.id === id) ?? null;
  deps.scheduleBoard.runs = [];
  deps.scheduleBoard.runsLoaded = false;
  deps.scheduleBoard.revealActionId = null;
  deps.scheduleBoard.emailAccounts = null;
  paintSchedules();
  loadScheduleDetail(id);
}

function loadScheduleDetail(id) {
  if (!id) return;
  sendScheduleRequest({ action: 'show', id }, { kind: 'show', id });
  sendScheduleRequest({ action: 'runs', definition: id, limit: 50 }, { kind: 'runs', id });
}

/** Ask the host whether this exact message can be sent now. The answer never
 *  creates a task; it names the provider, the sender accounts and every
 *  refusal. */
function preflightEmail(input) {
  return new Promise(resolve => {
    let settled = false;
    const finish = response => {
      if (settled) return;
      settled = true;
      resolve(response);
    };
    sendScheduleRequest(
      { action: 'email_preflight', ask_permission: true, ...input },
      { kind: 'preflight', callback: finish },
    );
    setTimeout(() => finish({ kind: 'error', message: '邮件预检超时，运行时没有回答。' }), 20_000);
  });
}

function manageSchedule(request, intent) {
  if (deps.scheduleBoard.busy) return Promise.reject(new Error('上一个定时任务操作还在处理中。'));
  if (!scheduleSession()) return Promise.reject(new Error('先打开一个会话：定时任务通过该会话所属的运行时管理。'));
  deps.scheduleBoard.busy = true;
  deps.scheduleBoard.error = null;
  deps.scheduleBoard.notice = null;
  paintSchedules();
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    deps.scheduleMutation = { queryId, intent, resolve, reject };
    sendScheduleRequest(request, { kind: 'mutation', intent, queryId });
  });
}

function runScheduleAction(callback) {
  callback().catch(error => {
    deps.scheduleBoard.busy = false;
    deps.scheduleBoard.error = error.message;
    paintSchedules();
  });
}

function checkScheduleWakeup() {
  if (deps.scheduleBoard.doctorPending) return;
  deps.scheduleBoard.doctorPending = true;
  deps.scheduleBoard.error = null;
  paintSchedules();
  sendScheduleRequest({ action: 'wakeup_doctor' }, { kind: 'doctor' });
}

function consumeScheduleEvent(frame) {
  if (frame.event !== 'runtime' || frame.data?.type !== 'schedule_managed') return false;
  const data = frame.data;
  if (data.requester_session_id !== scheduleSession()) return false;
  const pending = deps.schedulePending.get(data.query_id);
  if (!pending) return false;
  deps.schedulePending.delete(data.query_id);
  if (pending.kind === 'list' || pending.kind === 'status') {
    deps.scheduleBulkOutstanding = Math.max(0, deps.scheduleBulkOutstanding - 1);
  }
  const response = data.response;
  const mutation = deps.scheduleMutation?.queryId === data.query_id ? deps.scheduleMutation : null;
  if (mutation) {
    deps.scheduleMutation = null;
    deps.scheduleBoard.busy = false;
    if (response?.kind === 'error') {
      const message = response.message || '运行时拒绝了这次操作';
      deps.scheduleBoard.error = message;
      mutation.reject(new Error(message));
    } else {
      deps.scheduleBoard.error = null;
      // The wakeup line is the registration fact. A second "已启用系统唤醒"
      // banner would repeat it and could be read as a task grant.
      deps.scheduleBoard.notice = mutation.intent === 'wakeup_enable' || mutation.intent === 'wakeup_disable'
        ? null
        : response?.kind === 'notification'
          ? notificationResultText(response)
          : intentLabel(mutation.intent);
      if (response?.kind === 'changed' && response.schedule) {
        if (mutation.intent === 'create') {
          deps.scheduleBoard.selected = response.schedule.id;
          deps.scheduleBoard.detail = response.schedule;
          deps.scheduleBoard.runs = [];
          deps.scheduleBoard.runsLoaded = false;
        } else if (deps.scheduleBoard.selected === response.schedule.id) {
          deps.scheduleBoard.detail = response.schedule;
        }
      }
      if (response?.kind === 'removed' && deps.scheduleBoard.selected === response.id) {
        deps.scheduleBoard.selected = null;
        deps.scheduleBoard.detail = null;
        deps.scheduleBoard.runs = [];
        deps.scheduleBoard.runsLoaded = false;
        deps.scheduleBoard.emailAccounts = null;
      }
      mutation.resolve(response);
    }
    refreshSchedules();
    if (deps.scheduleBoard.selected) loadScheduleDetail(deps.scheduleBoard.selected);
    paintSchedules();
    return true;
  }
  applyScheduleRead(pending, response);
  return true;
}

function applyScheduleRead(pending, response) {
  if (!response) return;
  if (pending.kind === 'doctor') deps.scheduleBoard.doctorPending = false;
  if (response.kind === 'error') {
    deps.scheduleBoard.error = response.message;
  } else if (pending.kind === 'list' && response.kind === 'list') {
    deps.scheduleBoard.items = response.schedules ?? [];
    deps.scheduleBoard.loaded = true;
    if (deps.scheduleBoard.selected) {
      const row = deps.scheduleBoard.items.find(item => item.id === deps.scheduleBoard.selected);
      if (row && matchesScheduleFilter(deps.scheduleBoard.filter, row)) deps.scheduleBoard.detail = row;
      else {
        deps.scheduleBoard.selected = null;
        deps.scheduleBoard.detail = null;
        deps.scheduleBoard.runs = [];
        deps.scheduleBoard.runsLoaded = false;
        deps.scheduleBoard.revealActionId = null;
        deps.scheduleBoard.emailAccounts = null;
      }
    }
  } else if (pending.kind === 'status' && response.kind === 'status') {
    deps.scheduleBoard.status = response.status;
  } else if (pending.kind === 'show' && response.kind === 'show') {
    if (deps.scheduleBoard.selected === pending.id) deps.scheduleBoard.detail = response.schedule;
  } else if (pending.kind === 'runs' && response.kind === 'runs') {
    if (deps.scheduleBoard.selected === pending.id) {
      deps.scheduleBoard.runs = response.runs ?? [];
      deps.scheduleBoard.runsLoaded = true;
    }
  } else if (pending.kind === 'preflight') {
    if (pending.callback) pending.callback(response);
  } else if (pending.kind === 'doctor') {
    if (response.kind === 'doctor') {
      deps.scheduleBoard.doctor = { healthy: response.healthy, checks: response.checks ?? [] };
      deps.scheduleBoard.wakeupOpen = true;
    } else {
      deps.scheduleBoard.error = response.message ?? '后台调度检查失败';
    }
  }
  if (pending.kind === 'list' || pending.kind === 'status') {
    if (deps.scheduleBulkOutstanding === 0) {
      deps.scheduleBoard.loading = false;
      if (deps.scheduleRefreshQueued) {
        deps.scheduleRefreshQueued = false;
        refreshSchedules();
      }
    }
  }
  paintSchedules();
}

/* ------------------------------------------------------- automation view */

function scheduleChip(label, tone) {
  return el('span', `schedule-chip tone-${tone}`, label);
}

function visibleSchedules() {
  const { items, rules, owner, filter } = deps.scheduleBoard;
  return automationRows(items, rules, owner, filter);
}

function scheduleIconName(item) {
  switch (item.action?.kind) {
    case 'shell': return 'terminal';
    case 'agent': return 'bot';
    case 'native': return 'monitor';
    default: return 'clock';
  }
}

function scheduleBusyTitle() {
  return deps.scheduleBoard.busy ? '上一个定时任务操作还在处理中。' : '';
}

function toggleScheduleEnabled(item) {
  runScheduleAction(() => manageSchedule(
    { action: item.enabled ? 'pause' : 'resume', id: item.id },
    item.enabled ? 'pause' : 'resume',
  ));
}

function requestScheduleRun(item) {
  runScheduleAction(() => manageSchedule({ action: 'run_now', id: item.id }, 'run_now'));
}

function requestTestNotification(item) {
  const request = item?.id
    ? { action: 'test_notification', id: item.id }
    : { action: 'test_notification' };
  runScheduleAction(() => manageSchedule(request, 'test_notification'));
}

function requestNotificationPermission() {
  runScheduleAction(() => manageSchedule({ action: 'request_notification_permission' }, 'request_permission'));
}

async function confirmConvertSchedule(item) {
  const parsed = item.convertible_notification;
  if (!parsed) return;
  const ok = await confirmDialog({
    title: '转为系统提醒',
    body: `把「${item.name}」从这条显示通知命令改成系统提醒。标题「${parsed.title}」，内容「${parsed.body}」。其它命令不会被转换。`,
    confirm: '转换',
  });
  if (ok) {
    runScheduleAction(() => manageSchedule({
      action: 'convert_to_notification',
      id: item.id,
      expected_revision: item.revision,
    }, 'convert'));
  }
}

function scheduleNeedsGrant(item) {
  return item.grant?.required !== false && (item.grant?.requires_regrant || !item.grant?.granted);
}

async function authorizeSchedule(item, { allowExternal = null } = {}) {
  if (item.grant?.required === false) return;
  const external = allowExternal ?? (
    item.action?.kind === 'shell'
    || item.action?.kind === 'agent'
    || item.action_kind === 'shell'
    || item.action_kind === 'agent'
  );
  const ok = await confirmDialog({
    title: '授权无人值守执行',
    body: external
      ? `授权后，「${item.name}」会在后台按计划运行，不再逐次询问。这次授权包含外部副作用，例如命令、网络或工作目录之外的动作。修改动作、模型、工作目录或触发规则后需要重新授权。`
      : `授权后，「${item.name}」会在后台按计划运行，不再逐次询问。外部副作用仍会在运行时被拒绝。修改动作、模型、工作目录或触发规则后需要重新授权。`,
    confirm: '授权',
  });
  if (ok) {
    runScheduleAction(() => manageSchedule({
      action: 'grant',
      id: item.id,
      allow_external_side_effects: external,
    }, 'grant'));
  }
}

async function confirmRemoveSchedule(item) {
  const ok = await confirmDialog({
    title: '删除定时任务',
    body: `删除「${item.name}」？已产生的运行记录会保留。`,
    confirm: '删除',
    danger: true,
  });
  if (ok) runScheduleAction(() => manageSchedule({ action: 'remove', id: item.id }, 'remove'));
}

function confirmWakeupChange(enabled) {
  if (enabled) {
    return confirmDialog({
      title: '关闭后台唤醒',
      body: '关闭后，全部定时任务仍会保留；但系统不会单独唤醒运行时，只有应用打开时才会检查待执行任务。',
      confirm: '关闭唤醒',
    });
  }
  return confirmDialog({
    title: '启用后台唤醒',
    body: '会在本机注册系统级计划任务，由系统按唤醒间隔检查待执行任务。这不会授权任何无人值守执行；每条任务仍需单独授权。',
    confirm: '启用',
  });
}

function openScheduleMenu(item, anchor, { primary = true } = {}) {
  const items = [];
  if (primary) {
    items.push(
      { label: '编辑', icon: 'edit', disabled: deps.scheduleBoard.busy, title: scheduleBusyTitle(), onSelect: () => openScheduleEditor(item) },
      {
        label: '立即运行',
        disabled: deps.scheduleBoard.busy,
        title: deps.scheduleBoard.busy ? scheduleBusyTitle() : '立即运行不会授予永久无人值守权限',
        onSelect: () => requestScheduleRun(item),
      },
      { label: item.enabled ? '暂停' : '恢复', disabled: deps.scheduleBoard.busy, title: scheduleBusyTitle(), onSelect: () => toggleScheduleEnabled(item) },
    );
  }
  if (item.running) {
    items.push({
      label: '取消执行',
      disabled: deps.scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => runScheduleAction(() => manageSchedule({ action: 'cancel', id: item.id }, 'cancel')),
    });
  }
  if (scheduleNeedsGrant(item)) {
    items.push({
      label: '授权无人值守',
      disabled: deps.scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => authorizeSchedule(item),
    });
  }
  if (isNotify(item)) {
    items.push({
      label: '发送测试通知',
      disabled: deps.scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => requestTestNotification(item),
    });
  }
  if (item.convertible_notification) {
    items.push({
      label: '转为系统提醒',
      disabled: deps.scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => confirmConvertSchedule(item),
    });
  }
  if (items.length) items.push({ divider: true });
  items.push({
    label: '删除',
    danger: true,
    disabled: deps.scheduleBoard.busy,
    title: scheduleBusyTitle(),
    onSelect: () => confirmRemoveSchedule(item),
  });
  openMenu({ anchor, items, align: 'end', width: 220 });
}

function renderAutomationPage(page) {
  const knownEmpty = deps.scheduleBoard.loaded && !deps.scheduleBoard.items.length && !deps.scheduleBoard.rules.length;
  const owners = deps.botNav.bots().filter(b => b.lifecycle !== 'archived');
  page.classList.add('automation-page');
  if (knownEmpty && scheduleSession()) page.classList.add('is-empty');
  const head = el('div', 'entry-head');
  const copy = el('div');
  copy.append(
    el('h1', undefined, '自动化任务'),
    el('p', undefined, '系统提醒和按计划执行的任务，由同一个运行时保存'),
  );
  const summary = scheduleSummary(deps.scheduleBoard.status, deps.scheduleBoard.items);
  if (summary && deps.scheduleBoard.items.length > 0) copy.append(el('p', 'schedule-summary', (owners.length ? deps.botText('定时任务 · ', 'Schedules · ') : '') + summary));
  const actions = el('div', 'settings-actions');
  const refresh = iconButton('refresh', '刷新', {
    tooltip: '刷新',
    onClick: () => { readSchedules(); void readBotRules(); },
  });
  refresh.disabled = !scheduleSession() || deps.scheduleBoard.loading;
  if (refresh.disabled) refresh.title = scheduleSession() ? '正在读取定时任务' : '先打开一个会话';
  const create = el('button', knownEmpty ? 'button secondary' : 'button primary', '新建任务');
  create.type = 'button';
  create.disabled = !scheduleSession() || deps.scheduleBoard.busy;
  if (create.disabled) create.title = scheduleSession() ? scheduleBusyTitle() : '先打开一个会话';
  const startBotRule = bot => deps.openPage('bots', { selectedBot: bot.id, view: 'automations',
    modal: { type: 'new-rule', botId: bot.id, kind: 'daily', createTask: true } });
  if (owners.length) {
    const select = scheduleSelect([['all', deps.botText('全部执行对象', 'All owners')], ['ordinary', deps.botText('普通自动化', 'Ordinary')],
      ['bots', deps.botText('Bot 自动化', 'All Bots')], ...owners.map(b => [b.id, deps.botNav.entryName(b)])], deps.scheduleBoard.owner);
    select.classList.add('automation-owner');
    select.setAttribute('aria-label', deps.botText('执行对象', 'Owner'));
    select.onchange = () => { deps.scheduleBoard.owner = select.value; closeScheduleDetail(); };
    actions.append(select);
  }
  create.addEventListener('click', () => {
    if (!owners.length || deps.scheduleBoard.owner === 'ordinary') return openScheduleEditor();
    const selected = owners.find(b => b.id === deps.scheduleBoard.owner);
    if (selected) return startBotRule(selected);
    const items = owners.map(bot => ({ label: deps.botNav.entryName(bot), icon: 'bot', onSelect: () => startBotRule(bot) }));
    if (deps.scheduleBoard.owner === 'all') items.unshift({ label: deps.botText('普通自动化', 'Ordinary automation'), icon: 'clock', onSelect: () => openScheduleEditor() });
    openMenu({ anchor: create, align: 'end', items });
  });
  actions.append(refresh, create);
  head.append(copy, actions);
  page.append(head);

  if (!scheduleSession()) {
    const card = el('div', 'entry-card');
    card.append(
      el('h2', undefined, '先打开一个会话'),
      el('p', undefined, '定时任务通过该会话所属的运行时管理，不会另起一套后台进程或数据库。'),
    );
    page.append(card);
    return;
  }

  const stage = el('div', 'schedule-stage');
  const top = el('div', 'schedule-stage-top');
  top.append(renderScheduleWakeup());
  if (deps.scheduleBoard.error || deps.scheduleBoard.rulesError) {
    const banner = el('div', 'schedule-banner error', deps.scheduleBoard.error || deps.scheduleBoard.rulesError);
    banner.setAttribute('role', 'alert');
    top.append(banner);
  }
  if (deps.scheduleBoard.notice) {
    const banner = el('div', 'schedule-banner notice', deps.scheduleBoard.notice);
    banner.setAttribute('role', 'status');
    top.append(banner);
  }
  stage.append(top);
  page.append(stage);

  if (!deps.scheduleBoard.loaded) {
    if (!deps.scheduleBoard.error) stage.append(el('div', 'schedule-empty', '正在读取定时任务…'));
    return;
  }
  if (knownEmpty) {
    stage.append(renderScheduleZero(create));
    return;
  }

  const attention = deps.scheduleBoard.items.some(item => item.needs_attention === true);
  const tabs = el('div', 'entry-tabs');
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute('aria-label', '任务筛选');
  for (const filter of SCHEDULE_FILTERS) {
    const tab = el('button', 'entry-tab', filterLabel(filter));
    tab.type = 'button';
    tab.dataset.filter = filter;
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-selected', String(deps.scheduleBoard.filter === filter));
    if (filter === 'needs_attention' && attention) tab.classList.add('has-attention');
    tab.addEventListener('click', () => {
      const focused = document.activeElement === tab;
      setScheduleFilter(filter);
      if (focused) deps.$('entry-page').querySelector(`.entry-tab[data-filter="${filter}"]`)?.focus({ preventScroll: true });
    });
    tabs.append(tab);
  }
  wireTabs(tabs);
  top.append(tabs);

  const split = el('div', 'schedule-split');
  split.dataset.detail = deps.scheduleBoard.detail ? 'open' : 'closed';
  const listPane = el('div', 'schedule-list-pane');
  const visible = visibleSchedules();
  if (!visible.length) {
    const empty = el('div', 'schedule-filter-empty');
    empty.append(el('p', undefined, `没有符合「${filterLabel(deps.scheduleBoard.filter)}」的任务`));
    const back = el('button', 'button ghost small', '查看全部');
    back.type = 'button';
    back.addEventListener('click', () => {
      deps.scheduleBoard.owner = 'all';
      deps.scheduleBoard.filter = 'all';
      closeScheduleDetail();
    });
    empty.append(back);
    listPane.append(empty);
  } else {
    const list = el('div', 'schedule-list');
    for (const item of visible) list.append(renderScheduleRow(item));
    listPane.append(list);
  }
  split.append(listPane);
  if (deps.scheduleBoard.detail) split.append(renderScheduleDetail(deps.scheduleBoard.detail));
  stage.append(split);
}

function renderScheduleZero(trigger) {
  const box = el('div', 'schedule-zero');
  const mark = el('span', 'schedule-zero-icon');
  mark.append(iconNode('clock', { size: 22 }));
  const create = el('button', 'button primary', '新建任务');
  create.type = 'button';
  create.disabled = deps.scheduleBoard.busy;
  if (create.disabled) create.title = scheduleBusyTitle();
  create.addEventListener('click', () => trigger.click());
  box.append(
    mark,
    el('h2', undefined, '还没有自动化任务'),
    el('p', undefined, '可以在对话里直接说「两分钟后提醒我喝水」，也可以在这里新建提醒或定时任务。'),
    create,
    el('p', 'schedule-zero-hint', '系统提醒使用通知中心。需要跑命令或 Agent 的任务，会在创建后单独要求无人值守授权。'),
  );
  return box;
}

function renderScheduleWakeup() {
  const status = deps.scheduleBoard.status;
  const block = el('div', 'schedule-wakeup-block');
  const line = el('div', 'schedule-wakeup-line schedule-status');
  if (!status) {
    line.classList.add('tone-muted');
    line.append(el('span', 'schedule-wakeup-text', '正在读取后台调度状态…'));
    block.append(line);
    return block;
  }
  const wakeup = wakeupLine(status, deps.scheduleBoard.items);
  let text = wakeup.text;
  if (status.next_occurrence) text += ` · 下次执行 ${formatDateTime(status.next_occurrence)}`;
  const doctorProblem = deps.scheduleBoard.doctor?.healthy === false;
  if (doctorProblem) text += ' · 检查发现问题';
  line.classList.add(`tone-${doctorProblem ? 'warn' : wakeup.tone}`);
  line.append(el('span', 'schedule-wakeup-text', text));
  const check = el('button', 'button ghost small', '检查');
  check.type = 'button';
  check.disabled = deps.scheduleBoard.doctorPending;
  if (check.disabled) check.title = '正在检查后台调度';
  check.addEventListener('click', checkScheduleWakeup);
  line.append(check);
  if (wakeup.actionable && !wakeup.enabled) {
    const enable = el('button', 'button secondary small', '启用');
    enable.type = 'button';
    enable.disabled = deps.scheduleBoard.busy;
    if (enable.disabled) enable.title = scheduleBusyTitle();
    enable.addEventListener('click', async () => {
      const ok = await confirmWakeupChange(false);
      if (ok) runScheduleAction(() => manageSchedule({ action: 'wakeup_enable' }, 'wakeup_enable'));
    });
    line.append(enable);
  }
  const canExpand = wakeup.enabled || Boolean(status.last_os_wake) || Boolean(deps.scheduleBoard.doctor) || Boolean(status.wakeup?.detail);
  if (canExpand) {
    const toggle = el('button', 'button ghost small', deps.scheduleBoard.wakeupOpen ? '收起' : '详情');
    toggle.type = 'button';
    toggle.setAttribute('aria-expanded', String(deps.scheduleBoard.wakeupOpen));
    toggle.addEventListener('click', () => {
      deps.scheduleBoard.wakeupOpen = !deps.scheduleBoard.wakeupOpen;
      paintSchedules();
    });
    line.append(toggle);
  }
  block.append(line);
  if (canExpand && deps.scheduleBoard.wakeupOpen) block.append(renderWakeupExtra(status, wakeup));
  return block;
}

function renderWakeupExtra(status, wakeup) {
  const extra = el('div', 'schedule-wakeup-extra');
  if (wakeup.enabled) {
    const disable = el('button', 'button ghost small', '关闭后台唤醒');
    disable.type = 'button';
    disable.disabled = deps.scheduleBoard.busy;
    if (disable.disabled) disable.title = scheduleBusyTitle();
    disable.addEventListener('click', async () => {
      const ok = await confirmWakeupChange(true);
      if (ok) runScheduleAction(() => manageSchedule({ action: 'wakeup_disable' }, 'wakeup_disable'));
    });
    extra.append(disable);
  }
  if (status.wakeup?.detail) extra.append(el('div', 'schedule-muted', String(status.wakeup.detail)));
  if (status.last_os_wake) {
    const wake = status.last_os_wake;
    extra.append(el('div', 'schedule-line', `最近系统唤醒：${formatDateTime(wake.started_at)} · 触发 ${wake.claimed} / 成功 ${wake.succeeded} / 失败 ${wake.failed} / 未知 ${wake.unknown} / 跳过 ${wake.skipped} / 错过 ${wake.missed}`));
    if (wake.error) extra.append(el('div', 'schedule-error-text', `上次唤醒错误：${wake.error}`));
  }
  if (deps.scheduleBoard.doctor) {
    const doctor = el('div', 'schedule-doctor');
    doctor.append(el('div', 'schedule-doctor-head', deps.scheduleBoard.doctor.healthy ? '后台调度检查：正常' : '后台调度检查：发现问题'));
    for (const check of deps.scheduleBoard.doctor.checks) {
      const row = el('div', 'schedule-doctor-row');
      row.append(
        el('span', `schedule-chip tone-${check.severity === 'fail' ? 'danger' : check.severity === 'warn' ? 'warn' : 'ok'}`, severityLabel(check.severity)),
        el('span', 'schedule-doctor-name', doctorCheckLabel(check.name)),
        el('span', 'schedule-muted', check.detail),
      );
      doctor.append(row);
    }
    extra.append(doctor);
  }
  return extra;
}

function renderScheduleRow(item) {
  const wrap = el('div', 'schedule-row-wrap');
  if (deps.scheduleBoard.selected === item.id) wrap.dataset.selected = 'true';
  const row = el('button', 'schedule-row');
  row.type = 'button';
  row.setAttribute('aria-selected', String(deps.scheduleBoard.selected === item.id));
  const mark = el('span', 'entry-row-icon');
  mark.append(iconNode(scheduleIconName(item), { size: 16 }));
  const main = el('span', 'schedule-row-main');
  const owner = item.action?.kind === 'bot' && deps.botNav.bots().find(b => b.id === item.action.bot_id);
  const meta = item.rule ? (item.rule.trigger.kind === 'event' ? deps.botText('事件触发', 'Event') : deps.botText('定时执行', 'Scheduled')) : scheduleListMeta(item);
  main.append(el('span', 'entry-row-title', item.name), el('span', 'entry-row-desc', owner ? deps.botNav.entryName(owner) + ' · ' + meta : meta));
  // Status chips are a trailing column centered on the row's cross axis, not
  // part of the title line. The row action is centered by the wrapper, so the
  // chips, the enabled state and the action share one horizontal centerline.
  const badges = el('span', 'schedule-row-badges');
  if (item.rule) {
    const label = item.needs_attention ? deps.botText('需要处理', 'Needs you') : item.running ? deps.botText('运行中', 'Running')
      : item.enabled && item.rule.state !== 'paused' ? deps.botText('已启用', 'Enabled') : deps.botText('已暂停', 'Paused');
    badges.append(scheduleChip(label, item.needs_attention ? 'warn' : 'muted'));
  } else for (const badge of scheduleBadges(item)) badges.append(scheduleChip(badge.label, badge.tone));
  row.append(mark, main, badges);
  row.addEventListener('click', () => item.rule
    ? deps.openPage('bots', { selectedBot: item.action.bot_id, view: 'automations', ruleId: item.rule.id })
    : selectSchedule(item.id));
  if (item.action?.kind === 'bot') {
    badges.append(scheduleChip('Bot', 'muted'));
    wrap.append(row);
    return wrap;
  }
  const more = iconButton('more', '更多操作', { tooltip: '更多操作' });
  more.classList.add('schedule-row-more');
  more.addEventListener('click', event => {
    event.stopPropagation();
    openScheduleMenu(item, more);
  });
  wrap.append(row, more);
  return wrap;
}

function scheduleField(label, value) {
  const row = el('div', 'schedule-field');
  row.append(el('span', 'schedule-field-label', label), el('span', 'schedule-field-value', value ?? '—'));
  return row;
}

function renderScheduleDetail(item) {
  const card = el('aside', 'schedule-detail-pane schedule-detail');
  card.setAttribute('aria-label', item.name);
  const head = el('div', 'schedule-detail-head');
  const back = el('button', 'button ghost small schedule-detail-back', '返回');
  back.type = 'button';
  back.addEventListener('click', closeScheduleDetail);
  const title = el('div', 'schedule-detail-title');
  title.append(el('h2', undefined, item.name));
  const badges = el('div', 'schedule-detail-badges');
  for (const badge of scheduleBadges(item)) badges.append(scheduleChip(badge.label, badge.tone));
  title.append(badges);
  const close = iconButton('close', '关闭详情', { tooltip: '关闭详情', onClick: closeScheduleDetail });
  head.append(back, title, close);
  card.append(head);

  const actions = el('div', 'schedule-actions');
  const actionButton = (label, onClick) => {
    const button = el('button', 'button secondary small', label);
    button.type = 'button';
    button.disabled = deps.scheduleBoard.busy;
    if (button.disabled) button.title = scheduleBusyTitle();
    button.addEventListener('click', onClick);
    actions.append(button);
    return button;
  };
  if (item.action?.kind === 'bot') {
    actionButton('在 Bots 中管理', () => deps.openPage('bots', {
      selectedBot: item.action.bot_id, view: 'automations', ruleId: item.action.automation_id,
    }));
    card.append(actions, scheduleField('管理方式', 'Bot 自动化（只读）'),
      scheduleField('执行周期', triggerLabel(item.trigger)),
      scheduleField('下次执行', formatDateTime(item.next_run_at)));
    return card;
  }
  actionButton('编辑', () => openScheduleEditor(item));
  const run = actionButton(isNotify(item) ? '立即提醒' : '立即运行', () => requestScheduleRun(item));
  if (!run.disabled) {
    run.title = isNotify(item)
      ? '再发送一次这条提醒，不改变下次计划时间'
      : '立即运行不会授予永久无人值守权限';
  }
  actionButton(item.enabled ? '暂停' : '恢复', () => toggleScheduleEnabled(item));
  if (isNotify(item)) actionButton('发送测试通知', () => requestTestNotification(item));
  const more = iconButton('more', '更多操作', { tooltip: '更多操作' });
  more.disabled = false;
  more.addEventListener('click', () => openScheduleMenu(item, more, { primary: false }));
  actions.append(more);
  card.append(actions);

  const facts = el('section', 'schedule-section');
  facts.append(el('h3', undefined, '计划'));
  const factGrid = el('div', 'schedule-fields');
  const lastAt = item.last_run?.finished_at || item.last_run?.started_at || null;
  factGrid.append(
    scheduleField('执行类型', actionKindLabel(item.action)),
    scheduleField('执行周期', triggerLabel(item.trigger)),
    scheduleField('下次执行', formatDateTime(item.next_run_at)),
    scheduleField('上次执行', formatDateTime(lastAt)),
  );
  facts.append(factGrid);
  card.append(facts);

  const attention = attentionLabel(item);
  if (attention && item.grant?.required === false) card.append(el('div', 'schedule-attention', attention));
  else if (attention && !item.grant?.requires_regrant) card.append(el('div', 'schedule-attention', attention));
  if (isNotify(item)) card.append(renderReminderSection(item));
  else if (isEmail(item)) card.append(renderEmailSection(item));
  if (isNotify(item)) {
    card.append(renderScheduleRuns());
    return card;
  }
  if (isEmail(item) && item.email?.needs_account) {
    card.append(renderScheduleRuns());
    return card;
  }
  card.append(renderScheduleGrant(item));

  const work = el('section', 'schedule-section');
  work.append(el('h3', undefined, '执行动作'));
  const workGrid = el('div', 'schedule-fields');
  workGrid.append(
    scheduleField('工作目录', item.workspace),
    scheduleField('模型', item.model || '会话默认'),
    scheduleField('权限模式', modeLabel(item.mode)),
  );
  work.append(workGrid, renderScheduleActionBody(item));
  if (item.session_id) {
    const jump = el('button', 'button ghost small', '打开关联会话');
    jump.type = 'button';
    jump.addEventListener('click', () => openScheduleSession(item.session_id));
    work.append(jump);
  }
  card.append(work);

  const advanced = el('details', 'schedule-advanced schedule-section');
  advanced.append(el('summary', undefined, '更多设置'));
  const advancedGrid = el('div', 'schedule-fields');
  advancedGrid.append(
    scheduleField('时区', item.timezone ?? '本机时区'),
    scheduleField('会话策略', policyLabel(item.session_policy)),
    scheduleField('重叠策略', overlapLabel(item.overlap)),
    scheduleField('错过策略', misfireLabel(item.misfire)),
    scheduleField('错过宽限', `${item.misfire_grace_secs ?? 0} 秒`),
    scheduleField('超时', `${item.timeout_secs} 秒`),
  );
  advanced.append(advancedGrid);
  card.append(advanced);
  card.append(renderScheduleRuns());
  return card;
}

function renderScheduleActionBody(item) {
  const body = actionBody(item.action);
  const preview = boundedPreview(body);
  const open = deps.scheduleBoard.revealActionId === item.id;
  const wrap = el('div', 'schedule-action');
  const label = item.action?.kind === 'agent' ? '任务内容'
    : item.action?.kind === 'native' ? '操作内容'
      : item.action?.kind === 'email' ? '邮件正文'
        : '命令';
  wrap.append(el('div', 'schedule-field-label', label));
  const text = el('pre', 'schedule-action-body');
  text.textContent = body ? (open || !preview.truncated ? body : preview.text) : '—';
  wrap.append(text);
  if (preview.truncated) {
    const toggle = el('button', 'button ghost small', open ? '收起' : '查看完整内容');
    toggle.type = 'button';
    toggle.addEventListener('click', () => {
      deps.scheduleBoard.revealActionId = open ? null : item.id;
      paintSchedules();
    });
    wrap.append(toggle);
  }
  return wrap;
}

function renderReminderSection(item) {
  const box = el('section', 'schedule-reminder schedule-section');
  box.append(el('h3', undefined, '系统提醒'));
  const grid = el('div', 'schedule-fields');
  const note = item.notification ?? {};
  grid.append(
    scheduleField('提醒内容', actionBody(item.action) || '—'),
    scheduleField('通知渠道', notificationChannelLabel(note.channel)),
    scheduleField('系统通知权限', notificationPermissionLabel(note.permission)),
    scheduleField('投递方式', notificationDeliveryLabel(note.delivery)),
  );
  box.append(grid);
  if (note.detail) box.append(el('div', 'schedule-muted', note.detail));
  if (note.permission === 'denied') {
    box.append(el('div', 'schedule-attention', '系统通知已关闭。请在系统设置中允许 CodeLeveler 的通知，然后点「请求通知权限」或「发送测试通知」。'));
  } else if (note.permission === 'not_determined') {
    box.append(el('div', 'schedule-muted', '系统尚未决定是否允许通知。点「请求通知权限」后，按系统提示允许。'));
  }
  const ask = el('button', 'button secondary small', '请求通知权限');
  ask.type = 'button';
  ask.disabled = deps.scheduleBoard.busy;
  ask.addEventListener('click', requestNotificationPermission);
  box.append(ask);
  box.append(el('div', 'schedule-muted', '系统提醒不执行命令，也不需要无人值守授权。是否显示给用户由系统决定，这里只记录系统是否接受。'));
  return box;
}

function renderEmailSection(item) {
  const email = item.email;
  const box = el('section', 'schedule-email schedule-section');
  box.append(el('h3', undefined, '定时邮件'));
  const grid = el('div', 'schedule-fields');
  grid.append(
    scheduleField('发件账号', email.from || '未选择'),
    scheduleField('收件人', email.to),
    scheduleField('主题', String(email.subject ?? '').trim() || '（无主题）'),
    scheduleField('邮件服务', email.provider || '—'),
    scheduleField('已发送记录', emailSentLabel(email.sent_state)),
    scheduleField('送达状态', emailDeliveryLabel(email.delivery_state)),
  );
  box.append(grid);
  const body = el('div', 'schedule-email-body');
  body.append(el('div', 'schedule-field-label', '正文'));
  const text = el('pre', 'schedule-action-body');
  text.textContent = email.body || '—';
  body.append(text);
  box.append(body);

  if (email.needs_account) {
    box.append(el('div', 'schedule-attention', '这封邮件还没有发件账号。选择本机邮件应用里的账号后，才能授权并安排发送。'));
    const chooser = el('div', 'schedule-email-account');
    // The page repaints on its own poll and when the list refreshes. Keep the
    // preflight result and the chosen account in the board so a repaint does
    // not discard the accounts between "read" and "save".
    let accounts = deps.scheduleBoard.emailAccounts?.id === item.id ? deps.scheduleBoard.emailAccounts : null;
    if (!accounts) {
      accounts = {
        id: item.id, provider: email.provider, accounts: [], selected: '',
        pending: false, error: null,
      };
      deps.scheduleBoard.emailAccounts = accounts;
    }
    const placeholder = accounts.pending
      ? '（正在读取…）'
      : accounts.accounts.length ? '（选择发件账号）' : '（先读取发件账号）';
    const select = scheduleSelect([['', placeholder], ...accounts.accounts.map(account => [account, account])], accounts.selected);
    select.disabled = accounts.pending || accounts.accounts.length === 0;
    select.addEventListener('change', () => {
      accounts.selected = select.value;
      deps.scheduleBoard.emailAccounts = accounts;
      // The page polls every few seconds; do not make the user wait for the
      // next repaint to enable the button for the account they just chose.
      save.disabled = deps.scheduleBoard.busy || accounts.pending || !accounts.selected;
    });
    const load = el('button', 'button secondary small', accounts.pending ? '正在读取…' : '读取发件账号');
    load.type = 'button';
    load.disabled = deps.scheduleBoard.busy || accounts.pending;
    const save = el('button', 'button primary small', '保存并授权');
    save.type = 'button';
    save.disabled = deps.scheduleBoard.busy || accounts.pending || !accounts.selected;
    load.addEventListener('click', () => {
      accounts.pending = true;
      accounts.error = null;
      deps.scheduleBoard.emailAccounts = accounts;
      paintSchedules();
      runScheduleAction(async () => {
        try {
          const response = await preflightEmail({
            from: '',
            to: email.to,
            subject: email.subject,
            body: email.body,
          });
          if (response?.kind !== 'email_preflight') {
            throw new Error(response?.message || '邮件预检没有返回结果');
          }
          accounts.provider = response.provider || accounts.provider;
          accounts.accounts = response.accounts ?? [];
          accounts.error = accounts.accounts.length
            ? null
            : response.problems?.join('；') || response.detail || '没有可用发件账号。';
          deps.scheduleBoard.error = accounts.error;
        } finally {
          accounts.pending = false;
          deps.scheduleBoard.emailAccounts = accounts;
          paintSchedules();
        }
      });
    });
    save.addEventListener('click', () => {
      const from = accounts.selected;
      if (!from) return;
      const provider = accounts.provider;
      runScheduleAction(async () => {
        await manageSchedule(
          { action: 'email_authorize', id: item.id, from, provider },
          'grant',
        );
        deps.scheduleBoard.emailAccounts = null;
      });
    });
    chooser.append(select, load, save);
    box.append(chooser);
  }
  box.append(el('div', 'schedule-muted', '邮件应用接受请求不等于收件人已收到。这里只记录应用返回的已发送记录；没有证据时不会显示为已送达。'));
  return box;
}

function emailSentLabel(state) {
  return {
    confirmed_in_sent_mailbox: '已在“已发送”中找到匹配记录',
    not_found_in_scan: '已发送记录里没有找到（不代表未发出）',
    submitted: '邮件应用已接受，未核对已发送记录',
    not_applicable: '—',
    unknown: '未知',
  }[state] ?? '—';
}

function emailDeliveryLabel(state) {
  return {
    not_verifiable: '无法验证最终送达',
    not_applicable: '—',
  }[state] ?? '—';
}

function renderScheduleGrant(item) {
  const box = el('section', 'schedule-grant schedule-section');
  if (item.grant?.required === false) {
    box.append(el('h3', undefined, '无人值守授权'));
    box.append(el('div', 'schedule-muted', '系统提醒不需要无人值守授权。'));
    return box;
  }
  if (item.grant.granted && !item.grant.requires_regrant) {
    box.append(el('h3', undefined, '无人值守授权'));
    const line = `已授权无人值守（${item.grant.external_side_effects ? '含外部副作用' : '不含外部副作用'}）${item.grant.granted_at ? ` · ${formatDateTime(item.grant.granted_at)}` : ''}`;
    box.append(el('div', 'schedule-muted', line));
    const revoke = el('button', 'button ghost small', '撤销授权');
    revoke.type = 'button';
    revoke.disabled = deps.scheduleBoard.busy;
    if (revoke.disabled) revoke.title = scheduleBusyTitle();
    revoke.addEventListener('click', () => runScheduleAction(() => manageSchedule({ action: 'revoke_grant', id: item.id }, 'revoke_grant')));
    box.append(revoke);
    return box;
  }
  box.append(el('h3', undefined, '无人值守执行需要授权'));
  if (item.grant.granted && item.grant.requires_regrant) {
    box.append(el('div', 'schedule-muted', '无人值守授权已失效，需要重新授权。修改任务目标、动作、模型、工作目录、时区或执行频率后，原授权不再适用。'));
  } else {
    box.append(el('div', 'schedule-muted', '尚未授权无人值守执行。到点运行前需要在这里授权。立即运行不会授予永久无人值守权限。'));
  }
  const requiresExternal = item.action_kind === 'shell' || item.action_kind === 'agent'
    || item.action_kind === 'email'
    || item.action?.kind === 'shell' || item.action?.kind === 'agent' || item.action?.kind === 'email';
  const grant = el('button', 'button secondary small', '授权无人值守');
  grant.type = 'button';
  grant.disabled = deps.scheduleBoard.busy;
  if (grant.disabled) grant.title = scheduleBusyTitle();
  if (requiresExternal) {
    box.append(el('div', 'schedule-muted', '这条任务会执行命令或 Agent，授权时包含外部副作用。按钮可以直接授权，不必先勾选其它选项。'));
    grant.addEventListener('click', () => authorizeSchedule(item, { allowExternal: true }));
    box.append(grant);
  } else {
    const label = el('label', 'schedule-check');
    const external = el('input');
    external.type = 'checkbox';
    label.append(external, document.createTextNode('允许外部副作用（例如发送消息、访问网络）'));
    grant.addEventListener('click', () => authorizeSchedule(item, { allowExternal: external.checked }));
    box.append(label, grant);
  }
  return box;
}

function scheduleDuration(run) {
  if (!run.started_at || !run.finished_at) return null;
  const ms = new Date(run.finished_at).getTime() - new Date(run.started_at).getTime();
  if (!Number.isFinite(ms) || ms < 0) return null;
  if (ms < 1000) return `${ms} 毫秒`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} 秒`;
  return `${Math.round(ms / 60_000)} 分钟`;
}

function renderScheduleRuns() {
  const box = el('div', 'schedule-runs');
  box.append(el('h3', undefined, '运行记录'));
  if (!deps.scheduleBoard.runsLoaded) {
    box.append(el('div', 'schedule-muted', '正在读取运行记录…'));
    return box;
  }
  if (!deps.scheduleBoard.runs.length) {
    box.append(el('div', 'schedule-muted', '暂无运行记录。'));
    return box;
  }
  for (const run of deps.scheduleBoard.runs) {
    const row = el('div', 'schedule-run');
    const state = runState(run.state);
    const head = el('div', 'schedule-run-head');
    head.append(scheduleChip(state.label, state.tone), el('span', 'schedule-run-time', formatDateTime(run.scheduled_for)));
    const duration = scheduleDuration(run);
    if (duration) head.append(el('span', 'schedule-muted', duration));
    row.append(head, el('div', 'schedule-run-usage', runUsage(run)));
    if (run.exit_code !== undefined && run.exit_code !== null) row.append(el('div', 'schedule-muted', `退出码 ${run.exit_code}`));
    if (run.error) row.append(el('div', 'schedule-error-text', run.error));
    if (run.session_id) {
      const jump = el('button', 'button ghost small', '打开会话');
      jump.type = 'button';
      jump.addEventListener('click', () => openScheduleSession(run.session_id));
      row.append(jump);
    }
    box.append(row);
  }
  return box;
}

async function openScheduleSession(sessionId) {
  let task = deps.tasks.find(candidate => candidate.id === sessionId);
  if (!task) {
    await deps.refreshTasks();
    task = deps.tasks.find(candidate => candidate.id === sessionId);
  }
  if (!task) {
    toast('这个会话不在当前任务列表中', { tone: 'warning' });
    return;
  }
  await deps.action(() => deps.openTask(task));
}

/* ------------------------------------------------------- schedule editor */

function scheduleInput(type, value) {
  const input = el('input', 'schedule-input');
  input.type = type;
  if (value !== undefined && value !== null) input.value = String(value);
  return input;
}

function scheduleTextarea(value, placeholder) {
  const area = el('textarea', 'schedule-input schedule-textarea');
  area.rows = 3;
  area.value = value ?? '';
  if (placeholder) area.placeholder = placeholder;
  return area;
}

function scheduleSelect(options, value) {
  const select = el('select', 'schedule-input');
  for (const [key, label] of options) {
    const option = el('option', undefined, label);
    option.value = key;
    select.append(option);
  }
  select.value = value;
  return select;
}

function scheduleEditorRow(label, control, hint) {
  const row = el('label', 'schedule-editor-row');
  row.append(el('span', 'schedule-editor-label', label));
  const body = el('span', 'schedule-editor-control');
  body.append(control);
  if (hint) body.append(el('small', 'schedule-muted', hint));
  row.append(body);
  return row;
}

function parseWeekdays(raw) {
  const selected = new Set();
  for (const part of String(raw ?? '').split(',')) {
    const [start, end] = part.trim().toLowerCase().split('-');
    const from = SCHEDULE_WEEKDAYS.findIndex(([code]) => code === start);
    const to = end ? SCHEDULE_WEEKDAYS.findIndex(([code]) => code === end) : from;
    if (from < 0 || to < 0) continue;
    for (let at = from; at <= to; at += 1) selected.add(SCHEDULE_WEEKDAYS[at][0]);
  }
  return selected;
}

function openScheduleEditor(source = null) {
  const editing = Boolean(source);
  const trigger = source?.trigger ?? null;
  const declared = source?.action ?? { kind: 'agent', goal: '' };
  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone || '';

  const dialog = el('dialog', 'modal schedule-editor');
  const form = el('form', 'modal-card schedule-editor-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, editing ? '编辑定时任务' : '新建定时任务'));
  const body = el('div', 'schedule-editor-body');

  const name = scheduleInput('text', source?.name ?? '');
  name.maxLength = 200;
  name.placeholder = '例如：每日提交摘要';
  body.append(scheduleEditorRow('名称', name));

  const workspace = scheduleInput('text', source?.workspace ?? deps.current?.session.repository ?? '');
  workspace.placeholder = '/path/to/project';
  body.append(scheduleEditorRow('工作目录', workspace, '由该目录所属的运行时执行任务。'));

  const actionKind = scheduleSelect(
    [['notify', '系统提醒'], ['email', '定时邮件'], ['agent', 'Agent 任务'], ['shell', 'Shell 命令'], ['native', '原生操作']],
    declared.kind ?? 'agent',
  );
  body.append(scheduleEditorRow('动作类型', actionKind));

  const notifyBody = scheduleTextarea(declared.kind === 'notify' ? (declared.body ?? '') : '', '通知正文，可以留空');
  const agentGoal = scheduleTextarea(declared.kind === 'agent' ? declared.goal : '', '描述这次运行要完成的目标');
  const shellCommand = scheduleTextarea(declared.kind === 'shell' ? declared.command : '', '例如：npm test');
  const nativeAction = scheduleInput('text', declared.kind === 'native' ? declared.action : '');
  nativeAction.placeholder = '例如：open-url';
  const nativeInput = scheduleTextarea(declared.kind === 'native' ? declared.input : '{}', 'JSON 对象，留空表示 {}');
  const declaredEmail = declared.kind === 'email' ? declared : null;
  const emailFrom = scheduleSelect(
    declaredEmail?.from ? [[declaredEmail.from, declaredEmail.from]] : [['', '（选择发件账号）']],
    declaredEmail?.from ?? '',
  );
  const emailTo = scheduleInput('text', declaredEmail?.to ?? '');
  emailTo.placeholder = 'recipient@example.com';
  const emailSubject = scheduleInput('text', declaredEmail?.subject ?? '');
  emailSubject.placeholder = '可以留空；留空表示无主题';
  const emailBody = scheduleTextarea(declaredEmail?.body ?? '', '邮件正文');
  const emailStatus = el('div', 'schedule-muted', '定时邮件使用本机邮件应用发送。创建前会读取可用发件账号。');
  let emailProvider = declaredEmail?.provider ?? '';
  let emailAccountsLoaded = false;
  const refreshEmailAccounts = async () => {
    const response = await preflightEmail({
      from: emailFrom.value,
      to: emailTo.value.trim(),
      subject: emailSubject.value,
      body: emailBody.value,
    });
    if (response?.kind !== 'email_preflight') {
      emailStatus.textContent = response?.message ?? '邮件预检没有返回结果。';
      return;
    }
    emailProvider = response.provider || emailProvider;
    const selected = emailFrom.value;
    emailFrom.textContent = '';
    const placeholder = el('option', undefined, response.accounts.length ? '（选择发件账号）' : '（没有可用账号）');
    placeholder.value = '';
    emailFrom.append(placeholder);
    for (const account of response.accounts) {
      const option = el('option', undefined, account);
      option.value = account;
      emailFrom.append(option);
    }
    emailFrom.value = response.accounts.includes(selected) ? selected : (response.accounts.length === 1 ? response.accounts[0] : '');
    if (!response.accounts.length) {
      emailFrom.value = '';
    }
    emailAccountsLoaded = response.accounts.length > 0;
    const state = response.ready ? '可以安排' : '还不能安排';
    const problems = response.problems?.length ? ` · ${response.problems.join(' · ')}` : '';
    emailStatus.textContent = `${state} · ${response.provider_name || response.provider} · ${response.state}${problems}`;
  };
  const emailGroup = (() => {
    const group = el('div', 'schedule-editor-group');
    group.append(
      scheduleEditorRow('发件账号', emailFrom, '用本机邮件应用里已配置的账号发送；不会读取密码。'),
      scheduleEditorRow('收件人', emailTo, '一个纯邮箱地址。'),
      scheduleEditorRow('主题', emailSubject, '留空表示无主题，不会替你编造主题。'),
      scheduleEditorRow('正文', emailBody),
      emailStatus,
      el('div', 'schedule-muted', '创建即授权这一次定时发送。授权只覆盖这封邮件的发件账号、收件人、主题和正文；到期不会再弹出在线审批。'),
    );
    return group;
  })();
  const actionGroups = {
    notify: scheduleEditorRow('提醒内容', notifyBody, '标题使用上面的名称。系统提醒不执行命令，也不需要无人值守授权。'),
    email: emailGroup,
    agent: scheduleEditorRow('任务目标', agentGoal),
    shell: scheduleEditorRow('命令', shellCommand),
    native: (() => {
      const group = el('div', 'schedule-editor-group');
      group.append(scheduleEditorRow('操作名', nativeAction), scheduleEditorRow('参数 JSON', nativeInput));
      return group;
    })(),
  };
  const actionDetail = el('div', 'schedule-editor-groups');
  actionDetail.append(actionGroups.notify, actionGroups.email, actionGroups.agent, actionGroups.shell, actionGroups.native);
  body.append(actionDetail);
  let grantBox = null;
  const showAction = kind => {
    for (const [key, node] of Object.entries(actionGroups)) node.hidden = key !== kind;
    if (grantBox) grantBox.hidden = kind === 'notify';
    if (kind === 'email' && !emailAccountsLoaded) refreshEmailAccounts();
  };
  actionKind.addEventListener('change', () => showAction(actionKind.value));
  showAction(declared.kind ?? 'agent');

  const triggerKind = scheduleSelect(
    [['once', '一次'], ['daily', '每天'], ['weekly', '每周'], ['every', '固定间隔'], ['cron', 'Cron 表达式']],
    trigger?.kind ?? 'daily',
  );
  body.append(scheduleEditorRow('规则类型', triggerKind));

  const onceAt = scheduleInput('datetime-local', localInputValue(trigger?.kind === 'once' ? trigger.at : null));
  onceAt.step = '1';
  const dailyTime = scheduleInput('time', trigger?.kind === 'daily' ? trigger.time : '09:00');
  const weeklyTime = scheduleInput('time', trigger?.kind === 'weekly' ? trigger.time : '09:00');
  const weekdayState = parseWeekdays(trigger?.kind === 'weekly' ? trigger.weekdays : 'mon');
  const weekdayBox = el('div', 'schedule-weekdays');
  const weekdayInputs = SCHEDULE_WEEKDAYS.map(([code, label]) => {
    const wrap = el('label', 'schedule-weekday');
    const input = el('input');
    input.type = 'checkbox';
    input.value = code;
    input.checked = weekdayState.has(code);
    wrap.append(input, document.createTextNode(label));
    weekdayBox.append(wrap);
    return input;
  });
  const everyValue = scheduleInput('number', trigger?.kind === 'every'
    ? String(trigger.every_secs % 3600 === 0 ? trigger.every_secs / 3600 : trigger.every_secs % 60 === 0 ? trigger.every_secs / 60 : trigger.every_secs)
    : '1');
  everyValue.min = '1';
  everyValue.step = '1';
  const everyUnit = scheduleSelect(
    [['1', '秒'], ['60', '分钟'], ['3600', '小时']],
    trigger?.kind === 'every' ? (trigger.every_secs % 3600 === 0 ? '3600' : trigger.every_secs % 60 === 0 ? '60' : '1') : '3600',
  );
  const everyRow = el('div', 'schedule-every');
  everyRow.append(everyValue, everyUnit);
  const cronExpression = scheduleInput('text', trigger?.kind === 'cron' ? trigger.expression : '');
  cronExpression.placeholder = '0 9 * * mon-fri';
  const timezone = scheduleInput('text', source?.timezone ?? trigger?.timezone ?? localZone);
  timezone.placeholder = 'Asia/Shanghai';

  const triggerGroups = {
    once: scheduleEditorRow('运行时间', onceAt),
    daily: scheduleEditorRow('每天时间', dailyTime),
    weekly: (() => {
      const group = el('div', 'schedule-editor-group');
      const weekdaysRow = el('div', 'schedule-editor-row');
      weekdaysRow.append(el('span', 'schedule-editor-label', '星期'), weekdayBox);
      group.append(weekdaysRow, scheduleEditorRow('时间', weeklyTime));
      return group;
    })(),
    every: scheduleEditorRow('间隔', everyRow),
    cron: scheduleEditorRow('表达式', cronExpression, '五段 cron：分 时 日 月 周。'),
  };
  const timezoneRow = scheduleEditorRow('IANA 时区', timezone, '例如 Asia/Shanghai；留空使用本机时区。');
  const triggerDetail = el('div', 'schedule-editor-groups');
  triggerDetail.append(triggerGroups.once, triggerGroups.daily, triggerGroups.weekly, triggerGroups.every, triggerGroups.cron, timezoneRow);
  body.append(triggerDetail);
  const showTrigger = kind => {
    for (const [key, node] of Object.entries(triggerGroups)) node.hidden = key !== kind;
    timezoneRow.hidden = !['daily', 'weekly', 'cron'].includes(kind);
  };
  triggerKind.addEventListener('change', () => showTrigger(triggerKind.value));
  showTrigger(trigger?.kind ?? 'daily');

  const advanced = el('details', 'schedule-advanced');
  advanced.append(el('summary', undefined, '高级设置'));
  const advancedBody = el('div', 'schedule-editor-grid');
  const mode = scheduleSelect(
    [['assisted', '替我审批'], ['request_approval', '请求批准'], ['full_access', '完全访问']],
    source?.mode ?? 'assisted',
  );
  const model = scheduleInput('text', source?.model ?? '');
  model.placeholder = 'provider/model';
  const sessionPolicy = scheduleSelect([['continue', '继续同一会话'], ['fresh', '每次新会话']], source?.session_policy ?? 'continue');
  const overlap = scheduleSelect(
    [['skip-if-running', '跳过重叠运行'], ['queue-one', '排队一次'], ['allow-concurrent', '允许并发']],
    source?.overlap ?? 'skip-if-running',
  );
  const misfire = scheduleSelect([['skip', '跳过'], ['run-once', '补跑一次']], source?.misfire ?? 'skip');
  const timeout = scheduleInput('number', String(source?.timeout_secs ?? 600));
  timeout.min = '1';
  timeout.step = '1';
  advancedBody.append(
    scheduleEditorRow('权限模式', mode),
    scheduleEditorRow('模型', model, '留空使用会话默认模型。'),
    scheduleEditorRow('会话策略', sessionPolicy),
    scheduleEditorRow('重叠策略', overlap),
    scheduleEditorRow('错过策略', misfire),
    scheduleEditorRow('超时（秒）', timeout),
  );
  advanced.append(advancedBody);
  body.append(advanced);

  let grantCheckbox = null;
  let externalCheckbox = null;
  if (!editing) {
    grantBox = el('div', 'schedule-editor-grant');
    const grantLabel = el('label', 'schedule-check');
    grantCheckbox = el('input');
    grantCheckbox.type = 'checkbox';
    grantLabel.append(grantCheckbox, document.createTextNode('允许无人值守执行（后续计划运行不再逐次询问）'));
    const externalLabel = el('label', 'schedule-check');
    externalCheckbox = el('input');
    externalCheckbox.type = 'checkbox';
    externalCheckbox.disabled = true;
    externalLabel.append(externalCheckbox, document.createTextNode('同时允许外部副作用（发送消息、访问网络等）'));
    grantCheckbox.addEventListener('change', () => {
      externalCheckbox.disabled = !grantCheckbox.checked;
      if (!grantCheckbox.checked) externalCheckbox.checked = false;
    });
    grantBox.append(
      grantLabel,
      externalLabel,
      el('small', 'schedule-muted', '授权只覆盖这一条定义的动作、工作目录、时区和执行频率；扩大范围后，运行时会要求重新授权。'),
    );
    body.append(grantBox);
    showAction(actionKind.value);
  }

  const errorNode = el('div', 'schedule-error-text');
  errorNode.setAttribute('role', 'alert');
  const footer = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  const submit = el('button', 'button primary', editing ? '保存' : '创建');
  submit.type = 'submit';
  footer.append(cancel, submit);

  const buildAction = () => {
    if (actionKind.value === 'notify') {
      return { kind: 'notify', title: name.value.trim(), body: notifyBody.value.trim() };
    }
    if (actionKind.value === 'email') {
      if (!emailTo.value.trim()) throw new Error('请填写收件人');
      if (!emailFrom.value) throw new Error('请选择发件账号');
      if (!emailProvider) throw new Error('邮件预检没有返回可用邮件服务');
      return {
        kind: 'email',
        from: emailFrom.value,
        provider: emailProvider,
        to: emailTo.value.trim(),
        subject: emailSubject.value,
        body: emailBody.value,
      };
    }
    if (actionKind.value === 'agent') {
      if (!agentGoal.value.trim()) throw new Error('请填写任务目标');
      return { kind: 'agent', goal: agentGoal.value.trim() };
    }
    if (actionKind.value === 'shell') {
      if (!shellCommand.value.trim()) throw new Error('请填写命令');
      return { kind: 'shell', command: shellCommand.value };
    }
    if (!nativeAction.value.trim()) throw new Error('请填写原生操作名');
    return { kind: 'native', action: nativeAction.value.trim(), input: nativeInput.value.trim() || '{}' };
  };

  const buildTrigger = () => {
    const zone = timezone.value.trim() ? { timezone: timezone.value.trim() } : {};
    if (triggerKind.value === 'once') {
      const date = new Date(onceAt.value);
      if (Number.isNaN(date.getTime())) throw new Error('请选择一次运行的时间');
      return { kind: 'once', at: date.toISOString() };
    }
    if (triggerKind.value === 'daily') {
      if (!dailyTime.value) throw new Error('请选择每天运行的时间');
      return { kind: 'daily', time: dailyTime.value, ...zone };
    }
    if (triggerKind.value === 'weekly') {
      const weekdays = weekdayInputs.filter(input => input.checked).map(input => input.value);
      if (!weekdays.length) throw new Error('请至少选择一个星期');
      if (!weeklyTime.value) throw new Error('请选择每周运行的时间');
      return { kind: 'weekly', weekdays: weekdays.join(','), time: weeklyTime.value, ...zone };
    }
    if (triggerKind.value === 'every') {
      const value = Number(everyValue.value);
      const secs = value * Number(everyUnit.value);
      if (!Number.isSafeInteger(value) || value <= 0 || !Number.isSafeInteger(secs) || secs <= 0) {
        throw new Error('间隔必须是正整数');
      }
      const anchor = trigger?.kind === 'every' ? trigger.anchor : null;
      return anchor ? { kind: 'every', every_secs: secs, anchor } : { kind: 'every', every_secs: secs };
    }
    if (!cronExpression.value.trim()) throw new Error('请填写 cron 表达式');
    return { kind: 'cron', expression: cronExpression.value.trim(), ...zone };
  };

  form.addEventListener('submit', async event => {
    event.preventDefault();
    errorNode.textContent = '';
    submit.disabled = true;
    try {
      const action = buildAction();
      if (action.kind === 'email') {
        const check = await preflightEmail({
          from: action.from,
          to: action.to,
          subject: action.subject,
          body: action.body,
        });
        if (check?.kind !== 'email_preflight' || check.ready !== true) {
          const problems = check?.problems?.join('；') || check?.message || '邮件预检未通过';
          throw new Error(problems);
        }
        action.provider = check.provider;
      }
      const rule = buildTrigger();
      if (!name.value.trim()) throw new Error('请填写名称');
      if (!workspace.value.trim()) throw new Error('请填写工作目录');
      let timeoutSecs = null;
      if (timeout.value.trim()) {
        timeoutSecs = Number(timeout.value);
        if (!Number.isSafeInteger(timeoutSecs) || timeoutSecs <= 0) throw new Error('超时必须是正整数秒');
      }
      const common = {
        name: name.value.trim(),
        workspace: workspace.value.trim(),
        action,
        trigger: rule,
        session_policy: sessionPolicy.value,
        overlap: overlap.value,
        mode: mode.value,
        misfire: misfire.value,
      };
      if (timeoutSecs !== null) common.timeout_secs = timeoutSecs;
      if (editing) {
        const patch = { ...common, model: model.value.trim() };
        await manageSchedule({ action: 'update', id: source.id, expected_revision: source.revision, patch }, 'update');
      } else {
        const notify = action.kind === 'notify';
        const email = action.kind === 'email';
        const grantUnattended = !notify && (email || Boolean(grantCheckbox?.checked));
        const allowExternal = !notify && (email || Boolean(externalCheckbox?.checked));
        if (grantUnattended && (action.kind === 'shell' || action.kind === 'agent') && !allowExternal) {
          throw new Error('Shell 和 Agent 任务可能访问工作目录之外，授权时必须勾选外部副作用');
        }
        const draft = {
          ...common,
          grant_unattended: grantUnattended,
          allow_external_side_effects: allowExternal,
        };
        if (model.value.trim()) draft.model = model.value.trim();
        await manageSchedule({ action: 'create', draft }, 'create');
      }
      dialog.close();
    } catch (error) {
      errorNode.textContent = error.message;
      submit.disabled = false;
    }
  });

  form.append(head, body, errorNode, footer);
  dialog.append(form);
  dialog.addEventListener('keydown', event => trapTab(dialog, event));
  openDialog(dialog, { initialFocus: name, removeOnClose: true });
}
  return {
    emptyScheduleView,
    resetScheduleProjection,
    readBotRules,
    openSchedulesPage,
    stopSchedulePolling,
    consumeScheduleEvent,
    renderAutomationPage,
  };
}