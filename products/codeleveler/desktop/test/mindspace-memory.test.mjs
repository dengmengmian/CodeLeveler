import test from 'node:test';
import assert from 'node:assert/strict';
import { renderMemoryView } from '../src/mindspace/memory-view.mjs';

function detach(node) {
  if (!node) return;
  node._detached = true;
  for (const child of node.children ?? []) detach(child);
}

function fakeDom(t) {
  const all = [];
  const live = () => all.filter(node => !node._detached);
  function element(tag) {
    const item = {
      tag, className: '', dataset: {}, children: [], attributes: {}, listeners: {}, _text: '',
      get textContent() {
        return this._text + this.children.map(child => (child?.textContent ?? '')).join('');
      },
      set textContent(value) {
        this._text = String(value ?? '');
        this.children = [];
      },
      get childElementCount() { return this.children.length; },
      get lastChild() { return this.children.at(-1); },
      append(...items) { for (const child of items) if (child != null) this.children.push(child); },
      replaceChildren(...items) {
        for (const child of this.children) detach(child);
        this.children = items.filter(item2 => item2 != null);
      },
      setAttribute(key, value) { this.attributes[key] = String(value); },
      addEventListener(kind, handler) { (this.listeners[kind] ??= []).push(handler); },
      dispatch(kind, event = {}) {
        for (const handler of this.listeners[kind] ?? []) handler({ preventDefault() {}, stopPropagation() {}, ...event });
      },
      remove() { detach(this); },
      focus() {},
      blur() {},
      select() {},
    };
    all.push(item);
    return item;
  }
  const original = globalThis.document;
  globalThis.document = { createElement: element, createElementNS: element };
  t.after(() => { globalThis.document = original; });
  return { all, live, element };
}

function emptyMemory(overrides = {}) {
  return {
    items: [], total: 0, loading: false, error: null, loaded: false, truncated: false, query: null,
    filters: { scope: 'all', status: 'all', category: 'all', query: '' },
    searchQuery: null, searchText: '', searchLoading: false, searchError: null, searchHits: null, searchTruncated: false,
    dream: null, dreamError: null,
    ...overrides,
  };
}

const ITEMS = [
  {
    node_id: 'nd_pref', path: '06-Memory/Preferences/回答偏好.md', title: '回答偏好', status: 'active',
    trust: 'user_authored', content_hash: 'a'.repeat(64),
  },
  {
    node_id: 'nd_dec', path: '06-Memory/Projects/CodeLeveler/Decisions/ADR.md', title: 'ADR 决策', status: 'draft',
    trust: 'claimed', content_hash: 'b'.repeat(64),
  },
  {
    node_id: 'nd_bot', path: '06-Memory/Bots/b1/General/note.md', title: 'Bot 笔记', status: 'archived',
    trust: 'evidence_backed', content_hash: '',
  },
];

function mount(t, memoryOverrides = {}, wsOverrides = {}) {
  const dom = fakeDom(t);
  const calls = [];
  const state = {
    status: { backend: 'mindspace', initialized: true },
    memory: emptyMemory(memoryOverrides),
  };
  const ws = {
    state,
    statusReadable: () => true,
    statusBrowsing: () => false,
    openMemoryNote: (item, mode) => calls.push(['open', item.path, mode]),
    forgetMemoryItem: item => calls.push(['forget', item.path]),
    rememberMemoryDialog: () => calls.push(['remember']),
    runMemoryDreamNow: batch => calls.push(['dream', batch]),
    refreshMemoryList: () => calls.push(['refresh']),
    loadMoreMemory: () => calls.push(['more']),
    memorySearch: text => calls.push(['search', text]),
    setMemoryFilter: patch => { Object.assign(state.memory.filters, patch); calls.push(['filter', patch]); },
    clearMemoryFilters: () => {
      state.memory.filters = { scope: 'all', status: 'all', category: 'all', query: '' };
      state.memory.searchText = '';
      state.memory.searchHits = null;
      calls.push(['clear']);
    },
    openMaintenance: tab => calls.push(['maintenance', tab]),
    memoryDreamControl: action => calls.push(['dreamControl', action]),
    reindexMemory: () => calls.push(['reindex']),
    openMemoryRowMenu: (event, item) => calls.push(['menu', item.path]),
    archiveMemoryItem: item => calls.push(['archive', item.path]),
    restoreMemoryItem: item => calls.push(['restore', item.path]),
    correctMemoryFactDialog: item => calls.push(['correct', item.path]),
    forgetMemoryFactDialog: item => calls.push(['forgetFact', item.path]),
    promoteMemoryDialog: item => calls.push(['promote', item.path]),
    ...wsOverrides,
  };
  const host = dom.element('section');
  const controller = renderMemoryView(ws, host);
  return { dom, calls, ws, host, controller, state };
}

const findText = (dom, predicate) => dom.live().filter(node => predicate(node));

