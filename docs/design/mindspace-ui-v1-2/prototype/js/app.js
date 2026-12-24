import { FIXTURE_DATA } from '../fixtures-data.js';
import {
  displayValue, getTitle, parseFrontmatter, readingParts, updateFrontmatterField, updateTitle,
} from './frontmatter.js';
import { renderMarkdown, scrollToHeading } from './markdown.js';
import { createEditor } from './editor.js';
import { createGraphController } from './graph.js';

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => [...root.querySelectorAll(selector)];
const icon = (name, cls = '') => `<svg class="icon ${cls}" aria-hidden="true"><use href="#i-${name}"></use></svg>`;
const escapeHtml = value => String(value ?? '').replace(/[&<>"']/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch]));

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function clone(value) { return JSON.parse(JSON.stringify(value)); }

const LEGAL_NAME = /^[^\\/:*?"<>|\x00-\x1f]+$/;
function validateName(name, { allowMd = true } = {}) {
  const raw = String(name ?? '').trim();
  if (!raw) return { ok: false, message: '名称不能为空' };
  if (raw === '.' || raw === '..' || /^\.+$/.test(raw)) return { ok: false, message: '名称不能是 . 或 ..' };
  if (!LEGAL_NAME.test(raw)) return { ok: false, message: '名称包含非法字符：\\ / : * ? " < > |' };
  if (/^\.|\.$/.test(raw) || /\s$/.test(raw)) return { ok: false, message: '名称不能以点或空白开头/结尾' };
  if (raw.length > 120) return { ok: false, message: '名称过长（最多 120 个字符）' };
  if (/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(raw)) return { ok: false, message: '名称是系统保留名' };
  const title = allowMd && /\.md$/i.test(raw) ? raw.slice(0, -3).trim() : raw;
  if (!title) return { ok: false, message: '笔记名称不能为空' };
  return { ok: true, value: title };
}

const normalizePath = path => String(path ?? '').replace(/\\/g, '/').split('/').filter(Boolean).join('/');
const basename = path => normalizePath(path).split('/').pop() || '';
const dirname = path => { const parts = normalizePath(path).split('/'); parts.pop(); return parts.join('/'); };
const joinPath = (...parts) => normalizePath(parts.filter(Boolean).join('/'));
const isUnder = (path, prefix) => path === prefix || path.startsWith(`${prefix}/`);
const displayPath = path => normalizePath(path).replace(/\//g, ' / ');

function nowTime() {
  const date = new Date();
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

function formatDateTime(value) {
  if (!value) return '';
  const date = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')} ${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

async function copyToClipboard(text) {
  try {
    if (navigator.clipboard?.writeText) { await navigator.clipboard.writeText(text); return true; }
  } catch { /* fall back */ }
  try {
    const area = el('textarea');
    area.value = text; area.style.position = 'fixed'; area.style.opacity = '0';
    document.body.append(area); area.select();
    const ok = document.execCommand('copy'); area.remove(); return ok;
  } catch { return false; }
}

let toastTimer = 0;
function showToast(text, { tone = 'info', holdMs = 2600 } = {}) {
  const toast = $('#toast');
  if (!toast) return;
  toast.textContent = text;
  toast.dataset.tone = tone;
  toast.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.classList.remove('show'), holdMs);
}

const LS_KEY = 'mindspace-ui-v1-2-prototype-v1';
const FOLDER_ORDER = ['00-Inbox', '01-Projects', '02-Areas', '03-Knowledge', '04-Resources', '05-Navigation', '50-Custom'];
const LOCKED_FOLDERS = new Set(['05-Navigation']);
const initialTabs = ['note:nd_demo_complex', 'note:nd_demo_arch', 'note:nd_demo_frontmatter'];

const state = {
  theme: 'light',
  space: 'CodeLeveler',
  notes: new Map(),
  assets: new Map(),
  extraFolders: new Set(),
  tabs: [],
  activeKey: null,
  expanded: new Set(),
  explorerSearch: '',
  explorerOpen: true,
  inspectorOpen: true,
  inspectorTab: 'related',
  narrowExplorerOpen: false,
  narrowInspectorOpen: false,
  isNarrow: false,
  selectedFolderPath: null,
  lastNoteId: 'nd_demo_complex',
  lastGraphNodeId: null,
  graph: {
    scope: 'global',
    selectedId: null,
    focusId: 'nd_demo_complex',
    filters: { types: ['semantic', 'wikilink', 'source'], nodeTypes: ['note', 'asset'] },
    settings: { colorByFolder: false, showLabels: 'auto', charge: 420, linkDistance: 115, gravity: 0.02, reduceMotion: null },
    data: { nodes: [], edges: [] },
  },
  review: { proposals: [], selectedId: 'prop_1' },
  find: { open: false, query: '', index: 0, matches: [], ranges: [] },
  toc: { open: false, headings: [] },
  selectionBarVisible: false,
  currentProposalStatusFilter: 'all',
  assetView: new Map(),
  saveState: new Map(),
};

function makeNote(item) {
  const meta = parseFrontmatter(item.content);
  const updated = meta.yamlFields?.mkp_updated || meta.yamlFields?.mkp_created || '';
  return {
    id: item.id, path: normalizePath(item.path), doc: item.content, savedDoc: item.content,
    title: getTitle(item.content, basename(item.path).replace(/\.md$/i, '') || '未命名笔记'),
    dirty: false, saving: false, saveError: null, conflict: null, armedRemoteDoc: null,
    mode: 'edit', propertiesOpen: false, scrollByMode: { read: 0, edit: 0, source: 0 },
    selection: null, lastSavedAt: updated || nowTime(), savedRevision: 7,
    history: [{ label: '当前版本', time: updated ? formatDateTime(updated) : '打开时', revision: 7, current: true }],
  };
}

function makeAsset(item) {
  return {
    ...item, id: item.id, path: normalizePath(item.path), title: item.title, kind: item.kind,
    page: 1, zoom: 100,
  };
}

function initData() {
  for (const item of FIXTURE_DATA.notes) {
    const note = makeNote(item);
    state.notes.set(note.id, note);
  }
  for (const item of FIXTURE_DATA.assets) {
    const asset = makeAsset(item);
    state.assets.set(asset.id, asset);
  }
  for (const folder of FOLDER_ORDER) state.extraFolders.add(folder);
  for (const note of state.notes.values()) {
    const parts = note.path.split('/'); parts.pop();
    let acc = '';
    for (const part of parts) { acc = acc ? `${acc}/${part}` : part; state.extraFolders.add(acc); }
  }
  for (const asset of state.assets.values()) {
    const parts = asset.path.split('/'); parts.pop();
    let acc = '';
    for (const part of parts) { acc = acc ? `${acc}/${part}` : part; state.extraFolders.add(acc); }
  }
  state.review.proposals = [
    {
      id: 'prop_1', title: '补充代码块与表格说明', targetNoteId: 'nd_demo_complex',
      status: 'pending', risk: '低', source: 'Agent 系统设计手册.pdf · 第 12 页',
      rationale: '依据第 12 页的证据，建议在复杂 Markdown 样例中补充一条关于表格与代码块边界的说明。',
      diff: [
        { kind: 'ctx', text: '## 相关笔记' },
        { kind: 'minus', text: '- [[MindSpace 设计原则]]' },
        { kind: 'plus', text: '- 证据补充：表格仅在自身容器滚动，代码块保留原始围栏与复制按钮。' },
        { kind: 'ctx', text: '- [[MindSpace 设计原则]]' },
      ],
      insertBefore: '## 相关笔记',
      insertText: '> 证据补充：表格仅在自身容器滚动，代码块保留原始围栏与复制按钮。\n\n',
    },
    {
      id: 'prop_2', title: '关联 Runtime 生命周期不变量', targetNoteId: 'nd_demo_lifecycle',
      status: 'pending', risk: '中', source: 'Agent Runtime · 运行记录',
      rationale: '把“未知外部副作用不得自动重放”补充到生命周期笔记，便于后续检索。',
      diff: [
        { kind: 'ctx', text: '3. 未确认的外部副作用不得自动重放。' },
        { kind: 'plus', text: '4. 恢复门禁的证据必须能到达客户端。' },
      ],
      insertBefore: '## 关键不变量',
      insertText: '4. 恢复门禁的证据必须能到达客户端。\n',
    },
  ];
}

function persistableState() {
  return {
    version: 1,
    theme: state.theme,
    explorerOpen: state.explorerOpen,
    inspectorOpen: state.inspectorOpen,
    inspectorTab: state.inspectorTab,
    activeKey: state.activeKey,
    tabs: state.tabs.map(tab => ({ key: tab.key, type: tab.type, id: tab.id })),
    expanded: [...state.expanded],
    extraFolders: [...state.extraFolders],
    notes: [...state.notes.values()].map(note => ({
      id: note.id, path: note.path, doc: note.doc, savedDoc: note.savedDoc,
      title: note.title, dirty: note.dirty, mode: note.mode, propertiesOpen: note.propertiesOpen,
      history: note.history.slice(0, 10),
    })),
    assets: [...state.assets.values()].map(asset => ({ id: asset.id, path: asset.path, title: asset.title })),
    graph: { ...state.graph, data: undefined },
    proposals: state.review.proposals,
  };
}

let persistTimer = 0;
function savePersistedState(immediate = false) {
  clearTimeout(persistTimer);
  const write = () => {
    try { localStorage.setItem(LS_KEY, JSON.stringify(persistableState())); } catch { /* private mode or storage full */ }
  };
  if (immediate) write(); else persistTimer = setTimeout(write, 180);
}

function loadPersistedState() {
  try {
    const raw = localStorage.getItem(LS_KEY);
    if (!raw) return false;
    const saved = JSON.parse(raw);
    if (!saved || saved.version !== 1) return false;
    if (saved.theme === 'light' || saved.theme === 'dark') state.theme = saved.theme;
    if (typeof saved.explorerOpen === 'boolean') state.explorerOpen = saved.explorerOpen;
    if (typeof saved.inspectorOpen === 'boolean') state.inspectorOpen = saved.inspectorOpen;
    if (saved.inspectorTab) state.inspectorTab = saved.inspectorTab;
    if (Array.isArray(saved.extraFolders)) state.extraFolders = new Set(saved.extraFolders);
    for (const item of saved.notes ?? []) {
      const note = state.notes.get(item.id);
      if (!note) continue;
      note.path = normalizePath(item.path || note.path);
      note.doc = String(item.doc ?? note.doc);
      note.savedDoc = String(item.savedDoc ?? note.savedDoc);
      note.title = getTitle(note.doc, item.title || note.title);
      note.dirty = note.doc !== note.savedDoc;
      note.mode = ['read', 'edit', 'source'].includes(item.mode) ? item.mode : note.mode;
      note.propertiesOpen = Boolean(item.propertiesOpen);
      if (Array.isArray(item.history) && item.history.length) note.history = item.history;
    }
    for (const item of saved.assets ?? []) {
      const asset = state.assets.get(item.id);
      if (!asset) continue;
      asset.path = normalizePath(item.path || asset.path);
      asset.title = item.title || asset.title;
    }
    if (saved.graph) {
      state.graph.scope = saved.graph.scope === 'local' ? 'local' : 'global';
      state.graph.focusId = saved.graph.focusId || state.graph.focusId;
      state.graph.selectedId = saved.graph.selectedId || null;
      if (saved.graph.filters) {
        state.graph.filters = {
          types: saved.graph.filters.types ?? state.graph.filters.types,
          nodeTypes: saved.graph.filters.nodeTypes ?? state.graph.filters.nodeTypes,
        };
      }
      if (saved.graph.settings) Object.assign(state.graph.settings, saved.graph.settings);
    }
    if (Array.isArray(saved.proposals)) state.review.proposals = saved.proposals;
    if (Array.isArray(saved.expanded)) state.expanded = new Set(saved.expanded);
    if (Array.isArray(saved.tabs)) {
      const tabs = [];
      for (const tab of saved.tabs) {
        if (!tab || typeof tab.key !== 'string') continue;
        if (tab.type === 'note' && state.notes.has(tab.id)) tabs.push({ key: tab.key, type: 'note', id: tab.id });
        else if (tab.type === 'asset' && state.assets.has(tab.id)) tabs.push({ key: tab.key, type: 'asset', id: tab.id });
        else if (tab.type === 'graph') tabs.push({ key: 'graph', type: 'graph' });
        else if (tab.type === 'review') tabs.push({ key: 'review', type: 'review' });
      }
      if (tabs.length) state.tabs = tabs;
      if (saved.activeKey && tabs.some(t => t.key === saved.activeKey)) state.activeKey = saved.activeKey;
    }
    return true;
  } catch { return false; }
}

const notesByTitle = () => new Map([...state.notes.values()].map(note => [note.title.toLowerCase(), note]));
const knownFolderPaths = () => new Set([...state.extraFolders].map(normalizePath));

function isLockedFolder(path) {
  const normalized = normalizePath(path);
  for (const locked of LOCKED_FOLDERS) if (isUnder(normalized, locked)) return true;
  return false;
}

function findNoteByTitle(target) {
  const needle = String(target ?? '').trim().replace(/\.md$/i, '').toLowerCase();
  if (!needle) return null;
  const list = [...state.notes.values()];
  return list.find(note => note.title.toLowerCase() === needle)
    || list.find(note => basename(note.path).replace(/\.md$/i, '').toLowerCase() === needle)
    || list.find(note => normalizePath(note.path).toLowerCase() === normalizePath(target).toLowerCase())
    || null;
}

function findAssetByTitle(target) {
  const needle = String(target ?? '').trim().toLowerCase();
  if (!needle) return null;
  const list = [...state.assets.values()];
  return list.find(asset => asset.title.toLowerCase() === needle)
    || list.find(asset => basename(asset.path).toLowerCase() === needle)
    || list.find(asset => asset.path.toLowerCase() === normalizePath(target).toLowerCase())
    || null;
}

function resolveWikilink(target) {
  const note = findNoteByTitle(target);
  if (note) return { type: 'note', note };
  const asset = findAssetByTitle(target);
  if (asset) return { type: 'asset', asset };
  return null;
}

function resolveRelativeFrom(notePath, href) {
  let decoded = String(href ?? '').trim();
  try { decoded = decodeURIComponent(decoded); } catch { /* keep raw */ }
  const [rawPath, ...anchorParts] = decoded.split('#');
  const anchor = anchorParts.join('#') || null;
  const clean = rawPath.replace(/^\.\//, '');
  if (!clean) return { type: 'anchor', anchor };
  const aliasAsset = { 'sample-assets/sample-notes.txt': 'asset_txt', 'sample-assets/Agent 系统设计手册.pdf': 'asset_pdf' }[normalizePath(clean)];
  if (aliasAsset && state.assets.has(aliasAsset)) return { type: 'asset', asset: state.assets.get(aliasAsset), anchor };
  const candidatePaths = [normalizePath(clean), normalizePath(joinPath(dirname(notePath), clean))];
  for (const p of candidatePaths) {
    for (const note of state.notes.values()) {
      if (normalizePath(note.path) === p) return { type: 'note', note, anchor };
    }
    for (const asset of state.assets.values()) {
      if (normalizePath(asset.path) === p) return { type: 'asset', asset, anchor };
    }
  }
  const byTitle = findNoteByTitle(clean) || null;
  if (byTitle) return { type: 'note', note: byTitle, anchor };
  const assetByTitle = findAssetByTitle(clean) || null;
  if (assetByTitle) return { type: 'asset', asset: assetByTitle, anchor };
  return null;
}

function resolveAssetImage(note, src) {
  const raw = String(src ?? '').trim();
  if (!raw || /^[a-z][a-z0-9+.-]*:/i.test(raw) || raw.startsWith('//') || raw.startsWith('/')) return null;
  let decoded = raw; try { decoded = decodeURIComponent(raw); } catch { /* keep raw */ }
  const clean = normalizePath(decoded.replace(/^\.\//, ''));
  if (clean.endsWith('sample-assets/knowledge-flow.png') || clean === 'assets/knowledge-flow.png') {
    return { src: 'assets/knowledge-flow.png', path: clean };
  }
  for (const asset of state.assets.values()) {
    if (asset.kind !== 'image') continue;
    if (normalizePath(asset.path) === clean || normalizePath(joinPath(dirname(note?.path), clean)) === normalizePath(asset.path) || basename(asset.path) === basename(clean)) {
      return { src: asset.src, path: asset.path, asset };
    }
  }
  return null;
}

function resolveLinkFromNote(note, href) {
  const raw = String(href ?? '').trim();
  if (!raw) return null;
  if (raw.startsWith('#')) return { type: 'anchor', anchor: raw.slice(1) };
  if (/^[a-z][a-z0-9+.-]*:/i.test(raw)) return { type: 'external', href: raw };
  return resolveRelativeFrom(note.path, raw);
}

function parseWikilinks(text) {
  const links = [];
  const re = /\[\[([^\[\]\n]{1,240})\]\]/g;
  let m;
  while ((m = re.exec(String(text ?? ''))) !== null) {
    const [targetPart, ...alias] = m[1].split('|');
    const [target, ...anchor] = targetPart.split('#');
    const trimmed = target.trim();
    if (trimmed) links.push({ target: trimmed, anchor: anchor.join('#').trim() || null, alias: alias.join('|').trim() || trimmed, raw: m[0] });
  }
  return links;
}

const REL_LABELS = {
  supports: '支持', depends_on: '依赖', feeds: '输入', references: '引用', related_to: '相关', derived_from: '派生', contradicts: '冲突',
};

function relationList(note) {
  const fm = parseFrontmatter(note.doc);
  const rels = fm.yamlFields?.mkp_relations;
  if (!Array.isArray(rels)) return [];
  return rels.filter(item => item && typeof item === 'object').map((item, index) => ({
    id: String(item.id || `rel_${index}`), type: String(item.type || 'related_to'),
    target: String(item.target || ''), status: String(item.status || 'active'),
  })).filter(item => item.target);
}

function sourceList(note) {
  const fm = parseFrontmatter(note.doc);
  const list = fm.yamlFields?.mkp_sources;
  if (!Array.isArray(list)) return [];
  return list.filter(item => item && typeof item === 'object').map(item => ({ asset: String(item.asset || ''), page: Number(item.page) || null })).filter(item => item.asset);
}

function buildGraphData() {
  const nodes = [];
  const edges = [];
  const nodeKeys = new Map();
  for (const note of state.notes.values()) {
    const group = note.path.split('/')[0] || 'Other';
    nodes.push({ id: note.id, title: note.title, type: 'note', path: note.path, group });
    nodeKeys.set(`note:${note.id}`, note);
  }
  for (const asset of state.assets.values()) {
    const group = asset.path.split('/')[0] || 'Other';
    nodes.push({ id: asset.id, title: asset.title, type: 'asset', path: asset.path, group, kind: asset.kind });
    nodeKeys.set(`asset:${asset.id}`, asset);
  }
  const seen = new Set();
  const addEdge = (source, target, type, label, directed = false) => {
    const key = `${source}|${target}|${type}|${label}`;
    if (seen.has(key) || source === target) return;
    seen.add(key);
    edges.push({ id: `edge_${edges.length + 1}`, source, target, type, label, directed });
  };
  for (const note of state.notes.values()) {
    const links = parseWikilinks(note.doc);
    for (const link of links) {
      const resolved = resolveWikilink(link.target);
      if (!resolved) continue;
      if (resolved.type === 'note' && resolved.note.id !== note.id) addEdge(note.id, resolved.note.id, 'wikilink', 'Wikilink');
      if (resolved.type === 'asset') addEdge(note.id, resolved.asset.id, 'wikilink', '资料引用');
    }
    for (const rel of relationList(note)) {
      const resolved = resolveWikilink(rel.target);
      if (resolved?.type === 'note' && resolved.note.id !== note.id) {
        addEdge(note.id, resolved.note.id, 'semantic', REL_LABELS[rel.type] || rel.type, true);
      }
    }
    for (const source of sourceList(note)) {
      const asset = findAssetByTitle(source.asset);
      if (asset) addEdge(note.id, asset.id, 'source', source.page ? `来源 p${source.page}` : '来源', true);
    }
  }
  return { nodes, edges };
}

function graphNodeById(id) { return state.graph.data.nodes.find(node => node.id === id) || null; }
function graphEdgesFor(id) {
  return state.graph.data.edges.filter(edge => edge.source === id || edge.target === id);
}

// --------------------------------------------------------------- tree model
function buildTree() {
  const root = { path: '', name: '', folders: new Map(), notes: [], assets: [] };
  const ensureFolder = path => {
    const normalized = normalizePath(path);
    if (!normalized) return root;
    const parts = normalized.split('/');
    let node = root;
    let acc = '';
    for (const part of parts) {
      acc = acc ? `${acc}/${part}` : part;
      if (!node.folders.has(part)) node.folders.set(part, { path: acc, name: part, folders: new Map(), notes: [], assets: [] });
      node = node.folders.get(part);
    }
    return node;
  };
  for (const folder of state.extraFolders) ensureFolder(folder);
  for (const note of state.notes.values()) {
    const folder = ensureFolder(dirname(note.path));
    folder.notes.push(note);
  }
  for (const asset of state.assets.values()) {
    const folder = ensureFolder(dirname(asset.path));
    folder.assets.push(asset);
  }
  const sortFolder = node => {
    const topOrder = path => {
      const index = FOLDER_ORDER.indexOf(path);
      return index < 0 ? 999 : index;
    };
    const folders = [...node.folders.values()].sort((a, b) => {
      if (!node.path) return topOrder(a.path) - topOrder(b.path) || a.name.localeCompare(b.name, 'zh');
      return a.name.localeCompare(b.name, 'zh');
    });
    node.orderedFolders = folders.map(sortFolder);
    node.notes.sort((a, b) => a.title.localeCompare(b.title, 'zh'));
    node.assets.sort((a, b) => a.title.localeCompare(b.title, 'zh'));
    return node;
  };
  return sortFolder(root);
}

// ------------------------------------------------------------- DOM & layout
const dom = {};
let editor = null;
let graphController = null;
let reviewSelection = 'prop_1';
let activeDialog = null;
let lightboxState = { scale: 1, src: '', alt: '' };

function cacheDom() {
  Object.assign(dom, {
    app: $('#app'), explorer: $('#explorer'), explorerTree: $('#explorer-tree'), explorerSearch: $('#explorer-search'),
    toolbar: $('#toolbar'), tabs: $('#tabs'), bannerHost: $('#banner-host'), content: $('#content'),
    noteView: $('#note-view'), noteHead: $('#note-head'), noteReader: $('#note-reader'),
    invalidSource: $('#invalid-source'), editorWrap: $('#editor-wrap'), editorHost: $('#editor-host'),
    assetView: $('#asset-view'), graphHost: $('#graph-host'), reviewHost: $('#review-view'),
    inspector: $('#inspector'), scrim: $('#panel-scrim'), railWorkspace: $('#rail-workspace'),
    railGraph: $('#rail-graph'), railReview: $('#rail-review'), reviewBadge: $('#review-badge'),
    themeToggle: $('#theme-toggle'), newNoteBtn: $('#new-note-btn'), newFolderBtn: $('#new-folder-btn'),
    selectionBar: $('#selection-bar'), contextMenu: $('#context-menu'), tocPopover: $('#toc-popover'),
    findBar: $('#find-bar'), findInput: $('#find-input'), findCount: $('#find-count'), findPrev: $('#find-prev'),
    findNext: $('#find-next'), findClose: $('#find-close'), toast: $('#toast'), dialogRoot: $('#dialog-root'),
    lightboxRoot: $('#lightbox-root'),
  });
}

function activeTab() { return state.tabs.find(tab => tab.key === state.activeKey) || null; }
function activeNote() { const tab = activeTab(); return tab?.type === 'note' ? state.notes.get(tab.id) || null : null; }
function activeAsset() { const tab = activeTab(); return tab?.type === 'asset' ? state.assets.get(tab.id) || null : null; }
function isInspectorAvailable(tab = activeTab()) { return Boolean(tab && ['note', 'asset', 'graph'].includes(tab.type)); }
function isNarrowViewport() { return window.innerWidth <= 1100; }

function applyTheme() {
  document.documentElement.dataset.theme = state.theme;
  if (dom.themeToggle) {
    dom.themeToggle.innerHTML = `${icon(state.theme === 'dark' ? 'sun' : 'moon', 'lg')}`;
    dom.themeToggle.title = state.theme === 'dark' ? '切换到浅色主题' : '切换到深色主题';
    dom.themeToggle.setAttribute('aria-label', dom.themeToggle.title);
  }
}

function syncLayoutClasses() {
  state.isNarrow = isNarrowViewport();
  const explorerShown = state.isNarrow ? state.narrowExplorerOpen : state.explorerOpen;
  const inspectorShown = isInspectorAvailable() && (state.isNarrow ? state.narrowInspectorOpen : state.inspectorOpen);
  dom.app.classList.toggle('is-narrow', state.isNarrow);
  dom.app.classList.toggle('explorer-open', explorerShown);
  dom.app.classList.toggle('inspector-open', inspectorShown);
  dom.app.dataset.activeView = activeTab()?.type || 'empty';
  dom.scrim.hidden = !(state.isNarrow && (explorerShown || inspectorShown));
}

function toggleExplorer() {
  if (!state.isNarrow) state.explorerOpen = !state.explorerOpen;
  else {
    state.narrowExplorerOpen = !state.narrowExplorerOpen;
    if (state.narrowExplorerOpen) state.narrowInspectorOpen = false;
  }
  if (state.narrowExplorerOpen) setTimeout(() => dom.explorerSearch?.focus(), 30);
  paintToolbar(); paintInspector(); syncLayoutClasses(); savePersistedState();
}

function toggleInspector(force = null) {
  if (!isInspectorAvailable()) return;
  if (state.isNarrow) {
    state.narrowInspectorOpen = force == null ? !state.narrowInspectorOpen : force;
    if (state.narrowInspectorOpen) { state.explorerOpen = state.explorerOpen; state.narrowExplorerOpen = false; }
    else state.narrowInspectorOpen = false;
    state.inspectorOpen = true;
  } else {
    state.inspectorOpen = force == null ? !state.inspectorOpen : force;
  }
  paintToolbar(); paintInspector(); syncLayoutClasses(); savePersistedState();
}

function closeNarrowPanels() {
  state.narrowExplorerOpen = false;
  state.narrowInspectorOpen = false;
  paintToolbar(); paintInspector(); syncLayoutClasses();
}

function paintRail() {
  const tab = activeTab();
  const type = tab?.type || '';
  const isWorkspace = ['note', 'asset'].includes(type);
  dom.railWorkspace.classList.toggle('active', isWorkspace);
  dom.railGraph.classList.toggle('active', type === 'graph');
  dom.railReview.classList.toggle('active', type === 'review');
  for (const [button, active] of [[dom.railWorkspace, isWorkspace], [dom.railGraph, type === 'graph'], [dom.railReview, type === 'review']]) {
    if (active) { button.setAttribute('aria-current', 'page'); button.setAttribute('aria-pressed', 'true'); }
    else { button.removeAttribute('aria-current'); button.removeAttribute('aria-pressed'); }
  }
  const pending = state.review.proposals.filter(p => p.status === 'pending' || p.status === 'approved').length;
  dom.reviewBadge.hidden = pending === 0;
  dom.reviewBadge.textContent = String(pending);
}

function treeRowButton({ kind, key, label, level, iconName, expanded = null, locked = false, dirty = false, active = false, title = '', meta = '' }) {
  const row = el('button', `tree-row tree-${kind}${active ? ' active' : ''}`);
  row.type = 'button';
  row.style.setProperty('--level', String(level));
  row.dataset.kind = kind;
  row.dataset.key = key;
  if (kind === 'folder') {
    row.setAttribute('role', 'treeitem');
    row.setAttribute('aria-expanded', String(Boolean(expanded)));
    row.setAttribute('aria-level', String(level + 1));
    if (expanded != null) row.innerHTML = `<svg class="icon sm tree-chevron${expanded ? ' open' : ''}"><use href="#i-chevron"></use></svg>${icon(iconName, 'sm')}<span class="tree-label">${escapeHtml(label)}</span>${locked ? '<span class="tree-lock" title="受 Runtime 保护的目录">受保护</span>' : ''}`;
  } else {
    row.setAttribute('role', 'treeitem');
    row.setAttribute('aria-level', String(level + 1));
    row.innerHTML = `<span class="tree-spacer"></span>${icon(iconName, 'sm')}<span class="tree-label">${escapeHtml(label)}</span>${dirty ? '<span class="tree-dirty" title="有未保存草稿"></span>' : ''}`;
  }
  if (title) row.title = title;
  row.addEventListener('contextmenu', event => { event.preventDefault(); event.stopPropagation(); openTreeContextMenu(row.dataset.kind, row.dataset.key, event.clientX, event.clientY); });
  row.addEventListener('keydown', event => {
    if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
      event.preventDefault();
      const rect = row.getBoundingClientRect();
      openTreeContextMenu(row.dataset.kind, row.dataset.key, rect.left + 12, rect.bottom - 4);
    }
  });
  return row;
}

function paintExplorer() {
  if (!dom.explorerTree) return;
  if (dom.explorerSearch && dom.explorerSearch.value !== state.explorerSearch && document.activeElement !== dom.explorerSearch) {
    dom.explorerSearch.value = state.explorerSearch;
  }
  const activeTabKey = state.activeKey;
  const activeNoteId = activeTab()?.type === 'note' ? activeTab().id : null;
  const activeAssetId = activeTab()?.type === 'asset' ? activeTab().id : null;
  dom.explorerTree.replaceChildren();

  function fileRow(kind, item, level) {
    const isActive = kind === 'note' ? item.id === activeNoteId : item.id === activeAssetId;
    const key = kind === 'note' ? `note:${item.id}` : `asset:${item.id}`;
    const dirty = kind === 'note' && (item.dirty || item.saving || item.conflict);
    const iconName = kind === 'note' ? 'file' : item.kind === 'image' ? 'image' : item.kind === 'pdf' ? 'pdf' : 'txt';
    const row = treeRowButton({ kind, key: item.id, label: item.title, level, iconName, dirty, active: isActive, title: `${item.title}\n${item.path}` });
    row.addEventListener('click', () => {
      if (kind === 'note') openNote(item.id, { focus: true, mode: 'edit' });
      else openAsset(item.id);
    });
    return row;
  }

  function renderFolder(node, level = 0) {
    const group = el('div', 'tree-group');
    const expanded = state.expanded.has(node.path);
    const locked = isLockedFolder(node.path);
    const row = treeRowButton({
      kind: 'folder', key: node.path, label: node.name, level, iconName: expanded ? 'folderopen' : 'folder',
      expanded, locked, active: state.selectedFolderPath === node.path,
    });
    row.addEventListener('click', () => {
      state.selectedFolderPath = node.path;
      if (expanded) state.expanded.delete(node.path); else state.expanded.add(node.path);
      paintExplorer(); savePersistedState();
    });
    group.append(row);
    if (expanded) {
      const children = el('div', 'tree-children');
      children.setAttribute('role', 'group');
      for (const folder of node.orderedFolders) children.append(renderFolder(folder, level + 1));
      for (const note of node.notes) children.append(fileRow('note', note, level + 1));
      for (const asset of node.assets) children.append(fileRow('asset', asset, level + 1));
      group.append(children);
    }
    return group;
  }

  const query = state.explorerSearch.trim().toLowerCase();
  if (query) {
    const notes = [...state.notes.values()].filter(n => n.title.toLowerCase().includes(query) || n.path.toLowerCase().includes(query));
    const assets = [...state.assets.values()].filter(a => a.title.toLowerCase().includes(query) || a.path.toLowerCase().includes(query));
    const label = el('div', 'tree-section-label', `搜索结果 · ${notes.length + assets.length}`);
    dom.explorerTree.append(label);
    if (!notes.length && !assets.length) {
      dom.explorerTree.append(el('div', 'tree-empty', '没有匹配的笔记或资料'));
    } else {
      notes.sort((a, b) => a.title.localeCompare(b.title, 'zh'));
      assets.sort((a, b) => a.title.localeCompare(b.title, 'zh'));
      for (const note of notes) dom.explorerTree.append(fileRow('note', note, 0));
      for (const asset of assets) dom.explorerTree.append(fileRow('asset', asset, 0));
    }
    return;
  }

  const tree = buildTree();
  for (const folder of tree.orderedFolders) dom.explorerTree.append(renderFolder(folder, 0));
  if (!tree.orderedFolders.length) dom.explorerTree.append(el('div', 'tree-empty', '这个空间还没有文件'));
}

function tabIcon(tab) {
  if (tab.type === 'graph') return 'network';
  if (tab.type === 'review') return 'inbox';
  if (tab.type === 'asset') {
    const asset = state.assets.get(tab.id);
    return asset?.kind === 'image' ? 'image' : asset?.kind === 'pdf' ? 'pdf' : 'txt';
  }
  return 'file';
}

function tabTitle(tab) {
  if (tab.type === 'note') return state.notes.get(tab.id)?.title || '未命名笔记';
  if (tab.type === 'asset') return state.assets.get(tab.id)?.title || '资料';
  return tab.type === 'graph' ? '知识图谱' : tab.type === 'review' ? '审核中心' : '未命名';
}

function paintTabs() {
  dom.tabs.replaceChildren();
  for (const tab of state.tabs) {
    const note = tab.type === 'note' ? state.notes.get(tab.id) : null;
    const active = tab.key === state.activeKey;
    const node = el('div', `tab${active ? ' active' : ''}`);
    node.setAttribute('role', 'tab');
    node.dataset.key = tab.key;
    node.setAttribute('aria-selected', String(active));
    node.tabIndex = active ? 0 : -1;
    const dirty = note && (note.dirty || note.saving || note.conflict);
    node.innerHTML = `${icon(tabIcon(tab), 'sm')}<span class="tab-name">${escapeHtml(tabTitle(tab))}</span>${dirty ? `<span class="tab-dirty${note.conflict ? ' is-conflict' : ''}" title="${note.conflict ? '保存冲突' : note.saving ? '保存中' : '未保存'}">●</span>` : ''}`;
    const close = el('button', 'tab-close', '×');
    close.type = 'button';
    close.setAttribute('aria-label', `关闭 ${tabTitle(tab)}`);
    close.title = '关闭标签页';
    close.addEventListener('click', event => { event.stopPropagation(); requestCloseTab(tab.key); });
    node.append(close);
    node.addEventListener('click', () => activateTab(tab.key));
    node.addEventListener('auxclick', event => { if (event.button === 1) { event.preventDefault(); requestCloseTab(tab.key); } });
    node.addEventListener('keydown', event => {
      if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); activateTab(tab.key); return; }
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      const index = state.tabs.indexOf(tab);
      let next = index;
      if (event.key === 'ArrowLeft') next = (index - 1 + state.tabs.length) % state.tabs.length;
      else if (event.key === 'ArrowRight') next = (index + 1) % state.tabs.length;
      else if (event.key === 'Home') next = 0;
      else if (event.key === 'End') next = state.tabs.length - 1;
      const nextTab = state.tabs[next];
      if (nextTab) { activateTab(nextTab.key); requestAnimationFrame(() => dom.tabs.querySelector(`[data-key="${CSS.escape(nextTab.key)}"]`)?.focus()); }
    });
    dom.tabs.append(node);
  }
}

function saveStatusInfo(note) {
  if (note.conflict) return { key: 'conflict', text: '保存冲突 · 草稿保留', title: '服务器版本已变化，未覆盖任何一方。点击“比较差异”处理。' };
  if (note.saving) return { key: 'saving', text: '保存中…', title: '正在通过演示保存通道写入' };
  if (note.saveError) return { key: 'error', text: '保存失败', title: note.saveError };
  if (note.dirty) return { key: 'dirty', text: '未保存', title: '停止输入后自动保存 · ⌘S 立即保存' };
  return { key: 'saved', text: '已保存', title: '已写入演示状态（不会修改真实 Vault）' };
}

function applySaveStatus(node, note) {
  if (!node || !note) return;
  const info = saveStatusInfo(note);
  node.className = `save-status is-${info.key}`;
  node.dataset.state = info.key;
  node.textContent = info.text;
  node.title = info.title;
}

function updateSaveStatusOnly() {
  const note = activeNote();
  const node = $('#save-status');
  if (note && node) applySaveStatus(node, note);
}

function effectiveNoteMode(note) {
  if (!note) return 'read';
  const parts = readingParts(note.doc);
  if (note.mode === 'edit' && parts.fm.hasFrontmatter && !parts.fm.valid) return 'source';
  return note.mode;
}

function openFormatMenu(anchor) {
  const note = activeNote();
  if (!note) return;
  const items = [
    { label: '加粗', shortcut: '⌘B', action: () => editor?.format('bold') },
    { label: '斜体', shortcut: '⌘I', action: () => editor?.format('italic') },
    { label: '删除线', action: () => editor?.format('strike') },
    { separator: true },
    { label: '标题', action: () => editor?.format('heading') },
    { label: '引用', action: () => editor?.format('quote') },
    { label: '无序列表', action: () => editor?.format('bullet') },
    { label: '有序列表', action: () => editor?.format('ordered') },
    { label: '任务清单', action: () => editor?.format('task') },
    { separator: true },
    { label: '行内代码', action: () => editor?.format('code') },
    { label: '代码块', action: () => editor?.format('codeblock') },
    { label: 'Markdown 链接', action: () => editor?.format('link') },
    { label: 'Wikilink', shortcut: '⌘K', action: () => editor?.format('wikilink') },
    { separator: true },
    { label: '撤销', shortcut: '⌘Z', action: () => editor?.undo() },
    { label: '重做', shortcut: '⇧⌘Z', action: () => editor?.redo() },
  ];
  openPopoverMenu(anchor, items, 'format-menu');
}

function openMoreMenu(anchor) {
  const tab = activeTab();
  const note = activeNote();
  const items = [];
  if (tab?.type === 'note' && note) {
    items.push({ label: '文档内搜索', shortcut: '⌘F', action: () => openFind() });
    items.push({ label: '复制笔记路径', action: async () => { const ok = await copyToClipboard(note.path); showToast(ok ? `已复制路径：${note.path}` : '复制路径失败', { tone: ok ? 'info' : 'error' }); } });
    items.push({ label: '打开局部图谱', action: () => openGraph('local', note.id) });
    items.push({ label: '模拟保存冲突（演示）', action: () => armConflict(note) });
    items.push({ separator: true });
  }
  if (tab?.type === 'asset') {
    const asset = activeAsset();
    if (asset) items.push({ label: '复制资料路径', action: async () => { const ok = await copyToClipboard(asset.path); showToast(ok ? `已复制路径：${asset.path}` : '复制路径失败', { tone: ok ? 'info' : 'error' }); } });
  }
  items.push({ label: '重置演示数据', action: () => resetDemoData() });
  openPopoverMenu(anchor, items, 'more-menu');
}

function openPopoverMenu(anchor, items, kind = 'menu') {
  closePopovers();
  const menu = el('div', `popover-menu ${kind}`);
  menu.setAttribute('role', 'menu');
  let firstFocusable = null;
  for (const item of items) {
    if (item.separator) { menu.append(el('div', 'popover-sep')); continue; }
    const button = el('button', `popover-item${item.danger ? ' danger' : ''}`);
    button.type = 'button'; button.setAttribute('role', 'menuitem');
    if (item.icon) button.innerHTML += icon(item.icon, 'sm');
    const label = el('span', 'popover-label', item.label);
    button.append(label);
    if (item.shortcut) button.append(el('kbd', 'popover-shortcut', item.shortcut));
    button.addEventListener('click', () => { closePopovers(); item.action?.(); });
    menu.append(button);
    if (!firstFocusable) firstFocusable = button;
  }
  document.body.append(menu);
  const rect = anchor.getBoundingClientRect();
  const width = menu.offsetWidth || 220;
  const height = menu.offsetHeight || 240;
  let left = Math.min(rect.right - width, window.innerWidth - width - 10);
  left = Math.max(10, left);
  let top = rect.bottom + 6;
  if (top + height > window.innerHeight - 10) top = Math.max(10, rect.top - height - 6);
  menu.style.left = `${left}px`; menu.style.top = `${top}px`;
  menu.dataset.owner = kind;
  menu.addEventListener('keydown', event => {
    const buttons = [...menu.querySelectorAll('.popover-item')];
    const index = buttons.indexOf(document.activeElement);
    if (event.key === 'ArrowDown') { event.preventDefault(); buttons[(index + 1 + buttons.length) % buttons.length]?.focus(); }
    else if (event.key === 'ArrowUp') { event.preventDefault(); buttons[(index - 1 + buttons.length) % buttons.length]?.focus(); }
    else if (event.key === 'Escape') { event.preventDefault(); closePopovers(); anchor.focus?.(); }
    else if (event.key === 'Home') { event.preventDefault(); buttons[0]?.focus(); }
    else if (event.key === 'End') { event.preventDefault(); buttons[buttons.length - 1]?.focus(); }
  });
  firstFocusable?.focus();
  state.openMenu = menu;
}

function closePopovers() {
  for (const menu of $$('.popover-menu')) menu.remove();
  if (state.toc.open) closeToc();
  state.openMenu = null;
}

function paintToolbar() {
  if (!dom.toolbar) return;
  closePopovers();
  dom.toolbar.replaceChildren();
  const tab = activeTab();
  const note = activeNote();
  const asset = activeAsset();
  const left = el('div', 'toolbar-left');
  const panelButton = el('button', 'tool-btn');
  panelButton.type = 'button';
  panelButton.id = 'tool-panel';
  panelButton.innerHTML = icon('panel', '');
  const explorerShown = state.isNarrow ? state.narrowExplorerOpen : state.explorerOpen;
  panelButton.title = explorerShown ? '收起文件目录' : '展开文件目录';
  panelButton.setAttribute('aria-label', panelButton.title);
  panelButton.setAttribute('aria-pressed', String(explorerShown));
  panelButton.addEventListener('click', toggleExplorer);
  left.append(panelButton);

  const crumbs = el('div', 'crumbs');
  const spaceSpan = el('span', 'crumb crumb-space', state.space);
  crumbs.append(spaceSpan);
  const sep = () => el('span', 'crumb-sep', '/');
  if (tab?.type === 'note' && note) {
    crumbs.append(sep(), el('span', 'crumb crumb-folder', displayPath(dirname(note.path)) || '根目录'));
  } else if (tab?.type === 'asset' && asset) {
    crumbs.append(sep(), el('span', 'crumb crumb-folder', displayPath(dirname(asset.path)) || '根目录'));
  } else if (tab?.type === 'graph') {
    crumbs.append(sep(), el('span', 'crumb', '知识图谱'));
  } else if (tab?.type === 'review') {
    crumbs.append(sep(), el('span', 'crumb', '审核中心'));
  } else {
    crumbs.append(sep(), el('span', 'crumb', '未打开文件'));
  }
  left.append(crumbs);
  dom.toolbar.append(left);

  const right = el('div', 'toolbar-right');
  if (note && tab?.type === 'note') {
    const modeGroup = el('div', 'segmented mode-switch');
    modeGroup.setAttribute('role', 'group');
    modeGroup.setAttribute('aria-label', '文档模式');
    const currentMode = effectiveNoteMode(note);
    for (const [id, label, title] of [['read', '阅读', '阅读模式：渲染后的 Markdown'], ['edit', '编辑', '编辑模式：Live Preview，标题与 Properties 直接编辑'], ['source', '源码', '完整源码模式：包含 Frontmatter 与全部标记']]) {
      const button = el('button', currentMode === id ? 'active' : '', label);
      button.type = 'button'; button.dataset.mode = id; button.title = title;
      button.setAttribute('aria-pressed', String(currentMode === id));
      button.addEventListener('click', () => setNoteMode(note.id, id));
      modeGroup.append(button);
    }
    right.append(modeGroup);
    const status = el('span', 'save-status');
    status.id = 'save-status';
    applySaveStatus(status, note);
    right.append(status);
    if (currentMode !== 'read') {
      const formatButton = el('button', 'tool-btn tool-text', 'Aa');
      formatButton.type = 'button'; formatButton.title = '格式操作'; formatButton.setAttribute('aria-label', '格式操作');
      formatButton.setAttribute('aria-haspopup', 'menu');
      formatButton.addEventListener('click', () => openFormatMenu(formatButton));
      right.append(formatButton);
    }
    const tocButton = el('button', 'tool-btn');
    tocButton.type = 'button'; tocButton.id = 'toc-btn'; tocButton.innerHTML = icon('list');
    tocButton.title = '文档目录'; tocButton.setAttribute('aria-label', '文档目录'); tocButton.setAttribute('aria-haspopup', 'dialog');
    tocButton.addEventListener('click', () => toggleToc(tocButton));
    right.append(tocButton);
    const moreButton = el('button', 'tool-btn');
    moreButton.type = 'button'; moreButton.id = 'more-btn'; moreButton.innerHTML = icon('more');
    moreButton.title = '更多操作'; moreButton.setAttribute('aria-label', '更多操作'); moreButton.setAttribute('aria-haspopup', 'menu');
    moreButton.addEventListener('click', () => openMoreMenu(moreButton));
    right.append(moreButton);
  } else if (tab?.type === 'asset') {
    const moreButton = el('button', 'tool-btn');
    moreButton.type = 'button'; moreButton.innerHTML = icon('more'); moreButton.title = '更多操作'; moreButton.setAttribute('aria-label', '更多操作');
    moreButton.addEventListener('click', () => openMoreMenu(moreButton));
    right.append(moreButton);
  } else if (tab?.type === 'review') {
    right.append(el('span', 'toolbar-meta', '演示提案'));
  }
  if (isInspectorAvailable(tab)) {
    const inspectorShown = state.isNarrow ? state.narrowInspectorOpen : state.inspectorOpen;
    const btn = el('button', 'tool-btn');
    btn.type = 'button'; btn.id = 'tool-inspector'; btn.innerHTML = icon('panelright');
    btn.title = inspectorShown ? '收起关联上下文' : '展开关联上下文';
    btn.setAttribute('aria-label', '切换关联上下文面板');
    btn.setAttribute('aria-pressed', String(inspectorShown));
    btn.addEventListener('click', () => toggleInspector());
    right.append(btn);
  }
  dom.toolbar.append(right);
}

// ------------------------------------------------------------ note surface
function autoGrowTitle(input) {
  if (!input) return;
  input.style.height = 'auto';
  input.style.height = `${Math.max(44, input.scrollHeight)}px`;
}

function noteFolderOf(note) {
  return dirname(note.path);
}

function currentTocHeadings(note) {
  if (!note) return [];
  const mode = effectiveNoteMode(note);
  if (mode === 'read') {
    return [...dom.noteReader.querySelectorAll('h2, h3, h4')].map(heading => ({
      id: heading.id,
      text: heading.childNodes[0]?.textContent?.trim() || heading.textContent.replace(/#$/, '').trim(),
      depth: Number(heading.tagName.slice(1)),
    }));
  }
  const parts = readingParts(note.doc);
  const headings = [];
  let inFence = false;
  let offset = parts.bodyStart;
  for (const line of parts.body.split('\n')) {
    const trimmed = line.trimStart();
    if (/^(```|~~~)/.test(trimmed)) inFence = !inFence;
    if (!inFence) {
      const match = /^(#{2,4})\s+(.+?)\s*#*\s*$/.exec(line);
      if (match) headings.push({ text: match[2], depth: match[1].length, offset });
    }
    offset += line.length + 1;
  }
  return headings;
}

function propertyEditValue(field) {
  if (field.flowArray) return Array.isArray(field.value) ? field.value.join(', ') : '';
  if (field.value === null || field.value === undefined) return '';
  if (typeof field.value === 'boolean') return field.value ? 'true' : 'false';
  if (typeof field.value === 'object') return '';
  return String(field.value);
}

function commitProperty(note, key, rawValue) {
  const oldDoc = note.doc;
  let nextDoc;
  try {
    nextDoc = updateFrontmatterField(oldDoc, key, rawValue);
  } catch (error) {
    showToast(error.message || '属性修改失败，原内容保持不变', { tone: 'error', holdMs: 3200 });
    paintNoteHeadForActive();
    return false;
  }
  if (nextDoc === oldDoc) return true;
  applyDocUpdate(note, nextDoc, { selectionShift: nextDoc.length - oldDoc.length });
  paintNoteHeadForActive();
  showToast(key === 'tags' ? '标签已更新，未修改其他 Frontmatter 字节' : '属性已更新，未修改其他 Frontmatter 字节', { tone: 'info' });
  return true;
}

function jumpToSourceField(note, field) {
  const start = field.lineStart;
  const end = field.lineEnd;
  setNoteMode(note.id, 'source', { focus: false });
  requestAnimationFrame(() => {
    editor?.setSelection(start, end, { scroll: true });
    editor?.focus();
  });
}

function buildPropertiesPanel(note, mode, parts) {
  if (!parts.fm.hasFrontmatter || !parts.fm.valid) return null;
  const fields = parts.fm.fields;
  if (!fields.length) return null;
  const panel = el('section', `properties${note.propertiesOpen ? ' open' : ''}`);
  const header = el('button', 'properties-head');
  header.type = 'button';
  header.setAttribute('aria-expanded', String(Boolean(note.propertiesOpen)));
  const arrow = el('span', 'property-chevron');
  arrow.innerHTML = icon('chevron', 'sm');
  header.append(arrow, el('span', 'properties-title', '属性'), el('span', 'properties-count', String(fields.length)));
  header.title = note.propertiesOpen ? '收起 Properties' : '展开 Properties';
  header.addEventListener('click', () => {
    note.propertiesOpen = !note.propertiesOpen;
    paintNoteHeadForActive();
    savePersistedState();
  });
  panel.append(header);
  if (note.propertiesOpen) {
    const body = el('div', 'properties-body');
    const ordered = [...fields.filter(f => !f.managed), ...fields.filter(f => f.managed)];
    for (const field of ordered) {
      const row = el('div', `property-row${field.managed ? ' is-managed' : ''}`);
      row.dataset.key = field.key;
      const keyLabel = el('label', 'property-key');
      keyLabel.textContent = field.managed ? field.label : field.key;
      keyLabel.title = field.key;
      if (field.managed) {
        const badge = el('span', 'property-managed-tag', '托管');
        keyLabel.append(badge);
      }
      const valueWrap = el('div', 'property-value');
      const canEdit = mode === 'edit' && !field.managed && field.editable && !field.multiline && !field.nested;
      if (canEdit) {
        const input = el('input', 'property-input');
        input.type = 'text';
        input.value = propertyEditValue(field);
        input.dataset.key = field.key;
        input.setAttribute('aria-label', `${field.key} 的值`);
        input.placeholder = field.flowArray ? '用逗号分隔多个值' : '空';
        let committedValue = input.value;
        const commit = () => {
          if (input.value === committedValue) return;
          committedValue = input.value;
          commitProperty(note, field.key, input.value);
        };
        input.addEventListener('blur', commit);
        input.addEventListener('keydown', event => {
          if (event.key === 'Enter') { event.preventDefault(); input.blur(); }
          else if (event.key === 'Escape') { input.value = committedValue; input.blur(); }
        });
        valueWrap.append(input);
      } else {
        const text = el('span', 'property-static', displayValue(field));
        text.title = displayValue(field);
        valueWrap.append(text);
        if (!field.managed && !field.editable && mode === 'edit') {
          const link = el('button', 'property-source-link', '源码编辑');
          link.type = 'button';
          link.title = '在完整源码模式中编辑多行或嵌套值';
          link.addEventListener('click', () => jumpToSourceField(note, field));
          valueWrap.append(link);
        }
      }
      row.append(keyLabel, valueWrap);
      body.append(row);
    }
    panel.append(body);
  }
  return panel;
}

function renderNoteHead(note, mode, parts) {
  dom.noteHead.replaceChildren();
  const conflictBanner = el('div', 'conflict-banner');
  conflictBanner.hidden = !note.conflict;
  conflictBanner.setAttribute('role', 'alert');
  if (note.conflict) {
    conflictBanner.innerHTML = `${icon('alert', 'sm')}<div class="conflict-copy"><b>保存冲突：服务器版本已变化，未覆盖任何一方。</b><span>本地草稿仍保留，自动保存已暂停。</span></div>`;
    const compare = el('button', 'button primary small', '比较差异');
    compare.type = 'button';
    compare.addEventListener('click', () => openConflictDialog(note));
    conflictBanner.append(compare);
  }
  dom.noteHead.append(conflictBanner);

  const titleWrap = el('div', 'note-title-wrap');
  if (mode === 'edit') {
    const input = el('textarea', 'inline-title-input');
    input.value = note.title;
    input.rows = 1;
    input.spellcheck = false;
    input.setAttribute('aria-label', '笔记标题');
    input.value = note.title;
    titleWrap.append(input);
    const grow = () => autoGrowTitle(input);
    requestAnimationFrame(grow);
    input.addEventListener('input', () => {
      grow();
      const value = input.value.trim();
      if (!value) return;
      const oldDoc = note.doc;
      try {
        const next = updateTitle(oldDoc, value);
        if (next === oldDoc) return;
        applyDocUpdate(note, next, { selectionShift: next.length - oldDoc.length });
      } catch (error) {
        showToast(error.message || '标题修改失败', { tone: 'error' });
      }
    });
    input.addEventListener('keydown', event => {
      if (event.key === 'Enter') { event.preventDefault(); editor?.focusBody(); }
      else if (event.key === 'Escape') { input.value = note.title; grow(); input.blur(); }
    });
    input.addEventListener('blur', () => {
      if (!input.value.trim()) { input.value = note.title; grow(); }
    });
  } else {
    const h1 = el('h1', 'inline-title', note.title);
    titleWrap.append(h1);
  }
  dom.noteHead.append(titleWrap);

  if (parts.fm.hasFrontmatter && parts.fm.valid) {
    const props = buildPropertiesPanel(note, mode, parts);
    if (props) dom.noteHead.append(props);
  }
}

function paintNoteHeadForActive() {
  const note = activeNote();
  if (!note) return;
  const mode = effectiveNoteMode(note);
  if (mode === 'source') { dom.noteHead.hidden = true; dom.noteHead.replaceChildren(); return; }
  dom.noteHead.hidden = false;
  renderNoteHead(note, mode, readingParts(note.doc));
}

function readingCallbacks(note) {
  return {
    resolveWikilink: target => resolveWikilink(target),
    resolveRelative: href => resolveRelativeFrom(note.path, href),
    resolveImage: src => resolveAssetImage(note, src),
    onOpenNote: (targetNote, opts = {}) => openNote(targetNote.id, { mode: 'read', anchor: opts.anchor || null, focus: false }),
    onOpenAsset: (asset, opts = {}) => openAsset(asset.id, { page: opts.page || null }),
    onAnchor: slug => {
      if (!scrollToHeading(dom.noteReader, slug)) showToast(`未找到标题锚点：${slug}`, { tone: 'info' });
    },
    onHeadingLink: async id => {
      const url = `${location.href.split('#')[0]}#${id}`;
      try { history.replaceState(null, '', `#${id}`); } catch { /* file URL */ }
      const ok = await copyToClipboard(url);
      showToast(ok ? '标题链接已复制' : '复制标题链接失败', { tone: ok ? 'info' : 'error' });
    },
    onImage: info => openLightbox(info.src, info.alt || '图片预览'),
    onMissingLink: link => showToast(`尚未找到笔记：${link.target}（原型不会自动创建）`, { tone: 'info', holdMs: 3000 }),
  };
}

function renderNoteReading(note, { anchor = null } = {}) {
  dom.noteReader.hidden = false;
  dom.invalidSource.hidden = true;
  const parts = readingParts(note.doc);
  if (!parts.body.trim()) {
    dom.noteReader.replaceChildren(el('div', 'note-empty', '暂无内容。切换到编辑开始写作。'));
    return;
  }
  renderMarkdown(dom.noteReader, parts.body, readingCallbacks(note));
  if (state.find.open) computeFindMatches();
  if (anchor) requestAnimationFrame(() => scrollToHeading(dom.noteReader, anchor));
}

function renderInvalidReadSource(note) {
  dom.noteReader.hidden = true;
  dom.noteReader.replaceChildren();
  dom.invalidSource.hidden = false;
  dom.invalidSource.replaceChildren();
  const banner = el('div', 'note-invalid-banner');
  banner.setAttribute('role', 'alert');
  banner.innerHTML = `${icon('alert', 'sm')}<span>Frontmatter 无法解析，无法安全渲染 Properties。下面是完整原始 Markdown；切换到“源码”修复。</span>`;
  const pre = el('pre', 'raw-markdown');
  pre.textContent = note.doc;
  dom.invalidSource.append(banner, pre);
}

function ensureEditorForNote(note, mode) {
  const tab = activeTab();
  if (!tab || tab.type !== 'note') return;
  if (editor.activeKey !== tab.key) {
    editor.openTab(tab.key, { doc: note.doc, mode, selection: note.selection });
  } else {
    editor.setMode(mode, { focus: false });
    if (editor.getDocument() !== note.doc) editor.setDocument(note.doc, { selection: note.selection });
  }
}

function saveActiveScroll() {
  const tab = activeTab();
  if (!tab || tab.type !== 'note') return;
  const note = state.notes.get(tab.id);
  if (!note) return;
  const mode = effectiveNoteMode(note);
  note.scrollByMode[mode] = dom.content.scrollTop;
  if ((mode === 'edit' || mode === 'source') && editor?.getSelection()) {
    note.selection = editor.getSelection();
  }
}

function paintNoteSurface({ focus = false, focusMode = null, anchor = null, resetScroll = false } = {}) {
  const note = activeNote();
  if (!note) return;
  destroyGraph();
  closePopovers();
  closeToc();
  closeFind();
  dom.content.classList.remove('is-graph');
  dom.assetView.hidden = true;
  dom.graphHost.hidden = true;
  dom.reviewHost.hidden = true;
  dom.noteView.hidden = false;
  const mode = effectiveNoteMode(note);
  const parts = readingParts(note.doc);
  const invalid = parts.fm.hasFrontmatter && !parts.fm.valid;
  dom.editorWrap.hidden = !(mode === 'edit' || mode === 'source');
  dom.noteReader.hidden = mode !== 'read' || invalid;
  dom.invalidSource.hidden = !(mode === 'read' && invalid);
  dom.noteHead.hidden = mode === 'source';
  if (mode !== 'source') renderNoteHead(note, mode, parts);
  else dom.noteHead.replaceChildren();
  if (mode === 'read') {
    if (invalid) renderInvalidReadSource(note); else renderNoteReading(note, { anchor });
  } else {
    ensureEditorForNote(note, mode);
  }
  state.lastNoteId = note.id;
  const targetScroll = resetScroll ? 0 : (note.scrollByMode[mode] || 0);
  requestAnimationFrame(() => {
    dom.content.scrollTop = targetScroll;
    if (anchor && mode === 'read') scrollToHeading(dom.noteReader, anchor);
    const resolvedFocus = focusMode || (focus ? 'body' : null);
    if (mode !== 'read') {
      if (resolvedFocus === 'body') editor?.focusBody();
      else if (resolvedFocus === 'preserve') editor?.focus();
    }
    updateSelectionBar();
    requestAnimationFrame(() => updateSelectionBar());
  });
}

function setNoteMode(noteId, mode, { focus = false, anchor = null } = {}) {
  const note = state.notes.get(noteId);
  if (!note) return;
  const key = `note:${noteId}`;
  const currentTab = activeTab();
  if (!currentTab || currentTab.key !== key) { openNote(noteId, { mode, focus, anchor }); return; }
  const previousMode = effectiveNoteMode(note);
  saveActiveScroll();
  if (editor?.view && (previousMode === 'edit' || previousMode === 'source')) {
    note.selection = editor.getSelection();
    editor.saveActive();
  }
  let target = ['read', 'edit', 'source'].includes(mode) ? mode : 'edit';
  if (target === 'edit') {
    const parts = readingParts(note.doc);
    if (parts.fm.hasFrontmatter && !parts.fm.valid) {
      target = 'source';
      showToast('Frontmatter 无法解析：已保留完整源码，修复后才能回到正文编辑', { tone: 'warning', holdMs: 3200 });
    }
  }
  note.mode = target;
  closePopovers(); closeContextMenu(); closeToc(); closeFind();
  paintToolbar(); paintTabs(); paintExplorer(); syncLayoutClasses();
  paintNoteSurface({ focusMode: target === 'read' ? null : (focus ? 'body' : 'preserve'), anchor, resetScroll: false });
  if (isInspectorAvailable()) paintInspector();
  savePersistedState(true);
}

function openNote(id, { mode = null, anchor = null, focus = false, resetScroll = false, activate = true } = {}) {
  const note = state.notes.get(id);
  if (!note) return;
  dismissNarrowPanels();
  const previousTab = activeTab();
  if (activate && previousTab) saveActiveScroll();
  const key = `note:${id}`;
  let tab = state.tabs.find(item => item.key === key);
  if (!tab) {
    tab = { key, type: 'note', id };
    state.tabs.push(tab);
    note.mode = mode || 'edit';
  } else if (mode) {
    note.mode = mode;
  }
  if (!activate) return;
  if (state.activeKey !== key) {
    state.activeKey = key;
  }
  if (mode === 'edit' && readingParts(note.doc).fm.hasFrontmatter && !readingParts(note.doc).fm.valid) {
    note.mode = 'source';
    showToast('Frontmatter 无法解析，已打开完整源码', { tone: 'warning', holdMs: 3000 });
  }
  syncLayoutClasses();
  paintRail(); paintExplorer(); paintTabs(); paintToolbar();
  if (isInspectorAvailable(tab)) { syncLayoutClasses(); paintInspector(); } else paintInspector();
  paintNoteSurface({ focus: focus || (mode === 'edit' || mode === 'source'), anchor, resetScroll });
  savePersistedState();
}

function handleEditorDocChange(doc) {
  const note = activeNote();
  if (!note) return;
  const oldDoc = note.doc;
  if (doc === oldDoc) return;
  const oldDirty = note.dirty;
  note.doc = doc;
  const newTitle = getTitle(doc, basename(note.path).replace(/\.md$/i, '') || '未命名笔记');
  const titleChanged = newTitle !== note.title;
  note.title = newTitle;
  note.dirty = note.doc !== note.savedDoc;
  refreshNoteChrome(note, { oldDirty, titleChanged });
  if (titleChanged) {
    const input = dom.noteHead.querySelector('.inline-title-input');
    if (input && document.activeElement !== input) { input.value = note.title; autoGrowTitle(input); }
  }
  if (note.conflict) { updateSaveStatusOnly(); return; }
  scheduleAutosave(note);
}

let noteUiSnapshots = new Map();
function refreshNoteChrome(note, { oldDirty, titleChanged } = {}) {
  const snap = noteUiSnapshots.get(note.id) || {};
  const titleDiff = snap.title !== note.title;
  const dirtyDiff = snap.dirty !== note.dirty || snap.saving !== note.saving || snap.conflict !== Boolean(note.conflict);
  noteUiSnapshots.set(note.id, { title: note.title, dirty: note.dirty, saving: note.saving, conflict: Boolean(note.conflict) });
  if (titleDiff || dirtyDiff) {
    paintTabs();
    paintExplorer();
  }
  updateSaveStatusOnly();
  savePersistedState();
}

function applyDocUpdate(note, nextDoc, { selectionShift = 0, fromEditor = false } = {}) {
  const oldDoc = note.doc;
  if (nextDoc === oldDoc) return;
  const oldDirty = note.dirty;
  const oldTitle = note.title;
  note.doc = nextDoc;
  note.title = getTitle(nextDoc, basename(note.path).replace(/\.md$/i, '') || '未命名笔记');
  note.dirty = note.doc !== note.savedDoc;
  if (!fromEditor) {
    const tab = activeTab();
    const mode = effectiveNoteMode(note);
    if (tab?.type === 'note' && tab.id === note.id && (mode === 'edit' || mode === 'source') && editor?.view) {
      const sel = editor.getSelection();
      const length = nextDoc.length;
      const shift = selectionShift || (nextDoc.length - oldDoc.length);
      const selection = sel ? {
        anchor: Math.max(0, Math.min(length, sel.anchor + shift)),
        head: Math.max(0, Math.min(length, sel.head + shift)),
      } : null;
      editor.setDocument(nextDoc, { selection, preserveHistory: true });
    }
  }
  refreshNoteChrome(note, { oldDirty, titleChanged: oldTitle !== note.title });
  if (note.conflict) { updateSaveStatusOnly(); return; }
  scheduleAutosave(note);
}

function scheduleAutosave(note) {
  clearTimeout(note._saveTimer);
  if (note.conflict) { updateSaveStatusOnly(); return; }
  note._saveTimer = setTimeout(() => { saveNote(note).catch(() => {}); }, 900);
}

function saveNowActive() {
  const note = activeNote();
  if (!note) return;
  saveNote(note, { manual: true });
}

async function saveNote(note, { manual = false } = {}) {
  clearTimeout(note._saveTimer);
  if (note._savingPromise) return note._savingPromise;
  if (note.conflict) {
    if (manual) openConflictDialog(note);
    return { ok: false, conflict: true };
  }
  if (note.doc === note.savedDoc) {
    if (manual) showToast('没有需要保存的修改', { tone: 'info' });
    updateSaveStatusOnly();
    return { ok: true, noop: true };
  }
  const snapshot = note.doc;
  note.saving = true;
  note.saveError = null;
  refreshNoteChrome(note);
  const promise = new Promise(resolve => {
    setTimeout(() => {
      note.saving = false;
      if (note.armedRemoteDoc && note.armedRemoteDoc !== note.savedDoc) {
        const serverDoc = note.armedRemoteDoc;
        note.armedRemoteDoc = null;
        note.conflict = {
          serverDoc, localDoc: snapshot, localCurrentDoc: note.doc,
          serverRevision: `rev_remote_${Date.now().toString(36).slice(-4)}`, baseRevision: note.savedRevision,
        };
        note.dirty = note.doc !== note.savedDoc;
        refreshNoteChrome(note);
        if (activeNote()?.id === note.id) paintNoteHeadForActive();
        showToast('保存冲突：服务器版本已变化，未覆盖任何一方，本地草稿保留', { tone: 'warning', holdMs: 3600 });
        savePersistedState(true);
        resolve({ ok: false, conflict: true });
        return;
      }
      note.savedDoc = snapshot;
      note.savedRevision += 1;
      note.lastSavedAt = Date.now();
      note.dirty = note.doc !== note.savedDoc;
      note.history = note.history.map(item => ({ ...item, current: false }));
      note.history.unshift({ label: '保存修改', time: nowTime(), revision: note.savedRevision, current: true });
      note.history = note.history.slice(0, 12);
      refreshNoteChrome(note);
      if (manual) showToast('已保存', { tone: 'info', holdMs: 1500 });
      if (activeNote()?.id === note.id && isInspectorAvailable()) paintInspector();
      savePersistedState(true);
      resolve({ ok: true });
      if (note.dirty) scheduleAutosave(note);
    }, 340);
  });
  note._savingPromise = promise.finally(() => { note._savingPromise = null; });
  return note._savingPromise;
}

function armConflict(note) {
  if (!note) return;
  note.armedRemoteDoc = `${note.savedDoc}\n\n> 另一编辑器在 ${nowTime()} 修改了这篇笔记。\n`;
  showToast('已模拟外部修改：请修改当前笔记，自动保存将触发 CAS 冲突', { tone: 'warning', holdMs: 3600 });
}

function diffLines(leftText, rightText) {
  const a = leftText.split('\n');
  const b = rightText.split('\n');
  const n = a.length; const m = b.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const fullLeft = []; const fullRight = [];
  let i = 0; let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) { fullLeft.push({ kind: 'ctx', text: a[i], lineNo: i + 1 }); fullRight.push({ kind: 'ctx', text: b[j], lineNo: j + 1 }); i += 1; j += 1; }
    else if (dp[i + 1][j] >= dp[i][j + 1]) { fullLeft.push({ kind: 'del', text: a[i], lineNo: i + 1 }); fullRight.push({ kind: 'gap', text: '', lineNo: '' }); i += 1; }
    else { fullLeft.push({ kind: 'gap', text: '', lineNo: '' }); fullRight.push({ kind: 'add', text: b[j], lineNo: j + 1 }); j += 1; }
  }
  while (i < n) { fullLeft.push({ kind: 'del', text: a[i], lineNo: i + 1 }); fullRight.push({ kind: 'gap', text: '', lineNo: '' }); i += 1; }
  while (j < m) { fullLeft.push({ kind: 'gap', text: '', lineNo: '' }); fullRight.push({ kind: 'add', text: b[j], lineNo: j + 1 }); j += 1; }
  // Keep changed rows plus two lines of context; collapse unchanged runs.
  const keep = new Set();
  const total = fullLeft.length;
  let changedAny = false;
  for (let k = 0; k < total; k += 1) {
    if (fullLeft[k].kind !== 'ctx' || fullRight[k].kind !== 'ctx') {
      changedAny = true;
      for (let d = -2; d <= 2; d += 1) { const idx = k + d; if (idx >= 0 && idx < total) keep.add(idx); }
    }
  }
  if (!changedAny) {
    for (let k = 0; k < Math.min(3, total); k += 1) keep.add(k);
    for (let k = Math.max(0, total - 3); k < total; k += 1) keep.add(k);
  }
  const left = []; const right = []; let omitted = 0; let gapAdded = false;
  for (let k = 0; k < total; k += 1) {
    if (!keep.has(k)) { omitted += 1; gapAdded = false; continue; }
    if (omitted > 0) {
      left.push({ kind: 'ellipsis', text: `… 省略 ${omitted} 行未变化内容 …`, lineNo: '' });
      right.push({ kind: 'ellipsis', text: `… 省略 ${omitted} 行未变化内容 …`, lineNo: '' });
      omitted = 0;
    }
    left.push(fullLeft[k]); right.push(fullRight[k]);
  }
  if (omitted > 0) {
    left.push({ kind: 'ellipsis', text: `… 省略 ${omitted} 行未变化内容 …`, lineNo: '' });
    right.push({ kind: 'ellipsis', text: `… 省略 ${omitted} 行未变化内容 …`, lineNo: '' });
  }
  return { left, right };
}

function openConflictDialog(note) {
  if (!note?.conflict) return;
  const conflict = note.conflict;
  const modal = openModal((dialog) => {
    dialog.classList.add('conflict-dialog');
    const head = el('div', 'modal-head');
    head.innerHTML = `<h2>保存冲突</h2><button type="button" class="icon-btn" data-close aria-label="关闭">${icon('x', 'sm')}</button>`;
    dialog.append(head);
    const copy = el('p', 'modal-lead', '服务器版本已变化，系统没有覆盖任何一方。左侧是你的本地草稿，右侧是服务器当前版本；请明确选择后再继续。');
    dialog.append(copy);
    const { left, right } = diffLines(note.doc, conflict.serverDoc);
    const compare = el('div', 'conflict-compare');
    for (const [title, rows, cls] of [['本地草稿', left, 'local'], [`服务器版本 · ${conflict.serverRevision}`, right, 'server']]) {
      const col = el('section', 'conflict-col');
      col.append(el('h3', undefined, title));
      const list = el('div', 'diff-lines');
      rows.forEach(row => {
        const line = el('div', `diff-line ${row.kind}`);
        line.innerHTML = `<span class="diff-no">${escapeHtml(String(row.lineNo ?? ''))}</span><span class="diff-text"></span>`;
        line.querySelector('.diff-text').textContent = row.text || (row.kind === 'gap' ? '·' : ' ');
        if (row.kind === 'gap' || row.kind === 'ellipsis') line.classList.add(row.kind === 'ellipsis' ? 'ellipsis' : 'gap');
        list.append(line);
      });
      col.append(list);
      compare.append(col);
    }
    dialog.append(compare);
    const actions = el('div', 'modal-actions conflict-actions');
    const copyDraft = el('button', 'button ghost small', '复制本地草稿');
    copyDraft.type = 'button';
    copyDraft.addEventListener('click', async () => { const ok = await copyToClipboard(note.doc); showToast(ok ? '本地草稿已复制' : '复制失败', { tone: ok ? 'info' : 'error' }); });
    const reload = el('button', 'button secondary small danger-text', '重新加载服务器版本（丢弃草稿）');
    reload.type = 'button';
    let reloadArmed = false;
    reload.addEventListener('click', () => {
      if (!reloadArmed) { reloadArmed = true; reload.textContent = '再次点击确认：丢弃本地草稿'; return; }
      resolveConflictReload(note);
      closeModal();
    });
    const keep = el('button', 'button primary small', '保留草稿并基于服务器版本保存');
    keep.type = 'button';
    keep.addEventListener('click', () => {
      resolveConflictKeep(note);
      closeModal();
    });
    const close = el('button', 'button ghost small', '关闭');
    close.type = 'button'; close.addEventListener('click', closeModal);
    actions.append(copyDraft, reload, keep, close);
    dialog.append(actions);
  }, { width: 'min(980px, calc(100vw - 36px))' });
  modal.querySelector('[data-close]')?.addEventListener('click', closeModal);
}

function resolveConflictKeep(note) {
  if (!note.conflict) return;
  note.savedDoc = note.conflict.serverDoc;
  note.conflict = null;
  note.armedRemoteDoc = null;
  note.dirty = note.doc !== note.savedDoc;
  paintNoteHeadForActive();
  refreshNoteChrome(note);
  saveNote(note, { manual: false }).catch(() => {});
}

function resolveConflictReload(note) {
  if (!note.conflict) return;
  const serverDoc = note.conflict.serverDoc;
  note.doc = serverDoc;
  note.savedDoc = serverDoc;
  note.conflict = null;
  note.armedRemoteDoc = null;
  note.dirty = false;
  note.title = getTitle(serverDoc, note.title);
  if (editor?.view && editor.activeKey === `note:${note.id}`) editor.setDocument(serverDoc);
  note.history = note.history.map(item => ({ ...item, current: false }));
  note.history.unshift({ label: '重新加载服务器版本', time: nowTime(), revision: note.savedRevision, current: true });
  const tab = activeTab();
  if (tab?.type === 'note' && tab.id === note.id) paintNoteSurface();
  refreshNoteChrome(note);
  savePersistedState(true);
  showToast('已重新加载服务器版本，本地草稿已丢弃', { tone: 'info' });
}

// ----------------------------------------------------------- modal & menus
function closeModal() {
  if (!activeDialog) return;
  const { dialog, cleanup } = activeDialog;
  activeDialog = null;
  try { cleanup?.(); } catch { /* ignore */ }
  try { if (dialog.open) dialog.close(); } catch { /* ignore */ }
  dialog.remove();
}

function openModal(render, { width = 'min(560px, calc(100vw - 32px))', className = '' } = {}) {
  if (activeDialog) closeModal();
  const dialog = document.createElement('dialog');
  dialog.className = `modal ${className}`.trim();
  dialog.style.width = width;
  dom.dialogRoot.append(dialog);
  let keyHandler = null;
  let clickHandler = null;
  const cleanup = () => {
    if (keyHandler) document.removeEventListener('keydown', keyHandler, true);
    if (clickHandler) document.removeEventListener('pointerdown', clickHandler, true);
  };
  const close = () => {
    if (!activeDialog || activeDialog.dialog !== dialog) { try { dialog.remove(); } catch { /* ignore */ } return; }
    closeModal();
  };
  keyHandler = event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close(); }
  };
  clickHandler = event => {
    if (!dialog.open) return;
    const rect = dialog.getBoundingClientRect();
    const inside = event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom;
    if (!inside) close();
  };
  document.addEventListener('keydown', keyHandler, true);
  document.addEventListener('pointerdown', clickHandler, true);
  dialog.addEventListener('cancel', event => { event.preventDefault(); close(); });
  activeDialog = { dialog, close, cleanup };
  dialog.showModal();
  render(dialog, close);
  return dialog;
}

function modalHeader(title, close, subtitle = null) {
  const head = el('div', 'modal-head');
  const copy = el('div');
  copy.append(el('h2', undefined, title));
  if (subtitle) copy.append(el('p', 'modal-sub', subtitle));
  head.append(copy);
  const x = el('button', 'icon-btn');
  x.type = 'button'; x.innerHTML = icon('x', 'sm'); x.setAttribute('aria-label', '关闭'); x.title = '关闭';
  x.addEventListener('click', close);
  head.append(x);
  return head;
}

function showErrorDialog(title, message) {
  openModal((dialog, close) => {
    dialog.classList.add('error-dialog');
    dialog.append(modalHeader(title, close));
    const body = el('div', 'error-dialog-body');
    const iconWrap = el('div', 'error-dialog-icon'); iconWrap.innerHTML = icon('alert');
    const text = el('p'); text.textContent = message;
    body.append(iconWrap, text);
    dialog.append(body);
    const actions = el('div', 'modal-actions');
    const ok = el('button', 'button primary small', '知道了');
    ok.type = 'button'; ok.addEventListener('click', close); actions.append(ok);
    dialog.append(actions);
    requestAnimationFrame(() => ok.focus());
  }, { width: 'min(440px, calc(100vw - 32px))' });
}

function assertWritableFolder(path) {
  if (isLockedFolder(path)) {
    showErrorDialog('无法完成操作', `无权限：目录 ${normalizePath(path)} 受 Runtime 保护（原型模拟）。`);
    return false;
  }
  return true;
}

function pathExists(targetPath, { excludePath = null, excludeId = null } = {}) {
  const p = normalizePath(targetPath);
  if (excludePath && p === normalizePath(excludePath)) return null;
  for (const note of state.notes.values()) {
    if (note.id === excludeId) continue;
    if (normalizePath(note.path) === p) return { kind: 'note', item: note };
  }
  for (const asset of state.assets.values()) {
    if (asset.id === excludeId) continue;
    if (normalizePath(asset.path) === p) return { kind: 'asset', item: asset };
  }
  for (const folder of state.extraFolders) {
    if (normalizePath(folder) === p) return { kind: 'folder', item: folder };
  }
  return null;
}

function folderPaths() {
  return [...new Set([...state.extraFolders].map(normalizePath).filter(Boolean))].sort((a, b) => a.localeCompare(b, 'zh'));
}

function buildFolderPicker({ selected, onSelect, errorNode }) {
  const wrap = el('div', 'folder-picker');
  const list = el('div', 'folder-picker-list');
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-label', '选择保存位置');
  const renderList = () => {
    list.replaceChildren();
    const ensure = folder => {
      if (!state.extraFolders.has(folder)) state.extraFolders.add(folder);
    };
    for (const folder of folderPaths()) {
      const button = el('button', `folder-option${folder === selected ? ' active' : ''}`);
      button.type = 'button'; button.setAttribute('role', 'option');
      button.setAttribute('aria-selected', String(folder === selected));
      button.dataset.folder = folder;
      const level = folder.split('/').length - 1;
      button.style.setProperty('--level', String(level));
      const locked = isLockedFolder(folder);
      button.innerHTML = `${icon('folder', 'sm')}<span class="folder-option-label">${escapeHtml(folder)}</span>${locked ? '<span class="folder-option-lock">受保护</span>' : ''}`;
      button.addEventListener('click', () => { selected = folder; renderList(); onSelect?.(folder); });
      list.append(button);
    }
    requestAnimationFrame(() => list.querySelector('.folder-option.active')?.scrollIntoView({ block: 'nearest' }));
  };
  renderList();
  wrap.append(list);
  const newRow = el('div', 'folder-create-row');
  const input = el('input', 'input small');
  input.type = 'text'; input.placeholder = '在当前目录下新建子文件夹'; input.setAttribute('aria-label', '新建子文件夹名称');
  const button = el('button', 'button secondary small', '新建子文件夹');
  button.type = 'button';
  const error = el('div', 'form-error');
  error.setAttribute('role', 'alert');
  error.hidden = !errorNode;
  const commit = () => {
    error.hidden = true;
    const parsed = validateName(input.value);
    if (!parsed.ok) { error.hidden = false; error.textContent = parsed.message; return; }
    if (!assertWritableFolder(selected)) { error.hidden = false; error.textContent = `无权限：${selected} 受 Runtime 保护`; return; }
    const target = joinPath(selected, parsed.value);
    const existing = pathExists(target);
    if (existing) {
      error.hidden = false;
      error.textContent = existing.kind === 'folder' ? `文件夹冲突：${target} 已存在` : `文件冲突：${target} 已存在`;
      return;
    }
    state.extraFolders.add(target);
    state.expanded.add(selected);
    state.expanded.add(target);
    selected = target;
    input.value = '';
    renderList();
    onSelect?.(selected);
    paintExplorer();
    savePersistedState();
    error.hidden = false; error.textContent = `已创建并选择：${target}`;
    error.classList.add('is-info');
  };
  button.addEventListener('click', commit);
  input.addEventListener('keydown', event => { if (event.key === 'Enter') { event.preventDefault(); commit(); } });
  newRow.append(input, button);
  wrap.append(newRow, error);
  return {
    node: wrap,
    getSelected: () => selected,
    setSelected: folder => { selected = normalizePath(folder); renderList(); },
  };
}

function impactSummaryFor(noteIdOrPath, oldTitle = '') {
  let count = 0;
  const targets = new Set();
  for (const note of state.notes.values()) {
    if (note.id === noteIdOrPath) continue;
    const text = note.doc;
    if (oldTitle && text.includes(`[[${oldTitle}`)) count += 1;
    if (typeof noteIdOrPath === 'string' && noteIdOrPath && text.includes(noteIdOrPath)) count += 1;
  }
  return count;
}

function openNewNoteDialog({ targetFolder = null } = {}) {
  let selectedFolder = normalizePath(targetFolder || noteFolderOf(activeNote() || { path: '03-Knowledge' }) || '00-Inbox');
  if (!state.extraFolders.has(selectedFolder)) state.extraFolders.add(selectedFolder);
  openModal((dialog, close) => {
    dialog.classList.add('new-note-dialog');
    dialog.append(modalHeader('新建笔记', close));
    const form = el('form', 'modal-form');
    form.noValidate = true;
    const nameLabel = el('label', 'field-label', '笔记名称');
    const nameInput = el('input', 'input');
    nameInput.type = 'text'; nameInput.placeholder = '例如：设计评审记录'; nameInput.autocomplete = 'off';
    const nameError = el('div', 'form-error'); nameError.setAttribute('role', 'alert'); nameError.hidden = true;
    const folderLabel = el('div', 'field-label', '保存位置');
    let picker = null;
    const pickerMount = el('div');
    const showError = (message, field = 'both') => {
      nameError.hidden = false; nameError.classList.remove('is-info'); nameError.textContent = message;
      if (field === 'name') nameInput.focus();
    };
    const clearError = () => { nameError.hidden = true; nameError.classList.remove('is-info'); };
    picker = buildFolderPicker({
      selected: selectedFolder,
      onSelect: folder => { selectedFolder = folder; updatePreview(); clearError(); },
      errorNode: true,
    });
    pickerMount.append(picker.node);
    const preview = el('div', 'path-preview');
    const updatePreview = () => {
      const clean = validateName(nameInput.value).ok ? validateName(nameInput.value).value : (nameInput.value.trim() || '笔记名称');
      preview.textContent = `目标路径：${joinPath(selectedFolder, `${clean}.md`)}`;
    };
    nameInput.addEventListener('input', () => { updatePreview(); clearError(); });
    updatePreview();
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const create = el('button', 'button primary small', '创建并编辑'); create.type = 'submit';
    actions.append(cancel, create);
    form.append(nameLabel, nameInput, nameError, folderLabel, pickerMount, preview, actions);
    dialog.append(form);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const parsed = validateName(nameInput.value);
      if (!parsed.ok) { showError(parsed.message, 'name'); return; }
      selectedFolder = picker.getSelected();
      if (!state.extraFolders.has(selectedFolder)) { showError(`目标目录不存在：${selectedFolder}`); return; }
      if (isLockedFolder(selectedFolder)) { showError(`无权限：目录 ${selectedFolder} 受 Runtime 保护（原型模拟）`); return; }
      const title = parsed.value;
      const notePath = joinPath(selectedFolder, `${title}.md`);
      const existing = pathExists(notePath);
      if (existing) { showError(`文件冲突：${notePath} 已存在（${existing.kind === 'folder' ? '文件夹' : '文件'}）`); return; }
      const id = `nd_demo_new_${Date.now().toString(36)}`;
      const now = new Date();
      const iso = now.toISOString().replace(/\.\d{3}Z$/, 'Z');
      const content = `---\nmkp_version: 1\nmkp_space: sp_demo_codeleveler\nmkp_node: ${id}\nmkp_type: note\nmkp_title: ${JSON.stringify(title)}\nmkp_status: active\nmkp_created: ${iso}\nmkp_updated: ${iso}\nauthor: ""\ntags: []\n---\n# ${title}\n\n`;
      const note = {
        id, path: notePath, doc: content, savedDoc: content, title, dirty: false, saving: false,
        saveError: null, conflict: null, armedRemoteDoc: null, mode: 'edit', propertiesOpen: false,
        scrollByMode: { read: 0, edit: 0, source: 0 }, selection: null, lastSavedAt: nowTime(), savedRevision: 1,
        history: [{ label: '创建笔记', time: nowTime(), revision: 1, current: true }],
      };
      state.notes.set(id, note);
      let acc = '';
      for (const part of selectedFolder.split('/')) { acc = acc ? `${acc}/${part}` : part; state.expanded.add(acc); }
      noteUiSnapshots.set(id, { title: note.title, dirty: false, saving: false, conflict: false });
      close();
      paintExplorer();
      openNote(id, { mode: 'edit', focus: true });
      showToast(`已创建 ${notePath}（演示状态）`, { tone: 'info' });
    });
    requestAnimationFrame(() => nameInput.focus());
  }, { width: 'min(620px, calc(100vw - 32px))' });
}

function openNewFolderDialog({ parentFolder = null } = {}) {
  const parentDefault = normalizePath(parentFolder || state.selectedFolderPath || noteFolderOf(activeNote() || { path: '03-Knowledge' }) || '00-Inbox');
  let parent = state.extraFolders.has(parentDefault) ? parentDefault : '00-Inbox';
  openModal((dialog, close) => {
    dialog.append(modalHeader('新建文件夹', close));
    const form = el('form', 'modal-form'); form.noValidate = true;
    const label = el('label', 'field-label', '文件夹名称');
    const input = el('input', 'input'); input.type = 'text'; input.placeholder = '例如：Design Notes'; input.autocomplete = 'off';
    const error = el('div', 'form-error'); error.setAttribute('role', 'alert'); error.hidden = true;
    const parentLabel = el('div', 'field-label', '上级目录');
    const picker = buildFolderPicker({ selected: parent, onSelect: folder => { parent = folder; error.hidden = true; }, errorNode: true });
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const create = el('button', 'button primary small', '创建文件夹'); create.type = 'submit';
    actions.append(cancel, create);
    form.append(label, input, error, parentLabel, picker.node, actions);
    dialog.append(form);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const parsed = validateName(input.value);
      if (!parsed.ok) { error.hidden = false; error.textContent = parsed.message; return; }
      const targetParent = normalizePath(picker.getSelected());
      if (isLockedFolder(targetParent)) { error.hidden = false; error.textContent = `无权限：上级目录 ${targetParent} 受 Runtime 保护`; return; }
      if (!state.extraFolders.has(targetParent)) { error.hidden = false; error.textContent = `上级目录不存在：${targetParent}`; return; }
      const target = joinPath(targetParent, parsed.value);
      const existing = pathExists(target);
      if (existing) { error.hidden = false; error.textContent = `文件夹冲突：${target} 已存在`; return; }
      state.extraFolders.add(target);
      state.expanded.add(targetParent); state.expanded.add(target);
      state.selectedFolderPath = target;
      close();
      paintExplorer(); savePersistedState();
      showToast(`已创建文件夹 ${target}（演示状态）`, { tone: 'info' });
    });
    requestAnimationFrame(() => input.focus());
  }, { width: 'min(560px, calc(100vw - 32px))' });
}

