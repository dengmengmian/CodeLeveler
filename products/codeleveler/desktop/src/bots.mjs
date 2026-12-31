/* global document */
// Desktop Bots page. Projection over the trusted-local `ManageBots` command;
// no Bot business state is stored here beyond view selection and form drafts.
import { el, iconNode, toast, trapTab, openDialog, closeDialog, wireTabs, openMenu } from './ui.mjs';
import { createBotTasks, managerTaskRoute } from './bot-tasks.mjs';

import { attentionIndex, botConnectionBlocked } from './bot-sidebar.mjs';
import {
  esc, field, select, botDisplay, createModelCatalog, thinkingStateFor,
  thinkingChoices, thinkingModeValue, thinkingLevelText, isThinkingStrength, applyThinkingChoice,
} from './bot-display.mjs';
import { workspaceLabel } from './presentation.mjs';
import {
  suggestedBotName, createBotInput, createBotDialog, editorHtml, settingsFor,
  configUpdate, managerEditorHtml, managerTabLabel,
} from './bot-editor.mjs';
let language;
const stateLabel = (zh, en) => ((language || ctx.locale()) === 'en' ? en : zh);
// Host-generated first messages can also be truncated into 40-character
// session titles. These labels are presentation only, never dispatch signals.
const runMarker = /^\[automation-run:brun_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-(?:[0-9a-f]{4}-[0-9a-f]{12}\]|$)/;
const attemptMarker = /^\[worker-attempt:bworker_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{2}(?:[0-9a-f]{2}-[0-9a-f]{4}-[0-9a-f]{12}-a\d+\]|$)/;
export function botSessionTitle(text, locale = 'zh') {
  if (runMarker.test(text)) return locale === 'en' ? 'Automation run' : '自动化运行';
  if (attemptMarker.test(text)) return locale === 'en' ? 'Worker task' : 'Worker 任务';
  return text;
}

