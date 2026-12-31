// Unified memory management view inside the MindSpace workspace.
//
// The list is the Runtime's own node projection restricted to `06-Memory`;
// scope and category come from the authoritative path layout and the node's
// structured fields, never from note text. Actions are typed memory commands
// whose settled outcomes arrive as MemoryActionFinished events — persistence
// success is reported from that structured result, not inferred from prose.
import { el, iconNode } from '../ui.mjs';
import {
  parseMemoryPath, memoryScopeText, filterMemoryItems, formatCount,
  MEMORY_STATUS_LABELS, MEMORY_TRUST_LABELS, MEMORY_CATEGORY_DIRS, MEMORY_CATEGORY_LABELS,
} from './store.mjs';

const SCOPE_OPTIONS = [
  ['all', '全部范围'], ['global', '全局'], ['project', '项目'], ['bot', 'Bot'], ['bot_project', 'Bot × 项目'],
];

const STATUS_OPTIONS = [
  ['all', '全部状态'], ['active', '有效'], ['draft', '待确认'], ['archived', '已归档'],
  ['superseded', '已取代'], ['expired', '已过期'], ['rejected', '已拒绝'],
];

function statusTone(status) {
  if (status === 'active') return 'success';
  if (status === 'draft') return 'warning';
  if (status === 'rejected' || status === 'expired') return 'error';
  return 'muted';
}

function filtersActive(filters) {
  return filters.scope !== 'all' || filters.status !== 'all' || filters.category !== 'all' || Boolean(filters.query);
}

function memorySelect(label, id, options, value, onChange) {
  const wrapper = el('label', 'ms-memory-filter');
  wrapper.append(el('span', 'ms-memory-filter-label', label));
  const select = el('select', 'ms-select ms-select-small');
  select.setAttribute('aria-label', label);
  select.dataset.memoryFilter = id;
  for (const [optionValue, optionLabel] of options) {
    const option = el('option', undefined, optionLabel);
    option.value = optionValue;
    if (optionValue === value) option.selected = true;
    select.append(option);
  }
  select.addEventListener('change', () => onChange(select.value));
  wrapper.append(select);
  return { wrapper, select };
}