function renameFolderPaths(oldPrefix, newPrefix) {
  const updates = [];
  for (const note of state.notes.values()) {
    if (isUnder(note.path, oldPrefix)) { updates.push({ kind: 'note', item: note, old: note.path, next: `${newPrefix}${note.path.slice(oldPrefix.length)}` }); }
  }
  for (const asset of state.assets.values()) {
    if (isUnder(asset.path, oldPrefix)) { updates.push({ kind: 'asset', item: asset, old: asset.path, next: `${newPrefix}${asset.path.slice(oldPrefix.length)}` }); }
  }
  const folders = [...state.extraFolders].filter(f => isUnder(f, oldPrefix)).map(f => ({ old: f, next: `${newPrefix}${f.slice(oldPrefix.length)}` }));
  for (const update of updates) update.item.path = normalizePath(update.next);
  for (const folder of folders) state.extraFolders.delete(folder.old);
  for (const folder of folders) state.extraFolders.add(normalizePath(folder.next));
  const expandedOld = [...state.expanded];
  for (const path of expandedOld) {
    if (isUnder(path, oldPrefix)) { state.expanded.delete(path); state.expanded.add(normalizePath(`${newPrefix}${path.slice(oldPrefix.length)}`)); }
  }
  state.extraFolders.add(newPrefix);
}