// Private Worker notices share the UserInput wire kind. Folding is a
// reversible display preference only; a user can paste the same text.
const noticeHeader = '[BOT INTERNAL EVENT] System-generated Bot coordination notice. This is not a user message and is not business completion evidence by itself.';
const noticeFooter = "Review these structured execution facts with task_inspect / worker_inspect / worker_result. A Worker's terminal state is execution fact, not proof the BotTask is done: verify deliverables and acceptance requirements before task_manage complete, and do not repeat work whose current Worker state already records it.";
const eventRow = /^\[bot-event:worker_(terminal|waiting):(bworker_[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}):(?:\2-a\d+|prepare)\] kind=(worker_terminal|worker_waiting_user) task=btask_[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12} worker=\2 attempt=\d+ state=\w+ outcome=[\w-]+ summary=(?:null|"(?:[^"\\]|\\.)*") error=(?:null|"(?:[^"\\]|\\.)*")$/;
export function botNotice(text, botSession) {
  if (!botSession || !text.startsWith(noticeHeader + '\n') || !text.endsWith('\n' + noticeFooter)) return false;
  return text.slice(noticeHeader.length + 1, -noticeFooter.length - 1).split('\n').every(line => {
    const match = eventRow.exec(line);
    return match && match[3] === (match[1] === 'terminal' ? 'worker_terminal' : 'worker_waiting_user');
  });
}

export function botMessageText(text, locale = 'zh') {
  if (!runMarker.test(text) && !attemptMarker.test(text)) return text;
  const body = text.replace(runMarker, '').replace(attemptMarker, '');
  const display = body
    .replace(/^ Proactive Bot automation "(.+)" \(bauto_[\da-f-]+\) triggered by .+\n\n/, locale === 'en' ? 'Automation · $1\n\n' : '自动化 · $1\n\n')
    .replace(/^\nWorker assignment \(attempt \d+\): /, 'Worker · ')
    .replace(/^\nWorker continuation \(attempt (\d+)\) for Worker bworker_[\da-f-]+ in workspace .+:\n\n/, locale === 'en' ? 'Worker · Attempt $1\n\n' : 'Worker · 第 $1 次执行\n\n');
  // A user may be quoting a marker. Require the corresponding generated
  // message header before suppressing any part of the original message.
  if (display === body) return text;
  return display
    .replace(/\n\nWorkspace: [^\n]+\nExecute this assignment directly in the workspace\.[^\n]+$/, '')
    .replace(/\n\nContinue to work within this workspace and your granted permissions\.[^\n]+$/, '')
    .replace(/\n\nExecute autonomously within your configured permissions and workspace\.[^\n]+$/, '');
}

const RUN_STATE = {
  queued: ['排队中', 'Queued', 'muted'], paused: ['等待恢复', 'Paused', 'muted'], running: ['运行中', 'Running', 'run'],
  waiting_approval: ['等待审批', 'Waiting for approval', 'warn'], waiting_clarification: ['等待澄清', 'Waiting for clarification', 'warn'],
  waiting_workers: ['等待 Worker', 'Waiting for Workers', 'run'], completed: ['已完成', 'Completed', 'ok'], failed: ['失败', 'Failed', 'danger'],
  cancelled: ['已取消', 'Cancelled', 'muted'], interrupted: ['已中断', 'Interrupted', 'warn'], unknown: ['结果未知', 'Unknown', 'warn'],
};
let ctx = null;
let host = null;
let catalog = null;
let state = {};
let generation = 0;
let snapshot = 0;
let unsubscribe;
let refreshTimer;
let taskBoard;
let taskBoardTab;
let taskBoardHost;
let taskBoardLists;
let taskBoardFresh = false;
let subscription = Promise.resolve();
// Keep the command identity only for an unresolved transport outcome.
const uncertain = new Map();
let fingerprint = '';
let managerDialog = null;
let managerReturnFocus = null;
let managerOpened = false;
let closeManagerDialog = () => {};

const MANAGER_TABS = [
  ['basics', 'bot'], ['model', 'shield'], ['identity', 'edit'],
  ['tasks', 'list'], ['automations', 'automation'], ['history', 'history'],
];
const managerTab = () => state.view === 'settings' ? (state.settingsTab || 'basics') : state.view;
const managerDirty = () => !!(state.configDirty || state.soulDirty);
const MANAGER_EDITOR_TABS = ['basics', 'model', 'identity'];
function managerRoute(route = {}) {
  const requested = route.tab || route.view;
  if (MANAGER_EDITOR_TABS.includes(requested)) {
    return { ...route, view: 'settings', settingsTab: requested };
  }
  if (requested === 'settings' || requested == null) {
    return { ...route, view: 'settings', settingsTab: route.settingsTab || 'basics' };
  }
  return { ...route, view: requested };
}

const ui = (zh, en) => stateLabel(zh, en);
const { badge, fmtTime, permLabel, confirm: confirmDialog } = botDisplay(ui);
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
const runBadge = r => budgetStop(r) ? `<span class="bot-badge danger">${esc(ui('预算耗尽', 'Budget exhausted'))}</span>` : badge(RUN_STATE[r.state] || RUN_STATE.unknown);
const needKind = k => k === 'approval' ? ui('人工审批', 'Approval') : k === 'clarification' ? ui('用户澄清', 'Clarification') : ui('待处理', 'Needs you');
const needState = s => ({ pending: ['等待你', 'Waiting', 'warn'], invalidated: ['已失效', 'Invalidated', 'muted'], approved: ['已批准', 'Approved', 'ok'], denied: ['已拒绝', 'Denied', 'danger'], answered: ['已回答', 'Answered', 'ok'], cancelled: ['已取消', 'Cancelled', 'muted'], skipped: ['已跳过', 'Skipped', 'muted'] }[s] || ['未知', 'Unknown', 'muted']);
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
const entryName = bot => ctx.entryName?.(bot) || bot.name;
const selectedBot = () => state.bots.find(b => b.id === state.selectedBot) || null;
function setState(patch) { state = { ...state, ...patch }; }
function workspaceCatalogKey(workspace) {
  const path = (workspace || '').trim();
  if (!path) return { key: null, known: true };
  const folder = ctx.folder?.(path);
  return folder?.id ? { key: folder.id, known: true } : { key: null, known: false };
}
function catalogStateOf(key) {
  return catalog?.state(key) ?? { status: 'idle', data: null, error: null };
}
function catalogSnapshot(key, known) {
  const current = catalogStateOf(key);
  return { status: current.status, data: current.data ?? null, error: current.error ?? null, key, known };
}
async function ensureSettingsCatalog({ refresh = false, paintAfter = true } = {}) {
  const settings = state.settings;
  if (!settings) return null;
  const settingsId = settings.id;
  const page = generation;
  const { key, known } = workspaceCatalogKey(settings.workspace);
  const token = (state.catalogToken || 0) + 1;
  state.catalogToken = token;
  const apply = snapshot => {
    if (page !== generation || state.catalogToken !== token || state.settings?.id !== settingsId) return false;
    const now = workspaceCatalogKey(state.settings.workspace);
    if (now.key !== key || now.known !== known) return false;
    state.settingsCatalog = { ...snapshot, key, known };
    return true;
  };
  if (!catalog) {
    apply({ status: 'error', data: null, error: ui('模型列表不可用。', 'Model listing is unavailable.') });
    return null;
  }
  const current = catalogStateOf(key);
  if (!refresh && current.status === 'ready') {
    const applied = apply({ status: 'ready', data: current.data, error: null });
    if (applied && paintAfter) paint(true);
    return current.data;
  }
  apply({ status: 'loading', data: current.data ?? null, error: null });
  if (paintAfter) paint(true);
  try {
    const data = await catalog.load(key, { refresh });
    if (apply({ status: 'ready', data, error: null }) && paintAfter) paint(true);
    return data;
  } catch (error) {
    if (apply({ status: 'error', data: null, error: error?.message || String(error) }) && paintAfter) paint(true);
    return null;
  }
}
async function ensureModalCatalog(m, { refresh = false, paintAfter = true } = {}) {
  if (!m) return null;
  const page = generation;
  const { key, known } = workspaceCatalogKey(m.workspace);
  const token = (m.catalogToken || 0) + 1;
  m.catalogToken = token;
  m.workspaceKnown = known;
  const apply = snapshot => {
    if (page !== generation || state.modal !== m || m.catalogToken !== token) return false;
    const now = workspaceCatalogKey(m.workspace);
    if (now.key !== key || now.known !== known) return false;
    m.workspaceKnown = known;
    m.catalog = { ...snapshot, key, known };
    return true;
  };
  if (!catalog) {
    apply({ status: 'error', data: null, error: ui('模型列表不可用。', 'Model listing is unavailable.') });
    return null;
  }
  const current = catalogStateOf(key);
  if (!refresh && current.status === 'ready') {
    const applied = apply({ status: 'ready', data: current.data, error: null });
    if (applied && paintAfter) paint(true);
    return current.data;
  }
  apply({ status: 'loading', data: current.data ?? null, error: null });
  if (paintAfter) paint(true);
  try {
    const data = await catalog.load(key, { refresh });
    if (apply({ status: 'ready', data, error: null }) && paintAfter) paint(true);
    return data;
  } catch (error) {
    if (apply({ status: 'error', data: null, error: error?.message || String(error) }) && paintAfter) paint(true);
    return null;
  }
}
function settingsEffectiveModel() {
  const settings = state.settings;
  const info = state.settingsCatalog;
  const defaultModel = info && info.known !== false ? (info.data?.default_model ?? null) : null;
  const model = settings?.model ?? defaultModel;
  return { model, followsDefault: !settings?.model, state: thinkingStateFor(info?.data ?? null, model) };
}
function modalEffectiveModel(m) {
  const info = m?.catalog || {};
  const draft = m?.draft || {};
  const defaultModel = (m?.workspaceKnown ?? info.known ?? true) ? (info.data?.default_model ?? null) : null;
  const model = draft.newModel ?? defaultModel;
  return { model, followsDefault: !draft.newModel, state: thinkingStateFor(info.data ?? null, model) };
}
function chooseThinkingLevel(anchor, { thinkingState, thinking, ui, onPick }) {
  const offMode = thinkingState?.off_mode ?? null;
  const locale = ui('zh', 'en');
  const choices = thinkingChoices(thinkingState);
  const items = [{ heading: ui('选择兼容配置', 'Choose a compatible option') }];
  for (const level of choices) {
    items.push({
      label: thinkingLevelText(level, offMode, locale),
      checked: thinking === level,
      onSelect: () => onPick(level),
    });
  }
  if (!choices.length) items.push({ label: ui('此模型没有可用的思考选项', 'This model offers no thinking options'), disabled: true });
  openMenu({ anchor, items, width: 240, side: 'bottom' });
}
// Never persist unreviewed instructions or grant drafts to localStorage.
const drafts = new Map();
const draftKey = id => JSON.stringify([state.source, id]);
function keepDraft() {
  const { settings, configDirty, soulDirty } = state;
  if (settings && (configDirty || soulDirty)) {
    drafts.set(draftKey(settings.id), { settings, configDirty, soulDirty });
  }
}
function resetViewForBot(bot) {
  keepDraft();
  setState({
    selectedBot: bot?.id || null, view: 'history', taskId: null, ruleId: null,
    tasks: null, rules: null, runs: null, search: '', filter: '', taskRoute: null,
    modal: null, error: null, notice: null, settings: null, settingsCatalog: null, catalogToken: 0,
    configDirty: false, soulDirty: false,
  });
}

function refreshSettings(bot) {
  const fresh = settingsFor(bot);
  if (!state.settings) {
    const key = draftKey(bot.id);
    Object.assign(state, drafts.get(key));
    drafts.delete(key);
  }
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
  if (!host || state.connectionBlocked || state.streamBlocked || state.subscriptionFailed) return;
  const token = ++snapshot;
  try {
    const { bots } = await call({ type: 'list' });
    if (token !== snapshot) return;
    const selected = bots.find(b => b.id === state.selectedBot);
    if (!selected && state.selectedBot) {
      resetViewForBot(null);
      setState({ bots, loading: false, disconnected: false, error: ui('此 Bot 已不可用。', 'This Bot is no longer available.') });
      paint();
      return;
    }
    const bot_ref = selected?.id;
    const [definitions, history] = state.view === 'automations' && selected
      ? await Promise.all([call({ type: 'automation_list', bot_ref }), call({ type: 'automation_runs', bot_ref, limit: 50 })])
      : [];
    if (token !== snapshot) return;
    const rules = definitions?.automations || [], runs = history?.runs || [];
    setState({ bots, rules, runs, selectedBot: selected?.id, loading: false, disconnected: false, error: null,
      notice: null });
    if (selected) {
      const m = state.modal;
      if (m?.type === 'new-rule' && m.grantVersion != null &&
        (m.botId !== selected.id || m.grantVersion !== selected.config_version)) {
        invalidateGrant(m);
      }
      refreshSettings(selected);
    }
    if (state.ruleId && state.view === 'automations' && !rules.some(rule => rule.id === state.ruleId)) {
      state.notice = ui('原规则已不可用。', 'This automation is no longer available.');
    }
    const runId = state.modal?.run?.id || state.runId;
    if (runId) {
      const run = runs.find(r => r.id === runId);
      state.modal = run ? { type: 'run', run } : null;
      state.runId = null;
    }
    paint(silent);
    if (state.view === 'tasks' && taskBoardHost?.isConnected) {
      if (!taskBoardFresh) {
        taskBoardLists?.clear();
        taskBoard.reloadBoard?.();
      } else taskBoardFresh = false;
    }
  } catch (error) {
    if (token !== snapshot) return;
    const message = error.message.startsWith('Runtime request timed out')
      ? ui('读取超时，请刷新后重试。', 'Loading timed out. Refresh to try again.') : error.message;
    setState({ loading: false, error: message });
    paint();
  }
}

function attrValue(value) {
  return String(value).replace(/["\\]/g, '\\$&');
}

function focusSelector(node) {
  const data = node?.dataset || {};
  if (data.botField) return `[data-bot-field="${attrValue(data.botField)}"]`;
  if (data.botAct) {
    let selector = `[data-bot-act="${attrValue(data.botAct)}"]`;
    for (const key of ['tab', 'view', 'session', 'id', 'bot']) {
      if (data[key]) {
        selector += `[data-${key}="${attrValue(data[key])}"]`;
        break;
      }
    }
    return selector;
  }
  return node?.id ? `#${attrValue(node.id)}` : null;
}

function focusableInHost(node, modalScope) {
  if (!node || !host || node === host || !node.isConnected || node.disabled || node.hidden) return false;
  if (node.closest?.('[inert]')) return false;
  const owner = node.closest?.('dialog');
  if (owner && !owner.open) return false;
  if (modalScope != null && (!!node.closest?.('.bot-modal')) !== modalScope) return false;
  const rects = node.getClientRects?.();
  return !rects || rects.length > 0;
}

function findFocusTarget(selector, modalScope) {
  if (!selector || !host) return null;
  return [...host.querySelectorAll(selector)].find(node => focusableInHost(node, modalScope)) ?? null;
}

function paint(silent = false) {
  if (!host) return;
  const next = pageHtml();
  if (silent && fingerprint === next) return;
  fingerprint = next;
  const focused = document.activeElement;
  const focusedInHost = !!(focused && host.contains(focused));
  const focusedField = focusedInHost && focused.dataset.botField;
  const focusedModalScope = focusedInHost ? !!focused.closest?.('.bot-modal') : null;
  const focusedPath = focusedInHost ? focusSelector(focused) : null;
  const positions = ['.bots-main-scroll', '.bot-manager-scroll', '.bot-task-list', '.bot-modal'].map(selector => [selector, host.querySelector(selector)?.scrollTop || 0]);
  const openDetails = [...host.querySelectorAll('details')].map(node => node.open);
  host.innerHTML = next;
  for (const nav of host.querySelectorAll('.bot-manager-tabs, .bot-tabs')) wireTabs(nav);
  host.querySelectorAll('details').forEach((node, index) => {
    if (openDetails[index]) node.open = true;
  });
  const modal = host.querySelector('.bot-modal');
  const advanced = modal?.querySelector('details');
  if (advanced) {
    if (!openDetails.length && state.modal?.advanced) advanced.open = true;
    advanced.addEventListener('toggle', () => { if (advanced.isConnected && state.modal) state.modal.advanced = advanced.open; });
  }
  for (const node of host.querySelectorAll('.bot-body, .bot-top, .bot-manager-nav, .bot-manager-main')) node.inert = !!modal;
  if (modal) {
    if (state.error || state.disconnected) modal.prepend(host.querySelector('.bot-error').cloneNode(true));
    modal.setAttribute('role', 'dialog');
    modal.setAttribute('aria-modal', 'true');
    modal.setAttribute('aria-label', modal.querySelector('h3').textContent);
    // The once trigger stores second precision; the default 60s step would
    // reject values produced by the date picker.
    for (const node of modal.querySelectorAll('input[type="datetime-local"]')) node.step = '1';
    for (const node of modal.querySelectorAll('[data-bot-field]')) {
      const key = node.dataset.botField;
      if (!Object.hasOwn(state.modal.draft || {}, key)) continue;
      if (node.type === 'checkbox') node.checked = state.modal.draft[key];
      else node.value = state.modal.draft[key];
    }
  }
  const restored = focusedField ? formNode(focusedField) : null;
  const tabFocus = state.tabFocus;
  if (tabFocus) state.tabFocus = null;
  let focusTarget = restored && focusableInHost(restored, focusedModalScope) ? restored : null;
  if (!focusTarget && tabFocus) {
    const attr = tabFocus.act === 'manager-tab' ? 'data-tab' : 'data-view';
    focusTarget = findFocusTarget(`[data-bot-act="${attrValue(tabFocus.act)}"][${attr}="${attrValue(tabFocus.value)}"]`, false);
  }
  if (!focusTarget && focusedPath) focusTarget = findFocusTarget(focusedPath, focusedModalScope);
  if (focusTarget) {
    focusTarget.focus({ preventScroll: true });
    if (focusTarget === restored) {
      if (focused.selectionStart != null) focusTarget.setSelectionRange(focused.selectionStart, focused.selectionEnd);
      focusTarget.scrollTop = focused.scrollTop;
    }
  } else if (modal) {
    const target = [modal.querySelector('[autofocus]'), ...modal.querySelectorAll('button')]
      .find(node => focusableInHost(node, true));
    target?.focus({ preventScroll: true });
  } else if (state.manager && (managerOpened || state.focusHeading)) {
    managerOpened = false;
    state.focusHeading = false;
    host.querySelector('#bot-manager-heading')?.focus({ preventScroll: true });
  } else if (state.view === 'needs' && !silent) host.querySelector('[data-bot-act="close-bots"]')?.focus({ preventScroll: true });
  for (const [selector, top] of positions) {
    const node = host.querySelector(selector);
    if (node) node.scrollTop = top;
  }
  const selected = selectedBot();
  if (state.view === 'tasks' && selected) ensureTasksBoard();
  if (selected && selected.lifecycle !== 'active') {
    const blocked = ['chat-bot', 'new-rule', 'rule-trigger'];
    for (const button of host.querySelectorAll('[data-bot-act]')) {
      if (blocked.includes(button.dataset.botAct)) button.disabled = true;
    }
  }
  if (state.error || state.disconnected) {
    // Retrying the failed project attachment restores the connection. This
    // path already owns a committed Bot and cannot submit another create.
    const reopen = state.modal?.type === 'new-bot' && state.modal.created?.id && state.modal.openError;
    for (const button of host.querySelectorAll('[data-bot-act]')) {
      if (reopen && button.dataset.botAct === 'create-bot') continue;
      if (!['refresh', 'close-bots', 'close-modal', 'view', 'manager-tab', 'manager-close'].includes(button.dataset.botAct)) button.disabled = true;
    }
  }
}

function managerPageHtml(bot) {
  const tab = managerTab();
  const title = managerTabLabel(tab, ui);
  const avatarText = esc((entryName(bot) || 'B').trim().slice(0, 1).toUpperCase());
  const tabs = MANAGER_TABS.map(([id, icon]) => {
    const active = tab === id;
    return `${id === 'tasks' ? '<hr class="bot-manager-divider" aria-hidden="true">' : ''}<button class="bot-manager-tab${active ? ' active' : ''}" type="button" data-bot-act="manager-tab" data-tab="${id}"${active ? ' aria-current="page"' : ''}>${iconNode(icon, { size: 17 }).outerHTML}<span>${esc(managerTabLabel(id, ui))}</span></button>`;
  }).join('');
  const body = !bot ? ''
    : tab === 'tasks' ? tasksHtml()
    : tab === 'automations' ? automationsHtml(bot)
    : tab === 'history' ? historyHtml(bot)
    : managerEditorHtml(bot, state, ui, tab);
  const editing = state.view === 'settings' && !!bot;
  const editorTab = editing && MANAGER_EDITOR_TABS.includes(tab);
  const dirty = managerDirty();
  const note = dirty ? ui('有未保存的修改', 'Unsaved changes')
    : ui('更改需显式保存', 'Changes require explicit save');
  const footer = `<footer class="bot-manager-footer">
    ${editing ? `<span class="bot-manager-note${dirty ? ' dirty' : ''}" role="status">${esc(note)}</span>` : ''}
    <div class="bot-manager-footer-actions">
      <button class="button secondary bot-manager-cancel" type="button" data-bot-act="manager-close">${esc(ui('取消', 'Cancel'))}</button>
      ${editorTab ? `<button class="button secondary" type="button" data-bot-act="discard-settings">${esc(ui('撤销修改', 'Discard changes'))}</button>` : ''}
      ${editorTab && tab === 'identity' ? `<button class="button primary" type="button" data-bot-act="save-soul" data-id="${esc(bot.id)}">${esc(ui('保存 SOUL', 'Save SOUL'))}</button>` : ''}
      ${editorTab && tab !== 'identity' ? `<button class="button primary" type="button" data-bot-act="save-config" data-id="${esc(bot.id)}">${esc(ui('保存配置', 'Save configuration'))}</button>` : ''}
    </div>
  </footer>`;
  return `<div class="bot-page bot-manager-page">
    <nav class="bot-manager-nav" aria-label="${esc(ui('助手管理栏目', 'Assistant management sections'))}">
      <div class="bot-manager-identity">
        <span class="bot-avatar bot-manager-avatar" aria-hidden="true">${avatarText}</span>
        <span class="bot-manager-identity-copy"><b class="bot-manager-name">${esc(entryName(bot) || '')}</b><small>${esc(ui('管理助手', 'Manage assistant'))}</small></span>
      </div>
      <div class="bot-manager-tabs">${tabs}</div>
    </nav>
    <section class="bot-manager-main" aria-labelledby="bot-manager-heading">
      <header class="bot-manager-top">
        <h2 id="bot-manager-heading" tabindex="-1">${esc(title)}</h2>
        <div class="bot-manager-top-actions">
          <button class="button ghost small" type="button" data-bot-act="refresh">${esc(ui('刷新', 'Refresh'))}</button>
          <button class="button ghost small" type="button" data-bot-act="language">${esc(ui('EN', '中文'))}</button>
          <button class="icon-button bot-manager-close" type="button" data-bot-act="close-bots" aria-label="${esc(ui('关闭', 'Close'))}" data-tooltip="${esc(ui('关闭', 'Close'))}">${iconNode('close', { size: 18 }).outerHTML}</button>
        </div>
      </header>
      <div class="bot-manager-alerts">
        ${state.disconnected ? `<div class="bot-error warn" role="status">${esc(ui('连接中断，正在重新同步…', 'Disconnected. Resynchronizing…'))}</div>` : ''}
        ${state.error ? `<div class="bot-error" role="alert"><span>${esc(state.error)}</span></div>` : ''}
        ${state.notice && !state.error ? `<div class="bot-error warn" role="status">${esc(state.notice)}</div>` : ''}
      </div>
      <div class="bot-manager-scroll">${body}</div>
      ${footer}
    </section>
    ${state.modal ? modalHtml() : ''}
  </div>`;
}

function pageHtml() {
  if (state.loading && !state.bots.length) return `<div class="bot-page${state.manager ? ' bot-manager-page' : ''}"><div class="bot-loading">${esc(ui('正在读取 Bot…', 'Loading Bots…'))}</div></div>`;
  const bot = selectedBot();
  if (state.manager) return managerPageHtml(bot);
  const title = state.view === 'needs' ? ui('待我处理', 'Needs you')
    : state.modal?.type === 'new-bot' ? ui('创建 Bot', 'Create Bot')
    : state.view === 'settings' ? ui('编辑 Bot', 'Edit Bot')
    : state.view === 'automations' ? ui('自动化', 'Automations')
    : state.view === 'tasks' ? ui('任务', 'Tasks') : ui('历史会话', 'Conversations');
  return `<div class="bot-page${state.view === 'needs' ? ' bot-inbox' : ''}">
    <header class="bot-top"><div><div class="bot-page-title">${esc(title)}</div></div>
      <div class="bot-top-actions"><button class="button secondary" data-bot-act="language">${ui('EN', '中文')}</button><button class="button secondary" data-bot-act="refresh">${esc(ui('刷新', 'Refresh'))}</button><button class="button secondary" data-bot-act="close-bots">${esc(ui('关闭', 'Close'))}</button></div></header>
    ${state.disconnected ? `<div class="bot-error warn">${esc(ui('连接中断，正在重新同步…', 'Disconnected. Resynchronizing…'))}</div>` : ''}
    ${state.error ? `<div class="bot-error"><span>${esc(state.error)}</span><button class="button secondary" data-bot-act="refresh">${esc(ui('重试', 'Retry'))}</button></div>` : ''}
    ${state.notice && !state.error ? `<div class="bot-error warn">${esc(state.notice)}</div>` : ''}
    <div class="bot-body">
      <main class="bot-main-panel">${!bot && state.view !== 'needs' ? '' : state.view === 'needs' ? `<div class="bots-main-scroll">${needsHtml()}</div>` : botMainHtml(bot)}</main>
    </div>
    ${state.modal ? modalHtml() : ''}
  </div>`;
}
function botMainHtml(bot) {
  const tabs = [['history', ui('历史会话', 'Conversations')], ['tasks', ui('任务', 'Tasks')], ['automations', ui('自动化', 'Automations')], ['settings', ui('设置', 'Settings')]];
  return `<div class="bot-header"><div class="bot-header-top"><span class="bot-avatar large">${esc((bot.name || 'B').trim().slice(0, 1).toUpperCase())}</span><div class="bot-header-copy"><div class="bot-header-title"><h2>${esc(entryName(bot))}</h2>${bot.lifecycle === 'active' ? `<span class="bot-badge muted">${esc(permLabel(bot.config.permission_mode))}</span>` : `<span class="bot-badge muted">${esc(bot.lifecycle === 'paused' ? ui('已暂停', 'Paused') : ui('已归档', 'Archived'))}</span>`}</div><p>${esc(bot.description || '')}</p></div><div class="bot-header-actions">
    ${bot.lifecycle !== 'active' ? `<button class="button primary" data-bot-act="resume-bot" data-id="${esc(bot.id)}">${esc(ui('恢复', 'Resume'))}</button>` : `<button class="button primary" data-bot-act="chat-bot" data-id="${esc(bot.id)}">${esc(ui('开始对话', 'Start chat'))}</button><button class="button secondary" data-bot-act="pause-bot" data-id="${esc(bot.id)}">${esc(ui('暂停', 'Pause'))}</button>`}
    </div></div>
    <nav class="bot-tabs">${tabs.map(([id, label]) => `<button type="button" class="bot-tab ${state.view === id ? 'active' : ''}" data-bot-act="view" data-view="${id}" data-tab="${id}">${esc(label)}</button>`).join('')}</nav></div>
    <div class="bots-main-scroll">${state.view === 'history' ? historyHtml(bot) : state.view === 'automations' ? automationsHtml(bot) : state.view === 'tasks' ? tasksHtml() : editorHtml(bot, state, ui)}</div>`;
}
function tasksHtml() {
  return '<div class="bot-pane bot-tasks-pane" data-bot-tasks-board></div>';
}
function boardSession() {
  const route = state.taskRoute || {};
  const group = route.groupId ? ctx.group?.(route.groupId) : null;
  if (group) return group.sessions?.[route.selectedBot] || Object.values(group.sessions || {})[0] || null;
  return ctx.session?.()?.id ?? null;
}
function boardScope() {
  const route = state.taskRoute || {};
  return {
    bots: state.bots, group: route.groupId ? ctx.group?.(route.groupId) : null,
    sourceId: state.source, member: route.member, sessionId: boardSession(),
  };
}
async function boardOpenSession(sessionId, workspace, choices = {}) {
  const bot = state.bots.find(item => item.id === (state.taskRoute?.selectedBot || state.selectedBot)) || selectedBot();
  if (!bot) throw new Error(ui('此会话不可用。', 'Session unavailable.'));
  await openSession(bot, sessionId, {
    ...choices, workspace,
    diff: choices.diff === true || choices.diff === '1' ? '1' : undefined,
    file: choices.preview || choices.workerFile,
  });
}
function boardTarget(bot) {
  const route = state.taskRoute || {};
  const sessionId = boardSession();
  const source = state.source;
  const session = bot?.sessions?.find(item => item.session_id === sessionId && !item.worker_id && !item.archived &&
    (!source || !item.source_id || item.source_id === source));
  if (session) {
    const workspace = session.workspace_kind === 'project' && session.workspace ? session.workspace : null;
    return { workspace, workspace_kind: workspace ? 'project' : 'projectless', ...(route.groupId ? { session_id: session.session_id } : {}) };
  }
  if (route.groupId && sessionId) return { workspace: null, workspace_kind: 'project', session_id: sessionId };
  if (route.workspace !== undefined) {
    return route.workspace
      ? { workspace: route.workspace, workspace_kind: route.workspaceKind === 'projectless' ? 'projectless' : 'project' }
      : { workspace: null, workspace_kind: route.workspaceKind || 'projectless' };
  }
  const workspace = bot?.config?.default_workspace || null;
  return workspace ? { workspace, workspace_kind: 'project' } : { workspace: null, workspace_kind: 'projectless' };
}
function ensureTasksBoard() {
  if (!host || state.view !== 'tasks' || !selectedBot()) return;
  const slot = host.querySelector('[data-bot-tasks-board]');
  if (!slot) return;
  const route = state.taskRoute || (state.taskRoute = { selectedBot: state.selectedBot, taskId: null, workerId: null, groupId: null });
  if (!taskBoard) {
    taskBoard = createBotTasks({
      api: ctx.api, locale: ctx.locale, session: boardSession,
      workspace: () => ctx.workspace?.() ?? '', openSession: boardOpenSession,
      openTab() {}, preview() {}, persist() {}, close: () => ctx.close?.(),
    });
  }
  if (!taskBoardTab || taskBoardTab.taskRoute !== route) {
    taskBoardLists = new Map();
    taskBoardHost = el('div', 'bot-task-panel bot-tasks-board');
    taskBoardTab = { taskRoute: route };
    taskBoardFresh = true;
  }
  const node = taskBoard.boardView(taskBoardTab, {
    host: taskBoardHost, scope: boardScope, session: boardSession(), lists: taskBoardLists,
    isVisible: () => !!taskBoardHost?.isConnected && state.view === 'tasks',
    valid: () => !!taskBoardHost?.isConnected && state.view === 'tasks' && state.taskRoute === route,
    persist: () => {},
    target: boardTarget,
  });
  if (node !== slot.firstElementChild || slot.childElementCount !== 1) slot.replaceChildren(node);
}


function historyHtml(bot) {
  const sessions = bot.sessions
    .filter(s => !s.worker_id && !ctx.isGroupSession(s.session_id, s.source_id))
    .filter((s, index, all) => all.findIndex(other => other.session_id === s.session_id && other.source_id === s.source_id) === index);
  const context = s => s.workspace_kind === 'managed'
    ? ui('会话工作目录', 'Session folder')
    : s.workspace ? workspaceLabel(s.workspace) : ui('无项目', 'No project');
  const list = sessions.map(s => {
    const title = botSessionTitle(s.title || s.goal, ui('zh', 'en'));
    return `<div class="bot-history-line"><button class="bot-row" data-bot-act="open-session" data-session="${esc(s.session_id)}" data-source="${esc(s.source_id || '')}" data-workspace="${esc(s.workspace || '')}" data-kind="${esc(s.workspace_kind || '')}" data-bot="${esc(bot.id)}">
      ${iconNode('chat', { size: 15 }).outerHTML}
      <span class="bot-row-body"><strong>${esc(title || ui('Bot 对话', 'Bot conversation'))}</strong>
      <small>${esc(context(s))} · ${esc(runtimeLabel(s.runtime_state))} · ${esc(fmtTime(s.updated_at))}</small></span></button>
      <button class="button secondary small" data-bot-act="archive-session" data-session="${esc(s.session_id)}" data-source="${esc(s.source_id || '')}" data-archived="${!!s.archived}">${esc(s.archived ? ui('取消归档', 'Restore') : ui('归档', 'Archive'))}</button></div>`;
  }).join('');
  return `<div class="bot-pane"><div class="bot-pane-head"><h3>${esc(ui('历史会话', 'Conversations'))}</h3>
    <button class="button secondary" data-bot-act="chat-bot" data-new="1" data-id="${esc(bot.id)}">${esc(ui('新建会话', 'New conversation'))}</button></div>
    ${list || esc(ui('还没有会话', 'No conversations yet'))}</div>`;
}

function automationsHtml(bot) {
  if (!state.rules) return `<div class="bot-pane"><div class="bot-muted">${esc(ui('正在读取自动化…', 'Loading automations…'))}</div></div>`;
  const rules = state.rules; const runs = state.runs || [];
  const selected = state.ruleId ? rules.find(r => r.id === state.ruleId) : rules[0];
  return `<div class="bot-pane"><div class="bot-pane-head"><div><h3>${esc(ui('自动化', 'Automations'))}</h3><p>${esc(ui('管理触发条件、授权和运行记录。', 'Manage triggers, grants and run history.'))}</p></div><button class="button primary" data-bot-act="new-rule" data-id="${esc(bot.id)}">+ ${esc(ui('新建自动化', 'New automation'))}</button></div>
    <div class="bot-task-grid"><div class="bot-task-list">${rules.length ? rules.map(r => { const st = ruleState(r); return `<div class="bot-rule-row ${selected?.id === r.id ? 'active' : ''}"><button class="bot-toggle ${r.enabled ? 'on' : ''}" data-bot-act="rule-toggle" data-id="${esc(r.id)}" aria-label="${esc(ui('启停规则', 'Toggle rule'))}"></button><button class="bot-rule-main" data-bot-act="open-rule" data-id="${esc(r.id)}"><strong>${esc(r.name)} ${badge(st)}</strong><small>${esc(triggerLabel(r.trigger))} · ${esc(r.target?.kind === 'projectless' ? ui('无项目', 'No project') : workspaceLabel(r.target?.path || ''))}${r.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(r.next_run_at))}` : ''}</small></button></div>`; }).join('') : `<div class="bot-empty"><strong>${esc(ui('还没有自动化', 'No automations yet'))}</strong><p>${esc(ui('例如：每天 9 点检查未完成工作并整理简报。', 'Example: every day at 9:00 review unfinished work.'))}</p></div>`}</div>
    <div class="bot-detail">${selected ? ruleDetailHtml(bot, selected, runs.filter(r => r.automation_id === selected.id)) : ''}</div></div></div>`;
}
function ruleVersions(bot, rule) {
  const version = n => Number.isSafeInteger(n) ? 'v' + n : ui('版本未知', 'version unknown');
  return [ui('Bot 配置', 'Bot configuration') + ' ' + version(bot.config_version),
    rule && ui('规则', 'Rule') + ' ' + version(rule.version)].filter(Boolean).join(' · ');
}

// Show the Bot scope fields bound by the Host's definition_hash. Capabilities
// are not part of the Bot config: they follow the ordinary Agent surface in
// the rule's fixed execution context.
function ruleScopeHtml(bot, rule) {
  const c = bot.config;
  const targetText = rule?.target
    ? (rule.target.kind === 'projectless' ? ui('无项目', 'No project') : rule.target.path)
    : null;
  const thinking = c.thinking ?? null;
  const thinkingText = thinkingModeValue(thinking) === 'inherit'
    ? ui('跟随模型默认', 'Follow model default')
    : thinkingLevelText(thinking, null, ui('zh', 'en'));
  const rows = [
    [ui('默认项目（仅预选）', 'Default project (preselect only)'), c.default_workspace || ui('无项目', 'No project')],
    ...(targetText ? [[ui('执行目标', 'Execution target'), targetText]] : []),
    [ui('权限', 'Permission'), permLabel(c.permission_mode)],
    [ui('模型', 'Model'), c.model ? c.model.model + ' · ' + c.model.provider : ui('跟随默认模型', 'Use default model')],
    [ui('思考', 'Thinking'), thinkingText],
  ];
  return `<section class="bot-scope"><h4>${ui('执行范围', 'Execution scope')} · ${esc(ruleVersions(bot, rule))}</h4>
    <div class="bot-kv">${rows.map(([label, value]) => {
      const items = Array.isArray(value) ? value : [value];
      const text = items.map(item => item && `<bdi>${esc(item)}</bdi>`).filter(Boolean).join(' · ');
      return `<span>${label}</span><b>${text || ui('无', 'None')}</b>`;
    }).join('')}</div></section>`;
}

function ruleDetailHtml(bot, rule, runs) {
  const st = ruleState(rule); const isSchedule = rule.trigger?.kind === 'schedule';
  return `<div class="bot-detail-head"><div><h3>${esc(rule.name)} ${badge(st)}</h3><small>${esc(triggerLabel(rule.trigger))}${rule.next_run_at ? ` · ${esc(ui('下一次', 'Next'))} ${esc(fmtTime(rule.next_run_at))}` : ''}</small></div>
    <div class="bot-actions"><button class="button secondary small" data-bot-act="edit-rule" data-id="${esc(rule.id)}">${esc(ui('编辑', 'Edit'))}</button><button class="button secondary small" data-bot-act="rule-trigger" data-id="${esc(rule.id)}">${esc(ui('立即运行', 'Run now'))}</button>${isSchedule && (rule.state === 'needs_grant' || !rule.enabled) ? `<button class="button primary small" data-bot-act="rule-grant" data-id="${esc(rule.id)}">${esc(ui('授权', 'Grant'))}</button>` : ''}<button class="button danger small" data-bot-act="rule-delete" data-id="${esc(rule.id)}">${esc(ui('删除', 'Delete'))}</button></div></div>
    <p class="bot-prose">${esc(rule.prompt)}</p>
    ${isSchedule && rule.state === 'needs_grant' ? `<div class="bot-error warn">${esc(ui('规则或 Bot 范围变化后旧授权失效；重新授权前不会按计划触发。', 'The old grant was invalidated; scheduled triggers stay blocked until re-granted.'))}</div>` : ''}
    ${ruleScopeHtml(bot, rule)}
    <section><h4>${esc(ui('预算', 'Budget'))}</h4><div class="bot-kv"><span>${esc(ui('时长', 'Duration'))}</span><b>${rule.budget.max_duration_secs}s</b><span>${esc(ui('请求', 'Requests'))}</span><b>${rule.budget.max_model_requests}</b><span>Token</span><b>${Number(rule.budget.max_model_tokens).toLocaleString()}</b></div>${rule.last_run?.usage ? `<p class="bot-muted">${esc(ui('最近用量', 'Last usage'))}: ${rule.last_run.usage.requests} req · ${Number(rule.last_run.usage.input_tokens + rule.last_run.usage.output_tokens + (rule.last_run.usage.estimated_tokens || 0)).toLocaleString()} tokens${(rule.last_run.usage.unmeasured_requests || 0) + (rule.last_run.usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</p>` : ''}${budgetNote()}</section>
    <section><h4>${esc(ui('运行历史', 'Run history'))} (${runs.length})</h4>${runs.length ? runs.map(r => `<button class="bot-row" data-bot-act="open-run" data-id="${esc(r.id)}"><span class="bot-row-body"><strong>${runBadge(r)} ${esc(fmtTime(r.created_at))}</strong><small>${esc(ui('触发', 'Source'))}: ${esc(sourceLabel(r.source?.kind))} · ${r.usage ? `${r.usage.requests} req` : ''}${r.stop === 'budget_exhausted' ? ` · ${esc(ui('预算耗尽', 'budget exhausted'))}` : ''}</small></span></button>`).join('') : `<p class="bot-muted">${esc(ui('还没有运行记录。', 'No runs yet.'))}</p>`}</section>
  `;
}

function confirmFull() {
  return confirmDialog({ title: ui('允许完全访问（Full）？', 'Allow Full access?'), body: ui('Full 会跳过所有权限和沙箱限制，显式运行级限制仍然生效。', 'Full skips permissions and sandbox restrictions except explicit run-level limits.'), confirm: ui('确认 Full', 'Confirm Full'), danger: true });
}

const attentionLabels = {
  task_budget: ['群组任务预算耗尽', 'Group task budget exhausted'],
  review: ['待人工验收', 'Review delivery'],
  task: ['任务待处理', 'Review task'],
  worker: ['检查或接管 Worker', 'Review or take over Worker'],
  automation_budget: ['上次运行预算耗尽，请检查用量', 'Last run exhausted its budget. Review usage.'],
  grant: ['需重新授权', 'Regrant required'],
};

// Keep raw event envelopes and internal identities out of the preview. The
// original request remains available in the session, including any arguments.
function attentionText(value) {
  const text = value?.trim();
  if (!text || /^(?:\{\s*"|\[\s*\{|\[bot-event:|\[BOT INTERNAL EVENT\])/.test(text)
    || /[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}/i.test(text)) return '';
  return text;
}

function needsHtml() {
  const index = attentionIndex(state.bots);
  const owner = state.attentionOwner;
  const rows = owner ? index.rows.filter(n => n.owner === owner) : index.rows;
  const names = new Map(state.bots.map(b => [b.id, entryName(b)]));
  const groupName = id => ctx.groupName?.(id) || ui('群组', 'Group');
  const title = id => names.get(id) || groupName(id);
  const options = [...index.counts.keys()];
  if (owner && !options.includes(owner)) options.push(owner);
  const filter = options.length > 1 || owner ? select('attentionOwner', ui('查看范围', 'Show'),
    [['', ui('全部', 'All')], ...options.map(id => [id, title(id)])], owner || '') : '';
  const history = owner ? [] : state.bots
    .flatMap(bot => (bot.pending || []).filter(n => n.state !== 'pending').map(n => ({ ...n, bot })));
  const unavailable = !index.complete || state.disconnected || state.error;
  return `<div class="bot-pane"><div class="bot-pane-head">
    <p>${esc(ui('在原会话中审批或回答问题。在任务详情中检查证据、接管或验收。', 'Respond in the original session. Review evidence, take control or accept delivery from task details.'))}</p>${filter}</div>
    ${!index.complete ? `<p class="bot-muted" role="status">${esc(ui('部分事项暂不可用，请刷新。', 'Some items are unavailable. Please refresh.'))}</p>` : ''}
    ${rows.map(n => {
      const member = n.group_id ? names.get(n.member_id || n.bot.id) || ui('已移除成员', 'Removed member') : null;
      const reason = attentionLabels[n.kind] ? ui(...attentionLabels[n.kind]) : needKind(n.kind);
      const summary = attentionText(n.summary) || reason;
      const itemContext = n.workspace_kind === 'managed' ? ui('会话工作目录', 'Session folder')
        : n.workspace ? workspaceLabel(n.workspace) : ui('无项目', 'No project');
      const detail = [...new Set([title(n.owner), member, itemContext,
        attentionText(n.task_title), attentionText(n.worker_title), reason, fmtTime(n.created_at)])].filter(value => value && value !== summary).join(' · ');
      const rule = n.kind === 'grant' || n.kind === 'automation_budget';
      const action = n.session_id ? 'open-session' : rule ? 'select-bot-rule' : 'select-bot-task';
      const destination = n.kind === 'clarification' ? ui('回答问题', 'Answer')
        : n.kind === 'approval' ? ui('查看并处理', 'Review request')
        : n.kind === 'grant' ? ui('查看授权', 'Review grant') : ui('查看', 'Review');
      const route = `data-bot="${esc(n.bot.id)}" data-id="${esc(rule ? n.automation_id : n.task_id)}" data-worker="${esc(n.worker_id || '')}" data-group="${esc(n.group_id || '')}" data-member="${esc(n.member_id || '')}" data-conversation="${esc(n.conversation_id || '')}" data-kind="${esc(n.workspace_kind || '')}" data-source="${esc(n.source_id || '')}" data-workspace="${esc(n.workspace || '')}"`;
      return `<div class="bot-need-row"><div class="bot-row-icon warn">!</div>
        <div class="bot-row-body"><strong>${esc(summary)}</strong><small>${esc(detail)}</small></div>
        ${n.session_id && n.task_id ? `<button class="button secondary small" data-bot-act="select-bot-task" ${route} data-session="${esc(n.session_id || '')}">${esc(ui('查看任务', 'View task'))}</button>` : ''}
        <button class="button secondary small" data-bot-act="${action}" ${route} data-session="${esc(n.session_id || '')}">${esc(destination)}</button></div>`;
    }).join('')}
    ${!rows.length && !unavailable ? `<p class="bot-muted">${esc(ui('暂无待处理事项。', 'Nothing needs your attention.'))}</p>` : ''}
    ${history.length ? `<section><h4>${esc(ui('历史记录', 'History'))}</h4>${history.map(n => `<div class="bot-need-row"><span class="bot-row-body">${esc(entryName(n.bot))} · ${esc(attentionText(n.summary) || needKind(n.kind))}</span>${badge(needState(n.state))}</div>`).join('')}</section>` : ''}
  </div>`;
}

function ruleFields(m) {
  const scope = ruleScopeHtml(selectedBot(), m.rule);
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
    <details><summary>${m.kind === 'event' ? ui('运行预算与执行范围', 'Run budget and scope') : ui('运行预算', 'Run budget')}</summary>
    <div class="bot-field-row">${field('ruleRequests', ui('请求阈值', 'Request threshold'), m.rule?.budget.max_model_requests ?? 40, 'number')}
    ${field('ruleDuration', ui('时长上限（秒）', 'Duration limit (s)'), m.rule?.budget.max_duration_secs ?? 900, 'number')}</div>
    ${field('ruleTokens', ui('Token 阈值', 'Token threshold'), m.rule?.budget.max_model_tokens ?? 1500000, 'number')}
    ${budgetNote()}
    ${m.kind === 'event' ? scope + '</details>' : '</details>' + scope}`;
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

