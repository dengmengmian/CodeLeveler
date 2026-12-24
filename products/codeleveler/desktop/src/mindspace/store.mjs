// Pure MindSpace UI V1 state helpers: persistence validation, explorer tree
// construction, graph filtering/layout and presentation labels. No DOM and no
// runtime access lives here so the same rules can be unit tested in Node.
import { parseFrontmatter } from './frontmatter.mjs';

export const MS_STORAGE_PREFIX = 'codeleveler.mindspace.workspace.v1.';
export const TAB_TYPES = ['home', 'note', 'asset', 'graph', 'reviews', 'maintenance'];
export const INSPECTOR_TABS = ['related', 'sources', 'history'];
export const MAX_TABS = 48;
export const MAX_TITLE = 200;
export const EXPLORER_PAGE_LIMIT = 200;
export const GRAPH_NODE_LIMIT = 240;
export const GRAPH_EDGE_LIMIT = 480;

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
  note: '笔记', knowledge: '知识', project: '项目', area: '领域', resource: '资料',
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
  if (status?.backend === 'legacy_memory') {
    return { title: '当前使用 Legacy Memory', desc: '可在「备份与切换」中启用 MindSpace。' };
  }
  if (status?.backend === 'disabled') {
    if (status?.enabled === false) {
      return { title: '知识空间已禁用', desc: 'Legacy Memory 与 MindSpace 均已关闭；可在「备份与切换」中启用。' };
    }
    if (status?.initialized === false) {
      return {
        title: 'MindSpace 尚未初始化',
        desc: '尚未找到已初始化的知识空间数据；请先初始化，或到「备份与切换」查看预检与步骤。',
      };
    }
    return { title: '知识空间已禁用', desc: '可在「备份与切换」中检查切换预检并启用 MindSpace。' };
  }
  if (status?.initialized === false) {
    return {
      title: 'MindSpace 尚未初始化',
      desc: '尚未找到已初始化的知识空间数据；请先初始化，或到「备份与切换」查看预检与步骤。',
    };
  }
  return { title: 'MindSpace 尚未初始化', desc: '可在「备份与切换」中检查初始化与切换预检。' };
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