function moveFolderPaths(oldPrefix, newPrefix) {
  for (const note of state.notes.values()) if (isUnder(note.path, oldPrefix)) note.path = normalizePath(`${newPrefix}${note.path.slice(oldPrefix.length)}`);
  for (const asset of state.assets.values()) if (isUnder(asset.path, oldPrefix)) asset.path = normalizePath(`${newPrefix}${asset.path.slice(oldPrefix.length)}`);
  for (const folder of [...state.extraFolders]) if (isUnder(folder, oldPrefix)) {
    state.extraFolders.delete(folder);
    state.extraFolders.add(normalizePath(`${newPrefix}${folder.slice(oldPrefix.length)}`));
  }
  state.extraFolders.add(newPrefix);
}

function refreshAfterTreeMutation({ activeNoteReRender = false } = {}) {
  for (const note of state.notes.values()) noteUiSnapshots.delete(note.id);
  paintExplorer(); paintTabs(); paintToolbar(); syncLayoutClasses();
  if (activeTab()?.type === 'note') {
    if (activeNoteReRender) paintNoteSurface();
    else {
      const note = activeNote();
      const mode = effectiveNoteMode(note);
      if (mode === 'read') renderNoteReading(note);
      else if (mode === 'source' || mode === 'edit') {
        if (editor?.view) editor.setDocument(note.doc, { selection: note.selection });
        paintNoteHeadForActive();
      }
    }
  } else if (activeTab()?.type === 'asset') paintAssetView();
  if (isInspectorAvailable()) paintInspector();
  savePersistedState(true);
}