test('memory rows carry path-derived scope, status and trust and route open/edit/forget', t => {
  const { dom, calls } = mount(t, { loaded: true, items: ITEMS, total: ITEMS.length });
  const rows = dom.live().filter(node => node.className === 'ms-memory-row');
  assert.deepEqual(rows.map(row => row.dataset.path), ITEMS.map(item => item.path));
  assert.ok(rows[0].textContent.includes('全局 · 个人偏好'));
  assert.ok(rows[1].textContent.includes('项目 CodeLeveler · 决策'));
  assert.ok(rows[2].textContent.includes('Bot b1 · 通用'));
  assert.ok(rows[0].textContent.includes('有效'));
  assert.ok(rows[0].textContent.includes('用户提供'));
  assert.ok(rows[1].textContent.includes('待确认'));
  assert.ok(rows[1].textContent.includes('模型判断（待确认）'));
  assert.ok(rows[2].textContent.includes('已归档'));

  rows[0].children.find(child => child.className === 'ms-memory-row-main').dispatch('click');
  const edit = rows[1].children.find(child => child.className === 'ms-memory-row-actions')
    .children.find(child => child.textContent === '编辑');
  edit.dispatch('click');
  const forget = rows[0].children.find(child => child.className === 'ms-memory-row-actions')
    .children.find(child => child.textContent === '遗忘');
  forget.dispatch('click');
  const disabledForget = rows[2].children.find(child => child.className === 'ms-memory-row-actions')
    .children.find(child => child.textContent === '遗忘');
  assert.equal(disabledForget.disabled, true);
  assert.deepEqual(calls, [
    ['open', ITEMS[0].path, 'read'],
    ['open', ITEMS[1].path, 'edit'],
    ['forget', ITEMS[0].path],
  ]);
});

test('memory filters and server search narrow the list and empty results offer a reset', t => {
  const { dom, host, ws, controller, state, calls } = mount(t, { loaded: true, items: ITEMS, total: ITEMS.length });
  ws.setMemoryFilter({ scope: 'project' });
  controller.repaint();
  let rows = dom.live().filter(node => node.className === 'ms-memory-row');
  assert.deepEqual(rows.map(row => row.dataset.path), [ITEMS[1].path]);

  Object.assign(state.memory.filters, { scope: 'all', status: 'all', category: 'all', query: '部署' });
  Object.assign(state.memory, {
    searchText: '部署',
    searchHits: [{ node_id: 'nd_pref', path: ITEMS[0].path, title: '回答偏好', snippet: '部署窗口', content_hash: 'a'.repeat(64) }],
  });
  controller.repaint();
  rows = dom.live().filter(node => node.className === 'ms-memory-row');
  assert.deepEqual(rows.map(row => row.dataset.path), [ITEMS[0].path]);
  assert.ok(rows[0].textContent.includes('部署窗口'));

  state.memory.searchHits = [];
  controller.repaint();
  const empty = dom.live().find(node => node.className.includes('ms-memory-empty'));
  assert.ok(empty.textContent.includes('没有符合筛选条件的记忆'));
  const clear = empty.children.find(child => child.tag === 'button');
  clear.dispatch('click');
  assert.deepEqual(calls.filter(call => call[0] === 'clear'), [['clear']]);

  const searchInput = dom.live().find(node => node.className.includes('ms-memory-search-input'));
  searchInput.value = '偏好';
  searchInput.dispatch('keydown', { key: 'Enter' });
  assert.deepEqual(calls.filter(call => call[0] === 'search'), [['search', '偏好']]);
  host.remove();
});

test('memory actions send only on explicit buttons and empty memory offers creation', t => {
  const { dom, calls } = mount(t, { loaded: true, items: [], total: 0 });
  const empty = dom.live().find(node => node.className.includes('ms-memory-empty'));
  assert.ok(empty.textContent.includes('还没有记忆'));
  empty.children.find(child => child.tag === 'button').dispatch('click');
  const remember = dom.live().find(node => node.tag === 'button' && node.textContent === '新增记忆');
  remember.dispatch('click');
  const dream = dom.live().find(node => node.tag === 'button' && node.textContent.includes('记忆整理'));
  dream.dispatch('click');
  const refresh = dom.live().find(node => node.attributes['aria-label'] === '刷新记忆列表');
  refresh.dispatch('click');
  assert.deepEqual(calls, [['remember'], ['remember'], ['dream', false], ['refresh']]);
});

test('memory view reports unavailable, loading and error states honestly', t => {
  let mounted = mount(t, { loaded: false, loading: false }, { statusReadable: () => false, statusBrowsing: () => false });
  let empty = mounted.dom.live().find(node => node.className.includes('ms-memory-empty'));
  assert.ok(empty.textContent.includes('记忆管理需要 MindSpace 知识空间'));
  const go = empty.children.find(child => child.tag === 'button');
  go.dispatch('click');
  assert.deepEqual(mounted.calls, [['maintenance', 'storage']]);

  mounted = mount(t, { loaded: false, loading: true });
  let loading = mounted.dom.live().find(node => node.className.includes('ms-loading'));
  assert.ok(loading.textContent.includes('正在读取记忆'));

  mounted = mount(t, { loaded: false, error: '数据库不可用' });
  empty = mounted.dom.live().find(node => node.className.includes('ms-memory-empty'));
  assert.ok(empty.textContent.includes('记忆列表不可用'));
  assert.ok(empty.textContent.includes('数据库不可用'));
  empty.children.find(child => child.tag === 'button').dispatch('click');
  assert.deepEqual(mounted.calls, [['refresh']]);
});

