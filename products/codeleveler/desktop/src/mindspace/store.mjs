// Pure MindSpace UI V1 state helpers: persistence validation, explorer tree
// construction, graph filtering/layout and presentation labels. No DOM and no
// runtime access lives here so the same rules can be unit tested in Node.
import { withIndexedLinks } from './links.mjs';
import { parseFrontmatter } from './frontmatter.mjs';
import { initializationStateCopy } from './errors.mjs';

export const MS_STORAGE_PREFIX = 'codeleveler.mindspace.workspace.v1.';
export const TAB_TYPES = ['home', 'note', 'asset', 'graph', 'reviews', 'memory', 'maintenance'];
export const INSPECTOR_TABS = ['related', 'sources', 'history'];
export const MAX_TABS = 48;
export const MAX_TITLE = 200;
export const EXPLORER_PAGE_LIMIT = 200;
export const GRAPH_NODE_LIMIT = 2000;
export const GRAPH_EDGE_LIMIT = 6000;

export function formatCount(value) {
  const number = Number(value ?? 0);
  if (!Number.isFinite(number)) return '-';
  return number.toLocaleString('zh-CN');
}

export function formatBytes(value) {
  const bytes = Number(value ?? 0);
  if (!Number.isFinite(bytes)) return '-';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatTime(value) {
  if (!value) return '-';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  return date.toLocaleString('zh-CN', {
    month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit',
  });
}

export function localDateKey() {
  const now = new Date();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${now.getFullYear()}-${month}-${day}`;
}

export function shortId(value) {
  const text = String(value ?? '');
  if (!text) return '-';
  return text.length > 16 ? `${text.slice(0, 12)}…` : text;
}

export function toneForStatus(status) {
  if (['applied', 'resolved', 'active', 'ok', 'completed', 'available'].includes(status)) return 'success';
  if (['conflicted', 'failed', 'error', 'rejected', 'corrupt', 'unavailable'].includes(status)) return 'error';
  if (['pending', 'open', 'reassessing', 'approved', 'deferred', 'accepted', 'queued', 'running', 'unknown_remote_result', 'waiting'].includes(status)) return 'warning';
  return 'muted';
}

const PROPOSAL_STATE_LABELS = {
  pending: '待确认', approved: '已批准待应用', applied: '已应用', rejected: '已拒绝',
  deferred: '已暂缓', conflicted: '冲突', superseded: '已取代',
};

const ISSUE_STATUS_LABELS = {
  open: '待处理', deferred: '已暂缓', reassessing: '重新评估中',
  resolved: '已解决', ignored: '已忽略',
};

const ISSUE_KIND_LABELS = {
  conflict: '冲突', defer: '暂缓', contradiction: '矛盾', stale: '过期',
  duplicate: '重复', ambiguous: '不明确',
};

const RELATION_TYPE_LABELS = {
  related_to: '相关', belongs_to: '属于', depends_on: '依赖', supports: '支持',
  contradicts: '矛盾', supersedes: '取代', derived_from: '派生自', applies_to: '适用于',
};

const NODE_TYPE_LABELS = {
  note: '笔记', asset: '资料', knowledge: '知识', project: '项目', area: '领域', resource: '资料',
  source: '来源', concept: '概念', index: '索引', inbox: '收件箱',
};

const PROPOSAL_KIND_LABELS = {
  create_node: '新建笔记', update_node: '更新笔记', create_relation: '新增关系', update_relation: '更新关系',
  delete_relation: '删除关系', merge_nodes: '合并节点', split_node: '拆分节点', set_status: '修改状态',
  attach_source: '绑定来源', update_metadata: '更新元数据', forget_node: '遗忘节点', restore_revision: '恢复版本',
};
const PROPOSAL_RISK_LABELS = { low_auto: '低风险', requires_approval: '需审批' };
const REVIEW_ACTION_LABELS = {
  approve: '批准', reject: '拒绝', defer: '暂缓', resume: '恢复', commit: '提交应用',
  resolve: '关闭', ignore: '忽略', reopen: '重新打开', reassess: '重新评估',
};

// Inactive-backend copy comes from structured status fields only; the raw
// diagnostic reason is never parsed for routing.
export function mindSpaceInactiveView(status) {
  const initialized = initializationStateCopy(status);
  if (initialized) return initialized;
  if (status?.backend === 'legacy_memory') {
    return { title: '当前使用原有记忆', desc: '创建或打开空间后，笔记和资料会显示在这里。' };
  }
  if (status?.backend === 'disabled' && status.enabled === false) {
    return { title: '知识空间已禁用', desc: '原有记忆和知识空间均已关闭。创建或打开空间即可启用。' };
  }
  if (status?.backend === 'disabled' && status.initialized !== false) {
    return { title: '知识空间已禁用', desc: '请在「备份与切换」中检查当前配置。' };
  }
  return { title: '知识空间尚未初始化', desc: '请创建新空间，或在「存储路径」中选择已有空间的目录。' };
}

export function proposalStateLabel(value) { return PROPOSAL_STATE_LABELS[value] ?? String(value ?? '-'); }
export function proposalKindLabel(value) { return PROPOSAL_KIND_LABELS[value] ?? String(value ?? '-'); }
export function proposalRiskLabel(value) { return PROPOSAL_RISK_LABELS[value] ?? String(value ?? '-'); }
export function reviewActionLabel(value) { return REVIEW_ACTION_LABELS[value] ?? String(value ?? '-'); }
export function issueStatusLabel(value) { return ISSUE_STATUS_LABELS[value] ?? String(value ?? '-'); }
export function issueKindLabel(value) { return ISSUE_KIND_LABELS[value] ?? String(value ?? '-'); }
export function relationTypeLabel(value) { return RELATION_TYPE_LABELS[value] ?? String(value ?? '-'); }
export function nodeTypeLabel(value) { return NODE_TYPE_LABELS[value] ?? String(value ?? '-'); }

const VISUAL_KIND_LABELS = { ocr: 'OCR 文字提取', understand: '视觉理解' };
const VISUAL_STATUS_LABELS = {
  waiting_consent: '等待授权', queued: '已排队', running: '进行中', completed: '已完成',
  failed: '失败', cancelled: '已取消', superseded: '已取代', interrupted: '已中断',
  unknown_remote_result: '远端结果未知',
};

export function visualKindLabel(kind) { return VISUAL_KIND_LABELS[kind] ?? String(kind ?? '-'); }
export function visualStatusLabel(status) { return VISUAL_STATUS_LABELS[status] ?? String(status ?? '-'); }

export function visualPageLabel(pageIdentity, pageNumber) {
  if (pageNumber != null) return `第 ${pageNumber} 页`;
  if (pageIdentity === 'image' || pageIdentity === 'image:full') return '图片';
  return pageIdentity ? String(pageIdentity) : '原件';
}

export function assetLocationLabel(chunk, locale = 'zh') {
  if (!chunk) return '';
  const en = locale === 'en';
  if (chunk.page_number != null) return en ? `Page ${chunk.page_number}` : `第 ${chunk.page_number} 页`;
  if (chunk.paragraph_index != null) return en ? `Paragraph ${chunk.paragraph_index}` : `段落 ${chunk.paragraph_index}`;
  const locator = chunk.locator ?? {};
  if (locator.page != null) return en ? `Page ${locator.page}` : `第 ${locator.page} 页`;
  if (locator.line != null) return en ? `Line ${locator.line}` : `第 ${locator.line} 行`;
  if (locator.paragraph != null) return en ? `Paragraph ${locator.paragraph}` : `段落 ${locator.paragraph}`;
  return '';
}

export function parseVisualPageSelection(text, assetKind) {
  if (assetKind === 'image') return {};
  const raw = String(text ?? '').trim();
  if (!raw) return { all_pages: true };
  if (/^\d+$/.test(raw)) return { pages: [Number(raw)] };
  const range = /^(\d+)\s*-\s*(\d+)$/.exec(raw);
  if (range) return { page_range: { start: Number(range[1]), end: Number(range[2]) } };
  if (/^\d+(\s*,\s*\d+)+$/.test(raw)) return { pages: raw.split(',').map(value => Number(value.trim())) };
  throw new Error('页码格式无效：请输入页码（如 3）、范围（如 3-5）或逗号分隔的页码（如 2,4）。');
}

/* ------------------------------------------------------------------- tabs */

// Unified memory projection helpers (path-derived scope/category, mirroring
// the Host's classify_memory_path). Only structured path segments decide the
// labels; the note body is never inspected for scope or category.
export const MEMORY_DIR = '06-Memory';
export const MEMORY_CATEGORY_DIRS = [
  'Profile', 'Preferences', 'Relationships', 'Experiences', 'Decisions', 'Daily', 'Archive', 'General',
];
export const MEMORY_CATEGORY_LABELS = {
  Profile: '关于我', Preferences: '个人偏好', Relationships: '关系与人际', Experiences: '经历',
  Decisions: '决策', Daily: '日常', Archive: '归档', General: '通用',
};
export const MEMORY_SCOPE_LABELS = {
  global: '全局', project: '项目', bot: 'Bot', bot_project: 'Bot × 项目',
};
export const MEMORY_STATUS_LABELS = {
  active: '有效', draft: '待确认', superseded: '已取代', expired: '已过期',
  archived: '已归档', rejected: '已拒绝', deleted: '已删除',
};
export const MEMORY_TRUST_LABELS = {
  user_authored: '用户提供', evidence_backed: '有据自动学习', claimed: '模型判断（待确认）',
};
export const MEMORY_CATEGORY_LABELS_EN = {
  Profile: 'About', Preferences: 'Preferences', Relationships: 'Relationships', Experiences: 'Experience',
  Decisions: 'Decisions', Daily: 'Daily', Archive: 'Archive', General: 'General',
};
export const MEMORY_SCOPE_LABELS_EN = {
  global: 'Global', project: 'Project', bot: 'Bot', bot_project: 'Bot × Project',
};
export const MEMORY_STATUS_LABELS_EN = {
  active: 'Active', draft: 'Pending', superseded: 'Superseded', expired: 'Expired',
  archived: 'Archived', rejected: 'Rejected', deleted: 'Deleted',
};
export const MEMORY_TRUST_LABELS_EN = {
  user_authored: 'User-provided', evidence_backed: 'Learned with evidence', claimed: 'Model-claimed (pending)',
};
export function memoryCategoryLabel(category, locale = 'zh') {
  const labels = locale === 'en' ? MEMORY_CATEGORY_LABELS_EN : MEMORY_CATEGORY_LABELS;
  return labels[category] ?? category;
}
export function memoryStatusLabel(status, locale = 'zh') {
  const labels = locale === 'en' ? MEMORY_STATUS_LABELS_EN : MEMORY_STATUS_LABELS;
  return labels[status] ?? status;
}
export function memoryTrustLabel(trust, locale = 'zh') {
  const labels = locale === 'en' ? MEMORY_TRUST_LABELS_EN : MEMORY_TRUST_LABELS;
  return labels[trust] ?? trust;
}
export function memoryScopeLabel(scope, locale = 'zh') {
  const labels = locale === 'en' ? MEMORY_SCOPE_LABELS_EN : MEMORY_SCOPE_LABELS;
  return labels[scope] ?? labels.global;
}

export function parseMemoryPath(pathValue) {
  const path = String(pathValue ?? '');
  if (!path.startsWith(`${MEMORY_DIR}/`)) return null;
  const segments = path.slice(MEMORY_DIR.length + 1).split('/');
  if (!segments.length || segments.length > 8) return null;
  if (!segments.every(part => part && part !== '.' && part !== '..')) return null;
  const categoryOf = parts => (parts.length >= 2 && MEMORY_CATEGORY_DIRS.includes(parts[0]) ? parts[0] : 'General');
  const first = segments[0];
  if (first === 'Projects') {
    if (segments.length < 3) return null;
    return { scope: 'project', projectKey: segments[1], category: categoryOf(segments.slice(2)) };
  }
  if (first === 'Bots') {
    if (segments.length < 3) return null;
    const botId = segments[1];
    const afterBot = segments.slice(2);
    if (afterBot[0] === 'Projects') {
      if (afterBot.length >= 3) {
        return { scope: 'bot_project', botId, projectKey: afterBot[1], category: categoryOf(afterBot.slice(2)) };
      }
      return { scope: 'bot', botId, category: 'General' };
    }
    return { scope: 'bot', botId, category: categoryOf(afterBot) };
  }
  return { scope: 'global', category: categoryOf(segments) };
}

export function memoryScopeText(info, locale = 'zh') {
  if (!info) return '';
  const project = locale === 'en' ? 'Project' : '项目';
  const bot = 'Bot';
  if (info.scope === 'project') return `${project} ${info.projectKey}`;
  if (info.scope === 'bot') return `${bot} ${info.botId}`;
  if (info.scope === 'bot_project') return `${bot} ${info.botId} × ${project} ${info.projectKey}`;
  return memoryScopeLabel('global', locale);
}

export function filterMemoryItems(items, filters = {}) {
  const scope = filters.scope && filters.scope !== 'all' ? filters.scope : null;
  const status = filters.status && filters.status !== 'all' ? filters.status : null;
  const category = filters.category && filters.category !== 'all' ? filters.category : null;
  const query = String(filters.query ?? '').trim().toLowerCase();
  return (items ?? []).filter(item => {
    const info = parseMemoryPath(item.path);
    if (!info) return false;
    if (scope && info.scope !== scope) return false;
    if (category && info.category !== category) return false;
    if (status && String(item.status ?? '').toLowerCase() !== status) return false;
    if (query) {
      const haystack = `${item.title ?? ''} ${item.path ?? ''} ${item.snippet ?? ''}`.toLowerCase();
      if (!haystack.includes(query)) return false;
    }
    return true;
  });
}

export function tabKeyFor(type, id) {
  if (type === 'note') return `note:${id}`;
  if (type === 'asset') return `asset:${id}`;
  return type;
}

export function parseTabKey(key) {
  const raw = String(key ?? '');
  if (raw.startsWith('note:') && raw.length > 5) return { type: 'note', id: raw.slice(5) };
  if (raw.startsWith('asset:') && raw.length > 6) return { type: 'asset', id: raw.slice(6) };
  if (['home', 'graph', 'reviews', 'memory', 'maintenance'].includes(raw)) return { type: raw, id: null };
  return null;
}

function cleanTitle(value, fallback) {
  const text = String(value ?? '').replace(/[\u0000-\u001f\u007f]/g, ' ').trim();
  if (!text) return fallback;
  return text.length > MAX_TITLE ? `${text.slice(0, MAX_TITLE - 1)}…` : text;
}

export function createTab(type, id = null, title = '') {
  const parsedType = TAB_TYPES.includes(type) ? type : 'home';
  const key = tabKeyFor(parsedType, id);
  const fallback = {
    home: '知识首页', graph: '知识图谱', reviews: '待确认建议', maintenance: '设置与维护',
    memory: '记忆', note: '笔记', asset: '资料',
  }[parsedType] ?? '知识';
  return { key, type: parsedType, id: parsedType === 'note' || parsedType === 'asset' ? String(id) : null, title: cleanTitle(title, fallback) };
}

export function defaultWorkspacePersisted() {
  return {
    spaceId: null,
    tabs: [createTab('home')],
    activeKey: 'home',
    history: ['home'],
    historyIndex: 0,
    expanded: [],
    explorerOpen: true,
    inspectorOpen: true,
    inspectorTab: 'related',
    graphScope: 'global',
    graphFocusId: null,
    graphRelationType: 'all',
    drafts: [],
  };
}

/** Validate untrusted localStorage state before restoring a workspace tab set. */
export function sanitizePersisted(raw) {
  const base = defaultWorkspacePersisted();
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return base;
  const tabs = [];
  const seen = new Set();
  for (const item of Array.isArray(raw.tabs) ? raw.tabs.slice(0, MAX_TABS) : []) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    if (!TAB_TYPES.includes(item.type)) continue;
    const key = String(item.key ?? '');
    const parsed = parseTabKey(key);
    if (!parsed || parsed.type !== item.type) continue;
    if (parsed.type === 'note' || parsed.type === 'asset') {
      if (typeof item.id !== 'string' || !item.id || item.id.length > 128 || /[\u0000-\u001f\u007f]/.test(item.id)) continue;
      if (parsed.id !== item.id) continue;
    }
    if (seen.has(key)) continue;
    seen.add(key);
    tabs.push(createTab(parsed.type, parsed.id, item.title));
  }
  if (!tabs.length) tabs.push(createTab('home'));
  const keys = new Set(tabs.map(tab => tab.key));
  const activeKey = keys.has(raw.activeKey) ? raw.activeKey : tabs[0].key;
  let history = [];
  for (const key of Array.isArray(raw.history) ? raw.history.slice(-MAX_TABS) : []) {
    if (typeof key === 'string' && keys.has(key) && history.at(-1) !== key) history.push(key);
  }
  if (!history.length) history = [activeKey];
  if (!history.includes(activeKey)) history.push(activeKey);
  const historyIndex = Math.max(0, Math.min(history.length - 1, Number.isInteger(raw.historyIndex) ? raw.historyIndex : history.length - 1));
  const expanded = [];
  for (const dir of Array.isArray(raw.expanded) ? raw.expanded.slice(0, 200) : []) {
    if (typeof dir !== 'string' || !dir || dir.length > 512 || /[\u0000-\u001f\u007f]/.test(dir)) continue;
    if (!expanded.includes(dir)) expanded.push(dir);
  }
  const drafts = [];
  const draftIds = new Set();
  let draftChars = 0;
  let conflictChars = 0;
  let baselineChars = 0;
  const noteTabIds = new Set(tabs.filter(tab => tab.type === 'note').map(tab => tab.id));
  const cleanShort = (value, max) => (typeof value === 'string' && value.length <= max && !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(value) ? value : null);
  for (const item of Array.isArray(raw.drafts) ? raw.drafts.slice(0, MAX_TABS) : []) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    if (typeof item.nodeId !== 'string' || !noteTabIds.has(item.nodeId) || draftIds.has(item.nodeId)) continue;
    if (typeof item.draft !== 'string' || item.draft.length > 300000) continue;
    if (item.savedContent !== undefined && (typeof item.savedContent !== 'string' || item.savedContent.length > 300000)) continue;
    if (item.baseHash != null && (typeof item.baseHash !== 'string' || item.baseHash.length > 128)) continue;
    if (item.baseRevision != null && (typeof item.baseRevision !== 'string' || item.baseRevision.length > 128)) continue;
    baselineChars += item.savedContent?.length ?? 0;
    // Legacy snapshots could include 16 full-sized saved versions. Preserve
    // that bound even when more, smaller drafts fit alongside one another.
    if (draftChars + item.draft.length > 1500000 || baselineChars > 16 * 300000) break;
    let conflict = null;
    const rawConflict = item.conflict;
    if (rawConflict && typeof rawConflict === 'object' && !Array.isArray(rawConflict)) {
      const message = cleanShort(rawConflict.message, 2000) ?? '';
      const serverContent = typeof rawConflict.serverContent === 'string'
        && rawConflict.serverContent.length <= 300000
        && item.draft.length + rawConflict.serverContent.length <= 320000
        && conflictChars + rawConflict.serverContent.length <= 1500000
        ? rawConflict.serverContent : null;
      if (serverContent) conflictChars += serverContent.length;
      conflict = {
        message,
        expectedHash: cleanShort(rawConflict.expectedHash, 128),
        actualHash: cleanShort(rawConflict.actualHash, 128),
        actualRevisionId: cleanShort(rawConflict.actualRevisionId, 128),
        serverContent,
      };
    }
    draftChars += item.draft.length;
    draftIds.add(item.nodeId);
    drafts.push({
      nodeId: item.nodeId,
      draft: item.draft,
      savedContent: item.savedContent ?? '',
      baseHash: item.baseHash ?? null,
      baseRevision: item.baseRevision ?? null,
      saveUnknown: item.saveUnknown === true,
      conflict,
    });
  }
  return {
    spaceId: typeof raw.spaceId === 'string' && raw.spaceId.length <= 128 && !/[\u0000-\u001f\u007f]/.test(raw.spaceId) ? raw.spaceId : null,
    tabs,
    activeKey,
    history,
    historyIndex,
    expanded,
    explorerOpen: raw.explorerOpen !== false,
    inspectorOpen: raw.inspectorOpen !== false,
    inspectorTab: INSPECTOR_TABS.includes(raw.inspectorTab) ? raw.inspectorTab : 'related',
    graphScope: raw.graphScope === 'local' ? 'local' : 'global',
    graphFocusId: typeof raw.graphFocusId === 'string' && /^[\w.-]{1,128}$/.test(raw.graphFocusId) ? raw.graphFocusId : null,
    graphRelationType: typeof raw.graphRelationType === 'string' && raw.graphRelationType.length <= 64 ? raw.graphRelationType : 'all',
    drafts,
  };
}

export function loadPersisted(storage, key) {
  if (!storage || !key) return defaultWorkspacePersisted();
  try {
    const text = storage.getItem(MS_STORAGE_PREFIX + key);
    const space = key.startsWith('space:') ? key.slice(6) : null;
    if (text) {
      const saved = sanitizePersisted(JSON.parse(text));
      return !space || saved.spaceId === space ? saved : defaultWorkspacePersisted();
    }
    // Older builds keyed tabs and drafts by chat. Only reuse an unambiguous
    // match for the authorized Space. Leave all original records intact.
    let matching;
    if (space) {
      for (let i = 0; i < storage.length; i++) {
        const candidate = storage.key(i);
        if (!candidate?.startsWith(MS_STORAGE_PREFIX) || candidate.startsWith(MS_STORAGE_PREFIX + 'space:')) continue;
        const saved = loadPersisted(storage, candidate.slice(MS_STORAGE_PREFIX.length));
        if (saved.spaceId !== space) continue;
        if (matching) return defaultWorkspacePersisted();
        matching = saved;
      }
    }
    return matching ?? defaultWorkspacePersisted();
  } catch {
    return defaultWorkspacePersisted();
  }
}

export function savePersisted(storage, key, snapshot) {
  if (!storage || !key) return false;
  try {
    // Keep dirty tabs ahead of disposable navigation history. Never replace
    // the last good snapshot with a successful-looking partial draft write.
    const tabs = snapshot.tabs ?? [];
    const openNotes = new Set(tabs.filter(tab => tab.type === 'note').map(tab => tab.id));
    const drafts = new Map();
    for (const row of snapshot.drafts ?? []) {
      if (!openNotes.has(row?.nodeId) || drafts.has(row.nodeId)) continue;
      if (drafts.size === MAX_TABS) return false;
      drafts.set(row.nodeId, row);
    }
    const keep = new Set(tabs.filter(tab => tab.type === 'note' && drafts.has(tab.id)));
    const active = tabs.find(tab => tab.key === snapshot.activeKey);
    if (active && keep.size < MAX_TABS) keep.add(active);
    for (const tab of tabs) {
      if (keep.size >= MAX_TABS) break;
      keep.add(tab);
    }
    const clean = sanitizePersisted({ ...snapshot, tabs: tabs.filter(tab => keep.has(tab)), drafts: [...drafts.values()] });
    if (clean.drafts.length !== drafts.size || (drafts.size && !clean.spaceId)) return false;
    const payload = JSON.stringify(clean);
    storage.setItem(MS_STORAGE_PREFIX + key, payload);
    return storage.getItem(MS_STORAGE_PREFIX + key) === payload;
  } catch {
    return false;
  }
}

/* ---------------------------------------------------------------- explorer */

function splitPath(path) {
  return String(path ?? '').split('/').map(part => part.trim()).filter(Boolean);
}

/** Build a nested folder/file tree for one directory's loaded nodes and assets. */
export function buildDirectoryTree(nodes, assets = [], prefix = '') {
  const root = { kind: 'folder', name: '', path: '', children: [], files: [] };
  const folders = new Map([['', root]]);
  const cleanPrefix = String(prefix ?? '').replace(/^\/+|\/+$/g, '');
  for (const node of nodes ?? []) {
    let nodePath = String(node.path || node.title || node.node_id);
    if (cleanPrefix && nodePath.startsWith(`${cleanPrefix}/`)) nodePath = nodePath.slice(cleanPrefix.length + 1);
    const parts = splitPath(nodePath);
    if (!parts.length) continue;
    const fileParts = parts;
    const fileName = fileParts.pop() ?? node.title ?? node.node_id;
    let parent = root;
    let prefix = '';
    for (const part of fileParts) {
      prefix = prefix ? `${prefix}/${part}` : part;
      let folder = folders.get(prefix);
      if (!folder) {
        folder = { kind: 'folder', name: part, path: prefix, children: [], files: [] };
        folders.set(prefix, folder);
        parent.children.push(folder);
      }
      parent = folder;
    }
    parent.files.push({ kind: 'node', name: node.title || fileName, node });
  }
  for (const asset of assets ?? []) {
    root.files.push({ kind: 'asset', name: asset.display_name || asset.original_filename || asset.asset_id, asset });
  }
  const sortFolder = folder => {
    folder.children.sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
    folder.files.sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
    for (const child of folder.children) sortFolder(child);
    return folder;
  };
  return sortFolder(root);
}

export function canonicalDirectoryLabel(name) {
  const labels = {
    '00-Inbox': '收件箱', '01-Projects': '项目', '02-Areas': '领域',
    '03-Knowledge': '知识', '04-Resources': '资料', '05-Navigation': '导航', '90-Templates': '模板',
  };
  return labels[name] ?? '';
}

export function sortDirectories(directories, canonicalOrder = []) {
  const order = new Map(canonicalOrder.map((name, index) => [name, index]));
  return [...(directories ?? [])].sort((left, right) => {
    const leftRank = order.get(left.path) ?? (left.system ? 1000 : 2000);
    const rightRank = order.get(right.path) ?? (right.system ? 1000 : 2000);
    if (leftRank !== rightRank) return leftRank - rightRank;
    return String(left.path).localeCompare(String(right.path), 'zh-CN');
  });
}

/* ------------------------------------------------------------------- graph */

/** Reading view hides the runtime-owned MKP YAML frontmatter block; source
 * editing still receives the complete file so writes never drop metadata. */
export function stripMarkdownFrontmatter(text) {
  const raw = String(text ?? '');
  const info = parseFrontmatter(raw);
  if (!info.hasFrontmatter || !info.valid || !info.managed.length) return raw;
  return raw.slice(info.bodyStart).replace(/^\s*\n/, '');
}

export function parseWikilinkInner(inner) {
  const raw = String(inner ?? '').trim();
  if (!raw) return null;
  const pipe = raw.indexOf('|');
  const targetPart = pipe >= 0 ? raw.slice(0, pipe) : raw;
  const alias = pipe >= 0 ? raw.slice(pipe + 1).trim() : '';
  const hash = targetPart.indexOf('#');
  const target = (hash >= 0 ? targetPart.slice(0, hash) : targetPart).trim();
  const anchor = hash >= 0 ? targetPart.slice(hash + 1).trim() : '';
  if (!target) return null;
  return { target, anchor, alias: alias || (hash >= 0 ? `${target} › ${anchor}` : target) };
}

export function parseWikilinks(text) {
  const links = [];
  const pattern = /\[\[([^\[\]\n]{1,240})\]\]/g;
  let match;
  while ((match = pattern.exec(String(text ?? ''))) !== null) {
    const parsed = parseWikilinkInner(match[1]);
    if (parsed) links.push({ ...parsed, raw: match[0] });
  }
  return links;
}

export function edgeCategory(edge) {
  if (!edge) return 'wikilink';
  if (edge.kind === 'relation') return 'semantic';
  if (edge.kind === 'source') return 'source';
  return 'wikilink';
}

export function uniqueRelationTypes(edges) {
  const types = new Set();
  for (const edge of edges ?? []) if (edge.kind === 'relation' && edge.relation_type) types.add(edge.relation_type);
  return [...types].sort();
}

export function uniqueNodeTypes(nodes) {
  const types = new Set();
  for (const node of nodes ?? []) if (node.node_type) types.add(node.node_type);
  return [...types].sort();
}

/** Deduplicate same-provenance edges and drop invalid/self-loop edges without
 * merging distinct relation types or collapsing opposite directions. Repeated
 * relation edges of the same type keep every relation_id and source for the
 * relation detail card instead of silently dropping provenance. */
export function dedupeGraphEdges(edges) {
  const seen = new Map();
  const clean = [];
  let deduped = 0;
  for (const edge of edges ?? []) {
    if (!edge?.from_node_id || !edge?.to_node_id) continue;
    if (edge.from_node_id === edge.to_node_id) { deduped += 1; continue; }
    const kind = edge.kind || 'wikilink';
    const relType = kind === 'relation' ? (edge.relation_type || '') : '';
    const key = `${edge.from_node_id}|${edge.to_node_id}|${kind}|${relType}`;
    const existing = seen.get(key);
    if (existing) {
      deduped += 1;
      if (kind === 'relation' && edge.relation_id) {
        const ids = new Set(existing.merged_relation_ids ?? (existing.relation_id ? [existing.relation_id] : []));
        ids.add(edge.relation_id);
        existing.merged_relation_ids = [...ids];
      }
      if (Array.isArray(edge.sources) && edge.sources.length) {
        existing.sources = [...new Set([...(existing.sources ?? []), ...edge.sources])];
      }
      if (!existing.relation_id && edge.relation_id) existing.relation_id = edge.relation_id;
      if (!existing.relation_type && edge.relation_type) existing.relation_type = edge.relation_type;
      if (!existing.status && edge.status) existing.status = edge.status;
      continue;
    }
    const copy = {
      ...edge,
      sources: Array.isArray(edge.sources) ? [...edge.sources] : [],
    };
    if (kind === 'relation' && edge.relation_id) copy.merged_relation_ids = [edge.relation_id];
    seen.set(key, copy);
    clean.push(copy);
  }
  return { edges: clean, deduped };
}

/** Construct a bounded 1..3-hop local graph around one focus node. */
export function buildLocalGraph(baseGraph, focusId, focusDetail, assetLookup = null, depth = 1) {
  const nodes = new Map();
  const edges = [];
  const edgeIds = new Set();
  if (!focusId) return { nodes: [], edges: [] };
  baseGraph = withIndexedLinks(baseGraph, focusId, focusDetail?.links);
  const maxDepth = Math.max(1, Math.min(3, Math.round(Number(depth) || 1)));
  const baseNodes = new Map((baseGraph?.nodes ?? []).map(node => [node.node_id, { ...node }]));
  const hopMap = new Map([[focusId, 0]]);
  const addNode = (node, hop = 1) => {
    if (!node?.node_id) return;
    if (!hopMap.has(node.node_id) || hop < hopMap.get(node.node_id)) hopMap.set(node.node_id, hop);
    if (nodes.has(node.node_id)) return;
    nodes.set(node.node_id, { ...node, hop: hopMap.get(node.node_id) });
  };
  const addEdge = edge => {
    if (!edge || !edge.from_node_id || !edge.to_node_id || edge.from_node_id === edge.to_node_id) return;
    if (edgeIds.has(edge.edge_id)) return;
    edgeIds.add(edge.edge_id);
    edges.push(edge);
  };
  const ensureNode = (nodeId, hop = 1) => {
    if (!nodeId) return;
    if (!hopMap.has(nodeId) || hop < hopMap.get(nodeId)) hopMap.set(nodeId, hop);
    if (nodes.has(nodeId)) return;
    const known = baseNodes.get(nodeId);
    if (known) { nodes.set(nodeId, { ...known, hop: hopMap.get(nodeId) }); return; }
    nodes.set(nodeId, {
      node_id: nodeId, title: `未加载节点 ${shortId(nodeId)}`, path: '', node_type: 'unknown',
      status: 'unknown', trust: 'unknown', stub: true, hop: hopMap.get(nodeId),
    });
  };
  const focusSummary = focusDetail?.node ?? baseNodes.get(focusId) ?? {
    node_id: focusId, title: focusId, path: '', node_type: 'note', status: 'active', trust: 'unknown',
  };
  addNode({ ...focusSummary, node_id: focusId }, 0);

  // Hop 1: focus detail relations + wikilinks + explicit sources
  const relations = focusDetail?.relations ?? [];
  if (relations.length) {
    for (const relation of relations) {
      const otherId = relation.from_node_id === focusId ? relation.to_node_id : relation.from_node_id;
      if (otherId && otherId !== focusId) ensureNode(otherId, 1);
      addEdge({
        edge_id: `rel:${relation.relation_id}`, kind: 'relation', relation_id: relation.relation_id,
        from_node_id: relation.from_node_id, to_node_id: relation.to_node_id,
        relation_type: relation.relation_type, status: relation.status, sources: relation.sources ?? [],
      });
    }
  } else {
    for (const edge of baseGraph?.edges ?? []) {
      if (edge.kind !== 'relation') continue;
      if (edge.from_node_id !== focusId && edge.to_node_id !== focusId) continue;
      ensureNode(edge.from_node_id === focusId ? edge.to_node_id : edge.from_node_id, 1);
      addEdge(edge);
    }
  }
  for (const edge of baseGraph?.edges ?? []) {
    if (edge.kind !== 'wikilink') continue;
    if (edge.from_node_id !== focusId && edge.to_node_id !== focusId) continue;
    ensureNode(edge.from_node_id, edge.from_node_id === focusId ? 0 : 1);
    ensureNode(edge.to_node_id, edge.to_node_id === focusId ? 0 : 1);
    addEdge(edge);
  }
  for (const source of focusDetail?.sources ?? []) {
    const locator = source.locator ?? {};
    const assetId = typeof locator.asset_id === 'string' ? locator.asset_id : '';
    if (!assetId) continue;
    const asset = assetLookup?.(assetId) ?? null;
    const nodeId = `source:${source.source_id}`;
    const page = locator.page != null ? ` · 第 ${locator.page} 页` : '';
    const label = `${asset?.original_filename || asset?.display_name || '来源资料'}${page}`;
    nodes.set(nodeId, {
      node_id: nodeId, title: label, path: locator.chunk_id ? String(locator.chunk_id) : '', node_type: 'source',
      status: source.status, trust: source.evidence_level, virtual: 'source', source, asset_id: assetId, hop: 1,
    });
    addEdge({
      edge_id: `src:${source.source_id}`, kind: 'source', from_node_id: focusId, to_node_id: nodeId,
      relation_type: 'source', status: source.status, sources: [source.source_id],
    });
  }

  // Hops 2..maxDepth: BFS over baseGraph edges
  if (maxDepth > 1) {
    let frontier = new Set([...nodes.keys()].filter(id => id !== focusId && !id.startsWith('source:')));
    for (let hop = 2; hop <= maxDepth && frontier.size; hop += 1) {
      const nextFrontier = new Set();
      for (const edge of baseGraph?.edges ?? []) {
        const fromIn = frontier.has(edge.from_node_id);
        const toIn = frontier.has(edge.to_node_id);
        if (!fromIn && !toIn) continue;
        const other = fromIn ? edge.to_node_id : edge.from_node_id;
        if (!nodes.has(other)) {
          ensureNode(other, hop);
          nextFrontier.add(other);
        }
        addEdge(edge);
      }
      frontier = nextFrontier;
    }
    // Also include interconnecting edges among all discovered nodes
    for (const edge of baseGraph?.edges ?? []) {
      if (nodes.has(edge.from_node_id) && nodes.has(edge.to_node_id)) addEdge(edge);
    }
  }

  const deduped = dedupeGraphEdges(edges);
  return { nodes: [...nodes.values()], edges: deduped.edges };
}

export function filterGraph(fullGraph, options) {
  const {
    category = 'all', relationType = 'all', nodeType = 'all',
    focusId = null, local = false, includeDangling = true,
  } = options ?? {};
  const nodeMap = new Map();
  for (const node of fullGraph?.nodes ?? []) {
    if (!includeDangling && node.stub) continue;
    nodeMap.set(node.node_id, node);
  }
  const filteredNodes = [...nodeMap.values()].filter(node => nodeType === 'all' || node.node_type === nodeType);
  const allowed = new Set(filteredNodes.map(node => node.node_id));
  const rawEdges = [];
  for (const edge of fullGraph?.edges ?? []) {
    if (!allowed.has(edge.from_node_id) || !allowed.has(edge.to_node_id)) continue;
    if (!includeDangling && edge.dangling) continue;
    if (category === 'semantic' && edge.kind !== 'relation') continue;
    if (category === 'wikilink' && edge.kind !== 'wikilink') continue;
    if (category === 'source' && edge.kind !== 'source') continue;
    if (relationType !== 'all' && (edge.kind !== 'relation' || edge.relation_type !== relationType)) continue;
    rawEdges.push(edge);
  }
  const { edges, deduped } = dedupeGraphEdges(rawEdges);
  const degree = new Map();
  for (const edge of edges) {
    degree.set(edge.from_node_id, (degree.get(edge.from_node_id) ?? 0) + 1);
    degree.set(edge.to_node_id, (degree.get(edge.to_node_id) ?? 0) + 1);
  }
  return {
    nodes: filteredNodes,
    edges,
    dedupedCount: deduped,
    degree,
    centerId: local ? focusId : null,
  };
}