function openRenameDialog(kind, key) {
  let item; let oldName; let parentPath; let isFolder = false;
  if (kind === 'folder') {
    const path = normalizePath(key);
    if (!assertWritableFolder(path)) return;
    parentPath = dirname(path); oldName = basename(path); isFolder = true; item = path;
  } else if (kind === 'note') {
    item = state.notes.get(key); if (!item) return;
    if (!assertWritableFolder(dirname(item.path))) return;
    parentPath = dirname(item.path); oldName = basename(item.path).replace(/\.md$/i, '');
  } else {
    item = state.assets.get(key); if (!item) return;
    if (!assertWritableFolder(dirname(item.path))) return;
    parentPath = dirname(item.path); oldName = basename(item.path);
  }
  const oldPath = isFolder ? normalizePath(item) : item.path;
  const oldTitle = isFolder ? basename(oldPath) : (kind === 'note' ? item.title : item.title);
  const impact = impactSummaryFor(isFolder ? oldPath : item.id, oldTitle);
  openModal((dialog, close) => {
    dialog.append(modalHeader('重命名', close, kind === 'folder' ? `文件夹：${oldPath}` : `文件：${oldPath}`));
    const form = el('form', 'modal-form'); form.noValidate = true;
    const label = el('label', 'field-label', '新名称');
    const input = el('input', 'input'); input.type = 'text'; input.value = isFolder ? oldName : basename(oldPath); input.autocomplete = 'off';
    if (kind === 'note') input.value = basename(oldPath).replace(/\.md$/i, '');
    const error = el('div', 'form-error'); error.setAttribute('role', 'alert'); error.hidden = true;
    const impactNote = el('div', 'form-note');
    impactNote.textContent = impact > 0
      ? `检测到约 ${impact} 处引用可能指向此项目；正式实现会先审计 Wikilink / Source 并生成迁移计划。原型只演示路径与标题变更。`
      : '正式实现会先审计 Wikilink / Source 与外部 Obsidian 引用，再提交重命名。';
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const submit = el('button', 'button primary small', '确认重命名'); submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(label, input, error, impactNote, actions);
    dialog.append(form);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const parsed = validateName(input.value);
      if (!parsed.ok) { error.hidden = false; error.textContent = parsed.message; return; }
      const newName = parsed.value;
      if (isFolder) {
        const target = joinPath(parentPath, newName);
        if (target === oldPath) { close(); return; }
        const existing = pathExists(target);
        if (existing) { error.hidden = false; error.textContent = `文件冲突：${target} 已存在`; return; }
        renameFolderPaths(oldPath, target);
        state.selectedFolderPath = target;
        close();
        refreshAfterTreeMutation();
        showToast(`已重命名文件夹：${target}（演示状态）`, { tone: 'info' });
        return;
      }
      if (kind === 'note') {
        const target = joinPath(parentPath, `${newName}.md`);
        if (normalizePath(target) === normalizePath(item.path)) { close(); return; }
        const existing = pathExists(target, { excludeId: item.id });
        if (existing) { error.hidden = false; error.textContent = `文件冲突：${target} 已存在`; return; }
        item.path = target;
        const oldDoc = item.doc;
        let nextDoc = oldDoc;
        try { nextDoc = updateTitle(oldDoc, newName); } catch { nextDoc = oldDoc; }
        close();
        if (nextDoc !== oldDoc) applyDocUpdate(item, nextDoc, { selectionShift: nextDoc.length - oldDoc.length });
        item.path = target;
        paintNoteHeadForActive();
        refreshAfterTreeMutation();
        if (activeNote()?.id === item.id && (effectiveNoteMode(item) === 'edit')) {
          const inputEl = dom.noteHead.querySelector('.inline-title-input');
          if (inputEl) { inputEl.value = item.title; autoGrowTitle(inputEl); }
        }
        showToast(`已重命名为 ${target}（演示状态）`, { tone: 'info' });
        return;
      }
      const target = joinPath(parentPath, newName);
      const existing = pathExists(target, { excludeId: item.id });
      if (existing) { error.hidden = false; error.textContent = `文件冲突：${target} 已存在`; return; }
      item.path = target;
      item.title = newName;
      close();
      refreshAfterTreeMutation();
      showToast(`已重命名为 ${target}（演示状态）`, { tone: 'info' });
    });
    requestAnimationFrame(() => { input.focus(); input.select(); });
  }, { width: 'min(540px, calc(100vw - 32px))' });
}

