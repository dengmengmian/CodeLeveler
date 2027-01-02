// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: cross-session memory.
// Factory with explicit live-binding accessors passed through `deps`.
import { renderMarkdown } from './markdown.mjs';
import { withoutManagedMetadataLines } from './mindspace/frontmatter.mjs';
import { sanitizeOutputText } from './presentation.mjs';
import { el, iconNode, iconButton, toast, confirmDialog, copyText, openDialog, closeDialog } from './ui.mjs';
import { MEMORY_ACTION_SETTLE_MS } from './memory-action.mjs';
export function createMemoryModule(deps) {
/* ------------------------------------------------------- cross-session memory */

const MEMORY_SCOPE_LABELS = { global: '全局', workspace: '项目与 Bot' };
const MEMORY_LOGICAL_SCOPE_LABELS = { global: '全局', project: '项目', bot: 'Bot', bot_project: 'Bot × 项目' };
const MEMORY_CATEGORY_LABELS = {
  profile: '关于我', preferences: '个人偏好', relationships: '关系', experiences: '经历',
  decisions: '项目决策', daily: '日常', general: '通用',
};
const MEMORY_STATE_LABELS = { active: '有效', draft: '待确认', archived: '已归档' };

function defaultMemoryFilters() {
  return { scope: 'all', category: 'all', state: 'all', query: '' };
}

/** Logical scope comes from the authoritative directory layout, never from
 * frontmatter. The runtime projections only carry the legacy bucket scope, so
 * the page derives the finer label for display/filtering without changing
 * which files the runtime disclosed. */
function memoryLogicalScope(path) {
  const parts = String(path ?? '').split('/');
  if (parts[0] === '06-Memory' && parts[1] === 'Bots') {
    return parts[3] === 'Projects' ? 'bot_project' : 'bot';
  }
  if (parts[0] === '06-Memory' && parts[1] === 'Projects') return 'project';
  return 'global';
}

function memoryLogicalCategory(path) {
  const parts = String(path ?? '').split('/');
  let index = 1;
  if (parts[1] === 'Bots') index = parts[3] === 'Projects' ? 5 : 3;
  else if (parts[1] === 'Projects') index = 3;
  return MEMORY_CATEGORY_LABELS[parts[index]] ? parts[index] : 'general';
}

function memoryLogicalState(file) {
  if (file.kind === 'observation') return 'draft';
  if (file.kind === 'archive') return 'archived';
  return 'active';
}

function memoryMatchesFilters(file, filters) {
  if (filters.scope !== 'all' && memoryLogicalScope(file.path) !== filters.scope) return false;
  if (filters.category !== 'all' && memoryLogicalCategory(file.path) !== filters.category) return false;
  if (filters.state !== 'all' && memoryLogicalState(file) !== filters.state) return false;
  const query = filters.query.trim().toLowerCase();
  if (query) {
    const haystack = `${file.path} ${memoryLogicalScope(file.path)} ${MEMORY_CATEGORY_LABELS[memoryLogicalCategory(file.path)] ?? ''}`.toLowerCase();
    if (!haystack.includes(query)) return false;
  }
  return true;
}

function memoryFiltersActive(filters) {
  return filters.scope !== 'all' || filters.category !== 'all' || filters.state !== 'all' || filters.query.trim() !== '';
}

function memoryFilterSelect(label, value, options, onChange) {
  const wrapper = el('label', 'memory-filter');
  wrapper.append(el('span', 'memory-filter-label', label));
  const select = el('select', 'memory-filter-select');
  select.setAttribute('aria-label', label);
  for (const [optionValue, optionLabel] of options) {
    const option = el('option', undefined, optionLabel);
    option.value = optionValue;
    if (optionValue === value) option.selected = true;
    select.append(option);
  }
  select.addEventListener('change', () => onChange(select.value));
  wrapper.append(select);
  return wrapper;
}
const MEMORY_KIND_LABELS = { manifest: '索引', topic: '记忆', observation: '待确认', archive: '归档', other: '文件' };
const MEMORY_ACTIVITY_LABELS = { idle: '空闲', capturing: '正在捕获', dreaming: '正在整理', failed: '上次记忆任务失败' };
/** The runtime answers a memory query immediately; a missed answer is unknown. */
const MEMORY_STATUS_TIMEOUT_MS = 15000;
const MEMORY_POLL_INTERVAL_MS = 4000;

function memorySessionId() {
  return deps.current?.session?.id ?? null;
}

function memoryFileFor(scope, path) {
  const status = deps.memoryView.status;
  const bucket = status ? (scope === 'global' ? status.global : status.workspace) : null;
  return bucket?.files?.find(file => file.scope === scope && file.path === path) ?? null;
}

function clearMemoryTimers() {
  if (deps.memoryView.statusTimer) { clearTimeout(deps.memoryView.statusTimer); deps.memoryView.statusTimer = null; }
}

function stopMemoryPolling() {
  if (!deps.memoryView.pollTimer) return;
  clearInterval(deps.memoryView.pollTimer);
  deps.memoryView.pollTimer = null;
}

/**
 * Drop the projection when the selected session changes. A memory answer is
 * bound to one session's stream, so it cannot paint another session's page.
 */
function resetMemoryForSessionChange() {
  stopMemoryPolling();
  clearMemoryTimers();
  if (deps.memoryActions.drop()) {
    // The outcome arrives on the old session's stream; this page can no longer
    // observe it, so it is unknown here rather than assumed to have finished.
    clearTimeout(deps.memoryActionTimer);
    deps.memoryActionTimer = null;
    toast('已切换会话；上一个记忆操作的结果未在本页确认。', { tone: 'warning', holdMs: 5000 });
  }
  if (deps.memoryView.dialog) {
    const dialog = deps.memoryView.dialog;
    closeDialog(dialog, 'session-change');
    // Settle any projection state even if the dialog was not tracked by openDialog.
    deps.memoryView = deps.emptyMemoryView();
    dialog.remove();
    return;
  }
  deps.memoryView = deps.emptyMemoryView();
}

function openMemoryDialog() {
  if (!memorySessionId()) { deps.composerError('请先选择或新建会话'); return; }
  if (deps.memoryView.dialog) { requestMemoryStatus({ silent: true }); return; }
  const dialog = el('dialog', 'modal memory-dialog');
  dialog.id = 'memory-dialog';
  dialog.setAttribute('aria-label', '记忆');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '记忆（MindSpace Markdown）'));
  const close = iconButton('close', '关闭记忆', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'memory-body');
  const actions = el('div', 'memory-actions');
  card.append(head, body, actions);
  dialog.append(card);
  deps.memoryView.dialog = dialog;
  close.addEventListener('click', () => dialog.close());
  deps.memoryView.loading = true;
  paintMemoryDialog({ force: true });
  openDialog(dialog, {
    removeOnClose: true,
    onClose: () => {
      // A session switch may already have replaced this projection; only the
      // dialog that still owns it may reset its state.
      if (deps.memoryView.dialog !== dialog) return;
      stopMemoryPolling();
      clearMemoryTimers();
      deps.memoryView = deps.emptyMemoryView();
    },
  });
  requestMemoryStatus();
  startMemoryPolling();
}