export function renderMemoryView(ws, host) {
  const root = el('div', 'ms-memory-view');
  host.append(root);
  let destroyed = false;
  let searchTimer = null;

  const memory = () => ws.state.memory;

  const head = el('header', 'ms-memory-head');
  const titleWrap = el('div', 'ms-memory-title-wrap');
  titleWrap.append(
    el('h1', 'ms-memory-title', '记忆'),
    el('p', 'ms-memory-sub', 'MindSpace Markdown · 06-Memory 统一记忆管理'),
  );
  const actions = el('div', 'ms-memory-actions');
  const refreshBtn = el('button', 'ms-memory-icon-btn');
  refreshBtn.type = 'button';
  refreshBtn.title = '刷新记忆列表';
  refreshBtn.setAttribute('aria-label', '刷新记忆列表');
  refreshBtn.append(iconNode('refresh', { size: 14 }));
  refreshBtn.addEventListener('click', () => ws.refreshMemoryList());
  const dreamBtn = el('button', 'button secondary small');
  dreamBtn.type = 'button';
  dreamBtn.title = '立即运行一次增量记忆整理（Dream）';
  dreamBtn.append(iconNode('sparkle', { size: 13 }), el('span', undefined, '记忆整理'));
  dreamBtn.addEventListener('click', () => ws.runMemoryDreamNow(false));
  const rememberBtn = el('button', 'button primary small');
  rememberBtn.type = 'button';
  rememberBtn.append(iconNode('plus', { size: 13 }), el('span', undefined, '新增记忆'));
  rememberBtn.addEventListener('click', () => ws.rememberMemoryDialog());
  actions.append(refreshBtn, dreamBtn, rememberBtn);
  head.append(titleWrap, actions);
  root.append(head);

  const toolbar = el('div', 'ms-memory-toolbar');
  const searchWrap = el('label', 'ms-memory-search');
  searchWrap.append(iconNode('search', { size: 14 }));
  const searchInput = el('input', 'ms-input ms-memory-search-input');
  searchInput.type = 'search';
  searchInput.placeholder = '搜索记忆标题与正文…';
  searchInput.setAttribute('aria-label', '搜索记忆');
  searchInput.autocomplete = 'off';
  searchInput.value = memory().filters.query;
  searchInput.addEventListener('input', () => {
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      searchTimer = null;
      ws.memorySearch(searchInput.value);
    }, 220);
  });
  searchInput.addEventListener('keydown', event => {
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
      ws.memorySearch(searchInput.value);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
      searchInput.value = '';
      ws.memorySearch('');
      searchInput.blur();
    }
  });
  searchWrap.append(searchInput);
  toolbar.append(searchWrap);

  const filters = memory().filters;
  const scope = memorySelect('范围', 'scope', SCOPE_OPTIONS, filters.scope, value => ws.setMemoryFilter({ scope: value }));
  const status = memorySelect('状态', 'status', STATUS_OPTIONS, filters.status, value => ws.setMemoryFilter({ status: value }));
  const category = memorySelect('类别', 'category', [
    ['all', '全部类别'],
    ...MEMORY_CATEGORY_DIRS.map(dir => [dir, MEMORY_CATEGORY_LABELS[dir] ?? dir]),
  ], filters.category, value => ws.setMemoryFilter({ category: value }));
  toolbar.append(scope.wrapper, status.wrapper, category.wrapper);
  root.append(toolbar);

  const summary = el('div', 'ms-memory-summary');
  summary.setAttribute('role', 'status');
  root.append(summary);
  const dreamBar = el('div', 'ms-memory-dreambar');
  root.append(dreamBar);
  const listHost = el('div', 'ms-memory-list');
  listHost.setAttribute('aria-label', '记忆列表');
  root.append(listHost);

  function syncFilters() {
    const next = memory().filters;
    scope.select.value = next.scope;
    status.select.value = next.status;
    category.select.value = next.category;
  }

  function clearFilters() {
    if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
    searchInput.value = '';
    ws.clearMemoryFilters();
    syncFilters();
  }

  function visibleItems() {
    const mem = memory();
    const active = mem.filters;
    if (mem.searchText) {
      const items = new Map(mem.items.map(item => [item.path, item]));
      const hits = (mem.searchHits ?? [])
        .filter(hit => parseMemoryPath(hit.path))
        .map(hit => {
          const base = items.get(hit.path) ?? {};
          return {
            ...base,
            node_id: hit.node_id || base.node_id,
            path: hit.path,
            title: hit.title || base.title || hit.path,
            snippet: hit.snippet || '',
            content_hash: hit.content_hash || base.content_hash,
          };
        });
      return filterMemoryItems(hits, { ...active, query: '' });
    }
    return filterMemoryItems(mem.items, active);
  }

  function emptyState(title, description, actionLabel = null, onAction = null) {
    const box = el('div', 'ms-state ms-memory-empty');
    box.append(el('strong', undefined, title));
    if (description) box.append(el('p', undefined, description));
    if (actionLabel && onAction) {
      const button = el('button', 'button secondary small', actionLabel);
      button.type = 'button';
      button.addEventListener('click', onAction);
      box.append(button);
    }
    return box;
  }

  function rowFor(item) {
    const info = parseMemoryPath(item.path) ?? { scope: 'global', category: 'General' };
    const row = el('article', 'ms-memory-row');
    row.dataset.path = item.path;
    const main = el('button', 'ms-memory-row-main');
    main.type = 'button';
    main.title = item.path;
    main.addEventListener('click', () => ws.openMemoryNote(item, 'read'));
    const titleText = item.title || item.path.split('/').filter(Boolean).pop() || item.path;
    main.append(el('span', 'ms-memory-row-title', titleText));
    const meta = el('span', 'ms-memory-row-meta');
    const categoryLabel = MEMORY_CATEGORY_LABELS[info.category] ?? info.category;
    meta.append(
      el('span', 'ms-memory-row-scope', `${memoryScopeText(info)} · ${categoryLabel}`),
      el('span', 'ms-memory-row-path', item.path),
    );
    main.append(meta);
    if (item.snippet) main.append(el('span', 'ms-memory-row-snippet', item.snippet));
    row.append(main);

    const badges = el('div', 'ms-memory-row-badges');
    const statusValue = String(item.status ?? '');
    if (statusValue) {
      badges.append(el('span', `ms-chip ms-chip-${statusTone(statusValue)}`, MEMORY_STATUS_LABELS[statusValue] ?? statusValue));
    }
    const trustValue = String(item.trust ?? '');
    if (MEMORY_TRUST_LABELS[trustValue]) {
      badges.append(el('span', 'ms-chip', MEMORY_TRUST_LABELS[trustValue]));
    }
    if (badges.childElementCount) row.append(badges);

    const rowActions = el('div', 'ms-memory-row-actions');
    const edit = el('button', 'button ghost small', '编辑');
    edit.type = 'button';
    edit.title = '在 MindSpace 编辑器中编辑这条记忆的 Markdown';
    edit.addEventListener('click', () => ws.openMemoryNote(item, 'edit'));
    const more = el('button', 'button ghost small ms-memory-more-btn', '更多');
    more.type = 'button';
    more.title = '事实级纠正、归档/恢复、提升为知识、事实级遗忘';
    more.setAttribute('aria-haspopup', 'menu');
    more.addEventListener('click', event => ws.openMemoryRowMenu(event, item));
    const forget = el('button', 'button ghost small ms-memory-forget', '遗忘');
    forget.type = 'button';
    forget.title = item.content_hash ? '遗忘这条记忆（需要确认）' : '缺少内容哈希，无法遗忘';
    forget.disabled = !item.content_hash;
    forget.addEventListener('click', () => ws.forgetMemoryItem(item));
    rowActions.append(edit, more, forget);
    row.append(rowActions);
    return row;
  }

  function paintDreamBar() {
    dreamBar.replaceChildren();
    if (ws.state.status && !ws.statusReadable()) {
      dreamBar.hidden = true;
      return;
    }
    dreamBar.hidden = false;
    const mem = memory();
    const dream = mem.dream;
    const info = el('div', 'ms-memory-dream-info');
    info.append(el('span', 'ms-memory-dream-title', '记忆整理（Dream）'));
    let stateText;
    if (mem.dreamError) stateText = `状态不可用：${mem.dreamError}`;
    else if (!dream) stateText = '正在读取状态…';
    else {
      const parts = [dream.paused ? '已暂停' : dream.running ? '运行中' : '空闲'];
      if (dream.cancel_requested) parts.push('已请求取消');
      if (dream.last_dream_at) parts.push(`上次 ${dream.last_dream_at}`);
      stateText = parts.join(' · ');
    }
    info.append(el('span', 'ms-memory-dream-state', stateText));
    dreamBar.append(info);
    const controls = el('div', 'ms-memory-dream-actions');
    const control = (label, action, disabled = false, title = '') => {
      const button = el('button', 'button ghost small');
      button.type = 'button';
      button.textContent = label;
      button.dataset.dreamAction = action;
      button.disabled = disabled;
      if (title) button.title = title;
      button.addEventListener('click', () => {
        if (action === 'run') ws.runMemoryDreamNow(false);
        else if (action === 'reindex') ws.reindexMemory();
        else ws.memoryDreamControl(action);
      });
      controls.append(button);
      return button;
    };
    control('立即整理', 'run', false, '运行一次增量记忆整理');
    if (dream?.paused) control('继续', 'resume', false, '继续记忆整理');
    else control('暂停', 'pause', !dream, '暂停记忆整理');
    control('取消', 'cancel', !dream?.running, '取消正在运行的记忆整理');
    control('重建索引', 'reindex', false, '从 Vault Markdown 与状态重建派生检索索引');
    dreamBar.append(controls);
  }

  function paintList() {
    if (destroyed) return;
    const mem = memory();
    listHost.replaceChildren();
    summary.textContent = '';
    paintDreamBar();

    if (ws.state.status && !ws.statusReadable()) {
      listHost.append(emptyState(
        '记忆管理需要 MindSpace 知识空间',
        ws.statusBrowsing()
          ? '当前为只读浏览：请先在设置与维护中启用记忆，才能新增、遗忘或整理记忆。'
          : '请先打开或启用一个知识空间。',
        '打开设置与维护',
        () => ws.openMaintenance('storage'),
      ));
      return;
    }

    if (mem.searchText && mem.searchLoading) {
      const loading = el('div', 'ms-state ms-loading');
      loading.append(el('strong', undefined, '正在搜索记忆…'));
      listHost.append(loading);
      return;
    }
    if (mem.searchText && mem.searchError) {
      listHost.append(emptyState('搜索失败', mem.searchError, '重试', () => ws.memorySearch(mem.searchText)));
      return;
    }
    if (!mem.loaded && (mem.loading || mem.query)) {
      const loading = el('div', 'ms-state ms-loading');
      loading.append(el('strong', undefined, '正在读取记忆…'));
      listHost.append(loading);
      return;
    }
    if (mem.error && !mem.loaded) {
      listHost.append(emptyState('记忆列表不可用', mem.error, '重试', () => ws.refreshMemoryList()));
      return;
    }

    const items = visibleItems();
    const activeCount = mem.items.filter(item => item.status === 'active').length;
    const draftCount = mem.items.filter(item => item.status === 'draft').length;
    const parts = [`已加载 ${formatCount(mem.items.length)} 条`];
    if (mem.total && mem.total !== mem.items.length) parts.push(`共 ${formatCount(mem.total)} 条`);
    parts.push(`有效 ${formatCount(activeCount)}`);
    if (draftCount) parts.push(`待确认 ${formatCount(draftCount)}`);
    if (mem.searchText) parts.push(`搜索命中 ${formatCount(items.length)}`);
    else if (filtersActive(mem.filters)) parts.push(`筛选结果 ${formatCount(items.length)}`);
    summary.textContent = parts.join(' · ');

    if (mem.error) {
      const warn = el('div', 'ms-banner ms-banner-warning ms-memory-warning');
      warn.append(el('span', 'ms-banner-text', `刷新记忆列表失败：${mem.error}`));
      listHost.append(warn);
    }

    if (!items.length) {
      if (mem.searchText || filtersActive(mem.filters)) {
        listHost.append(emptyState('没有符合筛选条件的记忆', '调整筛选条件，或清除筛选查看全部记忆。', '清除筛选', clearFilters));
      } else {
        listHost.append(emptyState(
          '还没有记忆',
          '显式记住的内容、自动学习捕获的事实与 Dream 整理结果都会出现在这里，并以 Markdown 保存在 06-Memory。',
          '新增记忆',
          () => ws.rememberMemoryDialog(),
        ));
      }
    } else {
      const rows = el('div', 'ms-memory-rows');
      for (const item of items) rows.append(rowFor(item));
      listHost.append(rows);
    }

    if (mem.truncated) {
      const foot = el('div', 'ms-memory-more');
      foot.append(el('span', 'ms-muted ms-small', `已加载 ${formatCount(mem.items.length)} / ${formatCount(mem.total)} 条`));
      const more = el('button', 'button secondary small', '加载更多');
      more.type = 'button';
      more.disabled = Boolean(mem.query);
      more.addEventListener('click', () => ws.loadMoreMemory());
      foot.append(more);
      listHost.append(foot);
    }
  }

  paintList();

  return {
    destroy() {
      destroyed = true;
      if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
      root.remove();
    },
    repaint() {
      paintList();
    },
  };
}