function openMoveDialog(kind, key) {
  let item; let sourcePath; let isFolder = false; let title = '';
  if (kind === 'folder') {
    const path = normalizePath(key);
    if (!assertWritableFolder(path)) return;
    item = path; sourcePath = path; isFolder = true; title = basename(path);
  } else if (kind === 'note') {
    item = state.notes.get(key); if (!item) return;
    if (!assertWritableFolder(dirname(item.path))) return;
    sourcePath = item.path; title = item.title;
  } else {
    item = state.assets.get(key); if (!item) return;
    if (!assertWritableFolder(dirname(item.path))) return;
    sourcePath = item.path; title = item.title;
  }
  let targetParent = isFolder ? dirname(sourcePath) : dirname(sourcePath);
  openModal((dialog, close) => {
    dialog.append(modalHeader('移动到', close, `${isFolder ? '文件夹' : '文件'}：${sourcePath}`));
    const form = el('form', 'modal-form'); form.noValidate = true;
    const label = el('div', 'field-label', '目标目录');
    const picker = buildFolderPicker({ selected: targetParent, onSelect: folder => { targetParent = folder; }, errorNode: true });
    const error = el('div', 'form-error'); error.setAttribute('role', 'alert'); error.hidden = true;
    const impact = el('div', 'form-note');
    impact.textContent = '移动前正式实现会审计 Wikilink、Source 与外部 Obsidian 引用；原型仅演示路径变更，不重写真实链接。';
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const submit = el('button', 'button primary small', '确认移动'); submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(label, picker.node, error, impact, actions);
    dialog.append(form);
    form.addEventListener('submit', event => {
      event.preventDefault();
      targetParent = normalizePath(picker.getSelected());
      error.hidden = true;
      if (!state.extraFolders.has(targetParent)) { error.hidden = false; error.textContent = `移动失败：目标目录不存在 ${targetParent}`; return; }
      if (isLockedFolder(targetParent)) { error.hidden = false; error.textContent = `无权限：目标目录 ${targetParent} 受 Runtime 保护`; return; }
      if (isFolder && isUnder(targetParent, sourcePath)) { error.hidden = false; error.textContent = '移动失败：不能将文件夹移动到自身或子目录'; return; }
      const newPath = joinPath(targetParent, basename(sourcePath));
      if (normalizePath(newPath) === normalizePath(sourcePath)) { close(); return; }
      const existing = pathExists(newPath, kind === 'note' ? { excludeId: item.id } : kind === 'asset' ? { excludeId: item.id } : {});
      if (existing) { error.hidden = false; error.textContent = `文件冲突：目标目录已存在 ${newPath}`; return; }
      if (isFolder) moveFolderPaths(sourcePath, newPath);
      else item.path = newPath;
      close();
      refreshAfterTreeMutation();
      showToast(`已移动到 ${newPath}（演示状态）`, { tone: 'info' });
    });
  }, { width: 'min(580px, calc(100vw - 32px))' });
}

function collectDeletionTargets(kind, key) {
  const notes = []; const assets = []; let folders = [];
  if (kind === 'folder') {
    const path = normalizePath(key);
    for (const note of state.notes.values()) if (isUnder(note.path, path)) notes.push(note);
    for (const asset of state.assets.values()) if (isUnder(asset.path, path)) assets.push(asset);
    folders = [...state.extraFolders].filter(folder => isUnder(folder, path));
  } else if (kind === 'note') {
    const note = state.notes.get(key); if (note) notes.push(note);
  } else {
    const asset = state.assets.get(key); if (asset) assets.push(asset);
  }
  return { notes, assets, folders };
}

function openDeleteDialog(kind, key) {
  let title = ''; let sourcePath = '';
  if (kind === 'folder') {
    sourcePath = normalizePath(key); title = basename(sourcePath);
    if (!assertWritableFolder(sourcePath)) return;
  } else if (kind === 'note') {
    const item = state.notes.get(key); if (!item) return;
    sourcePath = item.path; title = item.title;
    if (!assertWritableFolder(dirname(item.path))) return;
  } else {
    const item = state.assets.get(key); if (!item) return;
    sourcePath = item.path; title = item.title;
    if (!assertWritableFolder(dirname(item.path))) return;
  }
  const targets = collectDeletionTargets(kind, key);
  const dirtyCount = targets.notes.filter(note => note.dirty || note.conflict || note.saving).length;
  openModal((dialog, close) => {
    dialog.append(modalHeader('删除', close, `删除 ${kind === 'folder' ? '文件夹' : '文件'}：${title}`));
    const body = el('div', 'modal-form');
    const message = el('p', 'modal-lead');
    if (kind === 'folder') message.textContent = `将删除文件夹 ${sourcePath} 及其中的 ${targets.notes.length} 篇笔记、${targets.assets.length} 个资料（演示状态）。`;
    else message.textContent = `将删除 ${sourcePath}（演示状态）。`;
    body.append(message);
    if (dirtyCount) {
      const warn = el('div', 'form-error');
      warn.textContent = `其中 ${dirtyCount} 篇笔记有未保存草稿；删除会丢弃这些草稿。`;
      body.append(warn);
    }
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const remove = el('button', 'button danger small', '确认删除'); remove.type = 'button';
    remove.addEventListener('click', () => {
      for (const note of targets.notes) {
        clearTimeout(note._saveTimer);
        state.notes.delete(note.id);
        if (editor?.hasTab(`note:${note.id}`)) editor.closeTab(`note:${note.id}`);
      }
      for (const asset of targets.assets) state.assets.delete(asset.id);
      for (const folder of targets.folders) state.extraFolders.delete(folder);
      const activeTabNow = activeTab();
      if (activeTabNow) {
        const gone = (activeTabNow.type === 'note' && targets.notes.some(n => n.id === activeTabNow.id))
          || (activeTabNow.type === 'asset' && targets.assets.some(a => a.id === activeTabNow.id));
        if (gone) state.tabs = state.tabs.filter(tab => !(tab.type === 'note' && targets.notes.some(n => n.id === tab.id)) && !(tab.type === 'asset' && targets.assets.some(a => a.id === tab.id)));
      }
      state.tabs = state.tabs.filter(tab => !(tab.type === 'note' && targets.notes.some(n => n.id === tab.id)) && !(tab.type === 'asset' && targets.assets.some(a => a.id === tab.id)));
      if (!state.tabs.length) {
        const fallback = state.notes.get('nd_demo_welcome') || [...state.notes.values()][0];
        if (fallback) state.tabs.push({ key: `note:${fallback.id}`, type: 'note', id: fallback.id });
      }
      if (!state.tabs.some(tab => tab.key === state.activeKey)) state.activeKey = state.tabs[0]?.key || null;
      close();
      if (!state.activeKey) { paintAll(); return; }
      activateTab(state.activeKey, { skipSaveScroll: true });
      showToast(`已删除 ${sourcePath}（演示状态）`, { tone: 'info' });
    });
    actions.append(cancel, remove);
    body.append(actions);
    dialog.append(body);
  }, { width: 'min(480px, calc(100vw - 32px))' });
}

function mergeFolderPathForKey(kind, key) {
  if (kind === 'folder') return normalizePath(key);
  if (kind === 'note') return state.notes.get(key)?.path || '';
  return state.assets.get(key)?.path || '';
}