function startMemoryPolling() {
  if (deps.memoryView.pollTimer) return;
  deps.memoryView.pollTimer = setInterval(() => {
    // Capture and Dream advance asynchronously. The runtime is the only
    // authority for both, so the open page re-reads its projection instead of
    // extrapolating from an earlier answer.
    if (!deps.memoryView.dialog || document.hidden || deps.memoryView.statusQuery) return;
    requestMemoryStatus({ silent: true });
  }, MEMORY_POLL_INTERVAL_MS);
}

function requestMemoryStatus({ silent = false } = {}) {
  const sessionId = memorySessionId();
  if (!sessionId || !deps.memoryView.dialog || deps.memoryView.statusQuery) return;
  const queryId = crypto.randomUUID();
  deps.memoryView.statusQuery = queryId;
  if (!silent) {
    deps.memoryView.loading = true;
    deps.memoryView.error = null;
    paintMemoryDialog();
  }
  deps.memoryView.statusTimer = setTimeout(() => {
    if (deps.memoryView.statusQuery !== queryId) return;
    deps.memoryView.statusQuery = null;
    deps.memoryView.statusTimer = null;
    deps.memoryView.loading = false;
    deps.memoryView.error = '15 秒内没有收到运行时记忆状态。';
    paintMemoryDialog();
  }, MEMORY_STATUS_TIMEOUT_MS);
  deps.deliver({ type: 'query_memory', session_id: sessionId, query_id: queryId }).catch(error => {
    if (deps.memoryView.statusQuery !== queryId) return;
    clearTimeout(deps.memoryView.statusTimer);
    deps.memoryView.statusTimer = null;
    deps.memoryView.statusQuery = null;
    deps.memoryView.loading = false;
    deps.memoryView.error = error.message;
    paintMemoryDialog();
  });
}

function onMemoryLoaded(queryId, status) {
  if (deps.memoryView.statusQuery !== queryId) return; // a stale answer never paints
  clearTimeout(deps.memoryView.statusTimer);
  deps.memoryView.statusTimer = null;
  deps.memoryView.statusQuery = null;
  deps.memoryView.status = status ?? null;
  deps.memoryView.loading = false;
  // An action's failure detail outlives this poll; only a refresh or the next
  // action clears it. Painting a successful status must not erase it.
  // A file the new listing no longer has cannot stay selected or previewed.
  if (deps.memoryView.selected && !memoryFileFor(deps.memoryView.selected.scope, deps.memoryView.selected.path)) {
    deps.memoryView.selected = null;
    deps.memoryView.preview = null;
    deps.memoryView.previewLoading = false;
    deps.memoryView.previewError = null;
    deps.memoryView.previewQuery = null;
  }
  paintMemoryDialog();
}

function readMemoryPreview(scope, path) {
  const sessionId = memorySessionId();
  if (!sessionId) return;
  deps.memoryView.selected = { scope, path };
  deps.memoryView.preview = null;
  deps.memoryView.previewLoading = true;
  deps.memoryView.previewError = null;
  paintMemoryDialog();
  const queryId = crypto.randomUUID();
  deps.memoryView.previewQuery = queryId;
  deps.deliver({
    type: 'read_memory_file',
    session_id: sessionId,
    query_id: queryId,
    scope,
    path,
  }).catch(error => {
    if (deps.memoryView.previewQuery !== queryId) return;
    deps.memoryView.previewQuery = null;
    deps.memoryView.previewLoading = false;
    deps.memoryView.previewError = error.message;
    paintMemoryDialog();
  });
}

function onMemoryFileLoaded(queryId, file) {
  if (deps.memoryView.previewQuery !== queryId) return; // a stale read never paints
  deps.memoryView.previewQuery = null;
  deps.memoryView.previewLoading = false;
  if (deps.memoryView.selected?.scope !== file.scope || deps.memoryView.selected?.path !== file.path) return;
  deps.memoryView.preview = file.error ? null : file;
  deps.memoryView.previewError = file.error ?? null;
  paintMemoryDialog();
}

/**
 * Send one typed management command. The runtime's `MemoryActionFinished` is
 * the only outcome; the pending label never states that the work succeeded.
 */
function sendMemoryAction(command, label) {
  const sessionId = memorySessionId();
  if (!sessionId) { deps.composerError('请先选择或新建会话'); return; }
  if (deps.memoryActions.current()) {
    const busy = '上一个记忆操作仍在进行，请稍候。';
    deps.memoryView.error = busy;
    if (deps.memoryView.dialog) paintMemoryDialog(); else deps.composerError(busy);
    return;
  }
  const queryId = crypto.randomUUID();
  deps.memoryActions.begin(queryId, label);
  deps.memoryView.notice = null;
  deps.memoryView.error = null;
  deps.memoryActionTimer = setTimeout(() => {
    // The bound is a report, not a cancellation: the tracker keeps the action
    // pending until the runtime answers, and a late answer is still real.
    if (!deps.memoryActions.expired()) return;
    deps.memoryActions.drop();
    deps.memoryActionTimer = null;
    const unknown = '长时间未收到运行结果，结果未知。请刷新记忆状态确认。';
    if (deps.memoryView.dialog?.open) { deps.memoryView.error = unknown; paintMemoryDialog(); }
    else toast(unknown, { tone: 'warning', holdMs: 6000 });
  }, MEMORY_ACTION_SETTLE_MS);
  if (deps.memoryView.dialog?.open) paintMemoryDialog();
  else toast(`已提交${label}，等待运行时结果…`, { tone: 'info', holdMs: 2600 });
  deps.deliver({ ...command, session_id: sessionId, query_id: queryId }).catch(error => {
    const pending = deps.memoryActions.current();
    if (pending?.queryId !== queryId) return;
    deps.memoryActions.settle(queryId);
    clearTimeout(deps.memoryActionTimer);
    deps.memoryActionTimer = null;
    const message = `记忆操作未送达：${error.message}`;
    if (deps.memoryView.dialog?.open) { deps.memoryView.error = message; paintMemoryDialog(); }
    else toast(message, { tone: 'error', holdMs: 5000 });
  });
}