function invalidateGrant(m) {
  delete m.draft.ruleGrant;
  delete m.draft.ruleExternal;
  delete m.grantVersion;
  m.grantChanged = true;
  // A second change may have identical visible labels and warning text.
  fingerprint = '';
}

async function verifyGrantScope(botId, version, modal) {
  // Keep the preflight for older Hosts. Always send the version reviewed
  // by the user for the Host's atomic check at grant time.
  const { bot } = await call({ type: 'get', bot_ref: botId });
  const matches = b => b?.id === botId && b.config_version === version;
  if (Number.isSafeInteger(version) && matches(bot) && matches(selectedBot()) && !state.disconnected && !state.error
    && (!modal || (modal === state.modal && modal.grantVersion === version))) {
    return { expected_bot_version: version, grant_unattended: true, allow_external_side_effects: true };
  }
  if (modal && modal === state.modal && modal.grantVersion != null) invalidateGrant(modal);
  await load();
  throw new Error(ui('授权范围已变更，请重新查看。', 'The Bot scope changed. Review it again.'));
}

function modalHtml() {
  const m = state.modal;
  if (m.type === 'new-bot') return createBotDialog(m, ui, !!state.transfer?.workspace);
  if (m.type === 'new-rule' && selectedBot()?.id !== m.botId) return '';
  if (m.type === 'new-rule') return `<div class="bot-modal-backdrop"><div class="bot-modal wide"><div class="bot-modal-head"><h3>${esc(m.rule ? ui('编辑自动化', 'Edit automation') : ui('新建自动化', 'New automation'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('取消', 'Cancel'))}</button></div>
    ${m.error ? `<p class="bot-error" role="alert" data-bot-error>${esc(m.error)}</p>` : ''}
    <div class="bot-field"><label>${esc(ui('名称', 'Name'))}</label><input data-bot-field="ruleName" value="${esc(m.name || '')}" autofocus></div>
    <div class="bot-field"><label>${esc(ui('任务指令', 'Instruction'))}</label><textarea rows="3" data-bot-field="rulePrompt">${esc(m.prompt || '')}</textarea></div>
    <strong>${esc(entryName(selectedBot()))}</strong>
    ${m.rule ? `<div class="bot-field"><label>${esc(ui('执行目标（创建后固定）', 'Execution target (fixed after creation)'))}</label><b>${esc(m.rule.target?.kind === 'projectless' ? ui('无项目', 'No project') : (m.rule.target?.path || ''))}</b></div>` : `<div class="bot-field"><label>${esc(ui('执行范围（必选，创建后固定）', 'Execution target (required, fixed after creation)'))}</label>
      <select data-bot-field="ruleTargetKind"><option value="projectless" ${m.targetKind === 'project' ? '' : 'selected'}>${esc(ui('无项目', 'No project'))}</option><option value="project" ${m.targetKind === 'project' ? 'selected' : ''}>${esc(ui('指定项目', 'Project'))}</option></select>
      <input data-bot-field="ruleTargetPath" value="${esc(m.targetPath || '')}" placeholder="${esc(ui('项目绝对路径（仅项目范围必填）', 'Absolute project path (project target only)'))}">
      <small>${esc(ui('默认项目仅用于预选，可在提交前修改；提交后规则目标独立保存，不再随 Bot 默认项目变化。', 'The default project only preselects this value and can be changed before submission. Rule targets are fixed afterwards.'))}</small></div>`}
    ${ruleFields(m)}
    <div class="bot-field"><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleTask" ${m.createTask ? 'checked' : ''}> ${esc(ui('每次运行创建一个任务', 'Create a task for each run'))}</label></div>
    ${m.kind !== 'event' && m.grantChanged ? `<p class="bot-error warn" role="alert">${esc(ui('Bot 范围已变化，原授权已清除。请检查新范围并重新勾选。', 'Bot scope changed. Previous selections were cleared. Review the new scope and grant access again.'))}</p>` : ''}
    ${m.kind !== 'event' ? `<div class="bot-grant"><strong>${esc(ui('无人值守授权（必须显式勾选）', 'Unattended authorization (explicit)'))}</strong><p class="bot-muted">${esc(ui('定时任务不保证只读。须同时允许无人值守和外部操作，可能修改文件或调用外部服务。修改规则或 Bot 范围后需重新授权。', 'Schedules are not read-only. Both grants are required and can allow file changes or calls to external services. Changes to the rule or Bot scope require a new grant.'))}</p><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleGrant"> ${esc(ui('允许无人在场时按计划运行', 'Allow scheduled runs without anyone present'))}</label><label class="bot-check-line"><input type="checkbox" data-bot-field="ruleExternal"> ${esc(ui('允许执行有外部副作用的操作', 'Allow actions with external side effects'))}</label></div>` : `<p class="bot-muted">${esc(ui('事件触发不需要计划授权；仍受权限、并发与预算约束。', 'Event triggers need no schedule grant; permissions, concurrency and budget still apply.'))}</p>`}
    <div class="bot-actions"><button class="button primary" data-bot-act="create-rule" data-id="${esc(m.botId)}">${esc(m.rule ? ui('保存修改', 'Save changes') : ui('创建自动化', 'Create automation'))}</button></div></div></div>`;
  if (m.type === 'run') { const run = m.run; if (!run) return ''; return `<div class="bot-modal-backdrop"><div class="bot-modal"><div class="bot-modal-head"><h3>${esc(ui('运行详情', 'Run details'))}</h3><button class="button secondary small" data-bot-act="close-modal">${esc(ui('关闭', 'Close'))}</button></div>
    <div class="bot-inline">${runBadge(run)}<span>${esc(sourceLabel(run.source?.kind))}</span><span>${esc(fmtTime(run.created_at))}</span></div>
    <div class="bot-kv"><span>${esc(ui('任务', 'Task'))}</span><b>${run.task_id ? `<button class="button secondary small" data-bot-act="open-task" data-id="${esc(run.task_id)}" data-bot="${esc(selectedBot()?.id || '')}" data-workspace="${esc(run.target?.kind === 'project' ? (run.target.path || '') : '')}" data-kind="${esc(run.target?.kind === 'projectless' ? 'projectless' : 'project')}" data-source="${esc(run.session_source || '')}">${esc(ui('查看任务', 'View task'))}</button>` : esc(ui('未创建任务', 'No task'))}</b>${run.usage ? `<span>${esc(ui('已观测用量', 'Observed usage'))}</span><b>${run.usage.requests} req · ${Number(run.usage.input_tokens + run.usage.output_tokens + (run.usage.estimated_tokens || 0)).toLocaleString()} tokens${(run.usage.unmeasured_requests || 0) + (run.usage.unknown_requests || 0) > 0 ? ` · ${esc(ui('用量不完整', 'usage incomplete'))}` : ''}</b>` : ''}</div>
    ${run.budget ? `<p class="bot-muted">${esc(ui('本次预算', 'Run budget'))} · ${run.budget.max_model_requests} req · ${run.budget.max_model_tokens} tokens · ${run.budget.max_duration_secs}s</p>${budgetNote()}` : ''}
    <p class="bot-prose">${esc(run.error || (budgetStop(run) ? ui('运行已停止，请检查预算和用量。', 'Run stopped. Review the budget and usage.') : run.reason || run.summary || ''))}</p>
    ${run.cancel_requested && !run.finished_at ? `<p class="bot-muted">${esc(ui('已请求取消，等待结算。', 'Cancellation requested. Waiting for settlement.'))}</p>` : ''}
    <div class="bot-actions">${!run.cancel_requested && ['queued', 'paused', 'running', 'waiting_approval', 'waiting_clarification', 'waiting_workers'].includes(run.state) ? `<button class="button danger" data-bot-act="run-cancel" data-id="${esc(run.id)}">${esc(ui('取消运行', 'Cancel run'))}</button>` : ''}${run.session_id ? `<button class="button secondary" data-bot-act="open-session" data-session="${esc(run.session_id)}" data-source="${esc(run.session_source || '')}" data-workspace="${esc(run.target?.kind === 'project' ? (run.target.path || '') : '')}" data-kind="${esc(run.target?.kind === 'projectless' ? 'projectless' : 'project')}" data-bot="${esc(selectedBot()?.id || '')}">${esc(ui('查看会话', 'Open conversation'))}</button>` : ''}</div></div></div>`; }
  return '';
}
// Display-only translations for exact Host errors. Unknown errors keep their
// original message, and the mapped text never drives execution or grants.
const hostErrorHints = new Map([
  ['cannot verify MindSpace access policy', [
    'MindSpace 知识空间尚未初始化或访问策略无法验证，无法保存自动化。请先在设置中初始化 MindSpace 并配置 vault、state 与 space_id，然后重试。',
    'MindSpace is not initialized or its access policy cannot be verified, so the automation cannot be saved. Initialize MindSpace in Settings (vault, state and space_id), then try again.',
  ]],
  ['cannot verify automation permission rules', [
    '无法读取项目权限规则，无法保存自动化。请检查项目配置后重试。',
    'Project permission rules cannot be read, so the automation cannot be saved. Check the project configuration and try again.',
  ]],
  ['cannot verify automation Skill preferences', [
    '无法读取 Skill 偏好设置，无法保存自动化。请检查配置后重试。',
    'Skill preferences cannot be read, so the automation cannot be saved. Check the configuration and try again.',
  ]],
  ['cannot verify automation definitions', [
    '无法校验自动化使用的定义或 Skill 内容。请检查项目配置与 Skill 包后重试。',
    'Automation definitions cannot be verified. Check the project configuration and Skill packages, then try again.',
  ]],
  ['cannot verify automation Skill scripts', [
    '无法校验 Skill 脚本，无法保存自动化。请检查或停用相关 Skill 后重试。',
    'Skill scripts cannot be verified, so the automation cannot be saved. Check or disable the Skill and try again.',
  ]],
  ['automation Skill scripts exceed the inspection limit', [
    'Skill 脚本超出检查限制，无法保存自动化。请精简或停用相关 Skill 后重试。',
    'Skill scripts exceed the inspection limit, so the automation cannot be saved. Reduce or disable the Skill and try again.',
  ]],
  ['cannot verify automation Skill path', [
    '无法校验 Skill 路径，无法保存自动化。请检查相关 Skill 后重试。',
    'The Skill path cannot be verified, so the automation cannot be saved. Check the Skill and try again.',
  ]],
  ['cannot verify automation Skill name', [
    '无法校验 Skill 名称，无法保存自动化。请检查相关 Skill 后重试。',
    'The Skill name cannot be verified, so the automation cannot be saved. Check the Skill and try again.',
  ]],
  ['cannot verify project Skill location', [
    '无法校验项目 Skill 位置，无法保存自动化。请检查相关 Skill 后重试。',
    'The project Skill location cannot be verified, so the automation cannot be saved. Check the Skill and try again.',
  ]],
  ['cannot verify the current MCP catalog', [
    '无法校验当前 MCP 目录，无法保存自动化。请检查 MCP 配置后重试。',
    'The current MCP catalog cannot be verified, so the automation cannot be saved. Check the MCP configuration and try again.',
  ]],
]);
function displayError(error) {
  const message = error?.message ?? String(error ?? '');
  const hint = hostErrorHints.get(message);
  return hint ? ui(...hint) : message;
}
function modalError(error) { toast(displayError(error), { tone: 'error', holdMs: 4500 }); }
function closeModal() {
  if (state.modal?.type === 'new-bot' && !state.selectedBot) return ctx.close();
  setState({ modal: null }); paint(false);
}
function formNode(name) {
  return (host.querySelector('.bot-modal') || host).querySelector(`[data-bot-field="${name}"]`);
}
function input(name) { return formNode(name)?.value ?? ''; }
function checked(name) { return !!formNode(name)?.checked; }

async function verifyEditorText(text) {
  if (!text) return;
  const page = generation;
  const result = await ctx.api.scanSecrets(text);
  if (page !== generation) throw new Error(ui('页面已关闭。', 'Page closed.'));
  if (!Array.isArray(result?.findings)) throw new Error(ui('无法检查凭据，已保留草稿。', 'Credential check unavailable. Draft kept.'));
  if (result.findings.length) throw new Error(ui('请先移除输入中的凭据。已保留草稿。', 'Remove credentials before saving. Draft kept.'));
}
async function openSession(bot, sessionId, options = {}) {
  if (!sessionId || !bot) throw new Error(ui('此会话不可用。', 'Session unavailable.'));
  const item = bot.attention?.find(n => n.session_id === sessionId && (!options.source || n.source_id === options.source));
  const run = state.modal?.run || state.runs?.find(r => r.session_id === sessionId);
  const view = state.view === 'needs' ? { view: 'needs', attentionOwner: state.attentionOwner } :
    { selectedBot: bot.id, view: state.view, ruleId: run?.automation_id || state.ruleId, runId: state.modal?.run?.id,
      taskId: state.taskRoute?.taskId, workerId: state.taskRoute?.workerId, groupId: state.taskRoute?.groupId };
  const label = [bot.name, attentionText(item?.task_title), attentionText(item?.worker_title),
    run && [run.automation_name, fmtTime(run.created_at)].join(' · '),
    !run && !item?.task_title && (state.view === 'needs' ? ui('待我处理', 'Needs you') : ui('主会话', 'Home chat'))].filter(Boolean).join(' / ');
  // The file bridge is rooted in the parent repository. Never open a
  // same-named parent file for an isolated Worker deliverable.
  const diff = options.diff === '1';
  const sessionView = bot.sessions?.find(s => s.session_id === sessionId && (!options.source || s.source_id === options.source));
  const workspace = options.workspace !== undefined
    ? (options.workspace || null)
    : (sessionView?.workspace ?? null);
  const source = options.source || sessionView?.source_id;
  const kind = options.kind || sessionView?.workspace_kind || (workspace ? 'project' : 'projectless');
  const openedPage = generation;
  const opened = await ctx.openSession(sessionId, workspace, {
    label, view, diff, source, kind,
    preview: diff ? undefined : options.file, workerFile: diff ? options.file : undefined,
  });
  if (opened) {
    ctx.recordBotContext?.(bot.id, sessionId, workspace, kind, source);
    if (openedPage === generation && state.manager) closeManagerDialog();
  }
  return opened;
}

async function act(name, data, anchor) {
  const page = generation;
  try {
    const bot = selectedBot();
    if (name === 'language') { language = ui('en', 'zh'); ctx.onLanguage?.(language); paint(); return; }
    if (name === 'refresh') {
      await subscribe(); await load();
      if (page === generation && state.modal?.type === 'new-bot') void ensureModalCatalog(state.modal, { refresh: true });
      else if (page === generation && state.manager && state.view === 'settings' && managerTab() === 'model' && state.settings) {
        void ensureSettingsCatalog({ refresh: true });
      }
      return;
    }
    if (name === 'manager-close' || name === 'close-bots') {
      if (state.manager || name === 'manager-close') closeManagerDialog();
      else ctx.close();
      return;
    }
    if (name === 'manager-tab') {
      const tab = data.tab;
      if (MANAGER_EDITOR_TABS.includes(tab)) {
        setState({ view: 'settings', settingsTab: tab, modal: null, error: null });
        paint();
        if (tab === 'model') void ensureSettingsCatalog({ refresh: true });
        return;
      }
      setState({
        view: tab, modal: null, error: null,
        ...(tab === 'tasks' && bot ? { taskRoute: { selectedBot: bot.id, taskId: null, workerId: null, groupId: null } } : {}),
      });
      await load(); return;
    }
    if (name === 'select-bot-task' || name === 'open-task') {
      const route = { selectedBot: data.bot || bot.id, taskId: data.id, workerId: data.worker || undefined, groupId: data.group || undefined };
      if (Object.hasOwn(data, 'workspace')) {
        route.workspace = data.workspace || null;
        route.workspaceKind = data.kind || undefined;
        route.source = data.source || undefined;
        route.conversationId = data.conversation || undefined;
        route.member = data.member || undefined;
        route.sessionId = data.session || undefined;
      }
      setState({ view: 'tasks', modal: null, error: null, taskRoute: route, selectedBot: route.selectedBot });
      await load();
      return;
    }
    if (name === 'view') {
      setState({
        view: data.view, error: null, modal: null,
        ...(data.view === 'tasks' && bot ? { taskRoute: { selectedBot: bot.id, taskId: null, workerId: null, groupId: null } } : {}),
      });
      await load(); return;
    }
    if (name === 'select-bot-rule') {
      resetViewForBot(state.bots.find(b => b.id === data.bot));
      setState({ view: 'automations', ruleId: data.id });
      await load(); return;
    }
    if (name === 'new-bot') {
      const modal = { type: 'new-bot', workspace: state.transfer?.workspace || '', draft: {} };
      setState({ modal });
      paint();
      void ensureModalCatalog(modal);
      return;
    }
    if (name === 'close-modal') { closeModal(); return; }
    if (name === 'suggest-role') {
      const description = formNode('newDescription');
      description.value = data.value;
      readDraft({ target: description, type: 'input' });
      description.focus();
      return;
    }
    if (name === 'choose-bot-recent') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : (state.view === 'settings' ? state.settings : null);
      const botId = bot?.id ?? null;
      if (!modal && !settings) return;
      const workspaceAtStart = modal ? (modal.workspace || '') : (settings.workspace || '');
      ctx.pickRecentProject?.(anchor, folder => {
        if (!folder || page !== generation) return;
        if (modal) {
          if (state.modal !== modal || (modal.workspace || '') !== workspaceAtStart) return;
          modal.workspace = folder.path;
          paint();
          void ensureModalCatalog(modal);
          return;
        }
        if (state.settings !== settings || settings.id !== botId || state.view !== 'settings'
          || (settings.workspace || '') !== workspaceAtStart) return;
        settings.workspace = folder.path;
        state.settingsCatalog = null;
        state.configDirty = true;
        paint();
        void ensureSettingsCatalog();
      });
      return;
    }
    if (name === 'choose-bot-folder') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : (state.view === 'settings' ? state.settings : null);
      const botId = bot?.id ?? null;
      if (!modal && !settings) return;
      const workspaceAtStart = modal ? (modal.workspace || '') : (settings.workspace || '');
      const folder = await ctx.chooseFolder();
      if (!folder || page !== generation) return;
      if (modal) {
        if (state.modal !== modal || (modal.workspace || '') !== workspaceAtStart) return;
        modal.workspace = folder.path;
        paint();
        void ensureModalCatalog(modal);
        return;
      }
      if (state.settings !== settings || settings.id !== botId || state.view !== 'settings'
        || (settings.workspace || '') !== workspaceAtStart) return;
      settings.workspace = folder.path;
      state.settingsCatalog = null;
      state.configDirty = true;
      paint();
      void ensureSettingsCatalog();
      return;
    }
    if (name === 'clear-bot-default-workspace') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : (state.view === 'settings' ? state.settings : null);
      if (!modal && !settings) return;
      if (modal) modal.workspace = '';
      else {
        settings.workspace = '';
        state.settingsCatalog = null;
        state.configDirty = true;
      }
      paint();
      if (modal) void ensureModalCatalog(modal);
      else void ensureSettingsCatalog();
      return;
    }
    if (name === 'bot-permission') {
      const settings = state.settings;
      const botId = bot?.id ?? null;
      if (!settings || state.view !== 'settings') return;
      const permissionAnchor = anchor?.isConnected ? anchor : host.querySelector('[data-bot-act="bot-permission"]');
      ctx.pickPermission(permissionAnchor || anchor, settings.permission, value => {
        if (generation !== page || state.settings !== settings || settings.id !== botId || state.view !== 'settings') return;
        settings.permission = value;
        state.configDirty = true;
        paint();
        host.querySelector('[data-bot-act="bot-permission"]')?.focus({ preventScroll: true });
      }, permLabel);
      return;
    }
    if (name === 'bot-model' || name === 'bot-model-replace') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : state.settings;
      const botId = bot?.id ?? null;
      if (modal) {
        if (state.modal !== modal) return;
      } else if (!settings || settings.id !== botId || state.view !== 'settings') return;
      const workspace = modal ? (modal.workspace || '') : (settings.workspace || '');
      const { key, known } = workspaceCatalogKey(workspace);
      let snap;
      if (!catalog) snap = { status: 'error', data: null, error: ui('模型列表不可用。', 'Model listing is unavailable.'), key, known };
      else {
        snap = catalogSnapshot(key, known);
        try {
          const data = await catalog.load(key, { refresh: true });
          snap = { status: 'ready', data, error: null, key, known };
        } catch (error) {
          snap = { status: 'error', data: null, error: error?.message || String(error), key, known };
        }
      }
      if (page !== generation) return;
      if (modal) {
        if (state.modal !== modal) return;
        const now = workspaceCatalogKey(modal.workspace);
        if (now.key !== key || now.known !== known) return;
        modal.workspaceKnown = known;
        modal.catalog = snap;
        modal.catalogToken = (modal.catalogToken || 0) + 1;
      } else {
        if (state.settings !== settings || settings.id !== botId || state.view !== 'settings') return;
        const now = workspaceCatalogKey(settings.workspace);
        if (now.key !== key || now.known !== known) return;
        state.settingsCatalog = snap;
        state.catalogToken = (state.catalogToken || 0) + 1;
      }
      if (snap.status === 'error') {
        paint(true);
        toast(ui(`无法读取模型配置：${snap.error}`, `Cannot load model configuration: ${snap.error}`), { tone: 'error', holdMs: 4200 });
        return;
      }
      const selected = modal ? (modal.draft?.newModel ?? null) : (settings.model ?? null);
      const pickerAnchor = anchor?.isConnected
        ? anchor
        : (modal ? host.querySelector('.bot-modal') : host)?.querySelector('[data-bot-act="bot-model"]') || anchor;
      ctx.pickModel(pickerAnchor, snap.data, selected, value => {
        if (generation !== page) return;
        const next = value ? { provider: value.provider, model: value.model } : null;
        if (modal) {
          if (state.modal !== modal) return;
          modal.draft ??= {};
          modal.draft.newModel = next;
          paint();
          (host.querySelector('.bot-modal') || host).querySelector('[data-bot-act="bot-model"]')?.focus({ preventScroll: true });
        } else {
          if (state.settings !== settings || settings.id !== botId || state.view !== 'settings') return;
          settings.model = next;
          state.configDirty = true;
          paint();
          host.querySelector('[data-bot-act="bot-model"]')?.focus({ preventScroll: true });
        }
      }, ui('跟随默认模型', 'Use default model'), ui);
      return;
    }
    if (name === 'bot-model-reset') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : state.settings;
      const botId = bot?.id ?? null;
      if (modal) {
        if (state.modal !== modal) return;
        modal.draft ??= {};
        modal.draft.newModel = null;
        paint();
        (host.querySelector('.bot-modal') || host).querySelector('[data-bot-act="bot-model"]')?.focus({ preventScroll: true });
        return;
      }
      if (!settings || settings.id !== botId || state.view !== 'settings') return;
      settings.model = null;
      state.configDirty = true;
      paint();
      host.querySelector('[data-bot-act="bot-model"]')?.focus({ preventScroll: true });
      return;
    }
    if (name === 'refresh-catalog') {
      if (state.modal?.type === 'new-bot') await ensureModalCatalog(state.modal, { refresh: true, paintAfter: true });
      else if (state.settings) await ensureSettingsCatalog({ refresh: true, paintAfter: true });
      return;
    }
    if (name === 'bot-thinking-reset' || name === 'bot-thinking-compatible') {
      const modal = state.modal?.type === 'new-bot' ? state.modal : null;
      const settings = modal ? null : state.settings;
      const botId = bot?.id ?? null;
      if (!modal && (!settings || state.view !== 'settings')) return;
      const target = modal ? (modal.draft ??= {}) : settings;
      const prop = modal ? 'newThinking' : 'thinking';
      if (name === 'bot-thinking-reset') {
        if (modal) {
          if (state.modal !== modal) return;
        } else if (state.settings !== settings || settings.id !== botId || state.view !== 'settings') return;
        target[prop] = null;
        if (!modal) state.configDirty = true;
        paint();
        (host.querySelector('.bot-modal') || host).querySelector(`[data-bot-act="${name}"]`)?.focus({ preventScroll: true });
        return;
      }
      const effective = modal ? modalEffectiveModel(modal) : settingsEffectiveModel();
      const scope = modal ? host.querySelector('.bot-modal') : host;
      const anchorNode = (scope || host).querySelector('[data-bot-act="bot-thinking-compatible"]') || anchor;
      chooseThinkingLevel(anchorNode, {
        thinkingState: effective.state, thinking: target[prop], ui,
        onPick: level => {
          if (generation !== page) return;
          if (modal) {
            if (state.modal !== modal) return;
            if (!thinkingChoices(modalEffectiveModel(modal).state).includes(level)) return;
            modal.draft ??= {};
            modal.draft.newThinking = level;
          } else {
            if (state.settings !== settings || settings.id !== botId || state.view !== 'settings') return;
            if (!thinkingChoices(settingsEffectiveModel().state).includes(level)) return;
            settings.thinking = level;
            state.configDirty = true;
          }
          paint();
          const currentScope = modal ? host.querySelector('.bot-modal') : host;
          const nextFocus = (currentScope || host).querySelector('[data-bot-act="bot-thinking-compatible"]')
            || (currentScope || host).querySelector(`[data-bot-field="${modal ? 'new' : ''}ThinkingMode"]`);
          nextFocus?.focus({ preventScroll: true });
        },
      });
      return;
    }
    if (name === 'create-bot') {
      const m = state.modal;
      if (!m.created) {
        const create = createBotInput(m.draft || {}, m.workspace || '', ui('zh', 'en'));
        await verifyEditorText(create.name + '\n' + create.description);
        const response = await call({ type: 'create', request_id: crypto.randomUUID(), create });
        m.created = response.bot;
      }
      // A failed chat open cannot turn a committed creation into a new create.
      try {
        if (await ctx.openCreated(m.created, { transfer: state.transfer })) return;
        m.openError = ui('对话未打开，请重试。', 'The chat did not open. Try again.');
      } catch (error) { m.openError = error.message; }
      if (generation === page) paint();
      else modalError(new Error(m.openError));
      return;
    }
    if (name === 'chat-bot') {
      // Navigation goes through the shared Bot route so the connected Runtime
      // is the one serving this Bot's default placement.
      await ctx.openCreated(bot, { newSession: data.new === '1' });
      return;
    }
    if (name === 'archive-session') {
      await ctx.archiveSession(data.session, data.archived === 'true', data.source || undefined);
      if (page === generation) await load();
      return;
    }
    if (name === 'open-session') {
      await openSession(data.bot ? state.bots.find(b => b.id === data.bot) : bot, data.session, {
        ...data,
        source: data.source || undefined,
        kind: data.kind || undefined,
        workspace: Object.hasOwn(data, 'workspace') ? (data.workspace || null) : undefined,
      });
      return;
    }
    if (name === 'pause-bot') {
      const target = state.bots.find(b => b.id === data.id);
      const ok = await confirmDialog({ title: ui('暂停这个 Bot？', 'Pause this Bot?'), body: ui(`暂停“${target?.name || ''}”会阻止新对话、任务派发和自动化触发。已运行的 Worker 默认保留。`, `Pausing “${target?.name || ''}” blocks new chats, dispatch and triggers. Running Workers stay active.`), confirm: ui('暂停 Bot', 'Pause Bot') });
      if (!ok || page !== generation) return;
      await call({ type: 'pause', bot_ref: data.id, cancel_active: false }); toast(ui('Bot 已暂停', 'Bot paused'), { tone: 'success' }); await load(); return;
    }
    if (name === 'resume-bot') { await call({ type: 'resume', bot_ref: data.id }); toast(ui('Bot 已恢复', 'Bot resumed'), { tone: 'success' }); await load(); return; }
    if (name === 'new-rule' || name === 'edit-rule') {
      const rule = name === 'edit-rule' ? state.rules.find(r => r.id === data.id) : null;
      const kind = rule?.trigger?.trigger?.kind || rule?.trigger?.kind || 'daily';
      const defaultTarget = bot.config.default_workspace || '';
      setState({ modal: {
        type: 'new-rule', rule, botId: bot.id, kind, name: rule?.name, prompt: rule?.prompt,
        createTask: rule?.create_task ?? true,
        targetKind: rule?.target?.kind || (defaultTarget ? 'project' : 'projectless'),
        targetPath: rule?.target?.path || defaultTarget,
      } });
      paint(); return;
    }
    if (name === 'create-rule') {
      const m = state.modal;
      m.error = null;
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
        grant_unattended: false, allow_external_side_effects: false,
      };
      if (schedule) {
        Object.assign(fields, await verifyGrantScope(m.botId, m.grantVersion, m));
        if (!checked('ruleGrant') || !checked('ruleExternal')) return;
      }
      let target;
      if (!m.rule) {
        const kind = input('ruleTargetKind') || 'projectless';
        if (kind === 'project') {
          const path = input('ruleTargetPath').trim();
          if (!path) throw new Error(ui('请填写项目执行目标路径。', 'Enter the project target path.'));
          target = { kind: 'project', path };
        } else {
          target = { kind: 'projectless' };
        }
      }
      const response = await call(m.rule
        ? { type: 'automation_update', bot_ref: m.botId, automation_id: m.rule.id, expected_version: m.rule.version, update: fields }
        : { type: 'automation_create', bot_ref: m.botId, request_id: crypto.randomUUID(), create: { ...fields, target, description: '', enabled: true } });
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
      if (!rule) return;
      const body = ui(`${entryName(bot)} 的规则“${rule.name}”可在无人在场时运行，并在你确认的范围内修改文件或调用外部服务。`,
        `Rule “${rule.name}” for ${entryName(bot)} may run unattended, change files or call external services within the reviewed scope.`);
      if (!await confirmDialog({ title: ui('授权无人值守计划？', 'Grant unattended schedule?'),
        body: ruleVersions(bot, rule) + '\n' + body, confirm: ui('明确授权', 'Grant explicitly') })) return;
      if (page !== generation) return;
      // The dedicated grant request has no revision precondition. The update
      // command can reissue a grant under the same lock as the version check.
      await call({
        type: 'automation_update', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version,
        update: await verifyGrantScope(bot.id, bot.config_version),
      });
      await load(); toast(ui('已授权', 'Granted'), { tone: 'success' }); return;
    }
    if (name === 'rule-trigger') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!rule?.target) throw new Error(ui('规则缺少固定执行目标。', 'Rule has no fixed execution target.'));
      if (ctx.routeTarget) await ctx.routeTarget(rule.target.kind === 'project' ? rule.target.path : null, rule.target.kind);
      const response = await call({ type: 'automation_trigger', bot_ref: bot.id, automation_id: rule.id, request_id: crypto.randomUUID(), origin: { kind: 'manual' } });
      setState({ modal: { type: 'run', run: response.run } }); paint(false); return;
    }
    if (name === 'open-run') {
      const run = (state.runs || []).find(r => r.id === data.id);
      setState({ modal: { type: 'run', run } }); paint(false); return;
    }
    if (name === 'run-cancel') {
      const run = state.modal?.run; if (!await confirmDialog({ title: ui('取消这次运行？', 'Cancel this run?'), body: ui('运行会收到取消请求；只有真实终态结算后才显示已取消。', 'The run receives a cancel request; Cancelled appears only after real settlement.'), confirm: ui('取消运行', 'Cancel run'), danger: true })) return;
      if (run?.target && ctx.routeTarget) {
        await ctx.routeTarget(run.target.kind === 'project' ? run.target.path : null, run.target.kind);
      }
      await call({ type: 'automation_cancel_run', bot_ref: bot.id, run_id: run.id, request_id: crypto.randomUUID(), reason: 'cancelled from Desktop' });
      setState({ modal: null }); await load(); return;
    }
    if (name === 'rule-delete') {
      const rule = (state.rules || []).find(r => r.id === data.id);
      if (!await confirmDialog({ title: ui('删除规则？', 'Delete rule?'), body: ui(`将删除“${rule?.name || ''}”及其计划关联。`, `Deletes “${rule?.name || ''}” and its schedule link.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      await call({ type: 'automation_delete', bot_ref: bot.id, automation_id: rule.id, expected_version: rule.version }); setState({ ruleId: null }); await load(); return;
    }
    if (name === 'reload-settings' || name === 'discard-settings') {
      if ((state.configDirty || state.soulDirty) && !await confirmDialog({ title: ui('放弃未保存的草稿？', 'Discard unsaved edits?'), body: ui('会重新读取最新的设置和 SOUL。', 'Reload the latest configuration and SOUL.'), confirm: ui('重新读取', 'Reload'), danger: true })) return;
      if (page !== generation) return;
      state.configDirty = state.soulDirty = false;
      await load();
      if (page === generation && state.settings && state.manager && managerTab() === 'model') {
        await ensureSettingsCatalog({ refresh: true });
      }
      return;
    }
    if (name === 'save-config') {
      const s = state.settings;
      const update = configUpdate(s);
      if (s.permission !== bot.config.permission_mode && s.permission === 'full_access' && !await confirmFull()) return;
      if (page !== generation) return;
      await verifyEditorText(update.name + '\n' + update.description);
      const saved = await call({ type: 'update', bot_ref: bot.id, expected_version: s.configVersion, update });
      if (saved.bot && s.soulSha === saved.bot.soul_sha256) s.soulBaseVersion = saved.bot.config_version;
      s.configVersion = saved.bot.config_version;
      state.configDirty = JSON.stringify(configUpdate(state.settings)) !== JSON.stringify(update);
      toast(ui('配置已保存', 'Configuration saved'), { tone: 'success' });
      await load(); return;
    }
    if (name === 'save-soul') {
      const s = state.settings;
      const soul = state.settings.soul ?? '';
      await verifyEditorText(soul);
      const saved = await call({ type: 'set_soul', bot_ref: data.id, expected_version: s.soulBaseVersion, expected_soul_sha256: s.soulSha, soul });
      if (saved.bot && s.configVersion === s.soulBaseVersion) s.configVersion = saved.bot.config_version;
      s.soulBaseVersion = saved.bot.config_version;
      s.soulSha = saved.bot.soul_sha256;
      toast(ui('SOUL 已保存，下次对话轮次生效。', 'SOUL saved for the next turn.'), { tone: 'success' });
      state.soulDirty = state.settings.soul !== soul;
      await load(); return;
    }
    if (name === 'delete-bot') {
      const target = state.bots.find(b => b.id === data.id) || bot;
      if (!await confirmDialog({ title: ui('删除 Bot？', 'Delete Bot?'), body: ui(`将删除“${target.name}”的记录与 SOUL，不删除 Workspace。有活动工作时 Host 会拒绝。`, `Deletes “${target.name}” records and SOUL without touching the workspace. Host refuses while work is active.`), confirm: ui('删除', 'Delete'), danger: true })) return;
      if (page !== generation) return;
      await call({ type: 'delete', bot_ref: target.id }); toast(ui('Bot 已删除', 'Bot deleted'), { tone: 'success' }); state.settings = null; drafts.delete(draftKey(target.id)); ctx.close(); return;
    }
  } catch (error) {
    if (error.code === 'conflict' && ['save-config', 'save-soul'].includes(name)) {
      await load();
      toast(ui('其他窗口已更新此 Bot。请重新加载后再保存。', 'Another window updated this Bot. Reload before saving.'), { tone: 'error', holdMs: 5000 });
    } else if (error.code === 'conflict') { await load(); toast(ui(`版本冲突（当前 v${error.current_version ?? '?'}），请刷新后重试。`, `Version conflict (current v${error.current_version ?? '?'}); refresh and retry.`), { tone: 'error', holdMs: 5000 });
    } else if (page === generation && state.modal?.type === 'new-rule') {
      // Keep the failed attempt visible inside the dialog and preserve the draft.
      state.modal.error = displayError(error);
      paint();
    } else modalError(error);
  }
}