function openTreeContextMenu(kind, key, x, y) {
  closeContextMenu();
  const items = [];
  const folderPath = kind === 'folder' ? normalizePath(key) : dirname(mergeFolderPathForKey(kind, key));
  if (kind === 'folder') {
    items.push({
      label: '新建笔记', icon: 'file-plus', action: () => {
        if (assertWritableFolder(folderPath)) openNewNoteDialog({ targetFolder: folderPath });
      },
    });
    items.push({
      label: '新建文件夹', icon: 'folder-plus', action: () => {
        if (assertWritableFolder(folderPath)) openNewFolderDialog({ parentFolder: folderPath });
      },
    });
  } else {
    items.push({
      label: '打开', icon: kind === 'note' ? 'file' : 'book', action: () => {
        if (kind === 'note') openNote(key, { focus: true, mode: 'edit' });
        else openAsset(key);
      },
    });
  }
  items.push({ separator: true });
  items.push({ label: '重命名', icon: 'rename', action: () => openRenameDialog(kind, key) });
  items.push({ label: '移动到…', icon: 'move', action: () => openMoveDialog(kind, key) });
  items.push({
    label: '复制路径', icon: 'copy', action: async () => {
      const path = mergeFolderPathForKey(kind, key);
      const ok = await copyToClipboard(path);
      showToast(ok ? `已复制路径：${path}` : '复制路径失败', { tone: ok ? 'info' : 'error' });
    },
  });
  items.push({ separator: true });
  items.push({ label: '删除', icon: 'trash', danger: true, action: () => openDeleteDialog(kind, key) });
  const menu = dom.contextMenu;
  menu.replaceChildren();
  menu.hidden = false;
  menu.dataset.kind = kind;
  menu.dataset.key = key;
  const titleRow = el('div', 'context-title');
  titleRow.textContent = kind === 'folder' ? normalizePath(key) : (kind === 'note' ? state.notes.get(key)?.title || '' : state.assets.get(key)?.title || '');
  menu.append(titleRow);
  for (const item of items) {
    if (item.separator) { menu.append(el('div', 'popover-sep')); continue; }
    const button = el('button', `context-item${item.danger ? ' danger' : ''}`);
    button.type = 'button'; button.setAttribute('role', 'menuitem');
    button.innerHTML = `${item.icon ? icon(item.icon, 'sm') : ''}<span>${escapeHtml(item.label)}</span>`;
    button.addEventListener('click', () => { closeContextMenu(); item.action(); });
    menu.append(button);
  }
  const width = 208; const height = Math.min(menu.scrollHeight || 300, window.innerHeight - 20);
  menu.style.left = `${Math.max(8, Math.min(x, window.innerWidth - width - 8))}px`;
  menu.style.top = `${Math.max(8, Math.min(y, window.innerHeight - height - 8))}px`;
  menu.addEventListener('keydown', event => {
    const buttons = [...menu.querySelectorAll('.context-item')];
    const index = buttons.indexOf(document.activeElement);
    if (event.key === 'ArrowDown') { event.preventDefault(); buttons[(index + 1 + buttons.length) % buttons.length]?.focus(); }
    else if (event.key === 'ArrowUp') { event.preventDefault(); buttons[(index - 1 + buttons.length) % buttons.length]?.focus(); }
    else if (event.key === 'Escape') { event.preventDefault(); closeContextMenu(); }
    else if (event.key === 'Home') { event.preventDefault(); buttons[0]?.focus(); }
    else if (event.key === 'End') { event.preventDefault(); buttons[buttons.length - 1]?.focus(); }
  });
  requestAnimationFrame(() => menu.querySelector('.context-item')?.focus());
}

function closeContextMenu() {
  if (!dom.contextMenu || dom.contextMenu.hidden) return;
  dom.contextMenu.hidden = true;
  dom.contextMenu.replaceChildren();
}

// ------------------------------------------------------------- asset views
function dismissNarrowPanels() {
  if (!state.isNarrow) return;
  state.narrowExplorerOpen = false;
  state.narrowInspectorOpen = false;
}

function openAsset(id, { page = null } = {}) {
  const asset = state.assets.get(id);
  if (!asset) return;
  saveActiveScroll();
  if (page) asset.page = Math.max(1, Math.min(asset.pages || 1, Number(page) || 1));
  const key = `asset:${id}`;
  let tab = state.tabs.find(item => item.key === key);
  if (!tab) { tab = { key, type: 'asset', id }; state.tabs.push(tab); }
  dismissNarrowPanels();
  state.activeKey = key;
  syncLayoutClasses();
  paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector();
  dom.content.scrollTop = 0;
  paintAssetView();
  savePersistedState();
}

const PDF_PAGE_TOPICS = ['Cover', 'Knowledge Foundations', 'Capture Pipeline', 'Source Identity', 'Derived Evidence', 'Proposal Review', 'Approval Integrity', 'Commit Authority', 'Revision & CAS', 'External Editors', 'Recovery Notes', 'Knowledge Authority'];
function buildPdfPage(pageNumber) {
  const page = el('article', 'paper-page');
  const brand = el('div', 'paper-brand');
  brand.append(el('span', undefined, 'TECHNICAL DESIGN / INTERNAL'), el('span', undefined, 'REV 1.4'));
  page.append(brand);
  const title = el('h2', undefined, pageNumber === 12 ? 'Knowledge & Runtime' : PDF_PAGE_TOPICS[pageNumber - 1] || 'Agent Systems Architecture');
  page.append(title);
  page.append(el('div', 'paper-sub', `Agent 系统设计手册 · Chapter 3 / Section ${pageNumber}`));
  const h3 = el('h3', undefined, pageNumber === 12 ? '3.2 Knowledge Authority' : 'Design Requirements');
  page.append(h3);
  page.append(el('p', undefined, '知识系统应为用户提供稳定的、可检查的知识正文。模型可以根据新的执行事实提出修改建议，但每一项正式修改必须经过可追溯的提交路径。'));
  if (pageNumber === 12) {
    const highlight = el('div', 'paper-evidence');
    const label = el('b', undefined, '原文证据 · 第 12 页');
    highlight.append(label, el('p', undefined, 'Knowledge modifications must preserve provenance and be committed under a single authority. Source references remain traceable to their original document and page.'));
    page.append(highlight);
  }
  page.append(el('p', undefined, '用户和 Agent 可以从笔记跳转到来源资料。证据定位应由宿主确定，不应依赖模型猜测 PDF 页码，也不应把模型派生内容冒充经过验证的原文。'));
  page.append(el('h3', undefined, 'Implementation Boundary'));
  const list = el('ul');
  for (const text of ['稳定的资产身份与来源引用。', '原始文档和派生文本分别存储。', '支持跨 Session 的受控知识召回。']) list.append(el('li', undefined, text));
  page.append(list);
  const footer = el('div', 'paper-footer');
  footer.append(el('span', undefined, '原型资料页 · 非真实 PDF 渲染'), el('span', undefined, `${pageNumber} / 12`));
  page.append(footer);
  return page;
}

function paintAssetView() {
  const asset = activeAsset();
  if (!asset) return;
  destroyGraph();
  closePopovers(); closeToc(); closeFind();
  dom.noteView.hidden = true;
  dom.graphHost.hidden = true;
  dom.reviewHost.hidden = true;
  dom.assetView.hidden = false;
  dom.content.classList.remove('is-graph');
  dom.assetView.replaceChildren();

  const head = el('div', 'asset-head');
  const titleWrap = el('div');
  titleWrap.append(el('h1', 'asset-title', asset.title));
  const meta = el('div', 'asset-meta');
  meta.append(el('span', 'chip', asset.kind === 'pdf' ? 'PDF' : asset.kind === 'image' ? 'PNG' : 'TXT'), el('span', 'asset-path', asset.path), el('span', 'asset-demo', '示例资料'));
  titleWrap.append(meta);
  head.append(titleWrap);
  if (asset.kind === 'pdf') {
    const controls = el('div', 'asset-controls');
    const prev = el('button', 'icon-btn'); prev.type = 'button'; prev.innerHTML = icon('chevron', 'sm'); prev.style.transform = 'rotate(180deg)'; prev.title = '上一页'; prev.setAttribute('aria-label', '上一页'); prev.disabled = asset.page <= 1;
    prev.addEventListener('click', () => { asset.page = Math.max(1, asset.page - 1); paintAssetView(); });
    const page = el('span', 'page-count', `${asset.page} / ${asset.pages || 12}`);
    const next = el('button', 'icon-btn'); next.type = 'button'; next.innerHTML = icon('chevron', 'sm'); next.title = '下一页'; next.setAttribute('aria-label', '下一页'); next.disabled = asset.page >= (asset.pages || 12);
    next.addEventListener('click', () => { asset.page = Math.min(asset.pages || 12, asset.page + 1); paintAssetView(); });
    const zoomOut = el('button', 'icon-btn', '−'); zoomOut.type = 'button'; zoomOut.title = '缩小'; zoomOut.setAttribute('aria-label', '缩小');
    zoomOut.addEventListener('click', () => { asset.zoom = Math.max(70, (asset.zoom || 100) - 10); paintAssetView(); });
    const zoomLabel = el('span', 'page-count', `${asset.zoom || 100}%`);
    const zoomIn = el('button', 'icon-btn', '+'); zoomIn.type = 'button'; zoomIn.title = '放大'; zoomIn.setAttribute('aria-label', '放大');
    zoomIn.addEventListener('click', () => { asset.zoom = Math.min(150, (asset.zoom || 100) + 10); paintAssetView(); });
    controls.append(prev, page, next, el('span', 'asset-sep'), zoomOut, zoomLabel, zoomIn);
    head.append(controls);
  } else if (asset.kind === 'image') {
    const controls = el('div', 'asset-controls');
    const zoomOut = el('button', 'icon-btn', '−'); zoomOut.type = 'button'; zoomOut.title = '缩小'; zoomOut.setAttribute('aria-label', '缩小');
    zoomOut.addEventListener('click', () => { asset.zoom = Math.max(50, (asset.zoom || 100) - 15); paintAssetView(); });
    const zoomLabel = el('span', 'page-count', `${asset.zoom || 100}%`);
    const zoomIn = el('button', 'icon-btn', '+'); zoomIn.type = 'button'; zoomIn.title = '放大'; zoomIn.setAttribute('aria-label', '放大');
    zoomIn.addEventListener('click', () => { asset.zoom = Math.min(200, (asset.zoom || 100) + 15); paintAssetView(); });
    const fit = el('button', 'button ghost small', '适合宽度'); fit.type = 'button';
    fit.addEventListener('click', () => { asset.zoom = 100; paintAssetView(); });
    controls.append(zoomOut, zoomLabel, zoomIn, fit);
    head.append(controls);
  }
  dom.assetView.append(head);

  if (asset.kind === 'pdf') {
    const stage = el('div', 'asset-stage paper-stage');
    asset.page = Math.max(1, Math.min(asset.pages || 12, asset.page || 1));
    const page = buildPdfPage(asset.page);
    page.style.zoom = `${asset.zoom || 100}%`;
    stage.append(page);
    dom.assetView.append(stage);
  } else if (asset.kind === 'image') {
    const stage = el('div', 'asset-stage image-stage');
    const img = el('img', 'asset-image');
    img.src = asset.src; img.alt = asset.title;
    img.style.width = `${asset.zoom || 100}%`;
    img.addEventListener('click', () => openLightbox(asset.src, asset.title));
    stage.append(img);
    dom.assetView.append(stage);
  } else {
    const wrap = el('div', 'asset-stage txt-stage');
    const pre = el('pre', 'txt-view');
    const lines = String(asset.text || '').replace(/\r\n/g, '\n').split('\n');
    lines.forEach((line, index) => {
      const row = el('div', 'txt-line');
      const no = el('span', 'txt-no', String(index + 1));
      const text = el('span', 'txt-text', line || ' ');
      row.append(no, text); pre.append(row);
    });
    wrap.append(pre);
    dom.assetView.append(wrap);
  }
  state.lastNoteId = state.lastNoteId;
}

function openLightbox(src, alt = '') {
  const root = dom.lightboxRoot;
  lightboxState = { src, alt, scale: 1, prevFocus: document.activeElement };
  root.replaceChildren();
  root.hidden = false;
  const overlay = el('div', 'lightbox');
  overlay.setAttribute('role', 'dialog'); overlay.setAttribute('aria-modal', 'true'); overlay.setAttribute('aria-label', `图片预览：${alt || ''}`);
  const img = el('img', 'lightbox-image');
  img.src = src; img.alt = alt;
  const top = el('div', 'lightbox-top');
  top.append(el('span', 'lightbox-title', alt || '图片预览'));
  const controls = el('div', 'lightbox-controls');
  const zoomOut = el('button', 'icon-btn', '−'); zoomOut.type = 'button'; zoomOut.title = '缩小'; zoomOut.setAttribute('aria-label', '缩小');
  const zoomLabel = el('span', 'page-count', '100%');
  const zoomIn = el('button', 'icon-btn', '+'); zoomIn.type = 'button'; zoomIn.title = '放大'; zoomIn.setAttribute('aria-label', '放大');
  const close = el('button', 'icon-btn'); close.type = 'button'; close.innerHTML = icon('x', 'sm'); close.title = '关闭预览'; close.setAttribute('aria-label', '关闭图片预览');
  const setScale = value => {
    lightboxState.scale = Math.max(0.4, Math.min(3, value));
    img.style.transform = `scale(${lightboxState.scale})`;
    zoomLabel.textContent = `${Math.round(lightboxState.scale * 100)}%`;
  };
  zoomOut.addEventListener('click', () => setScale(lightboxState.scale - 0.2));
  zoomIn.addEventListener('click', () => setScale(lightboxState.scale + 0.2));
  close.addEventListener('click', closeLightbox);
  controls.append(zoomOut, zoomLabel, zoomIn, close);
  top.append(controls);
  overlay.addEventListener('click', event => { if (event.target === overlay || event.target.classList.contains('lightbox-stage')) closeLightbox(); });
  const stage = el('div', 'lightbox-stage');
  stage.append(img);
  overlay.append(top, stage);
  root.append(overlay);
  requestAnimationFrame(() => close.focus());
}

function closeLightbox() {
  if (!dom.lightboxRoot) return;
  dom.lightboxRoot.replaceChildren();
  dom.lightboxRoot.hidden = true;
  const prev = lightboxState.prevFocus;
  try { prev?.focus?.(); } catch { /* focus target removed */ }
}

// --------------------------------------------------------------- inspector
function relatedNotesFor(note) {
  const map = new Map();
  const add = (target, { type, via, missing = null }) => {
    const key = type === 'note' ? `note:${target.id}` : `unresolved:${target}`;
    if (!map.has(key)) {
      map.set(key, {
        key, type: type === 'note' ? 'note' : 'unresolved', id: type === 'note' ? target.id : null,
        title: type === 'note' ? target.title : target, path: type === 'note' ? target.path : '', available: type === 'note',
        chips: new Set(),
      });
    }
    if (via) map.get(key).chips.add(via);
  };
  for (const link of parseWikilinks(note.doc)) {
    if (link.target === note.title) continue;
    const resolved = resolveWikilink(link.target);
    if (resolved?.type === 'note') add(resolved.note, { type: 'note', via: 'Wikilink' });
    else if (!resolved) add(link.target, { type: 'unresolved', via: '未创建' });
  }
  for (const rel of relationList(note)) {
    const label = REL_LABELS[rel.type] || rel.type;
    const resolved = resolveWikilink(rel.target);
    if (resolved?.type === 'note' && resolved.note.id !== note.id) add(resolved.note, { type: 'note', via: `→ ${label}` });
    else if (!resolved) add(rel.target, { type: 'unresolved', via: `→ ${label} · 未创建` });
  }
  for (const other of state.notes.values()) {
    if (other.id === note.id) continue;
    const links = parseWikilinks(other.doc);
    if (links.some(link => resolveWikilink(link.target)?.note?.id === note.id)) add(other, { type: 'note', via: '反向引用' });
    for (const rel of relationList(other)) {
      if (resolveWikilink(rel.target)?.note?.id === note.id) add(other, { type: 'note', via: `← ${REL_LABELS[rel.type] || rel.type}` });
    }
  }
  return [...map.values()].sort((a, b) => Number(b.available) - Number(a.available) || a.title.localeCompare(b.title, 'zh'));
}

function notesLinkingAsset(asset) {
  const list = [];
  for (const note of state.notes.values()) {
    const hasSource = sourceList(note).some(item => {
      const target = findAssetByTitle(item.asset);
      return target?.id === asset.id;
    });
    const hasLink = parseWikilinks(note.doc).some(link => resolveWikilink(link.target)?.asset?.id === asset.id);
    const hasRelative = note.doc.includes(asset.path) || note.doc.includes(encodeURI(asset.path));
    if (hasSource || hasLink || hasRelative) list.push(note);
  }
  return list.sort((a, b) => a.title.localeCompare(b.title, 'zh'));
}

function inspectorNoteContent(scroll, note) {
  if (state.inspectorTab === 'sources') {
    const sources = sourceList(note);
    scroll.append(el('div', 'panel-label', `来源资料${sources.length ? ` · ${sources.length}` : ''}`));
    if (!sources.length) { scroll.append(el('div', 'inspector-empty', '暂无来源引用')); return; }
    for (const source of sources) {
      const asset = findAssetByTitle(source.asset);
      const row = el('button', `inspector-item${asset ? '' : ' is-missing'}`);
      row.type = 'button'; if (!asset) row.disabled = true;
      row.innerHTML = `${icon('pdf', 'sm')}<span class="inspector-item-copy"><b>${escapeHtml(asset?.title || source.asset)}</b><span>${asset ? `${escapeHtml(asset.path)}${source.page ? ` · 第 ${source.page} 页` : ''}` : '资料不可用'}</span></span>`;
      if (asset) row.addEventListener('click', () => openAsset(asset.id, { page: source.page || null }));
      scroll.append(row);
    }
    if (!scroll.querySelector('.inspector-item')) scroll.append(el('div', 'inspector-empty', '暂无来源引用'));
    return;
  }
  if (state.inspectorTab === 'history') {
    scroll.append(el('div', 'panel-label', '修订历史'));
    for (const entry of note.history.slice(0, 10)) {
      const row = el('div', `history-row${entry.current ? ' current' : ''}`);
      row.innerHTML = `${icon('check', 'sm')}<span class="history-copy"><b>${escapeHtml(entry.label)}</b><span>${escapeHtml(entry.time)} · rev ${escapeHtml(String(entry.revision || '—'))}</span></span>${entry.current ? '<span class="chip">当前</span>' : ''}`;
      scroll.append(row);
    }
    return;
  }
  const entities = relatedNotesFor(note);
  scroll.append(el('div', 'panel-label', `关联知识${entities.length ? ` · ${entities.length}` : ''}`));
  if (!entities.length) scroll.append(el('div', 'inspector-empty', '暂无关联知识'));
  for (const entity of entities) {
    const card = el('div', `related-card${entity.available ? '' : ' unavailable'}`);
    const main = entity.available ? el('button', 'related-main') : el('div', 'related-main');
    if (entity.available) { main.type = 'button'; main.addEventListener('click', () => { dismissNarrowPanels(); openNote(entity.id, { mode: 'edit', focus: true }); }); }
    main.innerHTML = `${icon('file', 'sm')}<span class="related-copy"><b>${escapeHtml(entity.title)}</b><span>${escapeHtml(entity.available ? entity.path : '尚未创建')}</span></span>`;
    card.append(main);
    if (entity.chips.size) {
      const chips = el('div', 'related-chips');
      for (const chipText of entity.chips) chips.append(el('span', 'chip chip-mini', chipText));
      card.append(chips);
    }
    scroll.append(card);
  }
  const graphBtn = el('button', 'button secondary small inspector-graph-btn', '查看局部图谱');
  graphBtn.type = 'button';
  graphBtn.addEventListener('click', () => { dismissNarrowPanels(); openGraph('local', note.id); });
  scroll.append(graphBtn);
}