function onMemoryActionFinished(queryId, result) {
  const settled = deps.memoryActions.settle(queryId);
  if (settled?.duplicate) return; // one outcome per command, even on a repeat
  if (settled) {
    clearTimeout(deps.memoryActionTimer);
    deps.memoryActionTimer = null;
  }
  const label = settled?.label ?? '记忆操作';
  const message = `${label}${result.ok ? '完成' : '失败'} · ${result.message}`;
  if (!deps.memoryView.dialog?.open) {
    toast(message, { tone: result.ok ? 'success' : 'error', holdMs: result.ok ? 3800 : 6500 });
    return;
  }
  // Every management action can rewrite the files around the selection; drop
  // the preview so the page paints the store's current bytes instead of the
  // copy it read before the action settled.
  deps.memoryView.preview = null;
  deps.memoryView.previewLoading = false;
  deps.memoryView.previewError = null;
  deps.memoryView.selected = null;
  deps.memoryView.error = result.ok ? null : message;
  deps.memoryView.notice = result.ok ? message : null;
  requestMemoryStatus({ silent: true });
  paintMemoryDialog();
}

function consumeMemoryEvent(frame) {
  if (frame?.event !== 'runtime') return false;
  const type = String(frame.data?.type ?? '');
  if (!type.startsWith('memory_')) return false;
  // A memory answer belongs to the session whose stream carried it. Another
  // session's answer is still not conversation state; consume it either way.
  if (frame.session_id !== memorySessionId()) return true;
  const data = frame.data;
  if (type === 'memory_loaded') { onMemoryLoaded(data.query_id, data.status); return true; }
  if (type === 'memory_file_loaded') { onMemoryFileLoaded(data.query_id, data.file); return true; }
  if (type === 'memory_action_finished') { onMemoryActionFinished(data.query_id, data.result); return true; }
  return true;
}

function toggleMemorySession() {
  const status = deps.memoryView.status;
  if (!status) return;
  if (status.rollout === 'off') {
    deps.memoryView.error = `记忆已被配置关闭（发布策略：关闭）。配置文件：${status.config_path}`;
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'toggle_memory', enabled: !status.enabled }, status.enabled ? '暂停记忆' : '恢复记忆');
}

function runMemoryDreamNow(batch) {
  const status = deps.memoryView.status;
  if (!status?.enabled) {
    deps.memoryView.error = '记忆当前未启用，无法执行该操作。';
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'run_memory_dream', batch }, batch ? '批量记忆整理' : '记忆整理');
}

function flushMemoryNow() {
  const status = deps.memoryView.status;
  if (!status?.enabled) {
    deps.memoryView.error = '记忆当前未启用，无法执行该操作。';
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'flush_memory' }, '记忆捕获刷新');
}

function forgetMemoryFile() {
  const selected = deps.memoryView.selected;
  const preview = deps.memoryView.preview;
  const file = selected ? memoryFileFor(selected.scope, selected.path) : null;
  if (!file || !file.deletable) {
    deps.memoryView.error = '这个文件不能在此遗忘：索引与受保护文件只能由运行时维护。';
    paintMemoryDialog();
    return;
  }
  if (!preview || preview.error || preview.truncated || !preview.content_hash) {
    deps.memoryView.error = '请先完整读取所选文件再遗忘。';
    paintMemoryDialog();
    return;
  }
  void (async () => {
    const ok = await confirmDialog({
      title: '遗忘记忆文件',
      body: `将从${MEMORY_SCOPE_LABELS[file.scope] ?? file.scope}作用域遗忘「${file.path}」。运行时先写入遗忘记录再移除文件；已提交的内容无法恢复。`,
      confirm: '遗忘', danger: true,
    });
    if (!ok) return;
    // The digest binds the tombstone to exactly the bytes that were shown; a
    // file that changed since then is refused by the store instead of deleted.
    sendMemoryAction({
      type: 'forget_memory',
      scope: file.scope,
      path: file.path,
      content_hash: preview.content_hash,
    }, '遗忘');
  })();
}

const MEMORY_ROLLOUT_LABELS = { off: '关闭', on: '开启', auto: '自动', shadow: '仅观察', observe: '仅观察', enforce: '强制执行' };

function memoryRolloutLabel(rollout) {
  const value = String(rollout ?? '');
  return MEMORY_ROLLOUT_LABELS[value] ?? (value || '未知');
}

function memorySection(className, label, title) {
  const section = el('section', `memory-section ${className}`);
  section.setAttribute('aria-label', label);
  section.append(el('h3', 'memory-section-title', title));
  return section;
}

function memoryCopyButton(label, text) {
  const button = iconButton('copy', `复制${label}`, { size: 13, className: 'icon-button memory-copy', tooltip: `复制${label}` });
  button.addEventListener('click', () => { void copyText(deps.api, text, { quiet: true, showFailure: true }); });
  return button;
}

function memoryPathRow(className, text, copyValue, copyLabel) {
  const row = el('div', 'memory-path-row');
  const pathText = el('span', className, text);
  pathText.title = copyValue;
  row.append(pathText, memoryCopyButton(copyLabel, copyValue));
  return row;
}

function memoryButton(label, onClick, { disabled = false, title } = {}) {
  const button = el('button', 'button secondary small', label);
  button.type = 'button';
  button.disabled = !!disabled;
  if (title) button.title = title;
  if (!disabled) button.addEventListener('click', onClick);
  return button;
}

function memoryScopesText(scope) {
  return [
    `待捕获 ${scope.pending_capture_jobs}`,
    `运行 ${scope.running_capture_jobs}`,
    `重试 ${scope.retry_capture_jobs}`,
    `失败 ${scope.failed_capture_jobs}`,
    `已完成 ${scope.completed_capture_jobs}`,
    `待整理 ${scope.pending_observations}`,
    `归档 ${scope.archive_count}`,
    `已遗忘 ${scope.tombstone_count}`,
    `Dream ${scope.dream_lease}`,
  ].join(' · ');
}

/**
 * The inputs the page renders from. Polling repaints only when one of them
 * changed, so a quiet store does not reset the reader's preview scroll every
 * four seconds.
 */
function currentMemorySignature() {
  const view = deps.memoryView;
  return JSON.stringify({
    status: view.status,
    loading: view.loading,
    error: view.error,
    notice: view.notice,
    selected: view.selected,
    preview: view.preview ? {
      scope: view.preview.scope,
      path: view.preview.path,
      hash: view.preview.content_hash,
      truncated: view.preview.truncated,
      total: view.preview.total_bytes,
    } : null,
    previewLoading: view.previewLoading,
    previewError: view.previewError,
    filters: view.filters ?? null,
    action: deps.memoryActions.current()?.queryId ?? null,
  });
}