function readDraft(event) {
  if (event.target.closest?.('[data-bot-tasks-board]')) return;
  const node = event.target.closest?.('[data-bot-field]');
  if (!node || !host) return;
  const key = node.dataset.botField;
  if (key === 'thinkingMode' || key === 'thinkingStrength' || key === 'newThinkingMode' || key === 'newThinkingStrength') {
    if (event.type !== 'change' || node.tagName !== 'SELECT') return;
    const isModal = key.startsWith('new');
    const field = key.endsWith('Mode') ? 'mode' : 'strength';
    if (isModal) {
      const m = state.modal;
      if (!m || m.type !== 'new-bot') return;
      m.draft ??= {};
      if (!applyThinkingChoice(m.draft, 'newThinking', field, node.value, modalEffectiveModel(m).state)) {
        node.value = field === 'mode'
          ? thinkingModeValue(m.draft.newThinking)
          : (isThinkingStrength(m.draft.newThinking) ? m.draft.newThinking : '');
        return;
      }
      paint();
      return;
    }
    if (!state.settings || state.view !== 'settings') return;
    if (!applyThinkingChoice(state.settings, 'thinking', field, node.value, settingsEffectiveModel().state)) {
      node.value = field === 'mode'
        ? thinkingModeValue(state.settings.thinking)
        : (isThinkingStrength(state.settings.thinking) ? state.settings.thinking : '');
      return;
    }
    state.configDirty = true;
    paint();
    return;
  }
  if (key === 'attentionOwner' && event.type === 'change') {
    state.attentionOwner = node.value;
    paint();
    return;
  }
  if (state.modal) {
    state.modal.draft ??= {};
    state.modal.draft[key] = node.type === 'checkbox' ? node.checked : node.value;
    if (key === 'ruleGrant' || key === 'ruleExternal') {
      if (node.checked) state.modal.grantVersion ??= selectedBot()?.config_version;
      else if (!state.modal.draft.ruleGrant && !state.modal.draft.ruleExternal) delete state.modal.grantVersion;
    }
    if (key === 'newDescription' && !Object.hasOwn(state.modal.draft, 'newName')) {
      formNode('newName').value = suggestedBotName(node.value, ui('zh', 'en'));
    }
    if (key === 'ruleKind' && event.type === 'change') {
      state.modal.kind = node.value;
      delete state.modal.grantVersion;
      for (const item of ['ruleValue', 'ruleGrant', 'ruleExternal']) delete state.modal.draft[item];
      paint();
    }
  } else if (key === 'search' || key === 'filter') {
    state[key] = node.value;
    if (event.type === 'input' && !event.isComposing) paint();
  } else if (state.view === 'settings') {
    state.settings[key] = node.value;
    state[key === 'soul' ? 'soulDirty' : 'configDirty'] = true;
    const note = host.querySelector('.bot-manager-note');
    if (note) {
      note.textContent = ui('有未保存的修改', 'Unsaved changes');
      note.classList.add('dirty');
    }
  }
}