function inspectorAssetContent(scroll, asset) {
  if (state.inspectorTab === 'sources') {
    scroll.append(el('div', 'panel-label', '原件信息'));
    for (const [label, value] of [['路径', asset.path], ['类型', asset.kind.toUpperCase()], ['状态', '示例资产（原型演示）']]) {
      const row = el('div', 'info-row');
      row.append(el('span', 'info-label', label), el('span', 'info-value', value));
      scroll.append(row);
    }
    return;
  }
  if (state.inspectorTab === 'history') {
    scroll.append(el('div', 'panel-label', '资料历史'));
    const row = el('div', 'history-row current');
    row.innerHTML = `${icon('check', 'sm')}<span class="history-copy"><b>当前原件</b><span>演示资产 · 未修改</span></span><span class="chip">当前</span>`;
    scroll.append(row);
    return;
  }
  const notes = notesLinkingAsset(asset);
  scroll.append(el('div', 'panel-label', `关联笔记${notes.length ? ` · ${notes.length}` : ''}`));
  if (!notes.length) scroll.append(el('div', 'inspector-empty', '暂无关联笔记'));
  for (const note of notes) {
    const row = el('button', 'inspector-item');
    row.type = 'button';
    row.innerHTML = `${icon('file', 'sm')}<span class="inspector-item-copy"><b>${escapeHtml(note.title)}</b><span>${escapeHtml(note.path)}</span></span>`;
    row.addEventListener('click', () => { dismissNarrowPanels(); openNote(note.id, { mode: 'edit', focus: true }); });
    scroll.append(row);
  }
}

function inspectorGraphContent(scroll) {
  const selectedId = state.graph.selectedId;
  const node = selectedId ? graphNodeById(selectedId) : null;
  if (!node) {
    scroll.append(el('div', 'panel-label', '节点详情'));
    scroll.append(el('div', 'inspector-empty', '选择节点查看关系与连接'));
    return;
  }
  const nodeInfo = node;
  const title = el('div', 'graph-inspector-title', nodeInfo.title);
  scroll.append(el('div', 'panel-label', '选中节点'), title);
  const meta = el('div', 'info-row');
  meta.append(el('span', 'info-label', '类型'), el('span', 'info-value', `${nodeInfo.type === 'asset' ? '资料' : '笔记'} · ${displayPath(nodeInfo.path)}`));
  scroll.append(meta);
  const edges = graphEdgesFor(nodeInfo.id);
  const neighborMap = new Map();
  for (const edge of edges) {
    const otherId = edge.source === nodeInfo.id ? edge.target : edge.source;
    const other = graphNodeById(otherId);
    if (!other) continue;
    if (!neighborMap.has(otherId)) neighborMap.set(otherId, { node: other, labels: new Set() });
    neighborMap.get(otherId).labels.add(edge.label || edge.type);
  }
  scroll.append(el('div', 'panel-label', `一阶连接 · ${neighborMap.size} · ${edges.length} 条边`));
  if (!neighborMap.size) scroll.append(el('div', 'inspector-empty', '此节点暂无连接'));
  for (const { node: neighbor, labels } of neighborMap.values()) {
    const row = el('button', 'inspector-item');
    row.type = 'button';
    row.innerHTML = `${icon(neighbor.type === 'asset' ? 'pdf' : 'file', 'sm')}<span class="inspector-item-copy"><b>${escapeHtml(neighbor.title)}</b><span>${escapeHtml([...labels].join(' · '))}</span></span>`;
    row.addEventListener('click', () => { graphController?.setSelected(neighbor.id); state.graph.selectedId = neighbor.id; paintInspector(); });
    scroll.append(row);
  }
  const open = el('button', 'button primary small inspector-graph-btn', nodeInfo.type === 'asset' ? '打开资料' : '打开笔记');
  open.type = 'button';
  open.addEventListener('click', () => {
    dismissNarrowPanels();
    if (nodeInfo.type === 'asset') openAsset(nodeInfo.id);
    else openNote(nodeInfo.id, { mode: 'edit', focus: true });
  });
  scroll.append(open);
}

function paintInspector() {
  if (!dom.inspector) return;
  const tab = activeTab();
  dom.inspector.replaceChildren();
  if (!isInspectorAvailable(tab)) return;
  const shell = el('div', 'inspector-shell');
  const top = el('div', 'inspector-top');
  top.append(el('span', 'inspector-title', '关联上下文'));
  const close = el('button', 'icon-btn');
  close.type = 'button'; close.innerHTML = icon('x', 'sm'); close.title = '关闭关联上下文'; close.setAttribute('aria-label', '关闭关联上下文');
  close.addEventListener('click', () => toggleInspector(false));
  top.append(close);
  shell.append(top);
  if (tab.type === 'note' || tab.type === 'asset') {
    const tabs = el('div', 'inspector-tabs');
    tabs.setAttribute('role', 'tablist'); tabs.setAttribute('aria-label', '关联上下文分类');
    for (const [id, label] of [['related', '关联'], ['sources', '来源'], ['history', '历史']]) {
      const button = el('button', `inspector-tab${state.inspectorTab === id ? ' active' : ''}`, label);
      button.type = 'button'; button.setAttribute('role', 'tab'); button.setAttribute('aria-selected', String(state.inspectorTab === id));
      button.addEventListener('click', () => { state.inspectorTab = id; paintInspector(); savePersistedState(); });
      tabs.append(button);
    }
    shell.append(tabs);
  }
  const scroll = el('div', 'inspector-scroll');
  shell.append(scroll);
  dom.inspector.append(shell);
  if (tab.type === 'note') {
    const note = activeNote();
    if (note) inspectorNoteContent(scroll, note);
  } else if (tab.type === 'asset') {
    const asset = activeAsset();
    if (asset) inspectorAssetContent(scroll, asset);
  } else if (tab.type === 'graph') {
    inspectorGraphContent(scroll);
  }
}

// ------------------------------------------------------------------ graph
function destroyGraph() {
  if (graphController) { graphController.destroy(); graphController = null; }
}

function openGraph(scope = 'global', focusId = null) {
  saveActiveScroll();
  if (activeTab()?.type === 'note') editor?.saveActive();
  const key = 'graph';
  let tab = state.tabs.find(item => item.key === key);
  if (!tab) { tab = { key, type: 'graph' }; state.tabs.push(tab); }
  if (scope) state.graph.scope = scope === 'local' ? 'local' : 'global';
  if (state.graph.scope === 'local') {
    state.graph.focusId = focusId || state.lastNoteId || state.notes.keys().next().value;
    state.graph.selectedId = state.graph.focusId;
  } else if (focusId) state.graph.focusId = focusId;
  if (state.graph.focusId && !state.notes.has(state.graph.focusId) && !state.assets.has(state.graph.focusId)) {
    state.graph.focusId = state.lastNoteId || state.notes.keys().next().value;
  }
  dismissNarrowPanels();
  state.activeKey = key;
  closePopovers(); closeContextMenu(); closeFind();
  syncLayoutClasses(); paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector();
  showContentForActive();
  savePersistedState();
}

function paintGraphView() {
  const tab = activeTab();
  if (tab?.type !== 'graph') return;
  closePopovers(); closeContextMenu(); closeFind();
  dom.noteView.hidden = true;
  dom.assetView.hidden = true;
  dom.reviewHost.hidden = true;
  dom.graphHost.hidden = false;
  dom.content.classList.add('is-graph');
  destroyGraph();
  const data = buildGraphData();
  state.graph.data = data;
  if (!data.nodes.some(n => n.id === state.graph.selectedId)) state.graph.selectedId = null;
  if (state.graph.scope === 'local' && !data.nodes.some(n => n.id === state.graph.focusId)) {
    state.graph.focusId = state.lastNoteId && data.nodes.some(n => n.id === state.lastNoteId) ? state.lastNoteId : data.nodes.find(n => n.type === 'note')?.id || null;
  }
  graphController = createGraphController(dom.graphHost, {
    nodes: data.nodes, edges: data.edges,
    scope: state.graph.scope || 'global', focusId: state.graph.focusId || null, selectedId: state.graph.selectedId || null,
    filters: {
      types: state.graph.filters.types,
      nodeTypes: state.graph.filters.nodeTypes,
    },
    settings: { ...state.graph.settings },
    callbacks: {
      onSelect(node) {
        state.graph.selectedId = node?.id || null;
        paintInspector();
        savePersistedState();
      },
      onOpen(node) {
        dismissNarrowPanels();
        if (node.type === 'asset') openAsset(node.id);
        else openNote(node.id, { mode: 'edit', focus: true });
      },
      onScopeChange(scope) {
        state.graph.scope = scope;
        if (scope === 'local' && !state.graph.focusId) state.graph.focusId = state.lastNoteId || state.graph.selectedId;
        savePersistedState();
      },
      onFiltersChange(filters) {
        state.graph.filters = { types: filters.types, nodeTypes: filters.nodeTypes };
        savePersistedState();
      },
      onSettingsChange(settings) {
        state.graph.settings = { ...state.graph.settings, ...settings };
        savePersistedState();
      },
    },
  });
  paintInspector();
}

// ---------------------------------------------------------------- review
function openReview() {
  saveActiveScroll();
  const key = 'review';
  let tab = state.tabs.find(item => item.key === key);
  if (!tab) { tab = { key, type: 'review' }; state.tabs.push(tab); }
  dismissNarrowPanels();
  state.activeKey = key;
  closePopovers(); closeContextMenu(); closeFind();
  syncLayoutClasses(); paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector();
  showContentForActive();
  savePersistedState();
}

function proposalStatusLabel(status) {
  return { pending: '待审核', approved: '已批准', deferred: '已暂缓', rejected: '已拒绝', applied: '已应用' }[status] || status;
}

function setProposalStatus(id, status) {
  const proposal = state.review.proposals.find(item => item.id === id);
  if (!proposal) return;
  proposal.status = status;
  paintReviewView(); paintRail(); savePersistedState(true);
}

function applyProposal(proposal) {
  const note = state.notes.get(proposal.targetNoteId);
  if (!note) { showToast('目标笔记不存在，无法应用提案', { tone: 'error' }); return; }
  if (note.dirty || note.conflict || note.saving) {
    showToast('目标笔记有未保存修改或冲突，原型中请先处理后再应用提案', { tone: 'warning', holdMs: 3200 });
    return;
  }
  const oldDoc = note.doc;
  const marker = proposal.insertBefore || '';
  const index = marker ? oldDoc.indexOf(marker) : -1;
  const nextDoc = index >= 0
    ? `${oldDoc.slice(0, index)}${proposal.insertText}${oldDoc.slice(index)}`
    : `${oldDoc.replace(/\s*$/, '')}\n\n${proposal.insertText}`;
  if (nextDoc === oldDoc) return;
  note.doc = nextDoc;
  note.savedDoc = nextDoc;
  note.dirty = false;
  note.title = getTitle(nextDoc, note.title);
  note.savedRevision += 1;
  note.lastSavedAt = Date.now();
  note.history = note.history.map(item => ({ ...item, current: false }));
  note.history.unshift({ label: `应用 AI 提案：${proposal.title}`, time: nowTime(), revision: note.savedRevision, current: true });
  proposal.status = 'applied';
  if (activeNote()?.id === note.id) {
    const mode = effectiveNoteMode(note);
    if (mode === 'read') renderNoteReading(note);
    else if (editor?.view) editor.setDocument(nextDoc, { selection: note.selection });
  }
  paintReviewView(); paintRail(); paintTabs(); paintExplorer();
  savePersistedState(true);
  showToast('提案已应用到演示笔记（非真实 Vault 写入）', { tone: 'info' });
}

function paintReviewView() {
  const tab = activeTab();
  if (tab?.type !== 'review') return;
  closePopovers(); closeContextMenu(); closeFind();
  destroyGraph();
  dom.noteView.hidden = true;
  dom.assetView.hidden = true;
  dom.graphHost.hidden = true;
  dom.reviewHost.hidden = false;
  dom.content.classList.remove('is-graph');
  dom.content.scrollTop = 0;
  dom.reviewHost.replaceChildren();
  if (!state.review.proposals.some(p => p.id === reviewSelection)) reviewSelection = state.review.proposals[0]?.id || null;
  const layout = el('div', 'review-layout');
  const list = el('aside', 'review-list');
  list.setAttribute('aria-label', '提案列表');
  list.append(el('div', 'panel-label', '待处理提案'));
  for (const proposal of state.review.proposals) {
    const row = el('button', `review-row${proposal.id === reviewSelection ? ' active' : ''}`);
    row.type = 'button';
    const targetNote = state.notes.get(proposal.targetNoteId);
    row.innerHTML = `<div class="review-row-top"><span class="chip chip-status status-${proposal.status}">${proposalStatusLabel(proposal.status)}</span><span class="review-risk">风险 ${escapeHtml(proposal.risk || '低')}</span></div><b>${escapeHtml(proposal.title)}</b><span class="review-row-path">${escapeHtml(targetNote?.path || '目标不可用')}</span>`;
    row.addEventListener('click', () => { reviewSelection = proposal.id; paintReviewView(); });
    list.append(row);
  }
  const main = el('div', 'review-main');
  const proposal = state.review.proposals.find(p => p.id === reviewSelection) || state.review.proposals[0];
  if (!proposal) {
    main.append(el('div', 'review-empty', '暂无提案'));
  } else {
    reviewSelection = proposal.id;
    const targetNote = state.notes.get(proposal.targetNoteId);
    const head = el('div', 'review-head');
    const title = el('div');
    title.append(el('h1', undefined, proposal.title));
    const path = el('div', 'review-target', targetNote ? `${targetNote.title} · ${targetNote.path}` : '目标笔记不可用');
    title.append(path);
    const status = el('span', `chip chip-status status-${proposal.status}`, proposalStatusLabel(proposal.status));
    head.append(title, status);
    main.append(head);
    const meta = el('div', 'review-meta');
    meta.append(el('span', 'review-risk', `风险 ${proposal.risk || '低'}`), el('span', 'review-source', `来源：${proposal.source || '未提供'}`));
    main.append(meta);
    main.append(el('p', 'review-rationale', proposal.rationale));
    const diff = el('div', 'review-diff');
    diff.append(el('div', 'review-diff-head', `建议变更 · ${targetNote?.path || '笔记'}`));
    for (const line of proposal.diff || []) {
      const row = el('div', `diff-row ${line.kind}`);
      row.append(el('span', 'diff-mark', line.kind === 'plus' ? '+' : line.kind === 'minus' ? '−' : ' '), el('span', 'diff-text', line.text));
      diff.append(row);
    }
    main.append(diff);
    const actions = el('div', 'review-actions');
    const addBtn = (label, cls, handler) => { const b = el('button', `button ${cls} small`, label); b.type = 'button'; b.addEventListener('click', handler); actions.append(b); return b; };
    if (proposal.status === 'pending') {
      addBtn('批准', 'primary', () => setProposalStatus(proposal.id, 'approved'));
      addBtn('暂缓', 'secondary', () => setProposalStatus(proposal.id, 'deferred'));
      addBtn('拒绝', 'ghost', () => setProposalStatus(proposal.id, 'rejected'));
    } else if (proposal.status === 'approved') {
      addBtn('应用到笔记', 'primary', () => applyProposal(proposal));
      addBtn('拒绝', 'ghost', () => setProposalStatus(proposal.id, 'rejected'));
    } else if (proposal.status === 'deferred') {
      addBtn('恢复待审', 'secondary', () => setProposalStatus(proposal.id, 'pending'));
      addBtn('拒绝', 'ghost', () => setProposalStatus(proposal.id, 'rejected'));
    } else if (proposal.status === 'rejected') {
      addBtn('重新打开', 'secondary', () => setProposalStatus(proposal.id, 'pending'));
    } else if (proposal.status === 'applied') {
      if (targetNote) addBtn('打开笔记', 'secondary', () => openNote(targetNote.id, { mode: 'edit', focus: true }));
    }
    main.append(actions);
  }
  layout.append(list, main);
  dom.reviewHost.append(layout);
}

// -------------------------------------------------------------- find / toc
function positionFindBar() {
  if (!dom.findBar || dom.findBar.hidden) return;
  const rect = dom.content.getBoundingClientRect();
  const width = dom.findBar.offsetWidth || 330;
  dom.findBar.style.left = `${Math.max(12, rect.right - width - 18)}px`;
  dom.findBar.style.top = `${Math.max(12, rect.top + 12)}px`;
}

function clearFindHighlights() {
  try {
    window.CSS?.highlights?.delete('ms-find');
    window.CSS?.highlights?.delete('ms-find-current');
  } catch { /* Highlight API unavailable */ }
}

function readFindRanges(query) {
  const ranges = [];
  if (!query) return ranges;
  const walker = document.createTreeWalker(dom.noteReader, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      if (!node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
      if (node.parentElement?.closest('.md-anchor-btn, .md-copy-btn')) return NodeFilter.FILTER_REJECT;
      return NodeFilter.FILTER_ACCEPT;
    },
  });
  const needle = query.toLowerCase();
  let node;
  while ((node = walker.nextNode()) && ranges.length < 1000) {
    const hay = node.nodeValue.toLowerCase();
    let index = hay.indexOf(needle);
    while (index >= 0 && ranges.length < 1000) {
      const range = document.createRange();
      range.setStart(node, index);
      range.setEnd(node, index + needle.length);
      ranges.push(range);
      index = hay.indexOf(needle, index + Math.max(1, needle.length));
    }
  }
  return ranges;
}

function applyFindHighlights() {
  clearFindHighlights();
  if (!state.find.open || !state.find.query) return;
  if (!window.CSS?.highlights || typeof Highlight === 'undefined') return;
  try {
    if (state.find.ranges.length) window.CSS.highlights.set('ms-find', new Highlight(...state.find.ranges));
    const current = state.find.ranges[state.find.index];
    if (current) window.CSS.highlights.set('ms-find-current', new Highlight(current));
  } catch { /* ignore limit errors */ }
}

function scrollToFindRange(range) {
  if (!range) return;
  const rect = range.getBoundingClientRect();
  if (!rect || (!rect.height && !rect.width)) return;
  const contentRect = dom.content.getBoundingClientRect();
  if (rect.top < contentRect.top + 60 || rect.bottom > contentRect.bottom - 60) {
    dom.content.scrollTop += rect.top - contentRect.top - Math.min(180, contentRect.height * 0.3);
  }
}

function updateFindCount() {
  const total = state.find.matches.length;
  dom.findCount.textContent = total ? `${state.find.index + 1}/${total}` : '0/0';
  dom.findBar.classList.toggle('is-empty', total === 0);
}

function recomputeFind({ jump = true } = {}) {
  const query = dom.findInput.value;
  state.find.query = query;
  state.find.index = 0;
  state.find.matches = [];
  state.find.ranges = [];
  clearFindHighlights();
  const note = activeNote();
  if (note && query) {
    const mode = effectiveNoteMode(note);
    if (mode === 'read' && !dom.noteReader.hidden) {
      state.find.ranges = readFindRanges(query);
      state.find.matches = state.find.ranges.map((_, i) => i);
    } else if (mode === 'edit' || mode === 'source') {
      const doc = note.doc;
      const hay = doc.toLowerCase();
      const needle = query.toLowerCase();
      let at = hay.indexOf(needle);
      while (at >= 0 && state.find.matches.length < 1000) {
        state.find.matches.push({ from: at, to: at + needle.length });
        at = hay.indexOf(needle, at + Math.max(1, needle.length));
      }
    }
  }
  updateFindCount();
  applyFindHighlights();
  if (jump && state.find.matches.length) {
    const noteMode = note ? effectiveNoteMode(note) : null;
    if (noteMode === 'read') scrollToFindRange(state.find.ranges[0]);
    else if ((noteMode === 'edit' || noteMode === 'source') && state.find.matches[0]) {
      editor?.setSelection(state.find.matches[0].from, state.find.matches[0].to, { scroll: true });
    }
  }
}

function stepFind(direction) {
  const total = state.find.matches.length;
  if (!total) return;
  state.find.index = (state.find.index + direction + total) % total;
  const note = activeNote();
  const mode = note ? effectiveNoteMode(note) : null;
  updateFindCount();
  if (mode === 'read') {
    applyFindHighlights();
    scrollToFindRange(state.find.ranges[state.find.index]);
  } else if (state.find.matches[state.find.index]) {
    const match = state.find.matches[state.find.index];
    editor?.setSelection(match.from, match.to, { scroll: true });
  }
}

function openFind() {
  const note = activeNote();
  if (!note) return;
  state.find.open = true;
  dom.findBar.hidden = false;
  dom.findInput.value = '';
  state.find.query = '';
  state.find.matches = [];
  state.find.ranges = [];
  state.find.index = 0;
  clearFindHighlights();
  updateFindCount();
  positionFindBar();
  requestAnimationFrame(() => { dom.findInput.focus(); dom.findInput.select(); });
}

function closeFind() {
  if (!state.find.open) return;
  state.find.open = false;
  state.find.query = '';
  state.find.matches = [];
  state.find.ranges = [];
  state.find.index = 0;
  clearFindHighlights();
  dom.findBar.hidden = true;
}

function closeToc() {
  state.toc.open = false;
  if (dom.tocPopover) { dom.tocPopover.hidden = true; dom.tocPopover.replaceChildren(); }
}