function paintMemoryDialog({ force = false } = {}) {
  const dialog = deps.memoryView.dialog;
  if (!dialog) return;
  const signature = currentMemorySignature();
  if (!force && signature === deps.memoryView.paintSignature) return;
  deps.memoryView.paintSignature = signature;
  const body = dialog.querySelector('.memory-body');
  const actions = dialog.querySelector('.memory-actions');
  const status = deps.memoryView.status;
  const searchWasFocused = document.activeElement?.classList?.contains('memory-filter-search') ?? false;
  body.replaceChildren();
  actions.replaceChildren();
  actions.setAttribute('role', 'group');
  actions.setAttribute('aria-label', '记忆操作');

  if (!status) {
    body.append(el('div', 'memory-empty', deps.memoryView.loading ? '正在读取记忆…' : '尚未取得运行时记忆状态。'));
  } else {
    const overview = memorySection('memory-section-summary', '记忆概览', '概览');
    const summary = el('div', 'memory-summary');
    summary.append(el('span', 'memory-state', status.enabled ? '本会话已开启' : (status.rollout === 'off' ? '配置已关闭' : '本会话已暂停')));
    summary.append(el('span', 'memory-rollout', `发布策略：${memoryRolloutLabel(status.rollout)}`));
    if (status.activity?.active) {
      summary.append(el('span', 'memory-activity', MEMORY_ACTIVITY_LABELS[status.activity.kind] ?? status.activity.kind));
    }
    if (status.activity?.last_error) {
      summary.append(el('span', 'memory-error', `上次记忆任务失败：${status.activity.last_error}`));
    }
    if (status.workspace_ephemeral) summary.append(el('span', 'memory-note', '临时工作目录不保存工作区记忆。'));
    overview.append(summary);

    // Configuration switches, session counters and the config path stay
    // available on demand; the summary above keeps only the current state.
    const details = el('details', 'memory-details');
    details.append(el('summary', undefined, '配置与统计详情'));
    details.append(el('div', 'memory-note', `捕获 ${status.capture_enabled ? '开' : '关'} · 自动整理 ${status.automatic_dream_enabled ? '开' : '关'} · 手动整理 ${status.manual_dream_enabled ? '开' : '关'} · 批量整理 ${status.batch_dream_enabled ? '开' : '关'}`));
    if (status.session) {
      details.append(el('div', 'memory-note', `本会话：已捕获 ${status.session.captured} · 待处理 ${status.session.pending} · 失败 ${status.session.failed}`));
    }
    if (status.config_path) details.append(memoryPathRow('memory-path', `配置文件：${status.config_path}`, status.config_path, '配置文件路径'));
    overview.append(details);
    body.append(overview);

    const panes = el('div', 'memory-panes');
    const list = el('div', 'memory-list');
    list.setAttribute('role', 'region');
    list.setAttribute('aria-label', '记忆作用域与文件');
    list.append(el('h3', 'memory-section-title', '作用域'));
    const filters = deps.memoryView.filters ?? defaultMemoryFilters();
    const filterBar = el('div', 'memory-filters');
    filterBar.setAttribute('role', 'group');
    filterBar.setAttribute('aria-label', '筛选记忆');
    filterBar.append(
      memoryFilterSelect('范围', filters.scope, [
        ['all', '全部记忆'], ['global', '全局'], ['project', '项目'], ['bot', 'Bot'], ['bot_project', 'Bot × 项目'],
      ], value => { filters.scope = value; paintMemoryDialog(); }),
      memoryFilterSelect('类型', filters.category, [
        ['all', '全部类型'],
        ...Object.entries(MEMORY_CATEGORY_LABELS).map(([value, label]) => [value, label]),
      ], value => { filters.category = value; paintMemoryDialog(); }),
      memoryFilterSelect('状态', filters.state, [
        ['all', '全部状态'], ['active', '有效'], ['draft', '待确认'], ['archived', '已归档'],
      ], value => { filters.state = value; paintMemoryDialog(); }),
    );
    const search = el('input', 'memory-filter-search');
    search.type = 'search';
    search.placeholder = '搜索标题或路径…';
    search.value = filters.query;
    search.setAttribute('aria-label', '搜索记忆');
    search.addEventListener('input', () => { filters.query = search.value; paintMemoryDialog(); });
    filterBar.append(search);
    if (memoryFiltersActive(filters)) {
      const clear = memoryButton('清除筛选', () => {
        deps.memoryView.filters = defaultMemoryFilters();
        paintMemoryDialog();
      });
      filterBar.append(clear);
    }
    list.append(filterBar);
    let visibleTotal = 0;
    let disclosedTotal = 0;
    for (const scope of [status.global, status.workspace]) {
      const scopeName = MEMORY_SCOPE_LABELS[scope.scope] ?? scope.scope;
      const group = el('section', 'memory-scope');
      group.setAttribute('aria-label', `${scopeName}作用域`);
      const heading = el('div', 'memory-scope-head');
      heading.append(el('span', 'memory-scope-name', scopeName));
      group.append(heading);
      if (scope.root) group.append(memoryPathRow('memory-scope-root', scope.root, scope.root, `${scopeName}作用域路径`));
      const scopeDetails = el('details', 'memory-scope-details');
      scopeDetails.append(el('summary', undefined, '统计详情'));
      scopeDetails.append(el('div', 'memory-counters', memoryScopesText(scope)));
      group.append(scopeDetails);
      if (scope.error) {
        group.append(el('div', 'memory-scope-error', `无法读取该作用域：${scope.error}`));
      } else if (!scope.files.length) {
        group.append(el('div', 'memory-empty', '暂无记忆'));
      }
      disclosedTotal += scope.files.length;
      const files = scope.files.filter(file => memoryMatchesFilters(file, filters));
      visibleTotal += files.length;
      let lastKind = null;
      for (const file of files) {
        if (file.kind !== lastKind) {
          lastKind = file.kind;
          group.append(el('div', 'memory-kind', MEMORY_KIND_LABELS[file.kind] ?? file.kind));
        }
        const button = el('button', 'memory-file');
        button.type = 'button';
        const selected = deps.memoryView.selected?.scope === file.scope && deps.memoryView.selected?.path === file.path;
        button.setAttribute('aria-selected', String(selected));
        const logicalScope = memoryLogicalScope(file.path);
        const category = memoryLogicalCategory(file.path);
        const state = memoryLogicalState(file);
        button.append(
          el('span', 'memory-file-path', file.path),
          el('span', 'memory-file-meta', `${MEMORY_LOGICAL_SCOPE_LABELS[logicalScope] ?? logicalScope} · ${MEMORY_CATEGORY_LABELS[category] ?? category} · ${MEMORY_STATE_LABELS[state] ?? state} · ${file.bytes} B`),
        );
        button.title = `${MEMORY_SCOPE_LABELS[file.scope] ?? file.scope} / ${MEMORY_LOGICAL_SCOPE_LABELS[logicalScope] ?? logicalScope} · ${file.path}`;
        button.addEventListener('click', () => { if (!selected) readMemoryPreview(file.scope, file.path); });
        group.append(button);
      }
      if (!scope.error && scope.files.length && !files.length) {
        group.append(el('div', 'memory-empty', '没有符合筛选条件的记忆'));
      }
      list.append(group);
    }
    if (memoryFiltersActive(filters)) {
      const summary = el('div', 'memory-filter-summary', `显示 ${visibleTotal} / ${disclosedTotal} 条记忆`);
      list.append(summary);
    }
    if (searchWasFocused) {
      // Keep typing position across the repaint triggered by this input.
      const restored = list.querySelector('.memory-filter-search');
      if (restored) {
        restored.focus();
        const end = restored.value.length;
        if (restored.setSelectionRange) restored.setSelectionRange(end, end);
      }
    }
    const previewPane = el('section', 'memory-preview');
    previewPane.setAttribute('aria-label', '记忆正文');
    previewPane.append(el('h3', 'memory-section-title', '正文'));
    paintMemoryPreview(previewPane);
    panes.append(list, previewPane);
    body.append(panes);
  }

  const feedback = deps.memoryView.error || deps.memoryView.notice;
  if (feedback) {
    const note = el('div', deps.memoryView.error ? 'memory-error' : 'memory-notice', feedback);
    note.setAttribute('role', deps.memoryView.error ? 'alert' : 'status');
    body.append(note);
  }
  const pendingMemoryAction = deps.memoryActions.current();
  if (pendingMemoryAction) body.append(el('div', 'memory-notice', `正在等待运行时完成${pendingMemoryAction.label}…`));

  const busy = !!deps.memoryActions.current();
  const statusKnown = !!status;
  const canAct = !!status?.enabled && !busy;
  const refresh = memoryButton('刷新', () => requestMemoryStatus(), { disabled: deps.memoryView.loading || busy });
  const dream = memoryButton('整理', () => runMemoryDreamNow(false), {
    disabled: !canAct || !status?.manual_dream_enabled,
    title: !status?.manual_dream_enabled ? '当前配置未启用手动整理' : '运行一次 Dream 整理',
  });
  const batch = memoryButton('批量整理', () => runMemoryDreamNow(true), {
    disabled: !canAct || !status?.batch_dream_enabled,
    title: status && !status.batch_dream_enabled ? '当前配置未启用批量整理' : '运行有界的批量 Dream',
  });
  const flush = memoryButton('立即捕获', () => flushMemoryNow(), {
    disabled: !canAct || !status?.capture_enabled,
    title: status && !status.capture_enabled ? '当前配置未启用自动捕获' : '立即捕获本会话已结算的回合',
  });
  const toggle = memoryButton(status?.enabled ? '暂停本会话记忆' : '恢复本会话记忆', () => toggleMemorySession(), {
    disabled: !statusKnown || busy || status?.rollout === 'off',
    title: status?.rollout === 'off' ? `记忆已被配置关闭；修改 ${status?.config_path ?? 'config.toml'} 后运行 /reload` : undefined,
  });
  const close = memoryButton('关闭', () => deps.memoryView.dialog?.close());
  actions.append(refresh, dream, batch, flush, toggle, close);
  if (status) actions.title = `配置文件：${status.config_path}`;
}

