// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: settings, budget settings.
// Factory with explicit live-binding accessors passed through `deps`.
import { runtimeOf } from './connection-state.mjs';
import { botSessionTitle } from './bots.mjs';
import { productVersionLabel } from './presentation.mjs';
import { formatDateTime } from './schedules.mjs';
import { el, iconNode, iconButton, toast, openMenu, confirmDialog, openDialog, closeDialog } from './ui.mjs';
import { shortcutRows, SHORTCUT_HELP_NOTE } from './shortcuts.mjs';
import { PREFERENCES_CHANGED_EVENT } from './renderer-preferences.mjs';
export function createSettingsModule(deps) {
/* --------------------------------------------------------------- settings */

function openSettings(section = 'general') {
  deps.settingsSection = section;
  if (section === 'models') void deps.refreshProviders({ quiet: true });
  if (section === 'search') { deps.searchForm = null; deps.searchSaveNote = null; void deps.refreshSearchSettings(); }
  if (section === 'storage') openStorageSettings();
  if (section === 'presets') {
    void deps.refreshThinkingSettings();
    void deps.refreshBrowserSettings();
    deps.requestSkills({ quiet: true });
  }
  if (section === 'mcp') deps.openMcpPage();
  else deps.stopMcpPolling();
  renderSettings();
  const dialog = deps.$('settings-dialog');
  if (!dialog.open) {
    openDialog(dialog, {
      closeOnBackdrop: true,
      onClose: () => {
        deps.stopMcpPolling();
        deps.$('settings-content').dataset.section = '';
        settingsRuntimeProbe = null;
        deps.expandedProviders.clear();
        deps.scheduleBrowserSurface();
      },
    });
  }
  deps.$('settings-nav-list').querySelector('[aria-current="page"]')?.focus();
  if (section === 'general' && updateState.phase === 'idle') checkForUpdate();
  deps.scheduleBrowserSurface();
}
function closeSettings() {
  closeDialog(deps.$('settings-dialog'));
}

// Controls register an in-place painter so external preference updates refresh
// the open page without rebuilding DOM nodes (focus and unsaved drafts stay).
let preferenceBindings = [];

function bindPreference(paint) {
  if (typeof paint === 'function') preferenceBindings.push(paint);
}

function syncOpenPreferences() {
  const dialog = deps.$('settings-dialog');
  if (!dialog?.open || deps.settingsSection !== 'general') return;
  const content = deps.$('settings-content');
  if (!content || content.dataset.section !== 'general') return;
  for (const paint of preferenceBindings) paint();
}

if (globalThis.window?.addEventListener) {
  globalThis.window.addEventListener(PREFERENCES_CHANGED_EVENT, syncOpenPreferences);
}

function settingRow(label, desc, control, extra = null) {
  const row = el('div', 'setting-row');
  const copy = el('div', 'setting-copy');
  copy.append(el('div', 'setting-label', label));
  if (desc) copy.append(el('div', 'setting-desc', desc));
  row.append(copy);
  const wrap = el('div', 'setting-control');
  wrap.append(control);
  if (extra) wrap.append(extra);
  row.append(wrap);
  return row;
}

function menuControl(value, options, onChange, { disabled = false, label = '', read = null } = {}) {
  const button = el('button', 'select-button');
  button.type = 'button';
  button.disabled = disabled;
  button.setAttribute('aria-label', label);
  button.setAttribute('aria-haspopup', 'menu');
  const currentOption = options.find(option => option.value === value) ?? options[0];
  const displayValue = el('span', undefined, currentOption?.label ?? '');
  button.append(displayValue, iconNode('chevronDown', { size: 14, className: 'select-chevron' }));
  const paint = () => {
    if (typeof read !== 'function') return;
    const option = options.find(item => item.value === read()) ?? options[0];
    if (!option) return;
    value = option.value;
    if (displayValue.textContent !== option.label) displayValue.textContent = option.label;
  };
  bindPreference(paint);
  button.addEventListener('click', () => openMenu({
    anchor: button, align: 'end', width: 260,
    items: options.map(option => ({
      label: option.label, checked: option.value === value, disabled: option.disabled,
      badge: option.badge, onSelect: () => {
        value = option.value;
        displayValue.textContent = option.label;
        onChange(value);
        if (!button.isConnected) {
          deps.$('settings-content').querySelector(`.select-button[aria-label="${CSS.escape(label)}"]`)?.focus({ preventScroll: true });
        }
      },
    })),
  }));
  return button;
}

function switchControl(checked, onChange, { disabled = false, label = '', read = null } = {}) {
  const wrap = el('label', 'switch');
  const input = el('input');
  input.type = 'checkbox';
  input.checked = checked;
  input.disabled = disabled;
  if (label) input.setAttribute('aria-label', label);
  const paint = () => {
    if (typeof read !== 'function') return;
    const next = !!read();
    if (input.checked !== next) input.checked = next;
  };
  bindPreference(paint);
  input.addEventListener('change', () => {
    onChange(input.checked);
    if (!input.isConnected && label) {
      deps.$('settings-content').querySelector(`.switch input[aria-label="${CSS.escape(label)}"]`)?.focus({ preventScroll: true });
    }
  });
  wrap.append(input, el('span', 'switch-track'));
  return wrap;
}

function settingsNav() {
  const nav = deps.$('settings-nav-list');
  if (nav.childElementCount) {
    for (const button of nav.children) {
      const current = button.dataset.section === deps.settingsSection;
      button.setAttribute('aria-current', current ? 'page' : 'false');
      if (current) button.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
    return;
  }
  for (const [id, label, icon] of [
    ['general', '通用设置', 'settings'], ['models', '模型与 Provider', 'layers'],
    ['search', '网页搜索', 'search'],
    ['budget', '资源预算', 'sliders'],
    ['storage', '存储管理', 'archive'],
    ['mcp', 'MCP 服务', 'plugins'],
    ['presets', 'Agent 与技能', 'bot'],
  ]) {
    const button = el('button');
    button.type = 'button';
    button.dataset.section = id;
    button.setAttribute('aria-current', deps.settingsSection === id ? 'page' : 'false');
    button.append(iconNode(icon, { size: 16 }), el('span', undefined, label));
    button.addEventListener('click', () => {
      const enteringModels = id === 'models' && deps.settingsSection !== id;
      deps.settingsSection = id;
      if (enteringModels) void deps.refreshProviders({ quiet: true });
      if (id === 'mcp') deps.openMcpPage();
      else deps.stopMcpPolling();
      if (id === 'search') { deps.searchForm = null; deps.searchSaveNote = null; void deps.refreshSearchSettings(); }
      if (id === 'budget') { budgetForm = null; budgetSettingsView = null; budgetNote = null; void refreshBudgetSettings(); }
      if (id === 'storage') openStorageSettings();
      if (id === 'presets') {
        deps.agentOptionsForm = null; deps.agentOptionsNote = null;
        void deps.refreshAgentOptions();
        deps.requestSkills({ quiet: true });
      }
      renderSettings();
    });
    nav.append(button);
  }
  nav.querySelector('[aria-current="page"]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}

function renderSettings() {
  settingsNav();
  const content = deps.$('settings-content');
  const sameSection = content.dataset.section === deps.settingsSection;
  const priorScroll = content.scrollTop;
  preferenceBindings = [];
  content.replaceChildren();
  content.dataset.section = deps.settingsSection;
  if (deps.settingsSection === 'general') renderGeneralSettings(content);
  else if (deps.settingsSection === 'models') deps.renderModelSettings(content);
  else if (deps.settingsSection === 'search') deps.renderSearchSettings(content);
  else if (deps.settingsSection === 'budget') renderBudgetSettings(content);
  else if (deps.settingsSection === 'storage') renderStorageSettings(content);
  else if (deps.settingsSection === 'mcp') deps.renderMcpSettings(content);
  else deps.renderPresetSettings(content);
  content.scrollTop = sameSection ? priorScroll : 0;
}

function themeCards() {
  const group = el('div', 'theme-cards');
  group.setAttribute('role', 'radiogroup');
  group.setAttribute('aria-label', '外观');
  const entries = [];
  const paint = () => {
    const selected = deps.settings.theme;
    for (const { value, button } of entries) {
      const checked = value === selected;
      button.setAttribute('aria-checked', String(checked));
      button.tabIndex = checked ? 0 : -1;
    }
  };
  for (const [value, label, icon] of [['light', '浅色', 'sun'], ['dark', '深色', 'moon'], ['system', '跟随系统', 'monitor']]) {
    const button = el('button', 'theme-card');
    button.type = 'button';
    button.setAttribute('role', 'radio');
    button.setAttribute('aria-checked', String(deps.settings.theme === value));
    button.tabIndex = deps.settings.theme === value ? 0 : -1;
    button.append(iconNode(icon, { size: 16 }), el('span', undefined, label));
    entries.push({ value, button });
    button.addEventListener('click', () => {
      deps.settings.theme = value;
      deps.saveSettings();
      deps.applyTheme();
      paint();
    });
    group.append(button);
  }
  bindPreference(paint);
  group.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    const choices = [...group.children];
    const index = choices.indexOf(event.target);
    if (index < 0) return;
    event.preventDefault();
    const offset = ['ArrowLeft', 'ArrowUp'].includes(event.key) ? -1 : 1;
    const next = choices[(index + offset + choices.length) % choices.length];
    next.focus();
    next.click();
  });
  return group;
}

function fontSizeControl(value, min, max, onChange, { expander = false, read = null } = {}) {
  const wrap = el('div', 'font-size-control');
  const stepper = el('div', 'font-stepper');
  const displayValue = el('span', 'font-stepper-value', String(value));
  stepper.append(displayValue);
  const arrows = el('div', 'font-stepper-arrows');
  const up = el('button', 'font-stepper-arrow');
  up.type = 'button';
  up.setAttribute('aria-label', '增大字号');
  up.disabled = value >= max;
  up.append(iconNode('chevronUp', { size: 9 }));
  const down = el('button', 'font-stepper-arrow');
  down.type = 'button';
  down.setAttribute('aria-label', '减小字号');
  down.disabled = value <= min;
  down.append(iconNode('chevronDown', { size: 9 }));
  const paint = () => {
    if (typeof read !== 'function') return;
    const parsed = Number(read());
    if (!Number.isFinite(parsed)) return;
    const next = Math.max(min, Math.min(max, parsed));
    if (next === value) return;
    const active = document.activeElement;
    value = next;
    displayValue.textContent = String(value);
    up.disabled = value >= max;
    down.disabled = value <= min;
    // Disabling a focused arrow would drop focus to the body; keep focus in
    // the same stepper by moving it to the sibling arrow.
    if (active === up && up.disabled) down.focus({ preventScroll: true });
    else if (active === down && down.disabled) up.focus({ preventScroll: true });
  };
  bindPreference(paint);
  const adjust = (delta, source, other) => {
    value = Math.min(max, Math.max(min, value + delta));
    displayValue.textContent = String(value);
    const hadFocus = source === document.activeElement;
    up.disabled = value >= max;
    down.disabled = value <= min;
    if (hadFocus && source.disabled) other.focus({ preventScroll: true });
    onChange(value);
  };
  up.addEventListener('click', () => adjust(1, up, down));
  down.addEventListener('click', () => adjust(-1, down, up));
  arrows.append(up, down);
  stepper.append(arrows);
  wrap.append(stepper, el('span', 'font-size-unit', 'px'));
  if (expander) {
    const toggle = iconButton('chevronDown', '更多字体设置', { size: 12, className: 'font-expander', tooltip: '更多字体设置' });
    toggle.setAttribute('aria-expanded', String(deps.fontSettingsOpen));
    if (deps.fontSettingsOpen) toggle.classList.add('open');
    toggle.addEventListener('click', () => {
      deps.fontSettingsOpen = !deps.fontSettingsOpen;
      renderSettings();
      deps.$('settings-content').querySelector('.font-expander')?.focus({ preventScroll: true });
    });
    wrap.append(toggle);
  }
  return wrap;
}

function fontFamilyControl(value, onChange, label, read = null) {
  const input = el('input', 'settings-input');
  input.value = value ?? '';
  input.placeholder = '默认';
  input.maxLength = 200;
  input.setAttribute('aria-label', label);
  let committed = value ?? '';
  const commit = () => {
    if (input.value === committed) return;
    committed = input.value;
    onChange(input.value);
  };
  const paint = () => {
    if (typeof read !== 'function') return;
    const nextValue = read();
    const next = typeof nextValue === 'string' ? nextValue : '';
    // Never replace text the person is still editing (not blurred/committed).
    if (input.value !== committed) return;
    if (next === committed) return;
    committed = next;
    input.value = next;
  };
  input.addEventListener('change', commit);
  input.addEventListener('blur', () => { commit(); paint(); });
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); commit(); input.blur(); }
  });
  bindPreference(paint);
  return input;
}