function toggleToc(anchor) {
  if (state.toc.open) { closeToc(); return; }
  const note = activeNote();
  if (!note) return;
  const headings = currentTocHeadings(note);
  if (!headings.length) { showToast('当前文档没有可导航的 H2–H4 标题', { tone: 'info', holdMs: 2000 }); return; }
  closePopovers();
  const pop = dom.tocPopover;
  pop.replaceChildren();
  pop.hidden = false;
  const title = el('div', 'toc-title', '目录');
  pop.append(title);
  const list = el('div', 'toc-list');
  headings.forEach((heading, index) => {
    const button = el('button', 'toc-item');
    button.type = 'button';
    button.style.setProperty('--level', String(Math.max(0, (heading.depth || 2) - 2)));
    button.textContent = heading.text;
    button.addEventListener('click', () => {
      closeToc();
      const mode = effectiveNoteMode(note);
      if (mode === 'read') scrollToHeading(dom.noteReader, heading.id);
      else if (headings[index].offset != null) { editor?.setSelection(heading.offset, heading.offset, { scroll: true }); editor?.focus(); }
    });
    list.append(button);
  });
  pop.append(list);
  const rect = anchor.getBoundingClientRect();
  pop.style.top = `${rect.bottom + 6}px`;
  pop.style.right = `${Math.max(12, window.innerWidth - rect.right)}px`;
  state.toc.open = true;
  pop.addEventListener('keydown', event => {
    const buttons = [...pop.querySelectorAll('.toc-item')];
    const idx = buttons.indexOf(document.activeElement);
    if (event.key === 'ArrowDown') { event.preventDefault(); buttons[(idx + 1) % buttons.length]?.focus(); }
    else if (event.key === 'ArrowUp') { event.preventDefault(); buttons[(idx - 1 + buttons.length) % buttons.length]?.focus(); }
    else if (event.key === 'Escape') { event.preventDefault(); closeToc(); anchor.focus(); }
  });
  requestAnimationFrame(() => pop.querySelector('.toc-item')?.focus());
}

// ---------------------------------------------------------- selection bar
function hideSelectionBar() {
  if (!state.selectionBarVisible) return;
  state.selectionBarVisible = false;
  dom.selectionBar.hidden = true;
}

function updateSelectionBar() {
  const note = activeNote();
  const mode = note ? effectiveNoteMode(note) : null;
  if (!note || (mode !== 'edit' && mode !== 'source') || dom.editorWrap.hidden || !editor?.view) { hideSelectionBar(); return; }
  const rect = editor.getSelectionRect();
  if (!rect || rect.right - rect.left < 1) { hideSelectionBar(); return; }
  const viewRect = dom.content.getBoundingClientRect();
  if (rect.bottom < viewRect.top + 8 || rect.top > viewRect.bottom - 8) { hideSelectionBar(); return; }
  state.selectionBarVisible = true;
  dom.selectionBar.hidden = false;
  const barRect = dom.selectionBar.getBoundingClientRect();
  const width = barRect.width || 150;
  const left = Math.max(8, Math.min(window.innerWidth - width - 8, (rect.left + rect.right) / 2 - width / 2));
  let top = rect.top - 42;
  if (top < 64) top = rect.bottom + 8;
  dom.selectionBar.style.left = `${left}px`;
  dom.selectionBar.style.top = `${top}px`;
}

function buildSelectionBar() {
  dom.selectionBar.replaceChildren();
  for (const [kind, label, title] of [['bold', 'B', '加粗（⌘B）'], ['italic', 'I', '斜体（⌘I）'], ['code', '`', '行内代码'], ['link', '↗', 'Markdown 链接'], ['wikilink', '[[ ]]', 'Wikilink（⌘K）']]) {
    const button = el('button', kind === 'bold' ? 'sel-btn is-bold' : kind === 'italic' ? 'sel-btn is-italic' : 'sel-btn', label);
    button.type = 'button'; button.title = title; button.setAttribute('aria-label', title);
    button.addEventListener('pointerdown', event => event.preventDefault());
    button.addEventListener('click', () => { editor?.format(kind); requestAnimationFrame(updateSelectionBar); });
    dom.selectionBar.append(button);
  }
}

// ---------------------------------------------------------- tab management
function showContentForActive(opts = {}) {
  const tab = activeTab();
  if (!tab) {
    dom.noteView.hidden = true; dom.assetView.hidden = true; dom.graphHost.hidden = true; dom.reviewHost.hidden = true;
    closePopovers(); closeContextMenu(); closeFind(); destroyGraph();
    return;
  }
  if (tab.type === 'note') {
    destroyGraph();
    paintNoteSurface({ focus: opts.focus || false, anchor: opts.anchor || null, resetScroll: opts.resetScroll || false });
  } else if (tab.type === 'asset') {
    destroyGraph();
    paintAssetView();
  } else if (tab.type === 'graph') {
    paintGraphView();
  } else if (tab.type === 'review') {
    paintReviewView();
  }
}

function activateTab(key, { focus = false, anchor = null, resetScroll = false, skipSaveScroll = false } = {}) {
  const next = state.tabs.find(tab => tab.key === key);
  if (!next) return;
  const previous = activeTab();
  if (previous && previous.key !== key) {
    if (!skipSaveScroll) saveActiveScroll();
    if (previous.type === 'note') editor?.saveActive();
  }
  state.activeKey = key;
  if (next.type === 'note') state.lastNoteId = next.id;
  closePopovers(); closeContextMenu(); closeFind(); closeToc();
  dismissNarrowPanels();
  syncLayoutClasses(); paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector();
  showContentForActive({ focus, anchor, resetScroll });
  savePersistedState();
}

function closeTabNow(key) {
  const index = state.tabs.findIndex(tab => tab.key === key);
  if (index < 0) return;
  const tab = state.tabs[index];
  const wasActive = state.activeKey === key;
  if (tab.type === 'note') {
    const note = state.notes.get(tab.id);
    if (note) clearTimeout(note._saveTimer);
    editor?.closeTab(key);
  }
  state.tabs.splice(index, 1);
  if (!wasActive) { paintTabs(); paintExplorer(); savePersistedState(true); return; }
  if (!state.tabs.length) {
    const fallback = state.notes.get('nd_demo_welcome') || [...state.notes.values()][0];
    if (fallback) state.tabs.push({ key: `note:${fallback.id}`, type: 'note', id: fallback.id });
  }
  const next = state.tabs[Math.min(index, state.tabs.length - 1)] || state.tabs[0];
  if (next) activateTab(next.key, { skipSaveScroll: true });
  else { state.activeKey = null; syncLayoutClasses(); paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector(); showContentForActive(); }
  savePersistedState(true);
}

function requestCloseTab(key) {
  const tab = state.tabs.find(item => item.key === key);
  if (!tab) return;
  const note = tab.type === 'note' ? state.notes.get(tab.id) : null;
  if (!note || (!note.dirty && !note.saving && !note.conflict && !note._savingPromise)) { closeTabNow(key); return; }
  openModal((dialog, close) => {
    dialog.append(modalHeader('关闭笔记', close));
    const body = el('div', 'modal-form');
    const lead = el('p', 'modal-lead');
    lead.textContent = note.conflict
      ? `“${note.title}”存在保存冲突。关闭标签会丢弃本地草稿；也可以先返回处理冲突。`
      : `“${note.title}”有未保存的修改。关闭标签前要先保存吗？`;
    body.append(lead);
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const discard = el('button', 'button secondary small danger-text', '放弃并关闭'); discard.type = 'button';
    discard.addEventListener('click', () => { close(); closeTabNow(key); });
    const save = el('button', 'button primary small', note.conflict ? '查看冲突' : '保存并关闭'); save.type = 'button';
    save.addEventListener('click', async () => {
      close();
      if (note.conflict) { openConflictDialog(note); return; }
      const result = await saveNote(note, { manual: false });
      if (result.ok) closeTabNow(key);
      else if (result.conflict) openConflictDialog(note);
    });
    actions.append(cancel, discard, save);
    body.append(actions);
    dialog.append(body);
  }, { width: 'min(460px, calc(100vw - 32px))' });
}

// ------------------------------------------------------------- paint & init
function paintAll() {
  if (!state.tabs.some(tab => tab.key === state.activeKey)) state.activeKey = state.tabs[0]?.key || null;
  const tab = activeTab();
  if (tab?.type === 'note') state.lastNoteId = tab.id;
  syncLayoutClasses(); paintRail(); paintExplorer(); paintTabs(); paintToolbar(); paintInspector();
  showContentForActive();
}

function resetDemoData() {
  openModal((dialog, close) => {
    dialog.append(modalHeader('重置演示数据', close));
    const body = el('div', 'modal-form');
    body.append(el('p', 'modal-lead', '将清除本原型保存在浏览器中的演示草稿、属性与文件移动，并恢复初始 fixtures。不会影响真实 Vault。'));
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button ghost small', '取消'); cancel.type = 'button'; cancel.addEventListener('click', close);
    const reset = el('button', 'button danger small', '重置并重新加载'); reset.type = 'button';
    reset.addEventListener('click', () => {
      try { localStorage.removeItem(LS_KEY); } catch { /* ignore */ }
      location.reload();
    });
    actions.append(cancel, reset);
    body.append(actions);
    dialog.append(body);
  }, { width: 'min(460px, calc(100vw - 32px))' });
}

function safeHttpHref(href) {
  try {
    const url = new URL(href);
    return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}

const editorCallbacks = {
  onDocChange: doc => handleEditorDocChange(doc),
  onSelectionChange: () => {
    const note = activeNote();
    if (note && editor) note.selection = editor.getSelection();
    updateSelectionBar();
  },
  onSaveRequest: () => saveNowActive(),
  onFindRequest: () => { if (activeNote()) openFind(); },
  onWikilinkClick: target => {
    const resolved = resolveWikilink(target);
    if (!resolved) { showToast(`尚未找到笔记：${target}（原型不会自动创建）`, { tone: 'info', holdMs: 3000 }); return; }
    dismissNarrowPanels();
    if (resolved.type === 'asset') openAsset(resolved.asset.id);
    else openNote(resolved.note.id, { mode: 'edit', focus: true });
  },
  onLinkClick: href => {
    const note = activeNote();
    if (!note) return;
    const resolved = resolveLinkFromNote(note, href);
    if (resolved?.type === 'external') {
      const safe = safeHttpHref(resolved.href);
      if (safe) window.open(safe, '_blank', 'noopener,noreferrer');
      else showToast('出于安全原因，此链接协议不会打开', { tone: 'error' });
    } else if (resolved?.type === 'note') { dismissNarrowPanels(); openNote(resolved.note.id, { mode: 'edit', focus: true }); }
    else if (resolved?.type === 'asset') { dismissNarrowPanels(); openAsset(resolved.asset.id); }
    else showToast('相对链接请在预览模式打开，或目标不在此演示空间', { tone: 'info' });
  },
};

function focusExplorerSearch() {
  if (state.isNarrow && !state.narrowExplorerOpen) { state.narrowExplorerOpen = true; state.narrowInspectorOpen = false; syncLayoutClasses(); paintToolbar(); paintInspector(); }
  else if (!state.isNarrow && !state.explorerOpen) { state.explorerOpen = true; syncLayoutClasses(); paintToolbar(); paintInspector(); }
  requestAnimationFrame(() => { dom.explorerSearch?.focus(); dom.explorerSearch?.select(); });
}

function bindGlobalEvents() {
  dom.railWorkspace.addEventListener('click', () => {
    const tab = activeTab();
    if (tab && ['note', 'asset'].includes(tab.type)) return;
    openNote(state.lastNoteId || 'nd_demo_complex', { mode: 'edit', focus: true });
  });
  dom.railGraph.addEventListener('click', () => {
    if (activeTab()?.type === 'graph') return;
    openGraph(state.graph.scope === 'local' ? 'local' : 'global', state.graph.focusId || state.lastNoteId);
  });
  dom.railReview.addEventListener('click', () => { if (activeTab()?.type !== 'review') openReview(); });
  dom.themeToggle.addEventListener('click', () => {
    state.theme = state.theme === 'dark' ? 'light' : 'dark';
    applyTheme();
    savePersistedState(true);
    paintToolbar();
    paintInspector();
  });
  dom.newNoteBtn.addEventListener('click', () => openNewNoteDialog({ targetFolder: noteFolderOf(activeNote() || { path: '03-Knowledge' }) }));
  dom.newFolderBtn.addEventListener('click', () => openNewFolderDialog({ parentFolder: state.selectedFolderPath || noteFolderOf(activeNote() || { path: '03-Knowledge' }) }));
  dom.explorerSearch.addEventListener('input', () => { state.explorerSearch = dom.explorerSearch.value; paintExplorer(); });
  dom.explorerSearch.addEventListener('keydown', event => {
    if (event.key === 'Escape') { event.preventDefault(); state.explorerSearch = ''; dom.explorerSearch.value = ''; paintExplorer(); dom.explorerSearch.blur(); }
  });
  dom.scrim.addEventListener('click', closeNarrowPanels);
  dom.findInput.addEventListener('input', () => recomputeFind({ jump: true }));
  dom.findInput.addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); stepFind(event.shiftKey ? -1 : 1); }
    else if (event.key === 'Escape') { event.preventDefault(); closeFind(); }
  });
  dom.findPrev.addEventListener('click', () => stepFind(-1));
  dom.findNext.addEventListener('click', () => stepFind(1));
  dom.findClose.addEventListener('click', closeFind);
  dom.findBar.addEventListener('pointerdown', event => event.stopPropagation());

  dom.tabs.addEventListener('keydown', event => {
    if (event.target.closest('.tab')) return;
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    const active = dom.tabs.querySelector('.tab.active');
    if (!active) return;
    const index = state.tabs.findIndex(t => t.key === active.dataset.key);
    const nextIndex = (index + (event.key === 'ArrowRight' ? 1 : -1) + state.tabs.length) % state.tabs.length;
    const next = state.tabs[nextIndex];
    if (next) { event.preventDefault(); activateTab(next.key); requestAnimationFrame(() => dom.tabs.querySelector(`.tab[data-key="${CSS.escape(next.key)}"]`)?.focus()); }
  });

  document.addEventListener('pointerdown', event => {
    if (!dom.contextMenu.hidden && !event.target.closest('.context-menu')) closeContextMenu();
    if (state.openMenu && !event.target.closest('.popover-menu')) closePopovers();
    if (state.toc.open && !event.target.closest('#toc-popover') && !event.target.closest('#toc-btn')) closeToc();
    if (state.selectionBarVisible && !event.target.closest('#selection-bar') && !event.target.closest('.cm-editor')) hideSelectionBar();
  }, true);

  dom.content.addEventListener('scroll', () => {
    updateSelectionBar();
  }, { passive: true });

  document.addEventListener('keydown', event => {
    if (activeDialog) return;
    if (!dom.lightboxRoot.hidden) {
      if (event.key === 'Escape') { event.preventDefault(); closeLightbox(); }
      else if (event.key === '+' || event.key === '=') { event.preventDefault(); dom.lightboxRoot.querySelector('.lightbox-image')?.style.setProperty('transform', `scale(${Math.min(3, lightboxState.scale + 0.2)})`); lightboxState.scale = Math.min(3, lightboxState.scale + 0.2); }
      else if (event.key === '-') { event.preventDefault(); lightboxState.scale = Math.max(0.4, lightboxState.scale - 0.2); dom.lightboxRoot.querySelector('.lightbox-image')?.style.setProperty('transform', `scale(${lightboxState.scale})`); }
      else if (event.key === '0') { event.preventDefault(); lightboxState.scale = 1; dom.lightboxRoot.querySelector('.lightbox-image')?.style.setProperty('transform', 'scale(1)'); }
      return;
    }
    const mod = event.metaKey || event.ctrlKey;
    if (mod && event.key.toLowerCase() === 'k') { event.preventDefault(); focusExplorerSearch(); return; }
    if (mod && event.key.toLowerCase() === 'f') { if (activeNote()) { event.preventDefault(); openFind(); } return; }
    if (mod && event.key.toLowerCase() === 's') { if (activeNote()) { event.preventDefault(); saveNowActive(); } return; }
    if (mod && event.key.toLowerCase() === 'n') { event.preventDefault(); openNewNoteDialog({ targetFolder: noteFolderOf(activeNote() || { path: '03-Knowledge' }) }); return; }
    if (event.key === 'Escape') {
      if (!dom.contextMenu.hidden) { closeContextMenu(); return; }
      if (state.toc.open) { closeToc(); return; }
      if (state.openMenu) { closePopovers(); return; }
      if (state.find.open) { closeFind(); return; }
      if (state.selectionBarVisible) { hideSelectionBar(); return; }
      if (state.isNarrow && (state.narrowExplorerOpen || state.narrowInspectorOpen)) { closeNarrowPanels(); return; }
    }
  });

  let resizeTimer = 0;
  window.addEventListener('resize', () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      const wasNarrow = state.isNarrow;
      const nowNarrow = isNarrowViewport();
      if (wasNarrow !== nowNarrow) { state.narrowExplorerOpen = false; state.narrowInspectorOpen = false; }
      syncLayoutClasses(); paintToolbar(); paintInspector();
      if (state.find.open) positionFindBar();
      if (state.selectionBarVisible) updateSelectionBar();
    }, 100);
  });
  window.addEventListener('beforeunload', event => {
    const hasDirty = [...state.notes.values()].some(note => note.dirty || note.saving || note.conflict || note._savingPromise);
    if (hasDirty) { event.preventDefault(); event.returnValue = ''; }
  });
}

function ensureAncestorsExpanded(path) {
  const parts = normalizePath(dirname(path)).split('/').filter(Boolean);
  let acc = '';
  for (const part of parts) { acc = acc ? `${acc}/${part}` : part; state.expanded.add(acc); }
}

function init() {
  cacheDom();
  initData();
  const restored = loadPersistedState();
  if (!restored) {
    state.theme = window.matchMedia?.('(prefers-color-scheme: dark)')?.matches ? 'light' : 'light';
  }
  for (const key of initialTabs) {
    if (state.tabs.some(tab => tab.key === key)) continue;
    const id = key.slice(5);
    if (state.notes.has(id)) state.tabs.push({ key, type: 'note', id });
  }
  if (!state.tabs.length) {
    for (const key of initialTabs) {
      const id = key.slice(5);
      if (state.notes.has(id)) state.tabs.push({ key, type: 'note', id });
    }
  }
  if (!state.tabs.some(tab => tab.key === state.activeKey)) state.activeKey = state.tabs[0]?.key || null;
  const active = activeTab();
  if (active?.type === 'note') {
    state.lastNoteId = active.id;
    ensureAncestorsExpanded(state.notes.get(active.id)?.path || '');
  }
  applyTheme();
  buildSelectionBar();
  bindGlobalEvents();
  editor = createEditor(dom.editorHost, editorCallbacks);
  paintAll();
  // If restored into a note, render scroll position after surfaces are laid out.
  requestAnimationFrame(() => {
    const note = activeNote();
    if (note) {
      const mode = effectiveNoteMode(note);
      dom.content.scrollTop = note.scrollByMode[mode] || 0;
    }
    document.documentElement.dataset.ready = 'true';
  });
  window.__MS_PROTO__ = {
    openNote, openAsset, openGraph, openReview, setNoteMode,
    openNewNoteDialog, openNewFolderDialog, openRenameDialog, openMoveDialog, openDeleteDialog,
    getSnapshot() {
      const note = activeNote();
      const asset = activeAsset();
      return {
        activeKey: state.activeKey, theme: state.theme, tabs: state.tabs.map(t => ({ key: t.key, title: tabTitle(t) })),
        mode: note ? effectiveNoteMode(note) : null, title: note?.title || asset?.title || null,
        doc: note?.doc || null, dirty: note?.dirty ?? null, saving: note?.saving ?? null, conflict: note ? Boolean(note.conflict) : null,
        path: note?.path || asset?.path || null,
        notes: [...state.notes.values()].map(n => ({ id: n.id, title: n.title, path: n.path, dirty: n.dirty, mode: n.mode })),
        assets: [...state.assets.values()].map(a => ({ id: a.id, title: a.title, path: a.path })),
        graph: { scope: state.graph.scope, selectedId: state.graph.selectedId, settings: { ...state.graph.settings }, nodeCount: state.graph.data.nodes.length, edgeCount: state.graph.data.edges.length },
        proposals: state.review.proposals.map(p => ({ id: p.id, status: p.status })),
      };
    },
    resetDemoData,
    getEditorSelection() { return editor?.getSelection?.() || null; },
    editorHasTab(key) { return Boolean(editor?.hasTab?.(key)); },
  };
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
else init();
