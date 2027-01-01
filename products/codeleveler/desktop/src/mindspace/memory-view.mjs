// Unified memory management view inside the MindSpace workspace.
//
// The list is the Runtime's own node projection restricted to `06-Memory`;
// scope and category come from the authoritative path layout and the node's
// structured fields, never from note text. Actions are typed memory commands
// whose settled outcomes arrive as MemoryActionFinished events — persistence
// success is reported from that structured result, not inferred from prose.
// Labels follow the host UI language (`zh` default, `en`) from structured
// locale/config; user content, titles and Runtime messages stay verbatim.
import { el, iconNode } from '../ui.mjs';
import {
  parseMemoryPath, memoryScopeText, filterMemoryItems, formatCount,
  memoryCategoryLabel, memoryStatusLabel, memoryTrustLabel,
  MEMORY_CATEGORY_DIRS,
} from './store.mjs';

export function renderMemoryView(ws, host) {
  const locale = () => (ws.locale?.() === 'en' ? 'en' : 'zh');
  const L = (zh, en) => (locale() === 'en' ? en : zh);
  const root = el('div', 'ms-memory-view');
  host.append(root);
  let destroyed = false;
  let searchTimer = null;

  const memory = () => ws.state.memory;

  const head = el('header', 'ms-memory-head');
  const titleWrap = el('div', 'ms-memory-title-wrap');
  titleWrap.append(
    el('h1', 'ms-memory-title', L('记忆', 'Memory')),
    el('p', 'ms-memory-sub', L('MindSpace Markdown · 06-Memory 统一记忆管理', 'MindSpace Markdown · 06-Memory unified memory')),
  );
  const actions = el('div', 'ms-memory-actions');
  const refreshBtn = el('button', 'ms-memory-icon-btn');
  refreshBtn.type = 'button';
  refreshBtn.title = L('刷新记忆列表', 'Refresh memory list');
  refreshBtn.setAttribute('aria-label', L('刷新记忆列表', 'Refresh memory list'));
  refreshBtn.append(iconNode('refresh', { size: 14 }));
  refreshBtn.addEventListener('click', () => ws.refreshMemoryList());
  const dreamBtn = el('button', 'button secondary small');
  dreamBtn.type = 'button';
  dreamBtn.title = L('立即运行一次增量记忆整理（Dream）', 'Run one incremental Memory Dream now');
  dreamBtn.append(iconNode('sparkle', { size: 13 }), el('span', undefined, L('记忆整理', 'Dream')));
  dreamBtn.addEventListener('click', () => ws.runMemoryDreamNow(false));
  const rememberBtn = el('button', 'button primary small');
  rememberBtn.type = 'button';
  rememberBtn.append(iconNode('plus', { size: 13 }), el('span', undefined, L('新增记忆', 'New memory')));
  rememberBtn.addEventListener('click', () => ws.rememberMemoryDialog());
  actions.append(refreshBtn, dreamBtn, rememberBtn);
  head.append(titleWrap, actions);
  root.append(head);

  const toolbar = el('div', 'ms-memory-toolbar');
  const searchWrap = el('label', 'ms-memory-search');
  searchWrap.append(iconNode('search', { size: 14 }));
  const searchInput = el('input', 'ms-input ms-memory-search-input');
  searchInput.type = 'search';
  searchInput.placeholder = L('搜索记忆标题与正文…', 'Search memory titles and body…');
  searchInput.setAttribute('aria-label', L('搜索记忆', 'Search memory'));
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

  const memorySelect = (label, id, options, value, onChange) => {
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
  };
  const scopeOptions = [
    ['all', L('全部范围', 'All scopes')], ['global', L('全局', 'Global')], ['project', L('项目', 'Project')],
    ['bot', 'Bot'], ['bot_project', L('Bot × 项目', 'Bot × Project')],
  ];
  const statusOptions = [
    ['all', L('全部状态', 'All statuses')], ['active', L('有效', 'Active')], ['draft', L('待确认', 'Pending')],
    ['archived', L('已归档', 'Archived')], ['superseded', L('已取代', 'Superseded')],
    ['expired', L('已过期', 'Expired')], ['rejected', L('已拒绝', 'Rejected')],
  ];
  const filters = memory().filters;
  const scope = memorySelect(L('范围', 'Scope'), 'scope', scopeOptions, filters.scope, value => ws.setMemoryFilter({ scope: value }));
  const status = memorySelect(L('状态', 'Status'), 'status', statusOptions, filters.status, value => ws.setMemoryFilter({ status: value }));
  const category = memorySelect(L('类别', 'Category'), 'category', [
    ['all', L('全部类别', 'All categories')],
    ...MEMORY_CATEGORY_DIRS.map(dir => [dir, memoryCategoryLabel(dir, locale())]),
  ], filters.category, value => ws.setMemoryFilter({ category: value }));
  toolbar.append(scope.wrapper, status.wrapper, category.wrapper);
  root.append(toolbar);

  const summary = el('div', 'ms-memory-summary');
  summary.setAttribute('role', 'status');
  root.append(summary);
  const dreamBar = el('div', 'ms-memory-dreambar');
  root.append(dreamBar);
  const listHost = el('div', 'ms-memory-list');
  listHost.setAttribute('aria-label', L('记忆列表', 'Memory list'));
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
    const categoryLabel = memoryCategoryLabel(info.category, locale());
    meta.append(
      el('span', 'ms-memory-row-scope', `${memoryScopeText(info, locale())} · ${categoryLabel}`),
      el('span', 'ms-memory-row-path', item.path),
    );
    main.append(meta);
    if (item.snippet) main.append(el('span', 'ms-memory-row-snippet', item.snippet));
    row.append(main);

    const badges = el('div', 'ms-memory-row-badges');
    const statusValue = String(item.status ?? '');
    if (statusValue) {
      badges.append(el('span', `ms-chip ms-chip-${statusTone(statusValue)}`, memoryStatusLabel(statusValue, locale())));
    }
    const trustValue = String(item.trust ?? '');
    const trustLabel = memoryTrustLabel(trustValue, locale());
    if (trustLabel !== trustValue) badges.append(el('span', 'ms-chip', trustLabel));
    if (badges.childElementCount) row.append(badges);

    const rowActions = el('div', 'ms-memory-row-actions');
    // Keep the previous view readable, but never start a mutation from it.
    const readOnly = Boolean(memory().query || memory().error);
    const edit = el('button', 'button ghost small', L('编辑', 'Edit'));
    edit.disabled = readOnly;
    edit.type = 'button';
    edit.title = L('在 MindSpace 编辑器中编辑这条记忆的 Markdown', "Edit this memory's Markdown in the MindSpace editor");
    edit.addEventListener('click', () => ws.openMemoryNote(item, 'edit'));
    const more = el('button', 'button ghost small ms-memory-more-btn', L('更多', 'More'));
    more.disabled = readOnly;
    more.type = 'button';
    more.title = L('事实级纠正、归档/恢复、提升为知识、事实级遗忘', 'Fact correction, archive/restore, promote to knowledge, fact-level forget');
    more.setAttribute('aria-haspopup', 'menu');
    more.addEventListener('click', event => ws.openMemoryRowMenu(event, item));
    const forget = el('button', 'button ghost small ms-memory-forget', L('遗忘', 'Forget'));
    forget.type = 'button';
    forget.title = item.content_hash
      ? L('遗忘这条记忆（需要确认）', 'Forget this memory (confirmation required)')
      : L('缺少内容哈希，无法遗忘', 'Missing content hash; cannot forget');
    forget.disabled = readOnly || !item.content_hash;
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
    info.append(el('span', 'ms-memory-dream-title', L('记忆整理（Dream）', 'Memory Dream')));
    let stateText;
    if (mem.dreamError) stateText = L(`状态不可用：${mem.dreamError}`, `Status unavailable: ${mem.dreamError}`);
    else if (!dream) stateText = L('正在读取状态…', 'Reading status…');
    else {
      const parts = [
        dream.paused ? L('已暂停', 'Paused') : dream.running ? L('运行中', 'Running') : L('空闲', 'Idle'),
      ];
      if (dream.cancel_requested) parts.push(L('已请求取消', 'Cancel requested'));
      if (dream.last_dream_at) parts.push(L(`上次 ${dream.last_dream_at}`, `Last ${dream.last_dream_at}`));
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
    control(L('立即整理', 'Run now'), 'run', false, L('运行一次增量记忆整理', 'Run one incremental memory Dream'));
    if (dream?.paused) control(L('继续', 'Resume'), 'resume', false, L('继续记忆整理', 'Resume Memory Dream'));
    else control(L('暂停', 'Pause'), 'pause', !dream, L('暂停记忆整理', 'Pause Memory Dream'));
    control(L('取消', 'Cancel'), 'cancel', !dream?.running, L('取消正在运行的记忆整理', 'Cancel the running Memory Dream'));
    control(L('重建索引', 'Rebuild index'), 'reindex', false, L('从 Vault Markdown 与状态重建派生检索索引', 'Rebuild the derived search index from Vault Markdown and state'));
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
        L('记忆管理需要 MindSpace 知识空间', 'Memory management needs a MindSpace knowledge space'),
        ws.statusBrowsing()
          ? L('当前为只读浏览：请先在设置与维护中启用记忆，才能新增、遗忘或整理记忆。', 'Read-only browsing: enable memory in Settings & Maintenance before adding, forgetting or curating memory.')
          : L('请先打开或启用一个知识空间。', 'Open or enable a knowledge space first.'),
        L('打开设置与维护', 'Open Settings & Maintenance'),
        () => ws.openMaintenance('storage'),
      ));
      return;
    }

    if (mem.searchText && mem.searchLoading) {
      const loading = el('div', 'ms-state ms-loading');
      loading.append(el('strong', undefined, L('正在搜索记忆…', 'Searching memory…')));
      listHost.append(loading);
      return;
    }
    if (mem.searchText && mem.searchError) {
      listHost.append(emptyState(L('搜索失败', 'Search failed'), mem.searchError, L('重试', 'Retry'), () => ws.memorySearch(mem.searchText)));
      return;
    }
    if (!mem.loaded && (mem.loading || mem.query)) {
      const loading = el('div', 'ms-state ms-loading');
      loading.append(el('strong', undefined, L('正在读取记忆…', 'Loading memory…')));
      listHost.append(loading);
      return;
    }
    if (mem.error && !mem.loaded) {
      listHost.append(emptyState(L('记忆列表不可用', 'Memory list unavailable'), mem.error, L('重试', 'Retry'), () => ws.refreshMemoryList()));
      return;
    }

    const items = visibleItems();
    const activeCount = mem.items.filter(item => item.status === 'active').length;
    const draftCount = mem.items.filter(item => item.status === 'draft').length;
    const parts = [L(`已加载 ${formatCount(mem.items.length)} 条`, `Loaded ${formatCount(mem.items.length)}`)];
    if (mem.total && mem.total !== mem.items.length) parts.push(L(`共 ${formatCount(mem.total)} 条`, `Total ${formatCount(mem.total)}`));
    parts.push(L(`有效 ${formatCount(activeCount)}`, `Active ${formatCount(activeCount)}`));
    if (draftCount) parts.push(L(`待确认 ${formatCount(draftCount)}`, `Pending ${formatCount(draftCount)}`));
    if (mem.searchText) parts.push(L(`搜索命中 ${formatCount(items.length)}`, `Search hits ${formatCount(items.length)}`));
    else if (filtersActive(mem.filters)) parts.push(L(`筛选结果 ${formatCount(items.length)}`, `Filtered ${formatCount(items.length)}`));
    summary.textContent = parts.join(' · ');

    if (mem.error) {
      const warn = el('div', 'ms-banner ms-banner-warning ms-memory-warning');
      warn.append(el('span', 'ms-banner-text', L(`刷新记忆列表失败：${mem.error}`, `Failed to refresh memory list: ${mem.error}`)));
      listHost.append(warn);
    }

    if (!items.length) {
      if (mem.searchText || filtersActive(mem.filters)) {
        listHost.append(emptyState(
          L('没有符合筛选条件的记忆', 'No memory matches these filters'),
          L('调整筛选条件，或清除筛选查看全部记忆。', 'Adjust the filters, or clear them to see all memory.'),
          L('清除筛选', 'Clear filters'), clearFilters,
        ));
      } else {
        listHost.append(emptyState(
          L('还没有记忆', 'No memory yet'),
          L('显式记住的内容、自动学习捕获的事实与 Dream 整理结果都会出现在这里，并以 Markdown 保存在 06-Memory。', 'Explicit memories, automatically learned facts and Dream results appear here and are stored as Markdown under 06-Memory.'),
          L('新增记忆', 'New memory'),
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
      foot.append(el('span', 'ms-muted ms-small',
        L(`已加载 ${formatCount(mem.items.length)} / ${formatCount(mem.total)} 条`, `Loaded ${formatCount(mem.items.length)} of ${formatCount(mem.total)}`)));
      const more = el('button', 'button secondary small', L('加载更多', 'Load more'));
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

function filtersActive(filters) {
  return filters.scope !== 'all' || filters.status !== 'all' || filters.category !== 'all' || Boolean(filters.query);
}

function statusTone(status) {
  if (status === 'active') return 'success';
  if (status === 'draft') return 'warning';
  if (status === 'rejected' || status === 'expired') return 'error';
  return 'muted';
}