test('memory truncation offers loading more and search loading is distinct from list loading', t => {
  const { dom, calls, state, controller } = mount(t, {
    loaded: true, items: ITEMS, total: 500, truncated: true,
  });
  const more = dom.live().find(node => node.tag === 'button' && node.textContent === '加载更多');
  assert.ok(more);
  assert.equal(more.disabled, false);
  more.dispatch('click');
  assert.deepEqual(calls, [['more']]);

  Object.assign(state.memory, { searchText: '部署', searchLoading: true });
  controller.repaint();
  const loading = dom.live().find(node => node.className.includes('ms-loading'));
  assert.ok(loading.textContent.includes('正在搜索记忆'));
  assert.equal(findText(dom, node => node.className === 'ms-memory-row').length, 0);
});

test('dream bar projects structured Dream state and routes pause/resume/cancel/run/reindex', t => {
  const { dom, calls, ws, controller, state } = mount(t, {
    loaded: true, items: ITEMS, total: ITEMS.length,
    dream: { paused: true, running: false, cancel_requested: false, last_dream_at: '2026-12-31T01:02:03Z' },
  });
  const bar = dom.live().find(node => node.className === 'ms-memory-dreambar');
  assert.ok(bar.textContent.includes('已暂停'));
  assert.ok(bar.textContent.includes('上次 2026-12-31T01:02:03Z'));
  const button = action => bar.children.find(child => child.className === 'ms-memory-dream-actions')
    .children.find(child => child.dataset.dreamAction === action);
  assert.equal(button('cancel').disabled, true);
  button('resume').dispatch('click');
  button('run').dispatch('click');
  button('reindex').dispatch('click');
  assert.deepEqual(calls, [['dreamControl', 'resume'], ['dream', false], ['reindex']]);

  state.memory.dream = { paused: false, running: true, cancel_requested: true, last_dream_at: null };
  controller.repaint();
  const running = dom.live().find(node => node.className === 'ms-memory-dreambar');
  assert.ok(running.textContent.includes('运行中'));
  assert.ok(running.textContent.includes('已请求取消'));
  running.children.find(child => child.className === 'ms-memory-dream-actions')
    .children.find(child => child.dataset.dreamAction === 'cancel').dispatch('click');
  assert.deepEqual(calls.at(-1), ['dreamControl', 'cancel']);
});

test('dream bar reports an unavailable status honestly instead of guessing', t => {
  const { dom } = mount(t, { loaded: true, items: ITEMS, total: ITEMS.length, dreamError: 'MindSpace is disabled' });
  const bar = dom.live().find(node => node.className === 'ms-memory-dreambar');
  assert.ok(bar.textContent.includes('状态不可用：MindSpace is disabled'));
  const pause = bar.children.find(child => child.className === 'ms-memory-dream-actions')
    .children.find(child => child.dataset.dreamAction === 'pause');
  assert.equal(pause.disabled, true);
});

test('row more menu opens the governance menu for that exact item', t => {
  const { dom, calls } = mount(t, { loaded: true, items: ITEMS, total: ITEMS.length });
  const rows = dom.live().filter(node => node.className === 'ms-memory-row');
  const more = rows[0].children.find(child => child.className === 'ms-memory-row-actions')
    .children.find(child => child.textContent === '更多');
  assert.ok(more);
  assert.equal(more.attributes['aria-haspopup'], 'menu');
  more.dispatch('click', { currentTarget: { getBoundingClientRect: () => ({ left: 0, bottom: 0 }) } });
  assert.deepEqual(calls, [['menu', ITEMS[0].path]]);
});

test('refreshing or failed memory rows cannot start changes with the previous revision', t => {
  const selected = [];
  const { dom, state, controller } = mount(t, {
    loaded: true, items: ITEMS, total: ITEMS.length, query: 'listing',
    filters: { scope: 'global', status: 'active', category: 'all', query: '' },
  }, {
    openMemoryRowMenu: (_, item) => selected.push(item.content_hash),
    forgetMemoryItem: item => selected.push(item.content_hash),
  });
  const controls = () => dom.live().find(node => node.className === 'ms-memory-row-actions').children;
  assert.ok(controls().every(button => button.disabled));
  Object.assign(state.memory, { searchText: '回答', searchHits: [ITEMS[0]] });
  controller.repaint();
  assert.ok(controls().every(button => button.disabled));
  Object.assign(state.memory, { query: null, error: 'refresh failed' });
  controller.repaint();
  assert.ok(controls().every(button => button.disabled));

  const fresh = { ...ITEMS[0], content_hash: 'c'.repeat(64) };
  Object.assign(state.memory, { items: [fresh], searchHits: [fresh], error: null });
  controller.repaint();
  const [edit, more, forget] = controls();
  assert.ok(!edit.disabled && !more.disabled && !forget.disabled);
  more.dispatch('click');
  forget.dispatch('click');
  assert.deepEqual(selected, [fresh.content_hash, fresh.content_hash]);
});