function subscribe() {
  const page = generation;
  subscription = subscription.then(async () => {
    if (generation !== page || !host) return;
    try {
      if (!ctx.sharedSubscription) await ctx.api.botsSubscribe();
      if (generation === page) state.subscriptionFailed = false;
    } catch (error) {
      if (generation === page) {
        ++snapshot;
        setState({ loading: false, subscriptionFailed: true, disconnected: true, error: error.message });
        paint();
      }
    }
  });
  return subscription;
}

function changed(frame) {
  if (!host || !['bots_changed', 'connection'].includes(frame.event)) return;
  const reason = frame.data?.reason || frame.state;
  const bridge = frame.event === 'connection';
  // A Bot stream resync can precede the runtime handshake, and a ready
  // runtime can precede recovery of the independent Bot event stream.
  if (botConnectionBlocked(frame) || (bridge && frame.runtime?.state === 'handshaking')) {
    ++snapshot;
    clearTimeout(refreshTimer);
    refreshTimer = null;
    if (bridge) state.connectionBlocked = true;
    else state.streamBlocked = true;
    setState({ loading: false, disconnected: true });
    paint();
    return;
  }
  if (bridge) {
    if (frame.runtime?.state === 'ready' && state.connectionBlocked) {
      state.connectionBlocked = false;
      void load();
    } else if (reason === 'connected' && (frame.resumed || !frame.runtime || frame.runtime.state === 'unverified')) {
      const token = snapshot;
      void subscribe().then(() => {
        if (token === snapshot) return load();
      });
    }
    return;
  }
  if (reason === 'reconnected' || reason === 'resync') state.streamBlocked = false;
  if (refreshTimer || state.streamBlocked || state.connectionBlocked) return;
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
  if (target.dataset.botAct === 'manager-tab' || target.dataset.botAct === 'view') {
    // Rebuilding the page detaches the clicked tab, so remember which tab
    // must receive focus again after paint.
    state.tabFocus = {
      act: target.dataset.botAct,
      value: target.dataset.botAct === 'manager-tab' ? target.dataset.tab : target.dataset.view,
    };
  }
  const page = generation;
  const pending = { navigation };
  state.busy = pending;
  target.disabled = true;
  void act(target.dataset.botAct, target.dataset, target).finally(() => {
    if (page === generation && state.busy === pending) state.busy = null;
    target.disabled = false;
  });
}