let updateState = { phase: 'idle' };

function checkForUpdate() {
  if (deps.sideMode) return;
  if (updateState.phase === 'checking') return;
  updateState = { phase: 'checking' };
  paintUpdateControl();
  deps.api.checkUpdate().then(result => {
    updateState = result.available ? { phase: 'available', ...result } : { phase: 'current', ...result };
    paintUpdateControl();
  }).catch(() => {
    updateState = { phase: 'failed' };
    paintUpdateControl();
  });
}

function paintUpdateControl() {
  const badge = deps.$('sidebar-update');
  badge.hidden = updateState.phase !== 'available';
  if (!badge.hidden) {
    badge.replaceChildren(iconNode('download', { size: 13 }), el('span', undefined, '新版本'));
    badge.dataset.tooltip = `发现 v${updateState.latest}，查看更新`;
  }
  const row = deps.$('settings-dialog').open && deps.$('settings-content').querySelector('.desktop-update-indicator');
  if (!row) return;
  const hadFocus = row.contains(document.activeElement);
  row.replaceChildren(...updateControl().children);
  if (hadFocus) (row.querySelector('button') ?? row).focus({ preventScroll: true });
}

function updateControl() {
  const wrap = el('div', 'desktop-update-indicator');
  wrap.tabIndex = -1;
  wrap.setAttribute('aria-live', 'polite');
  if (updateState.phase === 'checking') {
    wrap.append(el('span', 'desktop-update-spinner'), el('span', 'desktop-update-label', '正在检查更新…'));
    return wrap;
  }
  if (updateState.phase === 'available') {
    wrap.append(iconNode('download', { size: 14 }), el('span', 'desktop-update-label', `新版本：v${updateState.latest}`));
    const view = el('button', 'button ghost small', '查看');
    view.type = 'button';
    view.title = `当前 v${updateState.current}；安装请运行 leveler update`;
    view.addEventListener('click', () => deps.action(() => deps.api.openExternal('https://github.com/dengmengmian/CodeLeveler/releases')));
    wrap.append(view);
    return wrap;
  }
  if (updateState.phase === 'current') {
    wrap.append(iconNode('check', { size: 14 }), el('span', 'desktop-update-label', `已是最新 · v${updateState.latest}`));
    const again = el('button', 'button ghost small', '重新检查');
    again.type = 'button';
    again.addEventListener('click', checkForUpdate);
    wrap.append(again);
    return wrap;
  }
  if (updateState.phase === 'failed') {
    wrap.append(el('span', 'desktop-update-dot'), el('span', 'desktop-update-label', '检查更新失败'));
    const retry = el('button', 'button ghost small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', checkForUpdate);
    wrap.append(retry);
    return wrap;
  }
  const check = el('button', 'button ghost small', '检查更新');
  check.type = 'button';
  check.addEventListener('click', checkForUpdate);
  wrap.append(check);
  return wrap;
}