function paintMemoryPreview(host) {
  const selected = deps.memoryView.selected;
  if (!selected) {
    host.append(el('div', 'memory-empty', '选择左侧的记忆查看正文。记忆文件是普通 Markdown；运行时只读取当前作用域内的文件。'));
    return;
  }
  const pathRow = el('div', 'memory-preview-head-row');
  const head = el('div', 'memory-preview-head', `${MEMORY_SCOPE_LABELS[selected.scope] ?? selected.scope} · ${selected.path}`);
  head.title = selected.path;
  pathRow.append(head, memoryCopyButton('当前记忆文件路径', selected.path));
  host.append(pathRow);
  if (deps.memoryView.previewLoading) {
    host.append(el('div', 'memory-empty', '正在读取…'));
    return;
  }
  if (deps.memoryView.previewError) {
    host.append(el('div', 'memory-error', deps.memoryView.previewError));
    return;
  }
  const preview = deps.memoryView.preview;
  if (!preview) {
    host.append(el('div', 'memory-empty', '尚未读取该文件。'));
    return;
  }
  // Memory content is untrusted input. It is painted as text, never parsed as
  // HTML or promoted to a control instruction.
  host.append(el('pre', 'memory-content', withoutManagedMetadataLines(preview.content)));
  if (preview.truncated) {
    host.append(el('div', 'memory-note', `文件较大（${preview.total_bytes} 字节），仅显示前一部分；截断的预览不能用于遗忘。`));
  }
  const file = memoryFileFor(selected.scope, selected.path);
  if (file?.deletable && !preview.truncated && preview.content_hash) {
    const forget = memoryButton('遗忘此文件', () => forgetMemoryFile(), { disabled: !!deps.memoryActions.current() });
    host.append(forget);
  }
}

async function confirmPermissionContract() {
  const ok = await confirmDialog({
    title: '迁移到权限契约 V2',
    body: '此会话之后的执行将按 V2 的资源边界和审批语义运行。已有批准不会自动扩展。',
    confirm: '迁移到 V2', danger: true,
  });
  if (!ok) return;
  await deps.deliver({
    type: 'set_permission_profile',
    session_id: deps.current.session.id,
    mode: deps.current.session.mode,
    contract: 'v2',
  });
  await deps.refreshMetadata();
  toast('已迁移到权限契约 V2', { tone: 'success', holdMs: 2400 });
}

/** The side-question surface. It is chrome, never transcript: a side answer
 *  has its own lifecycle and stopping it must not stop the main turn. */