function keyboard(event) {
  if (state.view === 'needs' && event.key === 'Escape' && !event.isComposing && !state.busy) {
    event.preventDefault(); event.stopPropagation();
    ctx.close();
    return;
  }
  if (state.modal?.type === 'new-bot' && event.key === 'Tab') {
    const form = host?.querySelector('.bot-create');
    if (form) trapTab(form, event);
  }
  if (host && state.modal && event.key === 'Escape' && !state.busy && !event.isComposing) {
    event.preventDefault(); event.stopPropagation();
    closeModal();
  }
}

export function createBotsPage(context) {
  ctx = context;
  catalog = context.catalog || createModelCatalog(context.api);
  const page = {
    async open(targetHost, route = {}) {
      if (host) this.close();
      const current = ++generation;
      host = targetHost;
      state = { source: ctx.source(), bots: [], selectedBot: null, view: 'history', loading: true, ...route };
      if (route.view === 'tasks' && route.selectedBot) state.taskRoute = managerTaskRoute(route);
      host.addEventListener('click', click);
      host.addEventListener('keydown', keyboard);
      host.addEventListener('input', readDraft);
      host.addEventListener('change', readDraft);
      unsubscribe = ctx.api.onEvent(changed);
      paint();
      await subscribe();
      if (current === generation) await load();
      if (current === generation && state.modal?.type === 'new-bot') void ensureModalCatalog(state.modal, { refresh: true });
      else if (current === generation && state.manager && state.view === 'settings' && managerTab() === 'model' && state.settings) {
        void ensureSettingsCatalog({ refresh: true });
      }
      if (current === generation && route.lifecycleAction && selectedBot()) {
        await act(route.lifecycleAction, { id: route.selectedBot });
      }
    },
    close() {
      if (host && host === managerDialog) { closeManagerDialog(); return; }
      keepDraft();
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
      taskBoard = null;
      taskBoardTab = null;
      taskBoardHost = null;
      taskBoardLists = null;
      host?.replaceChildren();
      host = null;
      uncertain.clear();
      return subscription;
    },
    async openManager(route = {}) {
      if (managerDialog) closeManagerDialog();
      const active = document.activeElement;
      managerReturnFocus = active && active !== document.body && active !== document.documentElement && typeof active.focus === 'function'
        ? active : document.querySelector('#message');
      const dialog = document.createElement('dialog');
      dialog.className = 'bot-manager-dialog';
      dialog.setAttribute('aria-modal', 'true');
      dialog.setAttribute('aria-label', ui('助手管理', 'Assistant management'));
      dialog.addEventListener('cancel', event => {
        // Escape closes the inner modal first and keeps the manager mounted.
        if (!state.modal) return;
        event.preventDefault();
        closeModal();
      });
      managerDialog = dialog;
      managerOpened = true;
      openDialog(dialog, {
        returnFocus: () => managerReturnFocus,
        removeOnClose: true,
        onClose: () => {
          if (managerDialog !== dialog) return;
          managerReturnFocus = null;
          managerDialog = null;
          managerOpened = false;
          page.close();
        },
      });
      await page.open(dialog, { ...managerRoute(route), manager: true });
    },
    isManagerOpen() { return !!managerDialog; },
    closeManager() { closeManagerDialog(); },
    refresh() { return load({ silent: true }); },
  };
  closeManagerDialog = () => {
    const dialog = managerDialog;
    if (!dialog) return;
    if (!closeDialog(dialog, 'manager-close')) {
      managerDialog = null;
      managerReturnFocus = null;
      managerOpened = false;
      page.close();
      if (dialog.open) dialog.close();
      dialog.remove();
    }
  };
  return page;
}