function settingsBlock(title) {
  const block = el('section', 'settings-block');
  block.append(el('h3', 'settings-block-title', title));
  return block;
}

const STORAGE_CATEGORY_LABELS = {
  sessions: '会话和执行记录', media: '附件', artifacts: '工具产物', cache: '缓存',
  logs: '日志', memory: '长期记忆', other: '其他应用数据',
};
let storageUsage = null;
let storagePhase = 'idle';
let storageNotice = null;
let managedWorkspaceBase = null;
let managedWorkspacePending = false;
let managedWorkspaceError = null;
let storageOverviewSessions = null;
let storageSessions = null;
let storageSessionsLoading = false;
let storageSessionsError = false;
let storageSessionRequest = 0;
let storageSessionSearchTimer = null;
let storageSessionSearchComposing = false;
let storageSessionView = 'overview';
let storageSessionRequestedPage = 1;
let storageOverviewScroll = 0;
let storageSessionFilters = { sort: 'size', query: '', archive: 'all', workspace: null };
let storageSessionAction = null;
let storageSessionNotice = null;
const storageSelectedSessions = new Map();
const STORAGE_OVERVIEW_PAGE_SIZE = 5;
const STORAGE_SESSIONS_PAGE_SIZE = 20;

function storageSize(bytes) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${bytes.toLocaleString('zh-CN', { maximumFractionDigits: 1 })} ${units[unit]}`;
}

function paintStorageSettings() {
  if (!deps.$('settings-dialog').open || deps.settingsSection !== 'storage') return;
  const active = document.activeElement;
  const control = active?.dataset.storageControl;
  if (control === 'session-search' && storageSessionSearchComposing) return;
  storageSessionSearchComposing = false;
  const selection = control === 'session-search'
    ? [active.selectionStart, active.selectionEnd, active.selectionDirection] : null;
  renderSettings();
  if (!control) return;
  const content = deps.$('settings-content');
  const replacement = content.querySelector(`[data-storage-control="${CSS.escape(control)}"]:enabled`);
  const pageFallback = (control === 'next-page' || control === 'previous-page')
    ? content.querySelector('[data-storage-control="previous-page"]:enabled, [data-storage-control="next-page"]:enabled')
      ?? content.querySelector('[data-storage-control="session-search"]:enabled')
    : null;
  (replacement ?? pageFallback ?? deps.$('settings-nav-list').querySelector('[aria-current="page"]'))?.focus({ preventScroll: true });
  if (selection && replacement) replacement.setSelectionRange(...selection);
}

async function refreshStorageUsage() {
  if (storagePhase === 'loading' || storagePhase === 'cleaning') return;
  storagePhase = 'loading';
  paintStorageSettings();
  try {
    storageUsage = await deps.api.storageUsage();
    storagePhase = 'ready';
  } catch {
    storageUsage = null;
    storagePhase = 'error';
  }
  paintStorageSettings();
}

async function cleanStorage() {
  if (storagePhase !== 'ready' || !storageUsage?.preview_id || !storageUsage.reclaimable_entries) return;
  storagePhase = 'cleaning';
  storageNotice = null;
  paintStorageSettings();
  try {
    const result = await deps.api.cleanSafeStorage(storageUsage.preview_id);
    const notes = [`已释放 ${storageSize(result.freed_bytes)}。`];
    const removedFiles = result.removed_entries - (result.compacted_entries ?? 0);
    if (removedFiles > 0) notes.push(`清理 ${removedFiles} 项。`);
    if (result.compacted_entries) notes.push(`整理 ${result.compacted_entries} 个数据库。`);
    if (result.skipped_entries) notes.push(`跳过 ${result.skipped_entries} 项。`);
    if (result.failed_entries) notes.push(`${result.failed_entries} 项清理失败。`);
    storageNotice = { text: notes.join(' '), error: result.failed_entries > 0 };
  } catch {
    storageNotice = { text: '无法确认本次清理结果。请查看刷新后的占用。', error: true };
  }
  storagePhase = 'idle';
  await refreshStorageUsage();
}

async function updateManagedWorkspaceBase(method) {
  if (managedWorkspacePending) return;
  managedWorkspacePending = true;
  managedWorkspaceError = null;
  paintStorageSettings();
  try {
    const value = await deps.api[method]();
    if (typeof value?.path === 'string') managedWorkspaceBase = value;
  } catch {
    if (method === 'getManagedWorkspaceBase') managedWorkspaceBase = null;
    managedWorkspaceError = method === 'openManagedWorkspaceBase'
      ? '无法打开工作目录，请确认文件夹可访问。'
      : '无法读取或保存工作目录位置，请重试。';
  }
  managedWorkspacePending = false;
  paintStorageSettings();
}

function openStorageSettings() {
  storageSessionView = 'overview';
  storageOverviewScroll = 0;
  storageSessionSearchComposing = false;
  storageSessions = null;
  storageSelectedSessions.clear();
  storageSessionNotice = null;
  void refreshStorageUsage();
  void refreshStorageSessions();
  void updateManagedWorkspaceBase('getManagedWorkspaceBase');
}

function refreshStorageSettings() {
  void refreshStorageUsage();
  void refreshStorageSessions({ refresh: true });
}

function storageSessionKey(task) { return JSON.stringify([task.source_id, task.id]); }

async function refreshStorageSessions({ page = 1, refresh = false } = {}) {
  clearTimeout(storageSessionSearchTimer);
  storageSessionSearchTimer = null;
  const request = ++storageSessionRequest;
  const overview = storageSessionView === 'overview';
  const filters = overview ? { sort: 'size', query: '', archive: 'all', workspace: null } : storageSessionFilters;
  const requestedPage = overview ? 1 : page;
  storageSessionRequestedPage = requestedPage;
  storageSessionsLoading = true;
  storageSessionsError = false;
  paintStorageSettings();
  try {
    const result = await deps.api.storageSessions({
      page: requestedPage,
      page_size: overview ? STORAGE_OVERVIEW_PAGE_SIZE : STORAGE_SESSIONS_PAGE_SIZE, ...filters, refresh,
    });
    if (request !== storageSessionRequest) return;
    if (overview) storageOverviewSessions = result;
    else storageSessions = result;
    for (const task of result.sessions) {
      const key = storageSessionKey(task);
      if (!storageSelectedSessions.has(key)) continue;
      if (task.active) storageSelectedSessions.delete(key);
      else storageSelectedSessions.set(key, task);
    }
  } catch {
    if (request !== storageSessionRequest) return;
    storageSessionsError = true;
  }
  storageSessionsLoading = false;
  paintStorageSettings();
}

function changeStorageSessionView(view) {
  const content = deps.$('settings-content');
  if (view === 'all') storageOverviewScroll = content.scrollTop;
  storageSessionView = view;
  storageSessionFilters = { sort: 'size', query: '', archive: 'all', workspace: null };
  storageSessionNotice = null;
  storageSessions = null;
  storageSelectedSessions.clear();
  void refreshStorageSessions();
  content.scrollTop = view === 'all' ? 0 : storageOverviewScroll;
  content.querySelector(`[data-storage-control="${view === 'all' ? 'session-search' : 'manage-all'}"]`)?.focus({ preventScroll: true });
}

function setStorageSessionFilter(filter, value) {
  if (storageSessionFilters[filter] === value) return;
  storageSessionFilters = { ...storageSessionFilters, [filter]: value };
  if (filter !== 'sort') storageSelectedSessions.clear();
  storageSessionNotice = null;
  void refreshStorageSessions();
}

function scheduleStorageSessionSearch(query) {
  if (storageSessionFilters.query === query) return;
  storageSessionFilters = { ...storageSessionFilters, query };
  storageSelectedSessions.clear();
  storageSessionNotice = null;
  // Ignore a response for the previous query immediately, including during the debounce.
  storageSessionRequest += 1;
  clearTimeout(storageSessionSearchTimer);
  storageSessionSearchTimer = setTimeout(() => { void refreshStorageSessions(); }, 180);
}

async function exportStorageSession(task) {
  if (storageSessionAction || storageSessionsLoading || storageSessionSearchTimer !== null) return;
  storageSessionAction = 'export';
  storageSessionNotice = null;
  paintStorageSettings();
  try {
    const result = await deps.api.exportStoredConversation({ id: task.id, source_id: task.source_id });
    if (result.status === 'exported') storageSessionNotice = { text: '对话文本已导出。' };
    if (result.status === 'unknown') storageSessionNotice = { text: '未收到导出确认，请检查所选位置。', error: true };
  } catch {
    storageSessionNotice = { text: '无法导出。请确认会话有对话文本，并选择一个新文件名。', error: true };
  }
  storageSessionAction = null;
  paintStorageSettings();
}

async function deleteSelectedStorageSessions() {
  if (storageSessionAction || storageSessionsLoading || storageSessionsError || storageSessionSearchTimer !== null || deps.loading || deps.uncertain || !storageSessions) return;
  const selected = [...storageSelectedSessions.values()];
  const page = storageSessions.page;
  if (!selected.length) return;
  storageSessionAction = 'confirm';
  const confirmed = await confirmDialog({
    title: '删除选中的会话？',
    body: `将永久删除 ${selected.length} 个会话的记录和附件。导出仅包含当前保留的文本，已压缩内容可能只有摘要。工作文件会保留。`,
    confirm: '删除会话', danger: true,
  });
  if (!confirmed || deps.loading || deps.uncertain) {
    storageSessionAction = null;
    deps.$('settings-content').querySelector('[data-storage-control="delete-selected"]:enabled')?.focus({ preventScroll: true });
    return;
  }
  storageSessionAction = 'delete';
  storageSessionNotice = null;
  paintStorageSettings();
  let deleted = 0;
  let unknown = 0;
  let failed = 0;
  for (const task of selected) {
    try {
      if (await deps.removeStoredTask(task)) {
        storageSelectedSessions.delete(storageSessionKey(task));
        deleted += 1;
      } else {
        unknown += 1;
      }
    } catch {
      failed += 1;
    }
  }
  const summary = [`已删除 ${deleted} 个会话。`];
  if (failed) summary.push(`${failed} 个删除失败。`);
  if (unknown) summary.push(`${unknown} 个未收到删除确认。`);
  storageSessionNotice = { text: summary.join(' '), error: failed + unknown > 0 };
  await Promise.allSettled([deps.refreshTasks(), refreshStorageSessions({ page, refresh: true }), refreshStorageUsage()]);
  storageSessionAction = null;
  paintStorageSettings();
}

function storageButton(id, label, onClick, { primary = false, disabled = false } = {}) {
  const button = el('button', primary ? 'button primary' : 'button secondary', label);
  button.type = 'button';
  button.dataset.storageControl = id;
  button.disabled = disabled;
  button.addEventListener('click', onClick);
  return button;
}

function renderStorageSessionStatus(block, sessions) {
  if (storageSessionView === 'all' && storageSessionNotice) {
    const result = el('p', `settings-note ${storageSessionNotice.error ? 'settings-error' : 'settings-success'}`, storageSessionNotice.text);
    result.setAttribute('role', 'status');
    block.append(result);
  }
  if (storageSessionsLoading) {
    if (storageSessionView === 'overview' || !sessions?.total) {
      const status = el('p', 'settings-note', '正在读取会话…');
      status.setAttribute('role', 'status');
      block.append(status);
    }
  } else if (storageSessionsError) {
    const status = el('p', 'settings-note settings-error', '无法读取会话占用。');
    status.setAttribute('role', 'status');
    block.append(status);
  } else if (sessions?.incomplete) {
    block.append(el('p', 'settings-note', '部分会话来源未能读取。'));
  }
}

function renderStorageSessionOverview(content) {
  const block = settingsBlock('会话管理');
  const heading = el('div', 'storage-session-overview-head');
  heading.append(block.firstElementChild, storageButton('manage-all', '管理全部会话', () => changeStorageSessionView('all')));
  block.append(heading);
  renderStorageSessionStatus(block, storageOverviewSessions);
  if (storageOverviewSessions?.sessions.length) {
    block.append(el('p', 'settings-lead', `占用最大的 ${storageOverviewSessions.sessions.length} 个会话（估算）`));
    for (const task of storageOverviewSessions.sessions) {
      const row = el('div', 'storage-session-row storage-session-preview');
      const title = botSessionTitle(task.title) || '未命名会话';
      const copy = el('div', 'setting-copy');
      const label = el('div', 'setting-label', title);
      label.title = title;
      copy.append(label, el('div', 'setting-desc', formatDateTime(task.updated_at)));
      row.append(copy, el('span', 'storage-size', task.logical_bytes == null ? '占用未知' : storageSize(task.logical_bytes)));
      block.append(row);
    }
  } else if (!storageSessionsLoading && !storageSessionsError) {
    block.append(el('p', 'settings-note', '没有可管理的会话。'));
  }
  content.append(block);
}

function renderStorageSessionSearch(disabled) {
  const search = el('input', 'settings-input storage-session-search');
  search.type = 'text';
  search.maxLength = 512;
  search.value = storageSessionFilters.query;
  search.placeholder = '搜索会话标题、ID 或项目路径';
  search.setAttribute('aria-label', '搜索会话');
  search.dataset.storageControl = 'session-search';
  search.disabled = disabled;
  search.addEventListener('compositionstart', () => { storageSessionSearchComposing = true; });
  search.addEventListener('compositionend', () => {
    storageSessionSearchComposing = false;
    if (search.value === storageSessionFilters.query) paintStorageSettings();
    else scheduleStorageSessionSearch(search.value);
  });
  search.addEventListener('input', event => {
    if (!event.isComposing) scheduleStorageSessionSearch(search.value);
  });
  return search;
}

function renderStorageSessionPagination({ page, page_size: pageSize, total, sessions }) {
  const start = (page - 1) * pageSize + 1;
  const end = start + sessions.length - 1;
  const pagination = el('div', 'storage-session-pagination');
  const summary = el('span', 'settings-note', storageSessionsLoading ? '正在读取会话…' : `第 ${start}–${end} 条，共 ${total} 条`);
  summary.setAttribute('role', 'status');
  pagination.append(summary);
  for (const [id, label, target, atBoundary] of [
    ['previous-page', '上一页', page - 1, page <= 1],
    ['next-page', '下一页', page + 1, end >= total],
  ]) {
    const button = storageButton(id, label, () => {
      if (storageSessionsLoading || storageSessionSearchTimer !== null || storageSessionAction) return;
      void refreshStorageSessions({ page: target });
    }, { disabled: atBoundary || storageSessionAction !== null });
    if (storageSessionsLoading && !button.disabled) button.setAttribute('aria-disabled', 'true');
    pagination.append(button);
  }
  return pagination;
}

function renderStorageSessions(content) {
  const head = el('div', 'settings-page-head');
  const busy = storageSessionAction !== null;
  head.append(el('h2', undefined, '全部会话'),
    storageButton('storage-overview', '返回存储管理', () => changeStorageSessionView('overview'), { disabled: busy }));
  content.append(head);
  const block = el('section', 'settings-block');
  block.setAttribute('aria-label', '会话管理');
  const actions = el('div', 'storage-session-actions');
  const facets = storageSessions ?? storageOverviewSessions;
  const projects = [{ value: null, label: '全部项目' }];
  if (facets?.has_no_workspace) projects.push({ value: '', label: '无项目' });
  for (const project of facets?.projects ?? []) projects.push({ value: project, label: project });
  // Retain the selected filter if a reload removes the last session in that project.
  if (!projects.some(option => option.value === storageSessionFilters.workspace)) {
    const value = storageSessionFilters.workspace;
    projects.push({ value, label: value || '无项目' });
  }
  for (const [filter, label, options] of [
    ['workspace', '项目筛选', projects],
    ['archive', '归档状态', [{ value: 'all', label: '全部状态' }, { value: 'unarchived', label: '未归档' }, { value: 'archived', label: '已归档' }]],
    ['sort', '会话排序', [{ value: 'size', label: '占用从大到小' }, { value: 'recent', label: '最近使用优先' }]],
  ]) {
    const control = menuControl(storageSessionFilters[filter], options, value => setStorageSessionFilter(filter, value), { label, disabled: busy });
    control.dataset.storageControl = `filter-${filter}`;
    actions.append(control);
  }
  const unavailable = storageSessionsLoading || storageSessionsError || busy || storageSessionSearchTimer !== null;
  const count = storageSelectedSessions.size;
  actions.append(storageButton('delete-selected', count ? `删除选中会话 (${count})` : '删除选中会话', () => {
    void deleteSelectedStorageSessions();
  }, { disabled: unavailable || !count || deps.loading || deps.uncertain }));
  block.append(renderStorageSessionSearch(busy), actions,
    el('p', 'settings-lead', '会话大小按记录估算。Markdown 导出当前保留的文本，已压缩内容可能只有摘要。附件需要单独保存。'));
  content.append(block);
  renderStorageSessionStatus(block, storageSessions);
  if (storageSessionsError) {
    block.append(storageButton('retry-sessions', '重新读取会话', () => {
      void refreshStorageSessions({ page: storageSessionRequestedPage, refresh: true });
    }, { disabled: busy }));
    return;
  }
  if (storageSessions?.total) block.append(renderStorageSessionPagination(storageSessions));
  if (storageSessionsLoading || !storageSessions) return;
  const { sessions } = storageSessions;
  if (!sessions.length) block.append(el('p', 'settings-note', '没有符合条件的会话。'));

  for (const [index, task] of sessions.entries()) {
    const key = storageSessionKey(task);
    const title = botSessionTitle(task.title) || '未命名会话';
    const size = task.logical_bytes == null ? '占用未知' : `约 ${storageSize(task.logical_bytes)}`;
    const details = [size, formatDateTime(task.updated_at), task.primary_workspace ? deps.workspaceDisplayName(task.primary_workspace) : '',
      task.archived_at ? '已归档' : '', task.active ? '运行或等待中' : ''].filter(Boolean);
    const exportButton = storageButton(`export-${index}`, '导出当前文本', () => { void exportStorageSession(task); }, { disabled: unavailable });
    const row = el('div', 'storage-session-row');
    const checkbox = el('input');
    checkbox.type = 'checkbox';
    checkbox.checked = storageSelectedSessions.has(key);
    checkbox.disabled = unavailable || task.active;
    checkbox.dataset.storageControl = `select-${index}`;
    checkbox.setAttribute('aria-label', `选中会话：${title}`);
    checkbox.addEventListener('change', () => {
      if (checkbox.checked) storageSelectedSessions.set(key, task);
      else storageSelectedSessions.delete(key);
      paintStorageSettings();
    });
    row.append(checkbox, settingRow(title, details.join(' · '), exportButton));
    block.append(row);
  }
}

function renderStorageSettings(content) {
  if (storageSessionView === 'all') {
    renderStorageSessions(content);
    return;
  }
  const busy = storagePhase === 'loading' || storagePhase === 'cleaning';
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '存储管理'), storageButton('refresh', '刷新占用', refreshStorageSettings,
    { disabled: busy || storageSessionsLoading || !!storageSessionAction }));
  content.append(head);

  const status = el('p', `settings-note${storagePhase === 'error' || storageNotice?.error ? ' settings-error' : ''}`);
  status.setAttribute('role', 'status');
  if (storagePhase === 'error') status.textContent = '无法读取本机占用，请刷新重试。';
  else if (storagePhase === 'loading') status.textContent = '正在统计占用…';
  else if (storagePhase === 'cleaning') status.textContent = '正在安全清理…';
  if (status.textContent) content.append(status);
  if (storageNotice && !busy) {
    const result = el('p', `settings-note ${storageNotice.error ? 'settings-error' : 'settings-success'}`, storageNotice.text);
    result.setAttribute('role', 'status');
    content.append(result);
  }
  const knowledgeStorage = settingsBlock('知识空间');
  const paths = el('button', 'settings-shortcut-button', '配置存储路径');
  paths.type = 'button';
  paths.addEventListener('click', () => deps.action(() => deps.api.openMindspace({ settings: true })));
  knowledgeStorage.append(settingRow('本地存储', '在知识空间中查看或更换笔记、资料和状态目录', paths));

  content.append(knowledgeStorage);
  renderStorageSessionOverview(content);
  if (storageUsage) {
    const usage = settingsBlock('应用占用');
    const amount = bytes => el('span', 'storage-size', storageSize(bytes));
    usage.append(settingRow('合计', null, amount(storageUsage.total_bytes)));
    for (const { kind, bytes } of storageUsage.categories) {
      usage.append(settingRow(STORAGE_CATEGORY_LABELS[kind] ?? '其他应用数据', null, amount(bytes)));
    }
    if (storageUsage.incomplete) usage.append(el('p', 'settings-note', '部分目录无法读取，占用仅包含已统计的项目。'));
    const cleanup = settingsBlock('可安全释放');
    const count = storageUsage.reclaimable_entries;
    if (storageUsage.compaction_entries) {
      cleanup.append(el('p', 'settings-lead', `包含 ${storageUsage.compaction_entries} 个数据库的可回收空间，约 ${storageSize(storageUsage.compaction_bytes)}。`));
    }
    cleanup.append(settingRow(count ? `${storageSize(storageUsage.reclaimable_bytes)} · ${count} 项` : '当前没有可安全清理的项目。',
      count ? '仅清理可回收的应用数据，保留聊天记录和工作文件。' : null,
      storageButton('clean', '安全清理', () => { void cleanStorage(); },
        { primary: true, disabled: busy || !count || !storageUsage.preview_id })));
    content.append(usage, cleanup);
  }

  const files = settingsBlock('工作文件');
  const workspacePath = managedWorkspaceBase?.path;
  const label = workspacePath ?? (managedWorkspacePending ? '正在读取默认位置…' : '默认位置暂不可用');
  const workspaceActions = document.createDocumentFragment();
  workspaceActions.append(
    storageButton('open-workspace', '打开存放位置', () => { void updateManagedWorkspaceBase('openManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending || !workspacePath }),
    storageButton('choose', '更改位置', () => { void updateManagedWorkspaceBase('chooseManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending }),
  );
  if (managedWorkspaceBase?.custom || (!managedWorkspaceBase && managedWorkspaceError)) {
    workspaceActions.append(storageButton('reset', '恢复默认', () => { void updateManagedWorkspaceBase('resetManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending }));
  }
  files.append(settingRow('新建无项目会话的位置', label, workspaceActions));
  if (typeof storageUsage?.managed_workspace_bytes === 'number') {
    files.append(settingRow('已关联会话的工作文件', '已删除会话保留的文件可从「打开存放位置」查看。',
      el('span', 'storage-size', storageSize(storageUsage.managed_workspace_bytes))));
  }
  if (managedWorkspaceError) files.append(el('p', 'settings-note settings-error', managedWorkspaceError));
  content.append(files);
}

function renderGeneralSettings(content) {
  const appearance = settingsBlock('外观');
  appearance.append(themeCards());
  appearance.append(settingRow('字号大小', '仅影响会话内容的字号', fontSizeControl(deps.settings.fontSize, 10, 22, value => {
    deps.settings.fontSize = value; deps.saveSettings(); deps.applyContentFont();
  }, { expander: true, read: () => deps.settings.fontSize })));
  if (deps.fontSettingsOpen) {
    appearance.append(settingRow('文本字体', '用逗号分隔多个字体；留空使用默认字体', fontFamilyControl(deps.settings.textFontFamily, value => {
      deps.settings.textFontFamily = value; deps.saveSettings(); deps.applyContentFont();
    }, '文本字体', () => deps.settings.textFontFamily)));
    appearance.append(settingRow('代码字体', '用于代码块、行内代码和工具输出', fontFamilyControl(deps.settings.codeFontFamily, value => {
      deps.settings.codeFontFamily = value; deps.saveSettings(); deps.applyContentFont();
    }, '代码字体', () => deps.settings.codeFontFamily)));
    appearance.append(settingRow('代码字号', '仅影响代码块、行内代码和工具输出', fontSizeControl(deps.settings.codeFontSize, 10, 16, value => {
      deps.settings.codeFontSize = value; deps.saveSettings(); deps.applyContentFont();
    }, { read: () => deps.settings.codeFontSize })));
    appearance.append(settingRow('终端字体', '用于侧边栏终端', fontFamilyControl(deps.settings.terminalFontFamily, value => {
      deps.settings.terminalFontFamily = value; deps.saveSettings(); deps.applyContentFont();
    }, '终端字体', () => deps.settings.terminalFontFamily)));
    appearance.append(settingRow('终端字号', '仅影响侧边栏终端', fontSizeControl(deps.settings.terminalFontSize, 10, 20, value => {
      deps.settings.terminalFontSize = value; deps.saveSettings(); deps.applyContentFont();
    }, { read: () => deps.settings.terminalFontSize })));
    appearance.append(settingRow('终端 GPU 加速', '自动使用 WebGL。遇到显示异常时可关闭。', menuControl(deps.settings.terminalGpu ? 'auto' : 'off', [
      { value: 'auto', label: '自动' }, { value: 'off', label: '关闭' },
    ], value => {
      deps.settings.terminalGpu = value === 'auto'; deps.saveSettings(); deps.applyContentFont();
    }, { label: '终端 GPU 加速', read: () => deps.settings.terminalGpu ? 'auto' : 'off' })));
  }

  const session = settingsBlock('会话');
  session.append(settingRow('权限', '新会话的默认权限模式', menuControl(deps.settings.defaultPermission, deps.PERMISSION_MODES.map(([value, label]) => ({ value, label })), value => {
    deps.settings.defaultPermission = value; deps.saveSettings();
    if (!deps.current) deps.renderComposerMeta();
    toast('默认权限已更新', { tone: 'success', holdMs: 1600 });
  }, { label: '权限', read: () => deps.settings.defaultPermission })));
  const memoryOpen = el('button', 'button secondary', '打开记忆');
  memoryOpen.type = 'button';
  memoryOpen.disabled = !deps.current;
  memoryOpen.title = deps.current ? '查看本会话的长期记忆' : '打开会话后可用';
  memoryOpen.setAttribute('aria-label', deps.current ? '打开长期记忆' : '打开长期记忆（打开会话后可用）');
  memoryOpen.addEventListener('click', () => { if (deps.current) deps.openMemoryDialog(); });
  session.append(settingRow('长期记忆', '查看、整理或遗忘 Markdown 记忆笔记（全局、项目与 Bot）', memoryOpen));
  session.append(settingRow('网页链接默认打开方式', '对话里的链接在哪里打开', menuControl(deps.settings.linkOpen, [
    { value: 'side', label: '应用内侧边栏' }, { value: 'system', label: '默认浏览器' },
  ], value => { deps.settings.linkOpen = value; deps.saveSettings(); }, { label: '网页链接默认打开方式', read: () => deps.settings.linkOpen })));
  session.append(settingRow('繁忙时的发送行为', '运行中 Enter 的行为。⌘↩ 用另一种。', menuControl(deps.settings.busySend, [
    { value: 'queue', label: '排队发送' }, { value: 'steer', label: '插话发送' },
  ], value => { deps.settings.busySend = value; deps.saveSettings(); deps.renderComposerMeta(); deps.controls(); }, { label: '繁忙时的发送行为', read: () => deps.settings.busySend })));
  session.append(settingRow('性能与用量', '用量信息的详细程度', menuControl(deps.settings.performance, [
    { value: 'detailed', label: '详细' }, { value: 'compact', label: '简洁' },
  ], value => { deps.settings.performance = value; deps.saveSettings(); deps.renderConversation(); deps.renderContextMeter(); }, { label: '性能与用量', read: () => deps.settings.performance })));

  const system = settingsBlock('系统');
  const shortcuts = el('button', 'settings-shortcut-button', '查看快捷键');
  shortcuts.type = 'button';
  shortcuts.addEventListener('click', () => showShortcuts());
  system.append(settingRow('快捷键', '当前可用的快捷键和输入操作', shortcuts));
  const updateRow = settingRow('Runtime 更新', '检查命令行 Runtime 的可用版本', updateControl());
  updateRow.classList.add('setting-row-compact');
  system.append(updateRow);
  content.append(appearance, session, system);
  const footer = el('div', 'settings-footer');
  const runtime = el('span', 'settings-runtime');
  runtime.setAttribute('role', 'status');
  footer.append(el('span', 'settings-product-version'), runtime);
  content.append(footer);
  paintSettingsRuntime();
}

let settingsRuntimeProbe = null;
const RUNTIME_CONNECTION_LABELS = {
  connecting: '正在连接…',
  starting: '正在启动…',
  disconnected: '连接已断开',
  reconnecting: '正在重连…',
  restoring: '正在恢复会话…',
  restore_failed: '会话恢复失败',
  failed: '连接失败',
  closed: '连接已关闭',
  handshaking: '正在连接 Runtime…',
  incompatible: '协议不兼容',
  unavailable: 'Runtime 不可用',
  unverified: '打开会话后连接',
};

function paintSettingsRuntime() {
  const content = deps.$('settings-content');
  if (content.dataset.section !== 'general') return;
  const runtime = content.querySelector('.settings-runtime');
  if (!runtime) return;
  const productVersion = deps.$('brand-version').textContent;
  const version = content.querySelector('.settings-product-version');
  const versionText = `版本 ${productVersion || '未知'}`;
  if (version.textContent !== versionText) version.textContent = versionText;

  const sessionId = deps.current?.session.id;
  const runtimeState = runtimeOf(deps.connectionState);
  let state = deps.connectionState.state;
  let label = RUNTIME_CONNECTION_LABELS[state] ?? '连接状态未知';
  if (state === 'connected') {
    if (runtimeState.state === 'incompatible') {
      state = 'incompatible'; label = RUNTIME_CONNECTION_LABELS.incompatible;
    } else if (runtimeState.state === 'unavailable') {
      state = 'unavailable'; label = RUNTIME_CONNECTION_LABELS.unavailable;
    } else if (runtimeState.state === 'restore_failed') {
      state = 'restore_failed'; label = RUNTIME_CONNECTION_LABELS.restore_failed;
    } else if (runtimeState.state === 'reconnecting') {
      state = 'reconnecting'; label = RUNTIME_CONNECTION_LABELS.reconnecting;
    } else if (runtimeState.state === 'handshaking') {
      state = 'handshaking'; label = RUNTIME_CONNECTION_LABELS.handshaking;
    } else if (runtimeState.state === 'ready') {
      const runtimeVersion = runtimeState.version ? ` · ${productVersionLabel(runtimeState.version) || runtimeState.version}` : '';
      label = `已连接${runtimeVersion}${runtimeState.build_differs ? '（与 Desktop 构建不同）' : ''}`;
    } else if (deps.openingTask) {
      state = 'opening';
      label = '正在打开会话…';
    } else if (!sessionId) {
      state = 'idle';
      label = '打开会话后连接';
    } else {
      if (settingsRuntimeProbe?.sessionId !== sessionId) {
        const probe = { sessionId, state: 'reading', label: '正在读取版本…' };
        settingsRuntimeProbe = probe;
        void deps.api.runtimeInfo().then(info => {
          probe.state = 'connected';
          probe.label = info?.version ? `已连接 · ${productVersionLabel(info.version) || info.version}` : '已连接';
        }, () => {
          probe.state = 'unknown';
          probe.label = '连接状态未确认';
        }).then(() => {
          if (settingsRuntimeProbe === probe) paintSettingsRuntime();
        });
      }
      ({ state, label } = settingsRuntimeProbe);
    }
  }
  runtime.dataset.state = state;
  const text = `Runtime：${label}`;
  if (runtime.textContent !== text) runtime.textContent = text;
}


/* ------------------------------------------------------------ budget settings */

let budgetSettingsView = null;
let budgetForm = null;
let budgetNote = null;

async function refreshBudgetSettings() {
  try {
    budgetSettingsView = await deps.api.budgetSettings();
    const global = budgetSettingsView.global ?? {};
    budgetForm = {
      max_model_tokens: global.max_model_tokens == null ? '' : String(global.max_model_tokens),
      max_cost_usd: global.max_cost_usd_micros == null ? '' : String(global.max_cost_usd_micros / 1_000_000),
      max_duration_minutes: global.max_duration_seconds == null ? '' : String(global.max_duration_seconds / 60),
      soft_limit_percent: global.soft_limit_percent == null ? '' : String(global.soft_limit_percent),
    };
  } catch (error) {
    budgetSettingsView = { error: error.message };
    budgetForm = null;
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'budget') renderSettings();
}

function budgetScopeText(view, key) {
  const label = { max_model_tokens: 'Token', max_cost_usd_micros: '费用', max_duration_seconds: '时长', soft_limit_percent: '提醒阈值' }[key];
  const fmt = value => key === 'max_cost_usd_micros'
    ? deps.budgetCostText(value)
    : key === 'max_duration_seconds' ? deps.budgetDurationText((value ?? 0) * 1000)
      : key === 'soft_limit_percent' ? `${value}%` : deps.budgetTokenText(value);
  const effective = view.effective?.[key];
  const global = view.global?.[key];
  const project = view.project?.[key];
  const source = project != null ? '项目覆盖' : global != null ? '全局默认' : '未设置';
  return `${label}：${effective == null ? '未设置（不限制）' : fmt(effective)} · 来源 ${source}`;
}

function budgetNumberField(key, label, unit, placeholder, step = '1') {
  const wrap = el('div', 'budget-number');
  const input = el('input', 'settings-input budget-input');
  input.type = 'number';
  input.min = '0';
  input.step = step;
  input.value = budgetForm?.[key] ?? '';
  input.placeholder = placeholder;
  input.setAttribute('aria-label', label);
  input.addEventListener('input', () => { if (budgetForm) budgetForm[key] = input.value; });
  wrap.append(input, el('span', 'budget-unit', unit));
  return wrap;
}

function budgetDraftFromForm() {
  const parse = (key, scale = 1) => {
    const raw = String(budgetForm?.[key] ?? '').trim();
    if (!raw) return null;
    const value = Number(raw);
    if (!Number.isFinite(value) || value < 0) throw new Error('预算数值必须是非负数或留空');
    const scaled = Math.round(value * scale);
    if (!Number.isSafeInteger(scaled) || scaled > 1e12) throw new Error('预算数值过大');
    return scaled;
  };
  const draft = {
    max_model_tokens: parse('max_model_tokens'),
    max_cost_usd_micros: parse('max_cost_usd', 1_000_000),
    max_duration_seconds: parse('max_duration_minutes', 60),
    soft_limit_percent: parse('soft_limit_percent'),
  };
  if (draft.soft_limit_percent != null && (draft.soft_limit_percent < 1 || draft.soft_limit_percent > 100)) {
    throw new Error('提醒阈值必须在 1 到 100 之间');
  }
  return draft;
}

async function saveBudgetSettings({ reset = false } = {}) {
  if (!budgetForm) return;
  try {
    const draft = reset
      ? { max_model_tokens: null, max_cost_usd_micros: null, max_duration_seconds: null, soft_limit_percent: null }
      : budgetDraftFromForm();
    const result = await deps.api.saveBudget(draft);
    budgetSettingsView = result;
    const global = result.global ?? {};
    budgetForm = {
      max_model_tokens: global.max_model_tokens == null ? '' : String(global.max_model_tokens),
      max_cost_usd: global.max_cost_usd_micros == null ? '' : String(global.max_cost_usd_micros / 1_000_000),
      max_duration_minutes: global.max_duration_seconds == null ? '' : String(global.max_duration_seconds / 60),
      soft_limit_percent: global.soft_limit_percent == null ? '' : String(global.soft_limit_percent),
    };
    budgetNote = {
      tone: 'success',
      text: result.runtime_reload
        ? '已保存，下一回合生效。'
        : '已保存。Runtime 下次启动时读取。',
    };
    toast('预算设置已保存', { tone: 'success', holdMs: 1800 });
    deps.refreshBudget();
  } catch (error) {
    budgetNote = { tone: 'error', text: error.message };
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'budget') renderSettings();
}

function renderBudgetSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '资源预算'));
  content.append(head, el('p', 'settings-lead', '留空为不限制。达到硬限制会停止这次运行，软阈值只提醒。下一回合生效。'));
  if (!budgetForm) {
    if (budgetSettingsView?.error) content.append(el('p', 'settings-note settings-error', `读取预算设置失败：${budgetSettingsView.error}`));
    else content.append(el('p', 'settings-note', '读取中…'));
    return;
  }
  const view = budgetSettingsView ?? {};
  const group = el('div', 'settings-group');
  group.append(el('h3', 'settings-group-title', '全局默认'));
  group.append(settingRow('Token 上限', '输入与输出合计', budgetNumberField('max_model_tokens', 'Token 上限', 'tokens', '不限制')));
  group.append(settingRow('费用上限', '按模型价格计算', budgetNumberField('max_cost_usd', '费用上限', 'USD', '不限制', '0.000001')));
  group.append(settingRow('时长上限', '单次运行', budgetNumberField('max_duration_minutes', '时长上限', '分钟', '不限制')));
  group.append(settingRow('软提醒阈值', '只提醒，不停止', budgetNumberField('soft_limit_percent', '软提醒阈值', '%', '默认 80')));
  content.append(group);

  const effective = el('div', 'settings-group');
  effective.append(el('h3', 'settings-group-title', '当前生效值'));
  for (const key of ['max_model_tokens', 'max_cost_usd_micros', 'max_duration_seconds', 'soft_limit_percent']) {
    const row = el('div', 'budget-effective-row');
    row.append(el('span', 'budget-effective-text', budgetScopeText(view, key)));
    effective.append(row);
  }
  if (view.project_invalid) {
    effective.append(el('p', 'settings-note settings-error', `项目配置无法解析，Runtime 会退回全局默认：${view.project_config_path ?? '.leveler/config.yaml'}`));
  } else if (view.project_present) {
    const overridden = ['max_model_tokens', 'max_cost_usd_micros', 'max_duration_seconds', 'soft_limit_percent']
      .filter(key => view.project?.[key] != null).length;
    effective.append(el('p', 'settings-note', `当前工作区${overridden ? `有 ${overridden} 项覆盖` : '没有项目覆盖'}，写在 ${view.project_config_path ?? '.leveler/config.yaml'}。这里只读。`));
  } else {
    effective.append(el('p', 'settings-note', '当前工作区没有预算覆盖。'));
  }
  if (view.global_error) effective.append(el('p', 'settings-note settings-error', `全局配置无法解析：${view.global_error}`));
  if (budgetNote) effective.append(el('p', `settings-note ${budgetNote.tone === 'error' ? 'settings-error' : 'settings-success'}`, budgetNote.text));
  content.append(effective);

  const actions = el('div', 'settings-actions');
  const save = el('button', 'button primary', '保存');
  save.type = 'button';
  save.addEventListener('click', () => { void saveBudgetSettings(); });
  const reset = el('button', 'button secondary', '清除全局上限');
  reset.type = 'button';
  reset.addEventListener('click', () => { void saveBudgetSettings({ reset: true }); });
  actions.append(save, reset);
  content.append(actions);
}

function showShortcuts() {
  const list = el('dl', 'shortcut-list');
  for (const row of shortcutRows(document.documentElement.dataset.platform)) {
    const term = el('dt', undefined, row.label);
    term.title = row.title;
    term.setAttribute('aria-label', row.ariaLabel);
    const binding = el('dd');
    binding.title = row.title;
    binding.append(el('kbd', undefined, row.keys));
    list.append(term, binding);
  }
  const note = el('p', 'shortcut-note', SHORTCUT_HELP_NOTE);
  deps.showHelpDialog('shortcuts-dialog', '快捷键', '关闭快捷键', [note, list]);
}
  return {
    openSettings,
    closeSettings,
    settingRow,
    menuControl,
    switchControl,
    renderSettings,
    checkForUpdate,
    get settingsRuntimeProbe() { return settingsRuntimeProbe; },
    set settingsRuntimeProbe(nextValue) { settingsRuntimeProbe = nextValue; },
    paintSettingsRuntime,
    showShortcuts,
  };
}