function renderBtw() {
  const panel = deps.$('btw-panel');
  if (!panel) return;
  const btw = deps.current?.btw ?? null;
  panel.hidden = !btw;
  if (!btw) return;
  deps.$('btw-question').textContent = btw.question || '侧边提问';
  const answer = deps.$('btw-answer');
  answer.replaceChildren();
  const body = el('div', 'markdown');
  const text = btw.text || (btw.status === 'running' ? '' : '（无回答）');
  if (text) renderMarkdown(body, text);
  answer.append(body);
  const status = btw.status === 'running' ? '思考中…'
    : btw.status === 'cancelled' ? '已停止（保留已有回答）'
      : btw.status === 'failed' ? `失败：${btw.error ?? '未知错误'}` : '';
  if (status) answer.append(el('p', 'btw-status', status));
  const tools = (btw.tools ?? []).map(tool => `${tool.tool}${tool.status === 'running' ? ' · 运行中' : tool.status === 'failed' ? ' · 失败' : ''}`).join('，');
  if (tools) answer.append(el('p', 'btw-tools', `工具：${tools}`));
  deps.$('btw-stop').hidden = btw.status !== 'running';
}

function userShellNode(shell) {
  const row = el('div', 'user-shell-row');
  row.dataset.key = `shell:${shell.id}`;
  row.dataset.status = shell.status ?? 'unknown';
  // The durable row carries the exact command and cwd; a hover keeps the
  // working directory inspectable without widening the header.
  row.title = [shell.command, shell.cwd].filter(Boolean).join('\n');
  const running = ['running', 'background'].includes(shell.status);
  const head = el('div', 'user-shell-head');
  head.append(iconNode('terminal', { size: 14 }),
    el('span', 'user-shell-label', '已运行（用户）'),
    el('code', 'user-shell-command', shell.command || '（空命令）'));
  const labels = { running: '运行中', background: '后台运行', success: '成功', failed: '失败', cancelled: '已取消', unknown: '未知' };
  head.append(el('span', 'user-shell-status', labels[shell.status] ?? shell.status ?? 'unknown'));
  if (shell.exit_code !== null && shell.exit_code !== undefined) head.append(el('span', 'user-shell-exit', `exit ${shell.exit_code}`));
  if (running) {
    const stop = el('button', 'user-shell-action', '停止');
    stop.type = 'button';
    stop.addEventListener('click', () => {
      stop.disabled = true;
      Promise.resolve(deps.api.cancelUserShell({ session_id: deps.current.session.id, execution_id: shell.id }))
        .catch(error => toast(error.message, { tone: 'warning', holdMs: 4200 }));
    });
    head.append(stop);
  } else if (shell.command) {
    // A pipe-run command that turned out to need a terminal is recoverable
    // without the model and without guessing from its output.
    const again = el('button', 'user-shell-action', '在终端中运行');
    again.type = 'button';
    again.addEventListener('click', () => deps.rerunUserShellInTerminal(shell.command));
    head.append(again);
  }
  row.append(head);
  const output = sanitizeOutputText(shell.output_tail ?? '');
  if (output) {
    const details = el('details', 'user-shell-output');
    details.open = true;
    details.append(el('summary', undefined, '输出'), el('pre', undefined, output));
    if (shell.output_truncated) details.append(el('p', 'user-shell-truncated', '较早输出已丢弃'));
    row.append(details);
  }
  return row;
}

let turnRailSignature = '';
let turnRailTurns = [];
let turnRailAnchors = [];
let turnRailBlockIndexes = [];
let turnRailActive = -1;

function hideTurnRail() {
  turnRailSignature = '';
  turnRailTurns = [];
  turnRailAnchors = [];
  turnRailBlockIndexes = [];
  turnRailActive = -1;
  const rail = deps.$('turn-rail');
  if (!rail) return;
  rail.hidden = true;
  const list = rail.querySelector('.turn-rail-list');
  if (list) {
    list.replaceChildren();
    list.scrollTop = 0;
  }
  const question = rail.querySelector('.turn-rail-preview-question');
  const reply = rail.querySelector('.turn-rail-preview-reply');
  const preview = rail.querySelector('.turn-rail-preview');
  if (preview?.dataset) delete preview.dataset.turnIndex;
  if (question) question.textContent = '';
  if (reply) {
    reply.textContent = '';
    reply.hidden = true;
  }
}

function turnPreviewQuestion(text) {
  return String(text ?? '').replace(/\s+/g, ' ').trim();
}