export function assetLocationLabel(chunk) {
  if (!chunk) return '';
  if (chunk.page_number != null) return `第 ${chunk.page_number} 页`;
  if (chunk.paragraph_index != null) return `段落 ${chunk.paragraph_index}`;
  const locator = chunk.locator ?? {};
  if (locator.page != null) return `第 ${locator.page} 页`;
  if (locator.line != null) return `第 ${locator.line} 行`;
  if (locator.paragraph != null) return `段落 ${locator.paragraph}`;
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

export function tabKeyFor(type, id) {
  if (type === 'note') return `note:${id}`;
  if (type === 'asset') return `asset:${id}`;
  return type;
}

export function parseTabKey(key) {
  const raw = String(key ?? '');
  if (raw.startsWith('note:') && raw.length > 5) return { type: 'note', id: raw.slice(5) };
  if (raw.startsWith('asset:') && raw.length > 6) return { type: 'asset', id: raw.slice(6) };
  if (['home', 'graph', 'reviews', 'maintenance'].includes(raw)) return { type: raw, id: null };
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
    note: '笔记', asset: '资料',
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
  const noteTabIds = new Set(tabs.filter(tab => tab.type === 'note').map(tab => tab.id));
  for (const item of Array.isArray(raw.drafts) ? raw.drafts.slice(0, 16) : []) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    if (typeof item.nodeId !== 'string' || !noteTabIds.has(item.nodeId) || draftIds.has(item.nodeId)) continue;
    if (typeof item.draft !== 'string' || item.draft.length > 300000) continue;
    if (item.savedContent !== undefined && (typeof item.savedContent !== 'string' || item.savedContent.length > 300000)) continue;
    if (item.baseHash != null && (typeof item.baseHash !== 'string' || item.baseHash.length > 128)) continue;
    if (item.baseRevision != null && (typeof item.baseRevision !== 'string' || item.baseRevision.length > 128)) continue;
    if (draftChars + item.draft.length > 1500000) break;
    draftChars += item.draft.length;
    draftIds.add(item.nodeId);
    drafts.push({
      nodeId: item.nodeId,
      draft: item.draft,
      savedContent: item.savedContent ?? '',
      baseHash: item.baseHash ?? null,
      baseRevision: item.baseRevision ?? null,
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
    graphRelationType: typeof raw.graphRelationType === 'string' && raw.graphRelationType.length <= 64 ? raw.graphRelationType : 'all',
    drafts,
  };
}

export function loadPersisted(storage, sessionId) {
  if (!storage || !sessionId) return defaultWorkspacePersisted();
  try {
    const text = storage.getItem(`${MS_STORAGE_PREFIX}${sessionId}`);
    if (!text) return defaultWorkspacePersisted();
    return sanitizePersisted(JSON.parse(text));
  } catch {
    return defaultWorkspacePersisted();
  }
}

export function savePersisted(storage, sessionId, snapshot) {
  if (!storage || !sessionId) return false;
  try {
    const clean = sanitizePersisted(snapshot);
    clean.activeKey = snapshot.activeKey && clean.tabs.some(tab => tab.key === snapshot.activeKey) ? snapshot.activeKey : clean.tabs[0].key;
    storage.setItem(`${MS_STORAGE_PREFIX}${sessionId}`, JSON.stringify(clean));
    return true;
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

/** Construct a bounded 1-hop local graph around one focus node. */
export function buildLocalGraph(baseGraph, focusId, focusDetail, assetLookup = null) {
  const nodes = new Map();
  const edges = [];
  const edgeIds = new Set();
  if (!focusId) return { nodes: [], edges: [] };
  const baseNodes = new Map((baseGraph?.nodes ?? []).map(node => [node.node_id, { ...node }]));
  const addNode = node => {
    if (!node?.node_id || nodes.has(node.node_id)) return;
    nodes.set(node.node_id, { ...node });
  };
  const addEdge = edge => {
    if (!edge || edgeIds.has(edge.edge_id)) return;
    edgeIds.add(edge.edge_id);
    edges.push(edge);
  };
  const ensureNode = nodeId => {
    if (!nodeId || nodes.has(nodeId)) return;
    const known = baseNodes.get(nodeId);
    if (known) { nodes.set(nodeId, known); return; }
    nodes.set(nodeId, {
      node_id: nodeId, title: `未加载节点 ${shortId(nodeId)}`, path: '', node_type: 'unknown',
      status: 'unknown', trust: 'unknown', stub: true,
    });
  };
  const focusSummary = focusDetail?.node ?? baseNodes.get(focusId) ?? {
    node_id: focusId, title: focusId, path: '', node_type: 'note', status: 'active', trust: 'unknown',
  };
  addNode({ ...focusSummary, node_id: focusId });
  const relations = focusDetail?.relations ?? [];
  if (relations.length) {
    for (const relation of relations) {
      const otherId = relation.from_node_id === focusId ? relation.to_node_id : relation.from_node_id;
      if (otherId && otherId !== focusId) ensureNode(otherId);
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
      ensureNode(edge.from_node_id === focusId ? edge.to_node_id : edge.from_node_id);
      addEdge(edge);
    }
  }
  for (const edge of baseGraph?.edges ?? []) {
    if (edge.kind !== 'wikilink') continue;
    if (edge.from_node_id !== focusId && edge.to_node_id !== focusId) continue;
    ensureNode(edge.from_node_id);
    ensureNode(edge.to_node_id);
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
      status: source.status, trust: source.evidence_level, virtual: 'source', source, asset_id: assetId,
    });
    addEdge({
      edge_id: `src:${source.source_id}`, kind: 'source', from_node_id: focusId, to_node_id: nodeId,
      relation_type: 'source', status: source.status, sources: [source.source_id],
    });
  }
  return { nodes: [...nodes.values()], edges };
}

export function filterGraph(fullGraph, options) {
  const {
    category = 'all', relationType = 'all', nodeType = 'all', focusId = null, local = false,
  } = options ?? {};
  const nodeMap = new Map();
  for (const node of fullGraph?.nodes ?? []) nodeMap.set(node.node_id, node);
  const filteredNodes = [...nodeMap.values()].filter(node => nodeType === 'all' || node.node_type === nodeType);
  const allowed = new Set(filteredNodes.map(node => node.node_id));
  const edges = [];
  for (const edge of fullGraph?.edges ?? []) {
    if (!allowed.has(edge.from_node_id) || !allowed.has(edge.to_node_id)) continue;
    if (category === 'semantic' && edge.kind !== 'relation') continue;
    if (category === 'wikilink' && edge.kind !== 'wikilink') continue;
    if (category === 'source' && edge.kind !== 'source') continue;
    if (relationType !== 'all' && (edge.kind !== 'relation' || edge.relation_type !== relationType)) continue;
    edges.push(edge);
  }
  const degree = new Map();
  for (const edge of edges) {
    degree.set(edge.from_node_id, (degree.get(edge.from_node_id) ?? 0) + 1);
    degree.set(edge.to_node_id, (degree.get(edge.to_node_id) ?? 0) + 1);
  }
  return {
    nodes: filteredNodes,
    edges,
    degree,
    centerId: local ? focusId : null,
  };
}

function hashSeed(value) {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function seededRandom(seed) {
  let state = seed >>> 0;
  return () => {
    state += 0x6D2B79F5;
    let value = state;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Deterministic graph layout. Local graphs place the focus at the centre and
 * neighbours on rings; global graphs use a seeded bounded force layout so the
 * same Vault always renders the same map.
 */
export function layoutGraph(nodes, edges, { width = 960, height = 580, focusId = null, local = false } = {}) {
  const items = nodes ?? [];
  const result = new Map();
  if (!items.length) return result;
  const w = Math.max(320, Number(width) || 960);
  const h = Math.max(240, Number(height) || 580);
  if (local && focusId) {
    const cx = w / 2;
    const cy = h / 2;
    result.set(focusId, { x: cx, y: cy });
    const others = items.filter(node => node.node_id !== focusId);
    const sources = others.filter(node => node.node_type === 'source');
    const notes = others.filter(node => node.node_type !== 'source');
    const placeRing = (list, radius, startAngle) => {
      list.forEach((node, index) => {
        const angle = startAngle + (index / Math.max(1, list.length)) * Math.PI * 2;
        result.set(node.node_id, {
          x: cx + Math.cos(angle) * Math.min(radius, w * 0.36),
          y: cy + Math.sin(angle) * Math.min(radius, h * 0.36),
        });
      });
    };
    placeRing(notes, Math.min(190, Math.min(w, h) * 0.31), -Math.PI / 2);
    placeRing(sources, Math.min(270, Math.min(w, h) * 0.4), -Math.PI / 4);
    for (const node of items) if (!result.has(node.node_id)) result.set(node.node_id, { x: cx, y: cy });
    return result;
  }
  const random = seededRandom(hashSeed(items.map(node => node.node_id).sort().join('|')));
  const positions = items.map(node => ({
    id: node.node_id,
    x: w / 2 + (random() - 0.5) * Math.min(w, 680) * 0.8,
    y: h / 2 + (random() - 0.5) * Math.min(h, 460) * 0.8,
    vx: 0,
    vy: 0,
  }));
  const index = new Map(positions.map((position, i) => [position.id, i]));
  const links = [];
  for (const edge of edges ?? []) {
    const from = index.get(edge.from_node_id);
    const to = index.get(edge.to_node_id);
    if (from != null && to != null && from !== to) links.push([from, to]);
  }
  const dense = positions.length > 140;
  const iterations = dense ? 36 : 90;
  const ideal = Math.max(78, Math.sqrt((w * h) / Math.max(1, positions.length)) * 0.72);
  for (let step = 0; step < iterations; step += 1) {
    const cooling = 1 - step / iterations;
    for (let i = 0; i < positions.length; i += 1) {
      const a = positions[i];
      for (let j = i + 1; j < positions.length; j += 1) {
        const b = positions[j];
        let dx = a.x - b.x;
        let dy = a.y - b.y;
        let dist = Math.hypot(dx, dy);
        if (dist < 1) { dx = (i % 2 ? 1 : -1); dy = 0.5; dist = 1.1; }
        const repulsion = 4200 / (dist * dist);
        const fx = (dx / dist) * repulsion;
        const fy = (dy / dist) * repulsion;
        a.vx += fx; a.vy += fy; b.vx -= fx; b.vy -= fy;
      }
    }
    for (const [from, to] of links) {
      const a = positions[from];
      const b = positions[to];
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.max(1, Math.hypot(dx, dy));
      const force = (dist - ideal) * 0.016;
      const fx = (dx / dist) * force;
      const fy = (dy / dist) * force;
      a.vx += fx; a.vy += fy; b.vx -= fx; b.vy -= fy;
    }
    for (const position of positions) {
      position.x += Math.max(-18, Math.min(18, position.vx * cooling));
      position.y += Math.max(-18, Math.min(18, position.vy * cooling));
      position.x = Math.max(76, Math.min(w - 76, position.x));
      position.y = Math.max(42 + 26, Math.min(h - 42, position.y));
      position.vx *= 0.42;
      position.vy *= 0.42;
    }
  }
  // Resolve card overlaps deterministically after the force pass. Nodes are
  // 148x52 cards, so keep a small gap between their centers while staying in
  // the viewport. Large graphs rely on bounded queries/degradation instead.
  if (positions.length <= 80) {
    const minDx = 162;
    const minDy = 66;
    for (let pass = 0; pass < 60; pass += 1) {
      let moved = false;
      for (let i = 0; i < positions.length; i += 1) {
        for (let j = i + 1; j < positions.length; j += 1) {
          const a = positions[i];
          const b = positions[j];
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const overlapX = minDx - Math.abs(dx);
          const overlapY = minDy - Math.abs(dy);
          if (overlapX <= 0 || overlapY <= 0) continue;
          moved = true;
          if (overlapX < overlapY) {
            const dir = dx === 0 ? (i % 2 ? 1 : -1) : Math.sign(dx);
            a.x -= (dir * overlapX) / 2;
            b.x += (dir * overlapX) / 2;
          } else {
            const dir = dy === 0 ? (i % 2 ? 1 : -1) : Math.sign(dy);
            a.y -= (dir * overlapY) / 2;
            b.y += (dir * overlapY) / 2;
          }
        }
      }
      for (const position of positions) {
        position.x = Math.max(78, Math.min(w - 78, position.x));
        position.y = Math.max(68, Math.min(h - 42, position.y));
      }
      if (!moved) break;
    }
  }
  for (const position of positions) result.set(position.id, { x: position.x, y: position.y });
  return result;
}

export function graphCacheKey(graph) {
  if (!graph) return '';
  return `${graph.space_id}:${(graph.nodes ?? []).map(node => node.node_id).join(',')}:${(graph.edges ?? []).map(edge => edge.edge_id).join(',')}`;
}

export function escapeDisplay(value) {
  return String(value ?? '');
}