function turnPreviewExcerpt(text) {
  return String(text ?? '')
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s{0,3}(?:#{1,6}|>)\s+/gm, '')
    .replace(/^\s*(?:[-*+]|\d+\.)\s+/gm, '')
    .replace(/[*_~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 180);
}

function turnPreviewReply(entry) {
  return turnPreviewExcerpt(entry?.finalText || entry?.narrationText);
}

/** Refresh only the turn whose narration changed during streaming. The full
 *  renderTurnRail path stays unchanged for ordinary renders. */
function syncTurnRailPreview(turnEntry) {
  if (!turnEntry || typeof turnEntry.blockKey !== 'string' || !turnEntry.blockKey) return;
  const index = turnRailTurns.findIndex(turn => turn.blockKey === turnEntry.blockKey);
  if (index < 0) return;
  const reply = turnPreviewReply(turnEntry);
  const turn = turnRailTurns[index];
  if (turn.reply === reply) return;
  turn.reply = reply;
  const preview = deps.$('turn-rail')?.querySelector('.turn-rail-preview');
  if (!preview || preview.dataset?.turnIndex !== String(index)) return;
  const node = preview.querySelector('.turn-rail-preview-reply');
  if (!node) return;
  node.textContent = reply;
  node.hidden = !reply;
}

function setActiveTurnRail(index) {
  const rail = deps.$('turn-rail');
  if (!rail || turnRailActive === index) return;
  turnRailActive = index;
  let activeButton = null;
  rail.querySelectorAll('.turn-rail-dot').forEach((button, at) => {
    if (at === index) {
      button.setAttribute('aria-current', 'true');
      activeButton = button;
    } else button.removeAttribute('aria-current');
  });
  const list = rail.querySelector('.turn-rail-list');
  if (!list || !activeButton) return;
  const listRect = list.getBoundingClientRect();
  const buttonRect = activeButton.getBoundingClientRect();
  // Only the rail list scrolls: never scroll ancestors or the conversation body.
  if (buttonRect.top < listRect.top) list.scrollTop -= listRect.top - buttonRect.top;
  else if (buttonRect.bottom > listRect.bottom) list.scrollTop += buttonRect.bottom - listRect.bottom;
}

function updateTurnRailActive() {
  const rail = deps.$('turn-rail');
  if (!rail || rail.hidden || !turnRailTurns.length) return;
  const scroller = deps.$('conversation-scroll');
  if (!scroller) return;
  const win = deps.transcriptWindow;
  if (win && deps.transcriptPlan && !win.fullRender && win.key === deps.transcriptPlan.owner && turnRailBlockIndexes.length) {
    let active = 0;
    if (scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2) {
      active = turnRailTurns.length - 1;
    } else {
      const rect = scroller.getBoundingClientRect();
      const line = Math.min(48, rect.height * 0.2);
      const activeBlock = win.activeBlockIndexAt(win.scrollTop + line);
      let low = 0;
      let high = turnRailBlockIndexes.length - 1;
      while (low < high) {
        const mid = (low + high + 1) >> 1;
        if (turnRailBlockIndexes[mid] <= activeBlock) low = mid;
        else high = mid - 1;
      }
      active = turnRailBlockIndexes[0] <= activeBlock ? low : 0;
    }
    setActiveTurnRail(active);
    return;
  }
  const rect = scroller.getBoundingClientRect();
  const line = rect.top + Math.min(48, rect.height * 0.2);
  const anchorsByMessage = new Map([...deps.$('conversation').querySelectorAll('.message.user[data-message-id]')]
    .map(node => [node.dataset.messageId, node]));
  const anchors = turnRailAnchors.length
    ? turnRailAnchors
    : turnRailTurns.map(turn => anchorsByMessage.get(turn.id) ?? null);
  let active = 0;
  for (let index = 0; index < anchors.length; index += 1) {
    const node = anchors[index];
    if (!node?.isConnected) continue;
    if (node.getBoundingClientRect().top <= line) active = index;
    else break;
  }
  if (scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2) active = anchors.length - 1;
  setActiveTurnRail(active);
}

function positionTurnRailPreview(button) {
  const rail = deps.$('turn-rail');
  const preview = rail?.querySelector('.turn-rail-preview');
  const viewport = deps.$('conversation-viewport');
  if (!rail || !preview || !viewport || !button) return;
  const railRect = rail.getBoundingClientRect();
  const dotRect = button.getBoundingClientRect();
  const viewportRect = viewport.getBoundingClientRect();
  const height = preview.offsetHeight;
  const margin = 12;
  const minCenter = viewportRect.top + margin + height / 2;
  const maxCenter = viewportRect.bottom - margin - height / 2;
  const dotCenter = dotRect.top + dotRect.height / 2;
  const center = minCenter <= maxCenter
    ? Math.min(Math.max(dotCenter, minCenter), maxCenter)
    : (viewportRect.top + viewportRect.bottom) / 2;
  preview.style.top = `${center - railRect.top}px`;
}

function showTurnRailPreview(index, button) {
  const rail = deps.$('turn-rail');
  const preview = rail?.querySelector('.turn-rail-preview');
  const turn = turnRailTurns[index];
  if (!preview || !turn) return;
  const question = preview.querySelector('.turn-rail-preview-question');
  const reply = preview.querySelector('.turn-rail-preview-reply');
  if (question) question.textContent = turn.question || `第 ${index + 1} 轮`;
  if (reply) {
    reply.textContent = turn.reply || '';
    reply.hidden = !turn.reply;
  }
  if (preview.dataset) preview.dataset.turnIndex = String(index);
  positionTurnRailPreview(button);
}

function jumpToTurnRailTurn(index, button) {
  const turn = turnRailTurns[index];
  if (!turn) return;
  setActiveTurnRail(index);
  if (turn.blockKey && deps.jumpToTranscriptBlockKey(turn.blockKey, { align: 'start', padding: 8 })) {
    showTurnRailPreview(index, button);
    return;
  }
  turnRailAnchors[index]?.scrollIntoView({ block: 'start', behavior: 'smooth' });
}

function installTurnRailDelegation() {
  const list = deps.$('turn-rail')?.querySelector('.turn-rail-list');
  if (!list || list.dataset.bound === 'true') return;
  list.dataset.bound = 'true';
  list.addEventListener('click', event => {
    const button = event.target.closest?.('.turn-rail-dot');
    if (!button) return;
    const index = Number(button.dataset.turnIndex);
    if (Number.isInteger(index)) jumpToTurnRailTurn(index, button);
  });
  const show = event => {
    const button = event.target.closest?.('.turn-rail-dot');
    if (!button) return;
    const index = Number(button.dataset.turnIndex);
    if (Number.isInteger(index)) showTurnRailPreview(index, button);
  };
  // pointerenter and focus do not bubble; pointerover and focusin cover the
  // same dots through one delegated listener.
  list.addEventListener('pointerover', show);
  list.addEventListener('focusin', show);
}

async function runMessageAction(button, kind) {
  const row = button.closest('.message');
  const id = row?.dataset.messageId ?? String(row?.dataset.key ?? '').replace(/^message:/, '');
  if (kind === 'usage') {
    let usage = null;
    try { usage = JSON.parse(button.dataset.usage || 'null'); } catch { usage = null; }
    if (usage) deps.openTurnUsage(usage);
    return;
  }
  const message = deps.activeTranscriptState()?.messages?.find(entry => String(entry.id) === String(id)) ?? null;
  if (!message) return;
  if (kind === 'copy') {
    const ok = await copyText(deps.api, message.text, { quiet: true, showFailure: true });
    button.replaceChildren(iconNode(ok ? 'check' : 'copy', { size: 15 }));
    setTimeout(() => button.replaceChildren(iconNode('copy', { size: 15 })), 1000);
  } else if (kind === 'branch') {
    const task = deps.tasks.find(deps.selectedTask);
    if (task) deps.action(() => deps.forkTask(task));
    else toast('当前会话尚未进入任务列表', { tone: 'info', holdMs: 2200 });
  } else if (kind === 'discuss') {
    void deps.openSideQuestionTab(message);
  } else if (kind === 'good') {
    deps.openFeedbackDialog({ category: '任务结果', detail: '好的回答：' });
  } else if (kind === 'bad') {
    deps.openFeedbackDialog({ category: '任务结果', detail: '有问题的回答：' });
  } else if (kind === 'side-parent') {
    deps.openSideParentPreview(String(message.text ?? ''));
  }
}

function onConversationClick(event) {
  const browserLink = event.target.closest?.('.browser-activity-link');
  if (browserLink) {
    event.preventDefault();
    event.stopPropagation();
    deps.openRightbarTab('browser');
    return;
  }
  const imageTile = event.target.closest?.('.message-image-tile');
  if (imageTile) {
    event.preventDefault();
    event.stopPropagation();
    const index = Math.max(0, Number(imageTile.dataset.imageIndex) || 0);
    const messageRow = imageTile.closest('.message');
    let refs = null;
    if (messageRow) {
      const id = messageRow.dataset.messageId ?? String(messageRow.dataset.key ?? '').replace(/^message:/, '');
      const message = deps.activeTranscriptState()?.messages?.find(entry => String(entry.id) === String(id));
      refs = Array.isArray(message?.image_refs) ? message.image_refs : null;
    } else {
      const toolRow = imageTile.closest('.tool-row');
      if (toolRow) {
        const tool = deps.activeTranscriptState()?.tools?.find(entry => entry.id === toolRow.dataset.toolId);
        refs = Array.isArray(tool?.images) ? tool.images : null;
      }
    }
    if (refs?.length) deps.openImageLightbox(refs, Math.min(index, refs.length - 1));
    return;
  }
  const recap = event.target.closest?.('.recap-toggle');
  if (recap) {
    const recapRow = recap.closest('.message');
    const detail = recapRow?.querySelector('.recap-detail');
    if (detail) {
      detail.hidden = !detail.hidden;
      recap.setAttribute('aria-expanded', String(!detail.hidden));
      recap.textContent = detail.hidden ? '详情' : '收起';
      const messageId = recapRow?.dataset.messageId;
      if (messageId != null) deps.rememberDisclosure(deps.openRecaps, `recap:${messageId}`, !detail.hidden);
    }
    return;
  }
  const summary = event.target.closest?.('.execution-summary');
  const executionGroup = summary?.closest?.('.execution-group');
  if (summary && executionGroup && executionGroup.dataset.variant === 'edit') {
    event.preventDefault();
    if (event.detail === 0 || event.target.closest?.('.execution-toggle')) {
      executionGroup.open = !executionGroup.open;
      return;
    }
    const view = deps.executionState.get(executionGroup);
    if (view) deps.openConfirmedChanges(view.toolIds, null);
    return;
  }
  const actionButton = event.target.closest?.('[data-message-action]');
  if (!actionButton) return;
  void runMessageAction(actionButton, actionButton.dataset.messageAction);
}

function onConversationToggle(event) {
  const node = event.target;
  if (!node?.classList || !node.isConnected) return;
  if (node.classList.contains('tool-row')) {
    const summary = node.querySelector('.tool-summary');
    if (summary) summary.setAttribute('aria-expanded', String(node.open));
    const id = node.dataset.toolId;
    if (!id) return;
    if (node.open) {
      deps.rememberDisclosure(deps.openTools, id, true);
      deps.renderToolDetails(node, id);
    } else deps.openTools.delete(id);
    return;
  }
  if (node.classList.contains('execution-group')) {
    const view = deps.executionState.get(node);
    if (!view) return;
    const summary = node.querySelector('.execution-summary');
    if (summary) summary.setAttribute('aria-expanded', String(node.open));
    if (node.open) {
      deps.rememberDisclosure(deps.openExecution, view.id, true);
      const existingRows = new Map([...node.querySelectorAll('.tool-row')].map(row => [row.dataset.key, row]));
      deps.fillExecutionBody(node, view, existingRows);
    } else {
      deps.openExecution.delete(view.id);
      node.querySelector('.execution-body')?.replaceChildren();
    }
    const toggle = node.querySelector('.execution-toggle');
    if (toggle) {
      toggle.dataset.tooltip = node.open ? '收起修改详情' : '展开修改详情';
      toggle.setAttribute('aria-label', toggle.dataset.tooltip);
      toggle.setAttribute('aria-expanded', String(node.open));
    }
  }
}

function onConversationContextMenu(event) {
  const summary = event.target.closest?.('.tool-summary');
  const row = summary?.closest?.('.tool-row');
  if (row) deps.toolContextMenu(event, row, summary);
}

function installConversationDelegation() {
  const list = deps.$('conversation');
  if (!list || list.dataset.bound === 'true') return;
  list.dataset.bound = 'true';
  list.addEventListener('click', onConversationClick);
  // The native toggle event does not bubble; capture catches it per row.
  list.addEventListener('toggle', onConversationToggle, true);
  list.addEventListener('contextmenu', onConversationContextMenu);
}

function renderTurnRail(turnEntries = []) {
  const rail = deps.$('turn-rail');
  if (!rail) return;
  const active = !!deps.current && !deps.isHome() && deps.$('entry-page').hidden && deps.activeView === 'chat' && !deps.agentDrilldown;
  if (!active) { hideTurnRail(); return; }
  const plan = deps.transcriptPlan;
  const win = deps.transcriptWindow;
  const turns = [];
  for (const entry of turnEntries) {
    if (!entry.blockKey || !plan?.blockByKey?.has(entry.blockKey)) continue;
    turns.push({
      id: entry.id,
      blockKey: entry.blockKey,
      blockIndex: win ? win.indexOf(entry.blockKey) : -1,
      question: turnPreviewQuestion(entry.question),
      reply: turnPreviewReply(entry),
    });
  }
  if (turns.length < 2) { hideTurnRail(); return; }
  const list = rail.querySelector('.turn-rail-list');
  if (!list) { hideTurnRail(); return; }
  turnRailAnchors = [];
  turnRailBlockIndexes = turns.map(turn => turn.blockIndex);
  const signature = turns.map(turn => `${turn.id}\u0000${turn.question}`).join('\u0001');
  if (signature !== turnRailSignature || list.children.length !== turns.length) {
    list.replaceChildren();
    turns.forEach((turn, index) => {
      const button = el('button', 'turn-rail-dot');
      button.type = 'button';
      button.dataset.turnIndex = String(index);
      button.setAttribute('aria-label', `跳转到第 ${index + 1} 轮：${turn.question || `第 ${index + 1} 轮`}`);
      list.append(button);
    });
    turnRailSignature = signature;
    turnRailActive = -1;
  }
  turnRailTurns = turns;
  rail.hidden = false;
  updateTurnRailActive();
}

function updateScrollBottom() {
  const button = deps.$('scroll-bottom');
  if (!button) return;
  const scroller = deps.$('conversation-scroll');
  const active = !!deps.current && !deps.isHome() && deps.$('entry-page').hidden && deps.activeView === 'chat' && !deps.agentDrilldown;
  const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
  button.hidden = !active || distance < 160;
}

function updateConversationScrollChrome() {
  updateScrollBottom();
  updateTurnRailActive();
}

const scrollBottomObserver = typeof ResizeObserver === 'function' ? new ResizeObserver(updateConversationScrollChrome) : null;
  return {
    resetMemoryForSessionChange,
    openMemoryDialog,
    requestMemoryStatus,
    sendMemoryAction,
    consumeMemoryEvent,
    paintMemoryDialog,
    confirmPermissionContract,
    renderBtw,
    userShellNode,
    hideTurnRail,
    updateTurnRailActive,
    installTurnRailDelegation,
    installConversationDelegation,
    renderTurnRail,
    syncTurnRailPreview,
    updateScrollBottom,
    updateConversationScrollChrome,
    get scrollBottomObserver() { return scrollBottomObserver; },
  };
}