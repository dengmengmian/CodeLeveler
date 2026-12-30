// MindSpace Graph UX V2: Obsidian-style force-directed knowledge graph.
//
// The graph is an interaction surface over the authoritative bounded graph
// projection: nodes keep stable ids, edges keep their provenance (wikilink,
// MKP relation, source) and direction. Layout and camera preferences are UI
// state only; Markdown and MKP frontmatter are never written here.
/* global Worker */
import { el, iconNode, wireTabs } from '../ui.mjs';
import {
  buildLocalGraph, edgeCategory, filterGraph, formatCount, nodeTypeLabel,
  relationTypeLabel, shortId, uniqueNodeTypes, uniqueRelationTypes,
} from './store.mjs';
import { linksOffset, noteWikilink } from './links.mjs';
import { restoreCamera, saveCamera } from './graph-state.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';
import { computeGraphLayout, createLayoutInput } from './graph-layout.mjs';

const SVG_NS = 'http://www.w3.org/2000/svg';
const SETTINGS_KEY = 'codeleveler.mindspace.graph.settings.v6';
const MAX_POSITION_CACHE = 12;
const PLACEMENT_LIMITS = { padding: 48, maxFitSmall: 1.15, maxFitLarge: 1.0 };

const FOLDER_COLORS = {
  '00-Inbox': '#6b8fb8',
  '01-Projects': '#5e9b83',
  '02-Areas': '#8a82c2',
  '03-Knowledge': '#5c8bb5',
  '04-Resources': '#c47b88',
  '05-Navigation': '#6aa0aa',
  '90-Templates': '#8f98a8',
};
const EXTRA_FOLDER_PALETTE = ['#638ea1', '#827db8', '#5e8bb7', '#bd7486', '#689b84', '#8580aa'];
const SEMANTIC_COLORS = {
  supports: '#4f9a78',
  contradicts: '#c5656b',
  depends_on: '#547eb3',
  supersedes: '#8a73ba',
  derived_from: '#5b99a3',
};
const GROUP_SWATCHES = ['#5c8bb5', '#5e9b83', '#c47b88', '#8a82c2', '#6aa0aa', '#b98359'];

function svgNode(tag, attributes = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (value != null) node.setAttribute(key, String(value));
  }
  return node;
}

function hash01(text) {
  let hash = 2166136261;
  const str = String(text);
  for (let i = 0; i < str.length; i += 1) {
    hash ^= str.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return ((hash >>> 0) % 10000) / 10000;
}

function truncate(text, max = 18) {
  const value = String(text ?? '');
  if (value.length <= max) return value;
  const chars = Array.from(value);
  return chars.length > max ? `${chars.slice(0, max - 1).join('')}…` : value;
}

function estimateLabelWidth(text, fontSize = 11) {
  let units = 0;
  for (let i = 0; i < text.length; i += 1) {
    units += text.charCodeAt(i) > 255 ? 1.02 : 0.58;
  }
  return Math.max(24, units * fontSize + 8);
}

function clampNumber(value, fallback, min, max) {
  const number = Number(value);
  if (!Number.isFinite(number)) return fallback;
  return Math.max(min, Math.min(max, number));
}

function folderColor(folder) {
  if (!folder) return null;
  if (FOLDER_COLORS[folder]) return FOLDER_COLORS[folder];
  let hash = 0;
  for (let i = 0; i < folder.length; i += 1) hash = (hash * 31 + folder.charCodeAt(i)) >>> 0;
  return EXTRA_FOLDER_PALETTE[hash % EXTRA_FOLDER_PALETTE.length];
}

function sanitizeColorGroups(raw) {
  if (!Array.isArray(raw)) return [];
  const out = [];
  for (const item of raw.slice(0, 12)) {
    if (!item || typeof item !== 'object') continue;
    const matchType = ['path', 'type', 'title'].includes(item.matchType) ? item.matchType : 'path';
    const query = String(item.query ?? '').slice(0, 80);
    const color = /^#[0-9a-fA-F]{6}$/.test(String(item.color ?? '')) ? item.color : GROUP_SWATCHES[0];
    const id = typeof item.id === 'string' && item.id ? item.id : `grp_${out.length + 1}`;
    const name = String(item.name ?? '').slice(0, 40);
    out.push({ id, name, matchType, query, color });
  }
  return out;
}

function defaultGraphSettings() {
  return {
    localDepth: 1,
    hiddenKinds: [],
    hiddenNodeTypes: [],
    showOrphans: true,
    showDangling: true,
    colorByFolder: false,
    colorGroups: [],
    showLabels: 'auto', // 'auto' | 'hover' | 'always' | 'none'
    showArrows: false,
    nodeSize: 1.0,
    linkThickness: 1.0,
    textFadeThreshold: 1.55,
    labelDensity: 1.0,
    centerForce: 0.028,
    repelForce: 540,
    linkForce: 0.08,
    linkDistance: 105,
    reduceMotion: null,
  };
}

function normalizeSettings(raw) {
  const d = defaultGraphSettings();
  const p = raw && typeof raw === 'object' && !Array.isArray(raw) ? raw : {};
  return {
    localDepth: [1, 2, 3].includes(Number(p.localDepth)) ? Number(p.localDepth) : d.localDepth,
    hiddenKinds: Array.isArray(p.hiddenKinds)
      ? [...new Set(p.hiddenKinds.filter(value => ['relation', 'wikilink', 'source'].includes(value)))]
      : [],
    hiddenNodeTypes: Array.isArray(p.hiddenNodeTypes)
      ? [...new Set(p.hiddenNodeTypes.filter(value => typeof value === 'string'))]
      : [],
    showOrphans: p.showOrphans == null ? d.showOrphans : Boolean(p.showOrphans),
    showDangling: p.showDangling == null ? d.showDangling : Boolean(p.showDangling),
    colorByFolder: p.colorByFolder == null ? d.colorByFolder : Boolean(p.colorByFolder),
    colorGroups: sanitizeColorGroups(p.colorGroups),
    showLabels: ['auto', 'hover', 'always', 'none'].includes(p.showLabels) ? p.showLabels : d.showLabels,
    showArrows: Boolean(p.showArrows),
    nodeSize: clampNumber(p.nodeSize, d.nodeSize, 0.6, 2.0),
    linkThickness: clampNumber(p.linkThickness, d.linkThickness, 0.4, 2.5),
    textFadeThreshold: clampNumber(p.textFadeThreshold, d.textFadeThreshold, 0.8, 2.4),
    labelDensity: clampNumber(p.labelDensity, d.labelDensity, 0.4, 2.0),
    centerForce: clampNumber(p.centerForce, d.centerForce, 0.004, 0.12),
    repelForce: clampNumber(p.repelForce, d.repelForce, 120, 1200),
    linkForce: clampNumber(p.linkForce, d.linkForce, 0.02, 0.24),
    linkDistance: clampNumber(p.linkDistance, d.linkDistance, 40, 220),
    reduceMotion: p.reduceMotion == null ? null : Boolean(p.reduceMotion),
  };
}

function loadSettings() {
  try {
    const parsed = JSON.parse(localStorage.getItem(SETTINGS_KEY) || 'null');
    return normalizeSettings(parsed);
  } catch {
    return defaultGraphSettings();
  }
}

function storeSettings(settings) {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* optional persistence */ }
}

// Survives graph-view remounts in one renderer session so tab switches keep
// a stable layout. Keyed by space/scope/focus and bounded to avoid growth.
const POSITION_CACHE = new Map();
const LAYOUT_INFO_CACHE = new Map();
function cachePositions(key, graphNodes) {
  if (!key) return;
  const snapshot = new Map();
  for (const item of graphNodes.values()) {
    if (Number.isFinite(item.x2) && Number.isFinite(item.y2)) snapshot.set(item.id, { x: item.x2, y: item.y2 });
  }
  POSITION_CACHE.delete(key);
  POSITION_CACHE.set(key, snapshot);
  while (POSITION_CACHE.size > MAX_POSITION_CACHE) {
    POSITION_CACHE.delete(POSITION_CACHE.keys().next().value);
  }
}
function cacheLayoutInfo(key, info) {
  if (!key) return;
  LAYOUT_INFO_CACHE.delete(key);
  LAYOUT_INFO_CACHE.set(key, info);
  while (LAYOUT_INFO_CACHE.size > MAX_POSITION_CACHE) {
    LAYOUT_INFO_CACHE.delete(LAYOUT_INFO_CACHE.keys().next().value);
  }
}

function matchColorGroup(node, groups) {
  const pathStr = String(node.path || '').toLowerCase();
  const titleStr = String(node.title || '').toLowerCase();
  const typeStr = String(node.node_type || '').toLowerCase();
  for (const grp of groups) {
    const query = grp.query.trim().toLowerCase();
    if (!query) continue;
    if (grp.matchType === 'path' && pathStr.includes(query)) return grp;
    if (grp.matchType === 'type' && (typeStr === query || nodeTypeLabel(node.node_type).toLowerCase().includes(query))) return grp;
    if (grp.matchType === 'title' && titleStr.includes(query)) return grp;
  }
  return null;
}

export function renderGraphView(ws, host) {
  const state = ws.state.graph;
  state.settings = normalizeSettings(state.settings ?? loadSettings());
  const settings = state.settings;

  const root = el('div', 'ms-graph-view');
  root.dataset.mode = 'force';
  root.dataset.labels = settings.showLabels;
  root.dataset.arrows = settings.showArrows ? 'true' : 'false';
  host.append(root);

  let destroyed = false;
  let stage = null;
  let svg = null;
  let camera = null;
  let panLayer = null;
  let edgesLayer = null;
  let nodesLayer = null;
  let labelsLayer = null;
  let tooltip = null;
  let contextMenu = null;
  let edgeCard = null;
  let noticeToast = null;
  let settingsPanel = null;
  let settingsButton = null;
  let legendHost = null;
  let searchWrap = null;
  let searchInput = null;
  let searchResults = null;
  let observer = null;
  let stageEvents;
  let toastTimer = 0;
  let searchDebounce = 0;
  let globalSearchDebounce = 0;

  let nodeElements = new Map();
  let labelElements = new Map();
  let edgeElements = new Map();
  let graphNodes = new Map();
  let visibleEdges = [];
  const adjacency = new Map();
  let currentFull = { nodes: [], edges: [] };
  let currentView = { nodes: [], edges: [], dedupedCount: 0 };

  let selectedNodeId = state.selectedNodeId ?? null;
  let selectedEdgeId = state.selectedEdgeId ?? null;
  let hoveredId = null;
  // Capture the key at mount. A scope switch mutates workspace state before
  // the previous graph controller is torn down.
  const viewKey = state.scope === 'local' ? 'local:' + state.focusId : 'global';
  const savedView = state.views?.get(viewKey);
  let searchQuery = savedView?.query ?? '';
  let manualCamera = false;
  let activeSignature = null;
  let searchSeq = 0;
  let externalSearch = { query: '', loading: false, error: null, items: [] };
  let stageSize = { width: 960, height: 580 };

  let panX = 0;
  let panY = 0;
  let forceZoom = 1;
  let fitZoom = 1;
  let dragState = null;
  let cacheKey = '';
  let layoutWorker = null;
  let layoutGeneration = 0;
  let layoutPending = null;
  let layoutQueueTimer = 0;
  let layoutMeta = { strategy: 'seed', runner: null, communities: 0, components: 0, isolates: 0, iterations: 0, overlaps: 0, ms: 0 };
  let ambientOrder = [];
  let panFrame = 0;

  const systemReducedMotion = typeof window !== 'undefined' && window.matchMedia
    ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
    : false;

  function reducedMotion() {
    return settings.reduceMotion == null ? systemReducedMotion : Boolean(settings.reduceMotion);
  }

  function assetLookup(assetId) {
    for (const asset of ws.state.explorer?.assets ?? []) if (asset.asset_id === assetId) return asset;
    for (const asset of Object.values(ws.state.assets ?? {})) {
      if (asset?.detail?.asset?.asset_id === assetId) return asset.detail.asset;
    }
    return null;
  }

  function stubNode(nodeId) {
    return {
      node_id: nodeId,
      title: `未解析目标 ${shortId(nodeId)}`,
      path: '',
      node_type: 'unknown',
      status: 'unknown',
      trust: 'unknown',
      stub: true,
    };
  }

  function fullGraphData() {
    const base = state.graph ?? { nodes: [], edges: [], total_nodes: 0, total_edges: 0, truncated: false };
    if (state.scope !== 'local') {
      const nodes = (base.nodes ?? []).slice();
      const edges = (base.edges ?? []).slice();
      if (settings.showDangling) {
        const known = new Set(nodes.map(node => node.node_id));
        for (const edge of edges) {
          if (!edge.dangling || !edge.to_node_id || known.has(edge.to_node_id)) continue;
          if (!known.has(edge.from_node_id)) continue;
          nodes.push(stubNode(edge.to_node_id));
          known.add(edge.to_node_id);
        }
      }
      return { full: { nodes, edges }, base, focusId: null };
    }
    const focusId = state.focusId || state.selectedNodeId || ws.state.lastNoteId || null;
    if (!focusId) return { full: { nodes: [], edges: [] }, base, focusId: null, detail: null };
    const detail = state.details?.get?.(focusId) ?? state.details?.[focusId] ?? null;
    const summaries = state.neighborSummaries;
    const localBase = summaries?.size
      ? { ...base, nodes: [...summaries.values(), ...base.nodes] }
      : base;
    const local = buildLocalGraph(localBase, focusId, detail, assetLookup, settings.localDepth);
    return { full: local, base, focusId, detail };
  }

  function applyLocalSettingsFilter(view) {
    const hiddenKinds = new Set(settings.hiddenKinds);
    const hiddenNodeTypes = new Set(settings.hiddenNodeTypes);
    let nodes = view.nodes.filter(node => !hiddenNodeTypes.has(node.node_type));
    const ids = new Set(nodes.map(node => node.node_id));
    const edges = view.edges.filter(edge => {
      if (!ids.has(edge.from_node_id) || !ids.has(edge.to_node_id)) return false;
      if (!settings.showDangling && edge.dangling) return false;
      return !hiddenKinds.has(edge.kind ?? 'wikilink');
    });
    if (!settings.showOrphans && state.scope !== 'local') {
      const connected = new Set();
      for (const edge of edges) { connected.add(edge.from_node_id); connected.add(edge.to_node_id); }
      nodes = nodes.filter(node => connected.has(node.node_id) || node.node_id === selectedNodeId);
    }
    const referenced = new Set();
    for (const edge of edges) { referenced.add(edge.from_node_id); referenced.add(edge.to_node_id); }
    nodes = nodes.filter(node => !node.stub || referenced.has(node.node_id));
    return { nodes, edges, dedupedCount: view.dedupedCount ?? 0 };
  }

  function indexNeighbors(edges) {
    // Parallel provenance and reciprocal links connect the same two notes.
    adjacency.clear();
    for (const { from_node_id: a, to_node_id: b } of edges) {
      if (!adjacency.has(a)) adjacency.set(a, new Set());
      if (!adjacency.has(b)) adjacency.set(b, new Set());
      adjacency.get(a).add(b);
      adjacency.get(b).add(a);
    }
  }

  function neighborsOf(id) {
    return adjacency.get(id) ?? new Set();
  }

  function resolveNodeColor(node) {
    if (node.stub) return null;
    const custom = matchColorGroup(node, settings.colorGroups);
    if (custom) return custom.color;
    if (!settings.colorByFolder) return null;
    const folder = (node.path || '').split('/')[0] || '';
    return folderColor(folder);
  }

  // ------------------------------------------------------------------ layout

  function stopLayoutWorker(rejectPending = false) {
    if (layoutQueueTimer) { clearTimeout(layoutQueueTimer); layoutQueueTimer = 0; }
    if (layoutWorker) {
      layoutWorker.onmessage = null;
      layoutWorker.onerror = null;
      try { layoutWorker.terminate(); } catch { /* already stopped */ }
      layoutWorker = null;
    }
    if (rejectPending && layoutPending) {
      const pending = layoutPending;
      layoutPending = null;
      pending.reject?.(new Error('layout cancelled'));
    }
  }

  function setSettled(value) {
    root.dataset.settled = value ? 'true' : 'false';
  }

  function decorateLayoutDataset() {
    root.dataset.layoutWidth = String(layoutMeta.bounds?.width ?? 0);
    root.dataset.layoutHeight = String(layoutMeta.bounds?.height ?? 0);
    root.dataset.layoutMs = String(layoutMeta.ms ?? 0);
    root.dataset.layoutRunner = layoutMeta.runner ?? 'cache';
    root.dataset.layoutStrategy = layoutMeta.strategy ?? 'seed';
    root.dataset.layoutCommunities = String(layoutMeta.communities ?? 0);
    root.dataset.layoutComponents = String(layoutMeta.components ?? 0);
    root.dataset.layoutOverlaps = String(layoutMeta.overlaps ?? 0);
    root.dataset.layoutIterations = String(layoutMeta.iterations ?? 0);
  }

  function seedNodes(focusId, { resetLayout = false } = {}) {
    graphNodes = new Map();
    indexNeighbors(visibleEdges);
    const total = currentView.nodes.length;
    if (!total) { ambientOrder = []; return { hadNew: false, cached: false }; }
    if (resetLayout) { POSITION_CACHE.delete(cacheKey); LAYOUT_INFO_CACHE.delete(cacheKey); }
    const cached = POSITION_CACHE.get(cacheKey) ?? new Map();
    const folders = [...new Set(currentView.nodes.map(node => (node.path || '').split('/')[0] || ''))].sort();
    const folderAngle = new Map();
    folders.forEach((folder, index) => folderAngle.set(folder, (index / Math.max(1, folders.length)) * Math.PI * 2));
    const ordered = [...currentView.nodes].sort((a, b) => {
      const fa = (a.path || '').split('/')[0] || '';
      const fb = (b.path || '').split('/')[0] || '';
      if (fa !== fb) return fa.localeCompare(fb);
      const da = adjacency.get(a.node_id)?.size ?? 0;
      const db = adjacency.get(b.node_id)?.size ?? 0;
      if (db !== da) return db - da;
      return String(a.path || a.node_id).localeCompare(String(b.path || b.node_id));
    });
    const isLocal = state.scope === 'local' && Boolean(focusId);
    const spread = Math.max(160, Math.sqrt(total) * 82);
    const goldenAngle = Math.PI * (3 - Math.sqrt(5));
    let neighborIdx = 0;
    const neighborCount = Math.max(1, ordered.length - 1);
    let hadNew = false;
    for (let i = 0; i < ordered.length; i += 1) {
      const node = ordered[i];
      const deg = adjacency.get(node.node_id)?.size ?? 0;
      const folder = (node.path || '').split('/')[0] || '';
      const saved = cached.get(node.node_id);
      let x2; let y2;
      if (saved && Number.isFinite(saved.x) && Number.isFinite(saved.y)) {
        x2 = saved.x; y2 = saved.y;
      } else {
        hadNew = true;
        if (isLocal && node.node_id === focusId) {
          x2 = 0; y2 = 0;
        } else if (isLocal) {
          const angle = (neighborIdx / neighborCount) * Math.PI * 2 + 0.35;
          const dist = Math.max(1, node.hop || 1) * settings.linkDistance * 1.35;
          x2 = Math.cos(angle) * dist; y2 = Math.sin(angle) * dist;
        } else if (deg === 0) {
          const angle = (folderAngle.get(folder) ?? 0) + hash01(`${node.node_id}:iso`) * Math.PI * 2;
          const dist = spread * (1.08 + hash01(`${node.node_id}:isod`) * 0.24);
          x2 = Math.cos(angle) * dist; y2 = Math.sin(angle) * dist;
        } else {
          const frac = (i + 0.5) / total;
          const baseAngle = (folderAngle.get(folder) ?? 0) + goldenAngle * i * 0.35;
          const jitter = (hash01(`${node.node_id}:angle`) - 0.5) * 0.9;
          const dist = spread * (0.2 + 0.8 * Math.sqrt(frac)) * (0.86 + hash01(`${node.node_id}:dist`) * 0.28);
          x2 = Math.cos(baseAngle + jitter) * dist; y2 = Math.sin(baseAngle + jitter) * dist;
        }
      }
      if (isLocal && node.node_id !== focusId) neighborIdx += 1;
      graphNodes.set(node.node_id, {
        id: node.node_id, node, folder, degree: deg,
        baseR: 4,
        fixed2D: isLocal && node.node_id === focusId,
        x2, y2, vx: 0, vy: 0, sx: 0, sy: 0,
      });
    }
    refreshBaseRadii();
    ambientOrder = [...graphNodes.values()].sort((a, b) => b.degree - a.degree || a.id.localeCompare(b.id));
    return { hadNew, cached: Boolean(cached.size) };
  }

  function refreshBaseRadii() {
    const total = graphNodes.size;
    if (!total) return;
    const density = total <= 30 ? 1.22 : Math.max(0.64, Math.min(1, Math.sqrt(stageSize.width * stageSize.height / total) / 33));
    for (const item of graphNodes.values()) {
      // A large hub stands out without exaggerating tiny degree differences.
      const radius = Math.min(8.6, 2.15 + 0.94 * (Math.sqrt(Math.max(1, item.degree)) - 1));
      item.baseR = Math.min(8.6, radius * density) * settings.nodeSize / fitZoom;
    }
  }

  function layoutSignature(input, focusId) {
    let hash = 2166136261;
    const mix = value => {
      const text = String(value);
      for (let i = 0; i < text.length; i += 1) {
        hash ^= text.charCodeAt(i);
        hash = Math.imul(hash, 16777619);
      }
    };
    mix(state.scope || 'global');
    mix(focusId || '');
    // Numeric pairs address this exact ordering, including isolated vertices.
    for (const id of input.ids) { mix(id); mix('|'); }
    mix(`pairs:${input.pairs?.length ?? 0}`);
    for (const [a, b] of input.pairs ?? []) { mix(a); mix(','); mix(b); mix(';'); }
    mix(`force:${settings.linkDistance}:${settings.repelForce}:${settings.linkForce}:${settings.centerForce}`);
    return `${hash >>> 0}`;
  }

  function layoutOptionsFor(input) {
    return {
      linkDistance: settings.linkDistance,
      repelForce: settings.repelForce,
      linkForce: settings.linkForce,
      centerForce: settings.centerForce,
      communityGravity: 1.4,
      iterations: Math.min(220, Math.max(70, Math.round(70 + 22 * Math.log2(Math.max(2, input.ids.length))))),
    };
  }

  function applyLayoutResult(result, { input, signature, runner }) {
    if (destroyed) return;
    if (input.ids.length !== graphNodes.size) return;
    const positions = result.positions ?? [];
    for (let i = 0; i < input.ids.length; i += 1) {
      const item = graphNodes.get(input.ids[i]);
      if (!item) continue;
      const x = Number(positions[i * 2]);
      const y = Number(positions[i * 2 + 1]);
      item.x2 = Number.isFinite(x) ? x : 0;
      item.y2 = Number.isFinite(y) ? y : 0;
    }
    layoutMeta = {
      strategy: result.communityCount > 0 ? 'community-force-bh' : 'force-bh',
      runner,
      communities: result.communityCount ?? 0,
      components: result.componentCount ?? 0,
      isolates: result.isolateCount ?? 0,
      iterations: result.metrics?.iterations ?? 0,
      overlaps: result.metrics?.overlaps ?? 0,
      ms: Math.round(result.metrics?.durationMs ?? 0),
      edgeLengthMedian: Math.round(result.metrics?.edgeLengthMedian ?? 0),
      bounds: result.bounds ? { width: Math.round(result.bounds.width), height: Math.round(result.bounds.height) } : null,
    };
    decorateLayoutDataset();
    fitForce2D();
    cachePositions(cacheKey, graphNodes);
    cacheLayoutInfo(cacheKey, {
      signature,
      metrics: { ...layoutMeta },
      raw: {
        componentCount: result.componentCount ?? 0,
        communityCount: result.communityCount ?? 0,
        isolateCount: result.isolateCount ?? 0,
        componentSizes: result.componentSizes?.slice(0, 12) ?? [],
        communitySizes: result.communitySizes?.slice(0, 12) ?? [],
      },
    });
    applyGeometry();
    panLayer.hidden = false;
    render();
    setSettled(true);
    updateDiagnostics();
  }

  function runLayoutMainThread(payload, generation, runner = 'main-fallback') {
    try {
      const result = computeGraphLayout(payload.input, payload.options);
      if (generation !== layoutGeneration || destroyed) return;
      layoutPending = null;
      applyLayoutResult(result, { input: payload.input, signature: payload.signature, runner });
    } catch (error) {
      if (generation !== layoutGeneration || destroyed) return;
      layoutPending = null;
      layoutMeta.strategy = 'error';
      panLayer.hidden = false;
      applyGeometry();
      render();
      showMiniNotice('布局失败，显示初始位置');
      root.dataset.layoutRunner = runner;
      setSettled(true);
      console.warn('MindSpace graph layout failed', error);
    }
  }

  function requestLayoutWithInput(input, signature) {
    if (destroyed || !stage) return;
    layoutGeneration += 1;
    const generation = layoutGeneration;
    if (layoutPending) {
      stopLayoutWorker(false);
      layoutPending = null;
    }
    const options = layoutOptionsFor(input);
    layoutPending = { generation, input, signature, options };
    setSettled(false);
    root.dataset.layoutRunner = 'pending';
    if (typeof Worker === 'undefined') {
      layoutPending.runner = 'main';
      layoutPending.options = options;
      const payload = { input, options, signature };
      setTimeout(() => { if (!destroyed && generation === layoutGeneration) runLayoutMainThread(payload, generation, 'main'); }, 0);
      return;
    }
    try {
      if (!layoutWorker) {
        layoutWorker = new Worker(new URL('./graph-layout-worker.mjs', import.meta.url), { type: 'module', name: 'mindspace-graph-layout' });
        const worker = layoutWorker;
        worker.onmessage = event => {
          if (layoutWorker !== worker) return;
          const message = event?.data;
          if (!message || message.generation !== layoutGeneration || destroyed) return;
          if (message.type === 'error') {
            const failed = layoutPending;
            stopLayoutWorker(false);
            layoutPending = null;
            if (failed) runLayoutMainThread({ input: failed.input, options: failed.options, signature: failed.signature }, layoutGeneration, 'main-fallback');
            return;
          }
          if (message.type === 'result') {
            const pending = layoutPending;
            layoutPending = null;
            if (!pending) return;
            applyLayoutResult(message.result, { input: pending.input, signature: pending.signature, runner: 'worker' });
          }
        };
        worker.onerror = () => {
          if (layoutWorker !== worker || destroyed) return;
          const failed = layoutPending;
          stopLayoutWorker(false);
          layoutPending = null;
          if (failed) runLayoutMainThread({ input: failed.input, options: failed.options, signature: failed.signature }, layoutGeneration, 'main-fallback');
        };
      }
      layoutPending.runner = 'worker';
      layoutWorker.postMessage({
        type: 'layout',
        generation,
        input: { ids: input.ids, pairs: input.pairs, degree: input.degree },
        options,
      });
    } catch (error) {
      stopLayoutWorker(false);
      layoutPending = { generation, input, signature, options, runner: 'main' };
      runLayoutMainThread({ input, options, signature }, generation, 'main');
    }
  }

  function queueLayout({ reset = false, resetView = false } = {}) {
    if (destroyed || !stage) return;
    if (layoutQueueTimer) clearTimeout(layoutQueueTimer);
    layoutQueueTimer = setTimeout(() => {
      layoutQueueTimer = 0;
      if (destroyed) return;
      rebuildGraph({ resetViewState: resetView, forceLayout: true, resetLayoutPositions: reset });
    }, 110);
  }

  function requestFreshLayout({ resetView = false } = {}) {
    if (destroyed || !stage) return;
    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId || null) : null;
    POSITION_CACHE.delete(cacheKey);
    LAYOUT_INFO_CACHE.delete(cacheKey);
    const input = createLayoutInput(currentView.nodes, currentView.edges);
    const signature = layoutSignature(input, focusId);
    requestLayoutWithInput(input, signature);
  }

  function measureStage() {
    if (!stage) return;
    const rect = stage.getBoundingClientRect();
    stageSize = {
      width: Math.max(320, Math.round(rect.width || stage.clientWidth || 960)),
      height: Math.max(260, Math.round(rect.height || stage.clientHeight || 580)),
    };
    svg?.setAttribute('viewBox', `0 0 ${stageSize.width} ${stageSize.height}`);
  }

  function fitForce2D() {
    measureStage();
    if (!graphNodes.size) {
      panX = stageSize.width / 2;
      panY = stageSize.height / 2;
      forceZoom = 1;
      refreshBaseRadii();
      return;
    }
    let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
    for (const item of graphNodes.values()) {
      minX = Math.min(minX, item.x2);
      maxX = Math.max(maxX, item.x2);
      minY = Math.min(minY, item.y2);
      maxY = Math.max(maxY, item.y2);
    }
    const pad = Math.max(24, Math.min(stageSize.width, stageSize.height) * (graphNodes.size <= 250 ? 0.14 : 0.085));
    const w = Math.max(120, maxX - minX);
    const h = Math.max(120, maxY - minY);
    const maxFit = graphNodes.size <= 24 ? PLACEMENT_LIMITS.maxFitSmall : PLACEMENT_LIMITS.maxFitLarge;
    const panel = settingsPanel && !settingsPanel.hidden && !settingsPanel.querySelector('details[open]')
      ? settingsPanel : null;
    const inset = panel ? panel.offsetWidth + 30 : 0;
    const usableWidth = Math.max(120, stageSize.width - inset - pad);
    const fit = Math.min((stageSize.width - pad * 2) / w, (stageSize.height - pad * 2) / h,
      panel ? usableWidth / w : Infinity);
    forceZoom = Math.max(0.006, Math.min(maxFit, Number.isFinite(fit) ? fit : 1));
    fitZoom = forceZoom;
    panX = stageSize.width / 2 - ((minX + maxX) / 2) * forceZoom;
    panY = stageSize.height / 2 - ((minY + maxY) / 2) * forceZoom;
    if (panel) {
      // Move only as far as the upper-right controls require. Never distort world coordinates.
      const panelTopBand = panel.offsetTop + panel.offsetHeight + 18;
      let rightmost = 0;
      for (const item of graphNodes.values()) {
        if (panY + item.y2 * forceZoom < panelTopBand) rightmost = Math.max(rightmost, panX + item.x2 * forceZoom);
      }
      panX -= Math.max(0, rightmost - (stageSize.width - inset));
    }
    refreshBaseRadii();
  }

  function applyCamera(snapshot) {
    if (!snapshot) return;
    ({ panX, panY, zoom: forceZoom } = restoreCamera(stageSize, snapshot, fitZoom));
    manualCamera = true;
  }

  function zoomBy(factor, anchorX = stageSize.width / 2, anchorY = stageSize.height / 2) {
    manualCamera = true;
    const oldZoom = forceZoom;
    const nextZoom = Math.max(0.006, Math.min(4.0, fitZoom * 9, oldZoom * factor));
    const worldX = (anchorX - panX) / oldZoom;
    const worldY = (anchorY - panY) / oldZoom;
    forceZoom = nextZoom;
    panX = anchorX - worldX * nextZoom;
    panY = anchorY - worldY * nextZoom;
    renderViewOnly({ zoomChanged: true });
    root.dataset.zoom = forceZoom.toFixed(2);
  }

  function resetView() {
    manualCamera = false;
    fitForce2D();
    applyGeometry();
    render();
  }

  function renderViewOnly({ zoomChanged = false } = {}) {
    if (!svg || destroyed) return;
    updateCamera({ syncPoints: zoomChanged });
    if (zoomChanged) {
      const query = searchQuery.trim().toLowerCase();
      renderLabels({
        query,
        matched: matchSetFor(query),
        hoveredId,
        hoverNeighbors: hoveredId ? neighborsOf(hoveredId) : new Set(),
        selectedNodeId,
        selectNeighbors: selectedNodeId ? neighborsOf(selectedNodeId) : new Set(),
        focusId: state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null,
      });
    }
    root.dataset.zoom = forceZoom.toFixed(2);
  }

  // ------------------------------------------------------------------ render

  function hideContextMenu() {
    if (contextMenu) contextMenu.hidden = true;
  }

  function hideSearchResults() {
    searchSeq += 1;
    if (globalSearchDebounce) clearTimeout(globalSearchDebounce);
    globalSearchDebounce = 0;
    if (searchResults) searchResults.hidden = true;
  }

  function hideTooltip() {
    if (tooltip) tooltip.hidden = true;
  }

  function showMiniNotice(text) {
    if (!noticeToast) return;
    noticeToast.textContent = text;
    noticeToast.hidden = false;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { if (noticeToast) noticeToast.hidden = true; }, 1900);
  }

  function matchSetFor(query) {
    const matched = new Set();
    const needle = String(query ?? '').trim().toLowerCase();
    if (!needle) return matched;
    for (const node of currentView.nodes) {
      if (`${node.title || ''} ${node.path || ''}`.toLowerCase().includes(needle)) matched.add(node.node_id);
    }
    return matched;
  }

  function updateCamera({ syncPoints = true } = {}) {
    if (!camera) return;
    // The camera transform is the committed view. During an active pan the
    // HTML wrapper (panLayer) carries a compositor-only translate delta and
    // the camera transform is committed once at pointerup.
    if (panLayer && panLayer.style.transform) panLayer.style.transform = '';
    const transform = `translate(${panX.toFixed(2)} ${panY.toFixed(2)}) scale(${forceZoom.toFixed(4)})`;
    if (camera.getAttribute('transform') !== transform) camera.setAttribute('transform', transform);
    if (syncPoints) {
      for (const item of graphNodes.values()) {
        item.sx = panX + item.x2 * forceZoom;
        item.sy = panY + item.y2 * forceZoom;
      }
    }
  }

  function schedulePanRender() {
    if (panFrame || destroyed) return;
    panFrame = requestAnimationFrame(() => {
      panFrame = 0;
      if (destroyed || !panLayer || !dragState || dragState.mode !== 'pan') return;
      panLayer.style.transform = `translate(${(panX - dragState.origPanX).toFixed(2)}px, ${(panY - dragState.origPanY).toFixed(2)}px)`;
    });
  }

  function render() {
    if (!svg || !nodesLayer || destroyed) return;
    updateCamera();
    const query = searchQuery.trim().toLowerCase();
    const matched = matchSetFor(query);
    const hoverNeighbors = hoveredId ? neighborsOf(hoveredId) : new Set();
    const selectNeighbors = selectedNodeId ? neighborsOf(selectedNodeId) : new Set();
    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    renderEdges({ query, matched, hoveredId, hoverNeighbors, selectedNodeId, selectNeighbors, selectedEdgeId });
    renderNodes({ query, matched, hoveredId, hoverNeighbors, selectedNodeId, selectNeighbors, focusId });
    renderLabels({ query, matched, hoveredId, hoverNeighbors, selectedNodeId, selectNeighbors, focusId });
    renderEdgeCard();
    setSettled(!layoutPending);
    root.dataset.zoom = forceZoom.toFixed(2);
    root.dataset.totalIndexed = String(state.graph?.total_nodes ?? currentFull.nodes.length);
    root.dataset.returnedNodes = String(state.graph?.nodes?.length ?? currentFull.nodes.length);
    root.dataset.totalEdges = String(state.graph?.total_edges ?? currentFull.edges.length);
    root.dataset.sampled = state.graph?.sampled || state.graph?.truncated ? 'true' : 'false';
    root.dataset.totalComponents = String(state.graph?.total_components ?? '');
    root.dataset.returnedComponents = String(state.graph?.returned_components ?? '');
    const realRendered = currentView.nodes.filter(node => !node.stub).length;
    root.dataset.renderedNodes = String(realRendered);
    root.dataset.renderedStubs = String(currentView.nodes.length - realRendered);
    root.dataset.renderedEdges = String(currentView.edges.length);
  }

  function edgeBaseCoords(entry) {
    const edge = entry.edge;
    const from = graphNodes.get(edge.from_node_id);
    const to = graphNodes.get(edge.to_node_id);
    if (!from || !to) return null;
    const dx = to.x2 - from.x2;
    const dy = to.y2 - from.y2;
    const dist = Math.hypot(dx, dy) || 1;
    const nx = -dy / dist;
    const ny = dx / dist;
    // The normal reverses with edge direction. Keep each provenance lane distinct.
    const lane = Math.min(5, 0.72 / fitZoom);
    const offset = lane * (edge.from_node_id < edge.to_node_id ? entry.offset : -entry.offset);
    return {
      dx, dy, dist,
      x1: from.x2 + nx * offset,
      y1: from.y2 + ny * offset,
      x2: to.x2 + nx * offset,
      y2: to.y2 + ny * offset,
    };
  }

  function applyGeometry() {
    if (!svg || destroyed) return;
    const zoom = Math.max(0.006, forceZoom);
    for (const [id, entry] of nodeElements) {
      const item = graphNodes.get(id);
      if (!item) continue;
      entry.group.setAttribute('transform', `translate(${item.x2.toFixed(2)} ${item.y2.toFixed(2)})`);
      entry.circle.setAttribute('r', item.baseR.toFixed(2));
      entry.halo.setAttribute('r', (item.baseR + 4 / zoom).toFixed(2));
      entry.hit.setAttribute('r', (item.baseR + 0.6 / zoom).toFixed(2));
    }
    for (const entry of edgeElements.values()) {
      const coords = edgeBaseCoords(entry);
      if (!coords) continue;
      entry.base = coords;
      const { x1, y1, x2, y2 } = coords;
      for (const target of [entry.line, entry.hit]) {
        if (!target) continue;
        target.setAttribute('x1', x1.toFixed(2));
        target.setAttribute('y1', y1.toFixed(2));
        target.setAttribute('x2', x2.toFixed(2));
        target.setAttribute('y2', y2.toFixed(2));
      }
      entry.line.removeAttribute('marker-end');
      entry.arrowShown = false;
      entry.flags = null;
    }
  }

  function updateDraggedNodeGeometry(nodeId) {
    const item = graphNodes.get(nodeId);
    const entry = nodeElements.get(nodeId);
    if (!item || !entry) return;
    entry.group.setAttribute('transform', `translate(${item.x2.toFixed(2)} ${item.y2.toFixed(2)})`);
    for (const edgeEntry of edgeElements.values()) {
      if (edgeEntry.edge.from_node_id !== nodeId && edgeEntry.edge.to_node_id !== nodeId) continue;
      const coords = edgeBaseCoords(edgeEntry);
      if (!coords) continue;
      edgeEntry.base = coords;
      edgeEntry.arrowShown = false;
      edgeEntry.flags = null;
      for (const target of [edgeEntry.line, edgeEntry.hit]) {
        if (!target) continue;
        target.setAttribute('x1', coords.x1.toFixed(2));
        target.setAttribute('y1', coords.y1.toFixed(2));
        target.setAttribute('x2', coords.x2.toFixed(2));
        target.setAttribute('y2', coords.y2.toFixed(2));
      }
      edgeEntry.line.removeAttribute('marker-end');
    }
    updateCamera();
  }

  function renderEdges({ query, matched, hoveredId: hover, hoverNeighbors, selectedNodeId: selected, selectNeighbors, selectedEdgeId: selectedEdge }) {
    const highlightId = hover || selected;
    const hasQuery = Boolean(query);
    const baseWidth = settings.linkThickness * 0.5;
    for (const entry of edgeElements.values()) {
      const edge = entry.edge;
      const from = graphNodes.get(edge.from_node_id);
      const to = graphNodes.get(edge.to_node_id);
      if (!from || !to) continue;
      const isHoverEdge = Boolean(hover) && (edge.from_node_id === hover || edge.to_node_id === hover);
      const isSelEdge = !hover && Boolean(selected) && (edge.from_node_id === selected || edge.to_node_id === selected);
      const isPickedEdge = !hover && edge.edge_id === selectedEdge;
      const isActive = isHoverEdge || isSelEdge || isPickedEdge;
      const queryEdge = hasQuery && matched.has(edge.from_node_id) && matched.has(edge.to_node_id);
      const isDim = (highlightId && !isActive) || (hasQuery && !queryEdge && !isActive);
      const needsArrow = settings.showArrows || isPickedEdge;
      const flags = Number(isActive) | (Number(isPickedEdge) << 1) | (Number(Boolean(isDim)) << 2)
        | (Number(queryEdge) << 3) | (Number(needsArrow) << 4);
      if (entry.flags === flags && entry.width === baseWidth) continue;
      entry.flags = flags;
      entry.width = baseWidth;
      const coords = entry.base ?? edgeBaseCoords(entry);
      if (!coords) continue;
      if (needsArrow !== entry.arrowShown) {
        let { x1, y1, x2, y2 } = coords;
        if (needsArrow) {
          const padEnd = to.baseR + 2.5;
          if (coords.dist > padEnd + 6) {
            x2 -= (coords.dx / coords.dist) * padEnd;
            y2 -= (coords.dy / coords.dist) * padEnd;
          }
        }
        for (const target of [entry.line, entry.hit]) {
          if (!target) continue;
          target.setAttribute('x1', x1.toFixed(2));
          target.setAttribute('y1', y1.toFixed(2));
          target.setAttribute('x2', x2.toFixed(2));
          target.setAttribute('y2', y2.toFixed(2));
        }
        entry.arrowShown = needsArrow;
      }
      if (needsArrow) {
        const category = edgeCategory(edge);
        entry.line.setAttribute('marker-end', `url(#ms-arrow-${category === 'semantic' ? 'semantic' : category === 'source' ? 'source' : 'wikilink'})`);
      } else {
        entry.line.removeAttribute('marker-end');
      }
      entry.line.classList.toggle('active', isActive);
      entry.line.classList.toggle('selected', isPickedEdge);
      entry.line.classList.toggle('ms-dim', isDim);
      entry.line.classList.toggle('ms-gedge-match', queryEdge && !isDim);

      const semanticColor = edge.kind === 'relation' ? SEMANTIC_COLORS[edge.relation_type] : null;
      let stroke = '';
      if (semanticColor && (isPickedEdge || (queryEdge && !highlightId))) stroke = semanticColor;
      if (entry.lastStroke !== stroke) {
        if (stroke) entry.line.style.stroke = stroke;
        else entry.line.style.removeProperty('stroke');
        entry.lastStroke = stroke;
      }

      const opacity = isPickedEdge ? 1 : entry.weight * (isActive ? 0.94 : isDim ? 0.05 : queryEdge ? 0.75 : 0.27);
      const opacityText = opacity.toFixed(3);
      if (entry.lastOpacity !== opacityText) { entry.line.style.strokeOpacity = opacityText; entry.lastOpacity = opacityText; }
      const widthText = `${(isPickedEdge ? baseWidth * 2 : baseWidth).toFixed(2)}px`;
      if (entry.lastWidth !== widthText) { entry.line.style.strokeWidth = widthText; entry.lastWidth = widthText; }
    }
  }

  function renderNodes({ query, matched, hoveredId: hover, hoverNeighbors, selectedNodeId: selected, selectNeighbors, focusId }) {
    const hasQuery = Boolean(query);
    for (const [id, entry] of nodeElements) {
      const item = graphNodes.get(id);
      if (!item) continue;
      const isHover = id === hover;
      const isNeighbor = hoverNeighbors.has(id);
      const isSelected = !hover && id === selected;
      const isSelNeighbor = !hover && selectNeighbors.has(id);
      const isFocus = id === focusId;
      const isMatch = !hover && !selected && matched.has(id);
      const isDim = (hover || selected)
        ? !(isHover || isNeighbor || isSelected || isSelNeighbor)
        : hasQuery && !isMatch;
      const opacity = isDim ? 0.20 : 1;
      const opacityText = opacity.toFixed(3);
      if (entry.lastOpacity !== opacityText) { entry.group.style.opacity = opacityText; entry.lastOpacity = opacityText; }
      entry.group.classList.toggle('ms-hovered', isHover);
      entry.group.classList.toggle('ms-neighbor', isNeighbor || isSelNeighbor);
      entry.group.classList.toggle('selected', isSelected);
      entry.group.classList.toggle('ms-focus', isFocus);
      entry.group.classList.toggle('ms-match', isMatch);
      entry.group.classList.toggle('ms-dim', isDim);
      const color = resolveNodeColor(item.node);
      if (entry.lastColor !== color) {
        if (color) {
          entry.group.classList.add('ms-colored');
          entry.group.style.setProperty('--folder-color', color);
        } else {
          entry.group.classList.remove('ms-colored');
          entry.group.style.removeProperty('--folder-color');
        }
        entry.lastColor = color;
      }
    }
  }

  function renderLabels({ query = '', matched = new Set(), hoveredId: hover = null, hoverNeighbors = new Set(), selectedNodeId: selected = null, selectNeighbors = new Set(), focusId = null } = {}) {
    if (!labelsLayer) return;
    const mode = settings.showLabels || 'auto';
    if (mode === 'none') {
      for (const entry of labelElements.values()) entry.text.style.display = 'none';
      root.dataset.visibleLabels = '0';
      return;
    }
    const placedBoxes = [];
    const shown = new Map();
    const zoom = Math.max(0.006, forceZoom);
    const tryPlace = (id, opacity, emphasis, checkOverlap = true) => {
      if (shown.has(id)) return false;
      const item = graphNodes.get(id);
      if (!item) return false;
      const sx = panX + item.x2 * zoom;
      const sy = panY + item.y2 * zoom;
      if (sx < -70 || sx > stageSize.width + 70 || sy < -36 || sy > stageSize.height + 36) return false;
      const screenRadius = Math.max(2, item.baseR * zoom);
      const text = truncate(item.node.title || item.node.node_id, emphasis ? 24 : 18);
      const fontSize = 11;
      const width = estimateLabelWidth(text, fontSize);
      const lx = Math.max(width / 2 + 4, Math.min(stageSize.width - width / 2 - 4, sx));
      let ly = sy + screenRadius + 16;
      if (ly > stageSize.height - 6) ly = sy - screenRadius - 6;
      const box = { x1: lx - width * 0.5, x2: lx + width * 0.5, y1: ly - fontSize, y2: ly + 3 };
      if (checkOverlap) {
        for (const other of placedBoxes) {
          if (box.x1 < other.x2 + 6 && box.x2 > other.x1 - 6 && box.y1 < other.y2 + 3 && box.y2 > other.y1 - 3) return false;
        }
      }
      placedBoxes.push(box);
      shown.set(id, { opacity, emphasis, text, lx, ly, fontSize });
      return true;
    };

    const primary = hover || selected || focusId;
    const detail = zoom / fitZoom >= settings.textFadeThreshold;
    if (primary) tryPlace(primary, 1, true, false);
    if (query && !hover && !selected) {
      const matches = [...matched]
        .map(id => graphNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.degree - a.degree || a.id.localeCompare(b.id));
      for (const item of matches.slice(0, 10)) tryPlace(item.id, 1, true, true);
    }
    const neighborSet = hover ? hoverNeighbors : (selected ? selectNeighbors : null);
    if (neighborSet?.size && (mode === 'always' || (mode === 'auto' && detail))) {
      const neighbors = [...neighborSet]
        .map(id => graphNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.degree - a.degree || a.id.localeCompare(b.id));
      let placed = 0;
      for (const item of neighbors) {
        if (placed >= 6) break;
        if (tryPlace(item.id, 0.92, false, true)) placed += 1;
      }
    }

    const isAll = mode === 'always';
    if (isAll || (mode === 'auto' && detail && !query && !primary)) {
      const limit = isAll ? 280 : Math.min(100, 18 * zoom / fitZoom);
      const cap = Math.max(1, Math.round(Math.min(graphNodes.size, limit) * settings.labelDensity));
      for (const item of ambientOrder) {
        if (shown.size >= cap) break;
        tryPlace(item.id, 0.92, false);
      }
    }

    for (const [id, spec] of shown) {
      let entry = labelElements.get(id);
      if (!entry) {
        const text = svgNode('text', { class: 'ms-glabel', 'text-anchor': 'middle', 'data-node-id': id });
        entry = { text, currentText: '' };
        labelElements.set(id, entry);
      }
      if (!entry.attached) {
        labelsLayer.append(entry.text);
        entry.attached = true;
      }
      const wx = (spec.lx - panX) / zoom;
      const wy = (spec.ly - panY) / zoom;
      entry.text.style.display = '';
      entry.text.setAttribute('x', wx.toFixed(2));
      entry.text.setAttribute('y', wy.toFixed(2));
      entry.text.style.fontSize = `${(spec.fontSize / zoom).toFixed(3)}px`;
      entry.text.style.strokeWidth = `${((spec.emphasis ? 4 : 3) / zoom).toFixed(3)}px`;
      entry.text.style.opacity = spec.opacity.toFixed(3);
      entry.text.classList.toggle('ms-glabel-emphasis', spec.emphasis);
      if (entry.currentText !== spec.text) {
        entry.text.textContent = spec.text;
        entry.currentText = spec.text;
      }
    }
    for (const [id, entry] of labelElements) {
      if (!shown.has(id) && entry.attached) entry.text.style.display = 'none';
    }
    if (labelElements.size > 220) {
      for (const [id, entry] of labelElements) {
        if (labelElements.size <= 160) break;
        if (shown.has(id)) continue;
        entry.text.remove();
        labelElements.delete(id);
      }
    }
    root.dataset.visibleLabels = String(shown.size);
  }

  function renderElements() {
    if (!edgesLayer || !nodesLayer || !labelsLayer) return;
    edgesLayer.replaceChildren();
    labelsLayer.replaceChildren();
    nodesLayer.replaceChildren();
    nodeElements = new Map();
    labelElements = new Map();
    edgeElements = new Map();

    const nodeIds = new Set(currentView.nodes.map(node => node.node_id));
    const nodeById = new Map(currentView.nodes.map(node => [node.node_id, node]));

    // Parallel provenance edges share endpoints; offset them slightly so a
    // wikilink and an MKP relation stay independently visible and clickable.
    const pairGroups = new Map();
    const validEdges = currentView.edges.filter(edge => nodeIds.has(edge.from_node_id) && nodeIds.has(edge.to_node_id));
    for (const edge of validEdges) {
      const key = edge.from_node_id < edge.to_node_id
        ? `${edge.from_node_id}|${edge.to_node_id}`
        : `${edge.to_node_id}|${edge.from_node_id}`;
      if (!pairGroups.has(key)) pairGroups.set(key, []);
      pairGroups.get(key).push(edge);
    }
    // Preserve separate click targets and directions, but keep the combined
    // visual weight of a parallel bundle close to that of one connection.
    const lanes = new Map();
    for (const group of pairGroups.values()) {
      const weight = 1 / Math.sqrt(group.length);
      group.forEach((edge, index) => {
        lanes.set(edge.edge_id, { offset: index - (group.length - 1) / 2, weight, siblings: group });
      });
    }

    for (const edge of validEdges) {
      const category = edgeCategory(edge);
      const line = svgNode('line', {
        class: `ms-gedge ms-gedge-${category}${edge.dangling ? ' ms-gedge-dangling' : ''}`,
        'data-edge-id': edge.edge_id,
      });
      const hit = svgNode('line', {
        class: 'ms-gedge-hit',
        'data-edge-id': edge.edge_id,
      });
      edgesLayer.append(hit, line);
      edgeElements.set(edge.edge_id, { edge, line, hit, ...lanes.get(edge.edge_id) });
    }

    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    for (const node of currentView.nodes) {
      const item = graphNodes.get(node.node_id);
      if (!item) continue;
      const group = svgNode('g', {
        class: `ms-gnode${node.node_type === 'source' || node.virtual === 'source' ? ' ms-gnode-source' : ''}${node.stub ? ' ms-gnode-stub' : ''}${node.node_id === selectedNodeId ? ' selected' : ''}${node.node_id === focusId ? ' ms-focus' : ''}`,
        'data-node-id': node.node_id,
        'data-node-type': node.node_type,
        tabindex: node.node_id === (selectedNodeId ?? graphNodes.keys().next().value) ? '0' : '-1',
        role: 'button',
        'aria-label': `${node.title}（${nodeTypeLabel(node.node_type)}${item.degree ? `，${item.degree} 个连接` : ''}）`,
      });
      const hit = svgNode('circle', { class: 'ms-gnode-hit', r: (item.baseR + 9).toFixed(2) });
      const halo = svgNode('circle', { class: 'ms-gnode-halo', r: (item.baseR + 4).toFixed(2) });
      const circle = svgNode('circle', { class: 'ms-gnode-shape', r: item.baseR.toFixed(2) });
      group.append(hit, halo, circle);

      group.addEventListener('pointerenter', event => {
        if (dragState?.moved) return;
        hoveredId = node.node_id;
        fillTooltip(item);
        positionTooltip(event);
        render();
      });
      group.addEventListener('pointermove', event => {
        if (hoveredId === node.node_id) positionTooltip(event);
      });
      group.addEventListener('pointerleave', () => {
        if (hoveredId !== node.node_id) return;
        hoveredId = null;
        hideTooltip();
        render();
      });
      group.addEventListener('pointerdown', event => startNodeDrag(event, node.node_id));
      group.addEventListener('contextmenu', event => {
        event.preventDefault();
        event.stopPropagation();
        hideTooltip();
        openContextMenu(node.node_id, event.clientX, event.clientY);
      });
      group.addEventListener('dblclick', event => {
        event.preventDefault();
        event.stopPropagation();
        if (!node.stub) openNode(node.node_id);
      });
      group.addEventListener('focus', () => {
        for (const [id, entry] of nodeElements) entry.group.setAttribute('tabindex', id === node.node_id ? '0' : '-1');
      });
      group.addEventListener('keydown', event => handleNodeKey(event, node));

      nodesLayer.append(group);
      nodeElements.set(node.node_id, { node, group, circle, halo, hit, lastOpacity: '', lastColor: null });
    }
    root.dataset.mode = 'force';
    root.dataset.labels = settings.showLabels;
    root.dataset.arrows = settings.showArrows ? 'true' : 'false';
    stage?.classList.toggle('ms-graph-dense', graphNodes.size > 600);
    panLayer.hidden = Boolean(layoutPending);
    if (layoutPending) return;
    applyGeometry();
    render();
  }

  function fillTooltip(item) {
    if (!tooltip) return;
    tooltip.replaceChildren();
    tooltip.append(el('b', undefined, item.node.title || item.id));
    tooltip.append(el('span', undefined, `${nodeTypeLabel(item.node.node_type)}${item.degree ? ` · ${item.degree} 个连接` : ''}`));
    if (item.node.path) tooltip.append(el('span', 'ms-graph-tooltip-path', item.node.path));
  }

  function positionTooltip(event) {
    if (!tooltip || !hoveredId || !stage) return;
    if (!event.altKey) { hideTooltip(); return; }
    if ((contextMenu && !contextMenu.hidden)) return;
    const rect = stage.getBoundingClientRect();
    tooltip.hidden = false;
    const left = Math.max(8, Math.min(rect.width - 240, event.clientX - rect.left + 20));
    const relativeY = event.clientY - rect.top;
    const above = relativeY > 96;
    const top = Math.max(8, Math.min(rect.height - 88, above ? relativeY - 78 : relativeY + 22));
    tooltip.style.left = `${left}px`;
    tooltip.style.top = `${top}px`;
  }

  function pickEdge(event) {
    const targetId = event.target.dataset.edgeId;
    if (!targetId || !edgeElements.has(targetId)) return;
    event.stopPropagation();
    hideContextMenu();
    // Transparent hit strips overlap. Resolve the nearest segment only on
    // click, in camera coordinates, independent of SVG insertion order.
    const matrix = camera.getScreenCTM();
    if (!matrix || event.detail === 0) return selectEdge(targetId);
    const p = svg.createSVGPoint();
    p.x = event.clientX;
    p.y = event.clientY;
    const point = p.matrixTransform(matrix.inverse());
    let nearest = targetId;
    let best = Infinity;
    for (const [id, entry] of edgeElements) {
      if (!entry.base) continue;
      const { x1, y1, dx, dy, dist } = entry.base;
      const x = point.x - x1;
      const y = point.y - y1;
      const t = Math.max(0, Math.min(1, (x * dx + y * dy) / (dist * dist)));
      const distance = (x - t * dx) ** 2 + (y - t * dy) ** 2;
      if (distance < best) { best = distance; nearest = id; }
    }
    selectEdge(nearest);
  }

  function renderEdgeCard() {
    if (!edgeCard) return;
    const entry = selectedEdgeId ? edgeElements.get(selectedEdgeId) : null;
    if (!entry) { edgeCard.hidden = true; return; }
    const edge = entry.edge;
    const fromItem = graphNodes.get(edge.from_node_id);
    const toItem = graphNodes.get(edge.to_node_id);
    if (!fromItem || !toItem) { edgeCard.hidden = true; return; }
    edgeCard.replaceChildren();
    const head = el('div', 'ms-edge-card-head');
    const badgeText = edge.kind === 'relation'
      ? `MKP 关系 · ${relationTypeLabel(edge.relation_type)}`
      : edge.kind === 'source'
        ? '来源关系'
        : 'Wikilink 双向链接';
    const closeBtn = el('button', 'ms-tool-btn');
    closeBtn.type = 'button';
    closeBtn.setAttribute('aria-label', '关闭关系详情');
    closeBtn.append(iconNode('close', { size: 13 }));
    closeBtn.addEventListener('click', () => {
      selectedEdgeId = null;
      ws.clearGraphSelection();
      render();
    });
    head.append(el('span', 'ms-edge-card-badge', badgeText));
    const siblings = entry.siblings;
    if (siblings.length > 1) {
      const index = siblings.indexOf(edge);
      const next = el('button', 'ms-edge-card-node', `下一条 · ${index + 1}/${siblings.length}`);
      next.type = 'button';
      next.setAttribute('aria-label', '查看同一对节点的下一条关系');
      next.addEventListener('click', () => {
        selectEdge(siblings[(index + 1) % siblings.length].edge_id);
        edgeCard.querySelector('.ms-edge-card-head .ms-edge-card-node')?.focus();
      });
      head.append(next);
    }
    head.append(closeBtn);
    const flow = el('div', 'ms-edge-card-flow');
    const fromBtn = el('button', 'ms-edge-card-node', truncate(fromItem.node.title, 22));
    fromBtn.type = 'button';
    if (!fromItem.node.stub) fromBtn.addEventListener('click', () => openNode(edge.from_node_id));
    const arrow = el('span', 'ms-edge-card-arrow', edge.kind === 'wikilink' ? '↔' : '→');
    const toBtn = el('button', 'ms-edge-card-node', truncate(toItem.node.title, 22));
    toBtn.type = 'button';
    if (!toItem.node.stub) toBtn.addEventListener('click', () => openNode(edge.to_node_id));
    flow.append(fromBtn, arrow, toBtn);
    edgeCard.append(head, flow);
    const metaParts = [];
    if (edge.relation_id) metaParts.push(`关系 ${shortId(edge.relation_id)}`);
    if (edge.merged_relation_ids?.length > 1) metaParts.push(`合并同类型关系 ${edge.merged_relation_ids.length} 条`);
    if (edge.status) metaParts.push(`状态 ${edge.status}`);
    if (edge.sources?.length) metaParts.push(`来源 ${edge.sources.map(shortId).slice(0, 3).join('、')}${edge.sources.length > 3 ? ` 等 ${edge.sources.length} 条` : ''}`);
    if (edge.dangling) metaParts.push('未解析目标');
    if (metaParts.length) edgeCard.append(el('div', 'ms-edge-card-meta', metaParts.join(' · ')));
    edgeCard.hidden = false;
  }

  // ----------------------------------------------------------------- searching

  function renderSearchResults() {
    if (!searchResults) return;
    const query = searchQuery.trim();
    if (!query) { searchResults.hidden = true; searchResults.replaceChildren(); return; }
    searchResults.replaceChildren();
    searchResults.hidden = false;
    const stateInfo = externalSearch;
    if (stateInfo.query !== query || stateInfo.loading) {
      searchResults.append(el('div', 'ms-graph-search-state', '正在搜索全部笔记…'));
      return;
    }
    if (stateInfo.error) {
      searchResults.append(el('div', 'ms-graph-search-state ms-error-line', stateInfo.error));
      return;
    }
    const items = stateInfo.items ?? [];
    if (!items.length) {
      searchResults.append(el('div', 'ms-graph-search-state', '没有匹配的笔记。'));
      return;
    }
    const visibleCount = items.filter(item => graphNodes.has(item.node_id)).length;
    const count = stateInfo.truncated ? `仅显示前 ${items.length} 条，请细化搜索` : `命中 ${items.length} 条`;
    searchResults.append(el('div', 'ms-graph-search-caption', `${count} · 当前图谱可见 ${visibleCount} 条`));
    for (const hit of items) {
      const visible = graphNodes.has(hit.node_id);
      const row = el('button', 'ms-graph-search-row');
      row.type = 'button';
      row.dataset.nodeId = hit.node_id;
      row.append(
        el('span', 'ms-graph-search-title', hit.title || hit.path || shortId(hit.node_id)),
        el('span', 'ms-graph-search-path', hit.path || ''),
        el('span', `ms-graph-search-badge${visible ? '' : ' is-hidden'}`, visible ? '当前图谱' : '不在有界视图'),
      );
      row.addEventListener('click', () => activateSearchHit(hit));
      searchResults.append(row);
    }
  }

  function activateSearchHit(hit) {
    if (!hit?.node_id) return;
    hideSearchResults();
    if (graphNodes.has(hit.node_id)) {
      selectNode(hit.node_id);
      focusNodeInView(hit.node_id);
    } else if (ws.openLocalGraph) {
      ws.openLocalGraph(hit.node_id);
    } else {
      showMiniNotice('该节点不在当前有界图谱视图中');
    }
  }

  function runGlobalSearch(query) {
    const trimmed = query.trim();
    if (!trimmed) {
      externalSearch = { query: '', loading: false, error: null, items: [] };
      renderSearchResults();
      return;
    }
    const seq = ++searchSeq;
    externalSearch = { query: trimmed, loading: true, error: null, items: [] };
    renderSearchResults();
    if (typeof ws.searchGraphNodes !== 'function') {
      externalSearch = { query: trimmed, loading: false, error: null, items: [] };
      renderSearchResults();
      return;
    }
    ws.searchGraphNodes(trimmed, 30).then(result => {
      if (destroyed || seq !== searchSeq || searchQuery.trim() !== trimmed) return;
      externalSearch = {
        query: trimmed,
        loading: false,
        error: result?.error || null,
        truncated: Boolean(result?.truncated),
        items: Array.isArray(result?.items) ? result.items : [],
      };
      renderSearchResults();
    }).catch(error => {
      if (destroyed || seq !== searchSeq || searchQuery.trim() !== trimmed) return;
      externalSearch = { query: trimmed, loading: false, error: error?.message || '搜索失败', items: [] };
      renderSearchResults();
    });
  }

  function focusNodeInView(nodeId) {
    const item = graphNodes.get(nodeId);
    if (!item) return;
    manualCamera = true;
    forceZoom = Math.max(forceZoom, Math.min(1.4, fitZoom * 2.5));
    panX = stageSize.width / 2 - item.x2 * forceZoom;
    panY = stageSize.height / 2 - item.y2 * forceZoom;
    render();
  }

  // ---------------------------------------------------------------- selection

  function selectNode(nodeId) {
    selectedNodeId = nodeId;
    selectedEdgeId = null;
    if (ws.selectGraphNode) ws.selectGraphNode(nodeId);
    render();
  }

  function selectEdge(edgeId) {
    selectedEdgeId = edgeId;
    selectedNodeId = null;
    if (ws.selectGraphEdge) ws.selectGraphEdge(edgeId);
    render();
  }

  function clearSelection() {
    selectedNodeId = null;
    selectedEdgeId = null;
    if (ws.clearGraphSelection) ws.clearGraphSelection();
    render();
  }

  function openNode(nodeId) {
    if (!nodeId || !ws.openGraphNode) return;
    ws.openGraphNode(nodeId);
  }

  // ------------------------------------------------------------------- overlays

  function openContextMenu(nodeId, clientX, clientY) {
    if (!contextMenu || !stage) return;
    const item = graphNodes.get(nodeId);
    if (!item) return;
    contextMenu.replaceChildren();
    const addAction = (label, handler) => {
      const btn = el('button', 'ms-graph-ctx-item', label);
      btn.type = 'button';
      btn.addEventListener('click', () => { hideContextMenu(); handler(); });
      contextMenu.append(btn);
    };
    const source = item.node.virtual === 'source' || nodeId.startsWith('source:');
    if (!item.node.stub) addAction(source ? '打开来源资料' : '打开笔记', () => openNode(nodeId));
    if (!source && !item.node.stub) addAction('查看局部关系', () => ws.openLocalGraph(nodeId));
    addAction('聚焦此节点', () => { selectNode(nodeId); focusNodeInView(nodeId); });
    if (!source && !item.node.stub) addAction('复制双链', async () => {
      const linkText = noteWikilink(item.node);
      if (!linkText) { showMiniNotice('此路径无法表示为双链'); return; }
      const copied = await ws.copyToClipboard(linkText);
      if (!destroyed) showMiniNotice(copied ? '已复制 ' + linkText : '无法复制双链，请重试');
    });
    const rect = stage.getBoundingClientRect();
    const left = Math.max(8, Math.min(rect.width - 178, clientX - rect.left));
    const top = Math.max(8, Math.min(rect.height - 156, clientY - rect.top));
    contextMenu.style.left = `${left}px`;
    contextMenu.style.top = `${top}px`;
    contextMenu.hidden = false;
  }

  function handleNodeKey(event, node) {
    const key = event.key;
    if (key === ' ' || key === 'Spacebar') {
      event.preventDefault();
      event.stopPropagation();
      selectNode(node.node_id);
      return;
    }
    if (key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      selectNode(node.node_id);
      if (!node.stub) openNode(node.node_id);
      return;
    }
    if (key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      hideContextMenu();
      clearSelection();
      return;
    }
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key)) return;
    event.preventDefault();
    const current = graphNodes.get(node.node_id);
    if (!current) return;
    const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[key];
    const neighborIds = [...neighborsOf(node.node_id)];
    const candidateIds = neighborIds.length ? neighborIds : currentView.nodes.map(item => item.node_id).filter(id => id !== node.node_id);
    const candidates = candidateIds.map(id => ({ id, item: graphNodes.get(id) })).filter(entry => entry.item);
    if (!candidates.length) return;
    candidates.sort((left, right) => {
      const score = entry => {
        const dx = entry.item.x2 - current.x2;
        const dy = entry.item.y2 - current.y2;
        const along = dx * dir[0] + dy * dir[1];
        const cross = Math.abs(dx * dir[1] - dy * dir[0]);
        return along > 0 ? cross : 1e6 + cross - along;
      };
      return score(left) - score(right);
    });
    const next = nodeElements.get(candidates[0].id);
    if (next) {
      for (const [id, entry] of nodeElements) entry.group.setAttribute('tabindex', id === next.node.node_id ? '0' : '-1');
      next.group.focus();
      selectNode(next.node.node_id);
    }
  }

  // ------------------------------------------------------------------ settings

  function renderLegend() {
    if (!legendHost) return;
    legendHost.replaceChildren();
    for (const grp of settings.colorGroups) {
      if (!grp.query.trim()) continue;
      const item = el('span', 'ms-graph-legend-item');
      const dot = el('i', 'ms-graph-legend-dot');
      dot.style.background = grp.color;
      item.append(dot, el('span', undefined, grp.name || grp.query));
      legendHost.append(item);
    }
    if (!settings.colorByFolder) return;
    const folders = [...new Set(currentView.nodes.map(node => (node.path || '').split('/')[0]).filter(Boolean))].sort();
    for (const folder of folders.slice(0, 12)) {
      const color = folderColor(folder);
      if (!color) continue;
      const item = el('span', 'ms-graph-legend-item');
      const dot = el('i', 'ms-graph-legend-dot');
      dot.style.background = color;
      item.append(dot, el('span', undefined, folder));
      legendHost.append(item);
    }
  }

  function buildSettingsPanel() {
    const panel = el('aside', 'ms-graph-settings');
    panel.hidden = true;
    panel.setAttribute('aria-label', '图谱设置');
    const head = el('div', 'ms-graph-settings-head');
    const close = el('button', 'ms-tool-btn');
    close.type = 'button';
    close.setAttribute('aria-label', '关闭图谱设置');
    close.append(iconNode('close', { size: 14 }));
    close.addEventListener('click', () => {
      panel.hidden = true;
      settingsButton?.setAttribute('aria-expanded', 'false');
    });
    head.append(close);
    panel.append(head);

    const section = (title, open = false) => {
      const box = el('details', 'ms-graph-settings-section');
      box.open = open;
      box.append(el('summary', 'ms-graph-settings-summary', title));
      panel.append(box);
      return box;
    };

    // 1. Filters.
    const filtersSec = section('筛选');
    const catField = el('label', 'ms-graph-field');
    catField.append(el('span', undefined, '关系类别'));
    const catSelect = el('select', 'ms-select ms-select-small');
    catSelect.setAttribute('aria-label', '关系类型过滤');
    for (const [id, label] of [['all', '全部关系'], ['semantic', '仅 MKP 语义关系'], ['wikilink', '仅双向链接'], ['source', '仅来源关系']]) {
      const opt = el('option', undefined, label);
      opt.value = id;
      if (state.filters?.category === id) opt.selected = true;
      catSelect.append(opt);
    }
    catSelect.addEventListener('change', () => {
      ws.setGraphFilter({ category: catSelect.value });
      const relationSelect = filtersSec.querySelector('select[aria-label="语义关系类型"]');
      if (relationSelect) {
        relationSelect.disabled = !['all', 'semantic'].includes(catSelect.value);
        relationSelect.value = state.filters.relationType;
      }
      rebuildGraph({ resetViewState: false });
    });
    catField.append(catSelect);
    filtersSec.append(catField);

    const relationTypes = uniqueRelationTypes(currentFull.edges);
    if (relationTypes.length) {
      const relField = el('label', 'ms-graph-field');
      relField.append(el('span', undefined, '语义细分'));
      const relSelect = el('select', 'ms-select ms-select-small');
      relSelect.setAttribute('aria-label', '语义关系类型');
      const allOpt = el('option', undefined, '全部语义类型');
      allOpt.value = 'all';
      relSelect.append(allOpt);
      for (const type of relationTypes) {
        const opt = el('option', undefined, relationTypeLabel(type));
        opt.value = type;
        if (state.filters?.relationType === type) opt.selected = true;
        relSelect.append(opt);
      }
      relSelect.disabled = state.filters?.category !== 'all' && state.filters?.category !== 'semantic';
      relSelect.addEventListener('change', () => {
        ws.setGraphFilter({ relationType: relSelect.value });
        catSelect.value = state.filters.category;
        rebuildGraph({ resetViewState: false });
      });
      relField.append(relSelect);
      filtersSec.append(relField);
    }

    const nodeTypes = uniqueNodeTypes(currentFull.nodes);
    if (nodeTypes.length > 1) {
      const ntField = el('label', 'ms-graph-field');
      ntField.append(el('span', undefined, '节点类型'));
      const ntSelect = el('select', 'ms-select ms-select-small');
      ntSelect.setAttribute('aria-label', '节点类型过滤');
      const allOpt = el('option', undefined, '全部类型');
      allOpt.value = 'all';
      ntSelect.append(allOpt);
      for (const type of nodeTypes) {
        const opt = el('option', undefined, nodeTypeLabel(type));
        opt.value = type;
        if (state.filters?.nodeType === type) opt.selected = true;
        ntSelect.append(opt);
      }
      ntSelect.addEventListener('change', () => {
        ws.setGraphFilter({ nodeType: ntSelect.value });
        rebuildGraph({ resetViewState: false });
      });
      ntField.append(ntSelect);
      filtersSec.append(ntField);
    }

    for (const [kind, label] of [['relation', '显示语义关系'], ['wikilink', '显示双向链接'], ['source', '显示来源关系']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox';
      input.checked = !settings.hiddenKinds.includes(kind);
      input.addEventListener('change', () => {
        const hidden = new Set(settings.hiddenKinds);
        if (input.checked) hidden.delete(kind); else hidden.add(kind);
        settings.hiddenKinds = [...hidden];
        storeSettings(settings);
        rebuildGraph({ resetViewState: false });
      });
      row.append(input, el('span', undefined, label));
      filtersSec.append(row);
    }
    for (const [key, label] of [['showOrphans', '显示孤立节点'], ['showDangling', '显示未解析链接']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox';
      input.checked = Boolean(settings[key]);
      input.addEventListener('change', () => {
        settings[key] = input.checked;
        storeSettings(settings);
        rebuildGraph({ resetViewState: false });
      });
      row.append(input, el('span', undefined, label));
      filtersSec.append(row);
    }

    // 2. Color groups.
    const colorSection = section('颜色组');
    const colorRow = el('label', 'ms-graph-check');
    const colorToggle = el('input');
    colorToggle.type = 'checkbox';
    colorToggle.checked = settings.colorByFolder;
    colorToggle.addEventListener('change', () => {
      settings.colorByFolder = colorToggle.checked;
      storeSettings(settings);
      renderLegend();
      render();
    });
    colorRow.append(colorToggle, el('span', undefined, '按目录自动着色'));
    colorSection.append(colorRow);

    const groupsList = el('div', 'ms-graph-groups-list');
    const renderGroupsEditor = () => {
      groupsList.replaceChildren();
      for (const grp of settings.colorGroups) {
        const row = el('div', 'ms-graph-group-row');
        const swatch = el('input', 'ms-graph-color-input');
        swatch.type = 'color';
        swatch.value = grp.color;
        swatch.title = '选择分组颜色';
        swatch.addEventListener('input', () => { grp.color = swatch.value; storeSettings(settings); renderLegend(); render(); });
        const typeSel = el('select', 'ms-select ms-select-xs');
        for (const [value, label] of [['path', '目录'], ['title', '标题'], ['type', '类型']]) {
          const opt = el('option', undefined, label);
          opt.value = value;
          if (grp.matchType === value) opt.selected = true;
          typeSel.append(opt);
        }
        typeSel.addEventListener('change', () => { grp.matchType = typeSel.value; storeSettings(settings); renderLegend(); render(); });
        const queryInput = el('input', 'ms-input ms-input-xs');
        queryInput.type = 'text';
        queryInput.value = grp.query;
        queryInput.placeholder = '匹配关键词';
        queryInput.addEventListener('input', () => { grp.query = queryInput.value; storeSettings(settings); renderLegend(); render(); });
        const delBtn = el('button', 'ms-tool-btn');
        delBtn.type = 'button';
        delBtn.title = '删除分组';
        delBtn.append(iconNode('close', { size: 12 }));
        delBtn.addEventListener('click', () => {
          settings.colorGroups = settings.colorGroups.filter(item => item.id !== grp.id);
          storeSettings(settings);
          renderGroupsEditor();
          renderLegend();
          render();
        });
        row.append(swatch, typeSel, queryInput, delBtn);
        groupsList.append(row);
      }
    };
    renderGroupsEditor();
    const addGrpBtn = el('button', 'button ghost small ms-graph-add-group', '+ 添加自定义颜色分组');
    addGrpBtn.type = 'button';
    addGrpBtn.addEventListener('click', () => {
      if (settings.colorGroups.length >= 12) return;
      settings.colorGroups.push({
        id: `grp_${Date.now()}`,
        name: '',
        matchType: 'path',
        query: '',
        color: GROUP_SWATCHES[settings.colorGroups.length % GROUP_SWATCHES.length],
      });
      storeSettings(settings);
      renderGroupsEditor();
    });
    legendHost = el('div', 'ms-graph-legend');
    colorSection.append(groupsList, addGrpBtn, legendHost);

    // 3. Display.
    const displaySec = section('外观');
    const labelField = el('label', 'ms-graph-field');
    labelField.append(el('span', undefined, '标题显示'));
    const labelSelect = el('select', 'ms-select ms-select-small');
    labelSelect.setAttribute('aria-label', '标题显示模式');
    for (const [value, label] of [
      ['auto', '缩放后显示（推荐）'],
      ['hover', '仅悬停 / 选中'],
      ['always', '全部显示'],
      ['none', '隐藏标题'],
    ]) {
      const opt = el('option', undefined, label);
      opt.value = value;
      if (settings.showLabels === value) opt.selected = true;
      labelSelect.append(opt);
    }
    labelSelect.addEventListener('change', () => {
      settings.showLabels = labelSelect.value;
      root.dataset.labels = settings.showLabels;
      storeSettings(settings);
      render();
    });
    labelField.append(labelSelect);
    displaySec.append(labelField);

    const arrowRow = el('label', 'ms-graph-check');
    const arrowInput = el('input');
    arrowInput.type = 'checkbox';
    arrowInput.checked = Boolean(settings.showArrows);
    arrowInput.addEventListener('change', () => {
      settings.showArrows = arrowInput.checked;
      root.dataset.arrows = settings.showArrows ? 'true' : 'false';
      storeSettings(settings);
      render();
    });
    arrowRow.append(arrowInput, el('span', undefined, '显示关系方向箭头'));
    displaySec.append(arrowRow);

    const addSlider = (parent, key, label, min, max, step, format, onUpdate) => {
      const field = el('label', 'ms-graph-field ms-graph-range');
      const output = el('output', undefined, format(settings[key]));
      const input = el('input');
      input.type = 'range';
      input.min = String(min);
      input.max = String(max);
      input.step = String(step);
      input.value = String(settings[key]);
      input.setAttribute('aria-label', label);
      input.addEventListener('input', () => {
        settings[key] = clampNumber(input.value, defaultGraphSettings()[key], min, max);
        output.textContent = format(settings[key]);
        storeSettings(settings);
        onUpdate();
      });
      input.addEventListener('change', () => {
        // Re-normalize after the drag ends so persisted values stay in range.
        settings[key] = clampNumber(settings[key], defaultGraphSettings()[key], min, max);
        input.value = String(settings[key]);
      });
      field.append(el('span', undefined, label), input, output);
      parent.append(field);
    };

    addSlider(displaySec, 'nodeSize', '节点大小', 0.6, 2.0, 0.05, value => `${Math.round(value * 100)}%`, () => {
      refreshBaseRadii();
      applyGeometry();
      render();
    });
    addSlider(displaySec, 'linkThickness', '连线粗细', 0.4, 2.5, 0.1, value => value.toFixed(1), () => render());
    addSlider(displaySec, 'textFadeThreshold', '文字淡化阈值', 0.8, 2.4, 0.05, value => value.toFixed(2), () => render());
    addSlider(displaySec, 'labelDensity', '标题疏密度', 0.4, 2.0, 0.1, value => `${Math.round(value * 100)}%`, () => render());

    // 4. Forces and layout.
    const forcesSec = section('力度');
    addSlider(forcesSec, 'centerForce', '中心力', 0.004, 0.12, 0.004, value => value.toFixed(3), () => queueLayout());
    addSlider(forcesSec, 'repelForce', '斥力', 120, 1200, 20, value => String(Math.round(value)), () => queueLayout());
    addSlider(forcesSec, 'linkForce', '连接力', 0.02, 0.24, 0.01, value => value.toFixed(2), () => queueLayout());
    addSlider(forcesSec, 'linkDistance', '连线距离', 40, 220, 5, value => String(Math.round(value)), () => queueLayout());

    const reduceRow = el('label', 'ms-graph-check');
    const reduceToggle = el('input');
    reduceToggle.type = 'checkbox';
    reduceToggle.checked = reducedMotion();
    reduceToggle.addEventListener('change', () => {
      settings.reduceMotion = reduceToggle.checked;
      storeSettings(settings);
    });
    reduceRow.append(reduceToggle, el('span', undefined, '减少动效'));
    forcesSec.append(reduceRow);

    const actions = el('div', 'ms-graph-settings-actions');
    const resetViewBtn = el('button', 'button secondary small', '重置视角');
    resetViewBtn.type = 'button';
    resetViewBtn.addEventListener('click', () => resetView());
    const relayoutBtn = el('button', 'button ghost small', '重新布局');
    relayoutBtn.type = 'button';
    relayoutBtn.addEventListener('click', () => {
      requestFreshLayout({ resetView: true });
    });
    const resetDefaultBtn = el('button', 'button ghost small', '恢复默认');
    resetDefaultBtn.type = 'button';
    resetDefaultBtn.addEventListener('click', () => {
      if (ws.setGraphFilter) ws.setGraphFilter({ category: 'all', relationType: 'all', nodeType: 'all' });
      Object.assign(settings, defaultGraphSettings());
      storeSettings(settings);
      POSITION_CACHE.delete(cacheKey);
      LAYOUT_INFO_CACHE.delete(cacheKey);
      paintRoot();
    });
    const reset = el('button', 'ms-tool-btn');
    reset.type = 'button';
    reset.title = '恢复默认设置';
    reset.setAttribute('aria-label', reset.title);
    reset.append(iconNode('refresh', { size: 15 }));
    reset.addEventListener('click', () => resetDefaultBtn.click());
    head.prepend(reset);
    const diagSec = el('details', 'ms-graph-diagnostic-details');
    diagSec.append(el('summary', 'ms-graph-settings-summary', '数据与布局'));
    diagSec.addEventListener('toggle', () => { if (diagSec.open) updateDiagnostics(); });
    const diagHost = el('div', 'ms-graph-diagnostics');
    diagHost.setAttribute('aria-label', '图谱数据与布局诊断');
    diagSec.append(diagHost);
    actions.append(resetViewBtn, relayoutBtn, resetDefaultBtn);
    panel.append(actions, diagSec);
    return panel;
  }

  // ----------------------------------------------------------------- lifecycle

  function rebuildGraph({ resetViewState = false, forceLayout = false, resetLayoutPositions = false } = {}) {
    if (destroyed || !stage) return;
    hideContextMenu();
    // A cached or empty view must also invalidate an in-flight layout.
    if (layoutPending) {
      layoutGeneration += 1;
      stopLayoutWorker(true);
    }
    hoveredId = null;
    hideTooltip();
    const data = fullGraphData();
    currentFull = data.full;
    const focusId = state.scope === 'local' ? (data.focusId || state.focusId || state.selectedNodeId || null) : null;
    const baseView = filterGraph(currentFull, {
      category: state.filters?.category ?? 'all',
      relationType: state.filters?.relationType ?? 'all',
      nodeType: state.filters?.nodeType ?? 'all',
      focusId,
      local: state.scope === 'local',
      includeDangling: settings.showDangling,
    });
    currentView = applyLocalSettingsFilter(baseView);
    visibleEdges = currentView.edges;

    const visibleIds = new Set(currentView.nodes.map(node => node.node_id));
    if (selectedNodeId && !visibleIds.has(selectedNodeId)) selectedNodeId = null;
    if (selectedEdgeId && !currentView.edges.some(edge => edge.edge_id === selectedEdgeId)) selectedEdgeId = null;

    const spaceKey = ws.state.spaceId ?? ws.spaceField?.()?.space_id ?? '';
    const nextCacheKey = `${spaceKey}|${state.scope || 'global'}|${focusId || ''}|${state.scope === 'local' ? settings.localDepth : ''}`;
    if (cacheKey !== nextCacheKey) cacheKey = nextCacheKey;
    measureStage();
    if (resetLayoutPositions) {
      POSITION_CACHE.delete(cacheKey);
      LAYOUT_INFO_CACHE.delete(cacheKey);
    }
    seedNodes(focusId, { resetLayout: false });
    const input = createLayoutInput(currentView.nodes, currentView.edges);
    const signature = layoutSignature(input, focusId);
    const cachedInfo = forceLayout ? null : LAYOUT_INFO_CACHE.get(cacheKey);
    const cached = cachedInfo?.signature === signature && POSITION_CACHE.has(cacheKey);
    if (!currentView.nodes.length) {
      layoutMeta = { strategy: 'empty', runner: 'none', communities: 0, components: 0, isolates: 0, iterations: 0, overlaps: 0, ms: 0 };
      decorateLayoutDataset();
    } else if (cached) {
      layoutMeta = { ...cachedInfo.metrics, runner: 'cache' };
      decorateLayoutDataset();
    } else {
      // Overlap SVG construction with the layout. Never paint the temporary seed cloud.
      requestLayoutWithInput(input, signature);
    }
    const restore = !resetViewState && !activeSignature && savedView?.signature === signature;
    activeSignature = signature;
    manualCamera = false;
    fitForce2D();
    if (cached && restore) applyCamera(savedView.camera);
    renderElements();
    renderLegend();
    updateStatsLine();
    updateEmptyState();
    updateDiagnostics();
  }

  function updateEmptyState() {
    if (!stage) return;
    let empty = stage.querySelector('.ms-graph-empty');
    if (!empty) {
      empty = el('div', 'ms-graph-empty');
      stage.append(empty);
    }
    empty.hidden = currentView.nodes.length > 0;
    empty.replaceChildren();
    if (!currentView.nodes.length) {
      empty.append(el('span', undefined, state.scope === 'local'
        ? '当前节点还没有可显示的局部关系。'
        : '当前筛选条件下没有节点。'));
    }
  }

  function updateStatsLine() {
    const stats = root.querySelector('.ms-graph-stats');
    if (!stats) return;
    const base = state.graph ?? {};
    const returned = base.nodes?.length ?? currentView.nodes.length;
    const totalIndexed = Number(base.total_nodes ?? returned);
    const realRendered = currentView.nodes.filter(node => !node.stub).length;
    const edgesRendered = currentView.edges.length;
    const dedupNote = currentView.dedupedCount > 0 ? ` · 合并重复 ${currentView.dedupedCount} 条` : '';
    if (state.scope === 'local') {
      const focusId = state.focusId || state.selectedNodeId || ws.state.lastNoteId || null;
      stats.textContent = focusId
        ? `局部图谱（${settings.localDepth} 层） · ${formatCount(currentView.nodes.length)} 个节点 · ${formatCount(edgesRendered)} 条边${dedupNote}`
        : '局部图谱 · 请先选择一个节点';
      const links = state.details?.get(focusId)?.links;
      if (!links) stats.textContent += ' · 链接索引不可用，关系可能不完整';
      else if (linksOffset(links) != null) stats.textContent += ' · 部分关联';
      if (settings.localDepth > 1 && (base.sampled || base.truncated)) stats.textContent += ' · 多层关系抽样';
      stats.title = stats.textContent;
      return;
    }
    const sampled = Boolean(base.sampled) || Boolean(base.truncated) || returned < totalIndexed;
    const filtered = realRendered < returned || edgesRendered + (currentView.dedupedCount || 0) < (base.edges?.length ?? 0);
    const shown = formatCount(realRendered);
    const denominator = formatCount(sampled || filtered ? totalIndexed : returned);
    const sampledNote = sampled
      ? base.sampling_strategy === 'edge_capped' ? ' · 关系抽样' : ' · 代表性抽样'
      : '';
    const filterNote = filtered ? ' · 当前筛选' : '';
    stats.textContent = `显示 ${shown} / ${denominator} 个节点 · ${formatCount(edgesRendered)} 条边${sampledNote}${filterNote}`;
    const detail = [
      `已索引 ${formatCount(totalIndexed)} 个节点`,
      `已返回 ${formatCount(returned)} 个节点`,
      `当前渲染 ${formatCount(realRendered)} 个节点 / ${formatCount(edgesRendered)} 条边`,
      `总关系 ${formatCount(Number(base.total_edges ?? edgesRendered))} 条`,
      `抽样策略 ${base.sampling_strategy || 'full'}`,
      `连通分量 ${formatCount(base.returned_components ?? '')} / ${formatCount(base.total_components ?? '')}`,
      `合并重复 ${formatCount(currentView.dedupedCount || 0)} 条`,
      '详细诊断见设置面板「数据与布局」',
    ].join(' · ');
    stats.title = detail;
  }

  function updateDiagnostics() {
    if (!root || destroyed) return;
    const hostNode = root.querySelector('.ms-graph-diagnostics');
    if (!hostNode) return;
    const base = state.graph ?? {};
    const rows = [
      ['索引节点', formatCount(Number(base.total_nodes ?? 0))],
      ['查询匹配', formatCount(Number(base.total_nodes ?? 0))],
      ['查询返回', formatCount(Number(base.nodes?.length ?? 0))],
      ['当前渲染', `${formatCount(currentView.nodes.filter(node => !node.stub).length)} / ${formatCount(currentView.edges.length)} 边`],
      ['合并重复关系', formatCount(currentView.dedupedCount ?? 0)],
      ['全图关系', formatCount(Number(base.total_edges ?? 0))],
      ['抽样策略', base.sampling_strategy || 'full'],
      ['连通分量', `${base.returned_components ?? '—'} / ${base.total_components ?? '—'}`],
      ['布局社区', String(layoutMeta.communities ?? 0)],
      ['布局耗时', `${layoutMeta.ms ?? 0} ms`],
      ['布局线程', layoutMeta.runner || 'pending'],
      ['布局迭代', String(layoutMeta.iterations ?? 0)],
      ['重叠对', String(layoutMeta.overlaps ?? 0)],
      ['可见标签', root.dataset.visibleLabels ?? '0'],
    ];
    hostNode.replaceChildren();
    for (const [label, value] of rows) {
      const row = el('div', 'ms-graph-diag-row');
      row.append(el('span', undefined, label), el('b', undefined, value));
      hostNode.append(row);
    }
  }

  function startNodeDrag(event, nodeId) {
    if (event.button !== 0 || containsToolbarRect(event.target)) return;
    event.stopPropagation();
    hideContextMenu();
    hideSearchResults();
    const item = graphNodes.get(nodeId);
    if (!item) return;
    dragState = {
      pointerId: event.pointerId,
      nodeId,
      mode: 'node',
      origin: { x2: item.x2, y2: item.y2, fixed2D: item.fixed2D },
      startX: event.clientX,
      startY: event.clientY,
      lastX: event.clientX,
      lastY: event.clientY,
      origPanX: panX,
      origPanY: panY,
      moved: false,
    };
    stage.classList.add('ms-dragging');
    try { svg.setPointerCapture?.(event.pointerId); } catch { /* optional */ }
    try { event.currentTarget?.focus?.(); } catch { /* optional */ }
  }

  function containsToolbarRect(target) {
    return Boolean(target?.closest?.('.ms-graph-zoom, .ms-graph-settings, .ms-graph-toolbar, .ms-graph-help-menu, .ms-graph-context-menu, .ms-graph-edge-card, .ms-graph-search-results'));
  }

  function paintRoot() {
    if (destroyed) return;
    destroyStage();
    root.replaceChildren();
    root.dataset.mode = 'force';
    root.dataset.labels = settings.showLabels;
    root.dataset.arrows = settings.showArrows ? 'true' : 'false';
    stage = null;
    svg = null;
    camera = null;
    panLayer = null;
    edgesLayer = null;
    nodesLayer = null;
    labelsLayer = null;
    tooltip = null;
    contextMenu = null;
    edgeCard = null;
    noticeToast = null;
    settingsPanel = null;
    settingsButton = null;
    legendHost = null;
    searchWrap = null;
    searchInput = null;
    searchResults = null;

    if (ws.statusReadable && !ws.statusReadable() && ws.state.status) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, '当前后端不提供知识图谱'), el('p', undefined, '启用 MindSpace 后可查看当前 Space 的全局与局部知识关系。'));
      const go = el('button', 'button secondary small', '备份与切换');
      go.type = 'button';
      go.addEventListener('click', () => ws.openMaintenance('maintenance'));
      box.append(go);
      root.append(box);
      return;
    }
    if (state.loading && !state.graph) {
      root.append(el('div', 'ms-state ms-loading', '正在读取知识图谱…'));
      return;
    }
    if (state.error) {
      const copy = localizeRuntimeError(state.error, { context: 'graph' });
      const box = el('div', 'ms-state ms-error');
      box.append(el('strong', undefined, '知识图谱不可用'), el('p', undefined, copy.message));
      appendTechnicalDetail(box, copy.detail);
      const retry = el('button', 'button secondary small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => ws.reloadGraph());
      box.append(retry);
      root.append(box);
      return;
    }
    const initialData = fullGraphData();
    currentFull = initialData.full;
    if (state.scope === 'local') {
      const focusId = initialData.focusId;
      const globalBtn = el('button', 'button secondary small', '查看全局图谱');
      globalBtn.type = 'button';
      globalBtn.addEventListener('click', () => ws.setGraphScope('global'));
      if (!focusId || focusId.startsWith('source:')) {
        const empty = el('div', 'ms-state');
        empty.append(el('p', undefined, '选择一篇笔记查看局部关系'));
        empty.append(globalBtn);
        root.append(empty);
        return;
      }
      const info = ws.graphDetailInfo ? ws.graphDetailInfo(focusId) : { detail: state.details?.get?.(focusId) ?? null, error: null, loading: false };
      if (!info.detail && info.error) {
        const copy = localizeRuntimeError(info.error, { context: 'graph' });
        const box = el('div', 'ms-state ms-error');
        box.append(el('strong', undefined, '无法读取当前知识'), el('p', undefined, copy.message));
        appendTechnicalDetail(box, copy.detail);
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => ws.reloadGraphDetail(focusId));
        box.append(retry, globalBtn);
        root.append(box);
        return;
      }
      if (!info.detail && !state.loading) {
        if (!info.loading && ws.ensureGraphDetail) ws.ensureGraphDetail(focusId);
        root.append(el('div', 'ms-state ms-loading', '正在读取当前知识的关系与来源…'));
        return;
      }
    }

    const toolbar = el('div', 'ms-graph-toolbar');
    const scope = el('div', 'ms-segmented');
    scope.setAttribute('role', 'tablist');
    scope.setAttribute('aria-label', '图谱范围');
    for (const [id, label] of [['global', '全局'], ['local', '局部']]) {
      const button = el('button', state.scope === id ? 'active' : '', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.scope === id));
      button.dataset.tab = id;
      button.addEventListener('click', () => { if (state.scope !== id) ws.setGraphScope(id); });
      scope.append(button);
    }
    wireTabs(scope);
    toolbar.append(scope);

    if (state.scope === 'local') {
      const depthSeg = el('div', 'ms-segmented ms-graph-depth');
      depthSeg.setAttribute('role', 'tablist');
      depthSeg.setAttribute('aria-label', '局部关系深度');
      for (const depth of [1, 2, 3]) {
        const btn = el('button', settings.localDepth === depth ? 'active' : '', `${depth} 层`);
        btn.type = 'button';
        btn.setAttribute('role', 'tab');
        btn.setAttribute('aria-selected', String(settings.localDepth === depth));
        btn.dataset.tab = String(depth);
        btn.addEventListener('click', () => {
          if (settings.localDepth === depth) return;
          settings.localDepth = depth;
          storeSettings(settings);
          for (const sibling of depthSeg.querySelectorAll('button')) {
            sibling.classList.toggle('active', sibling === btn);
          }
          POSITION_CACHE.delete(cacheKey);
          rebuildGraph({ resetViewState: true });
        });
        depthSeg.append(btn);
      }
      wireTabs(depthSeg);
      const backGlobal = el('button', 'button ghost small', '返回全局');
      backGlobal.type = 'button';
      backGlobal.addEventListener('click', () => ws.setGraphScope('global'));
      toolbar.append(depthSeg, backGlobal);
    }

    searchWrap = el('div', 'ms-graph-search');
    searchWrap.append(iconNode('search', { size: 13 }));
    searchInput = el('input', 'ms-input ms-input-small');
    searchInput.type = 'search';
    searchInput.placeholder = '搜索节点';
    searchInput.setAttribute('aria-label', '搜索图谱节点');
    searchInput.value = searchQuery;
    searchInput.addEventListener('focus', () => {
      if (searchQuery.trim() && searchResults.hidden) runGlobalSearch(searchQuery);
    });
    searchWrap.append(searchInput);
    searchResults = el('div', 'ms-graph-search-results');
    searchResults.hidden = true;
    searchWrap.append(searchResults);
    searchInput.addEventListener('input', () => {
      searchQuery = searchInput.value;
      const trimmed = searchQuery.trim();
      if (trimmed) {
        hoveredId = null;
        hideTooltip();
        if (selectedNodeId || selectedEdgeId) clearSelection();
      }
      if (searchDebounce) cancelAnimationFrame(searchDebounce);
      searchDebounce = requestAnimationFrame(() => {
        searchDebounce = 0;
        if (!destroyed) render();
      });
      if (globalSearchDebounce) clearTimeout(globalSearchDebounce);
      if (!trimmed) {
        searchSeq += 1;
        externalSearch = { query: '', loading: false, error: null, items: [] };
        renderSearchResults();
      } else {
        renderSearchResults();
        globalSearchDebounce = setTimeout(() => { if (!destroyed) runGlobalSearch(trimmed); }, 220);
      }
    });
    searchInput.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        searchQuery = '';
        searchInput.value = '';
        externalSearch = { query: '', loading: false, error: null, items: [] };
        hideSearchResults();
        render();
        return;
      }
      if (event.key !== 'Enter') return;
      event.preventDefault();
      const needle = searchQuery.trim().toLowerCase();
      if (!needle) return;
      const localMatch = currentView.nodes.find(node => `${node.title || ''} ${node.path || ''}`.toLowerCase().includes(needle));
      if (localMatch) {
        activateSearchHit({ node_id: localMatch.node_id });
        return;
      }
      const external = externalSearch.query === searchQuery.trim() ? externalSearch.items?.[0] : null;
      if (external) activateSearchHit(external);
      else showMiniNotice('未找到匹配的节点');
    });
    toolbar.append(searchWrap);

    const refreshBtn = el('button', 'ms-tool-btn ms-graph-refresh-btn');
    refreshBtn.type = 'button';
    refreshBtn.title = '刷新图谱数据';
    refreshBtn.setAttribute('aria-label', '刷新图谱数据');
    refreshBtn.append(iconNode('refresh', { size: 13 }));
    refreshBtn.addEventListener('click', () => ws.reloadGraph());
    toolbar.append(refreshBtn);

    const topSettingsBtn = el('button', 'ms-tool-btn ms-graph-settings-trigger');
    topSettingsBtn.type = 'button';
    topSettingsBtn.title = '图谱设置（筛选 / 分组 / 显示 / 力学）';
    topSettingsBtn.setAttribute('aria-label', '图谱设置');
    topSettingsBtn.setAttribute('aria-expanded', 'false');
    topSettingsBtn.append(iconNode('sliders', { size: 14 }));
    toolbar.append(topSettingsBtn);

    const stats = el('div', 'ms-graph-stats');
    root.append(toolbar);

    stage = el('div', 'ms-graph-stage ms-graph-stage-force');
    stage.tabIndex = 0;
    stage.setAttribute('role', 'application');
    stage.setAttribute('aria-label', '知识图谱画布：力导向布局；悬停聚焦邻居，点击节点打开笔记，滚轮缩放，拖空白平移，拖节点调整位置');

    svg = svgNode('svg', { class: 'ms-graph-svg' });
    const defs = svgNode('defs');
    for (const [id, color] of [
      ['ms-arrow-semantic', 'var(--text-secondary)'],
      ['ms-arrow-wikilink', 'var(--text-tertiary)'],
      ['ms-arrow-source', 'var(--ink-caption)'],
    ]) {
      const marker = svgNode('marker', {
        id, viewBox: '0 0 10 10', refX: 8.5, refY: 5, markerWidth: 6, markerHeight: 6, orient: 'auto-start-reverse',
      });
      marker.append(svgNode('path', { d: 'M 0 0 L 10 5 L 0 10 z', fill: color }));
      defs.append(marker);
    }
    svg.append(defs);
    camera = svgNode('g', { class: 'ms-graph-camera' });
    edgesLayer = svgNode('g', { class: 'ms-edges' });
    edgesLayer.addEventListener('click', pickEdge);
    nodesLayer = svgNode('g', { class: 'ms-nodes' });
    labelsLayer = svgNode('g', { class: 'ms-labels' });
    camera.append(edgesLayer, nodesLayer, labelsLayer);
    svg.append(camera);
    panLayer = el('div', 'ms-graph-pan');
    panLayer.append(svg);
    stage.append(panLayer);

    tooltip = el('div', 'ms-graph-tooltip');
    tooltip.hidden = true;
    contextMenu = el('div', 'ms-graph-context-menu');
    contextMenu.hidden = true;
    contextMenu.setAttribute('role', 'menu');
    edgeCard = el('div', 'ms-graph-edge-card');
    edgeCard.hidden = true;
    noticeToast = el('div', 'ms-graph-notice');
    noticeToast.hidden = true;
    stage.append(tooltip, contextMenu, edgeCard, noticeToast);

    const helpMenu = el('details', 'ms-graph-help-menu');
    const helpSummary = el('summary', 'ms-tool-btn ms-graph-help-btn');
    helpSummary.title = '图谱操作帮助';
    helpSummary.setAttribute('aria-label', '图谱操作帮助');
    helpSummary.textContent = '?';
    const helpPop = el('div', 'ms-graph-help-pop',
      '悬停聚焦邻居 · Alt / Option 悬停查看详情 · 空格选中 · 点击节点打开笔记 · 右键更多操作 · 滚轮/双指缩放 · 拖空白平移 · 拖节点微调 · 双击空白适配视图 · Esc 清除选择 · +/− 缩放 · 0 适配视图');
    helpMenu.append(helpSummary, helpPop);

    const zoomBox = el('div', 'ms-graph-zoom');
    const zoomButton = (label, title, handler) => {
      const btn = el('button', undefined, label);
      btn.type = 'button';
      btn.title = title;
      btn.setAttribute('aria-label', title);
      btn.addEventListener('click', handler);
      zoomBox.append(btn);
      return btn;
    };
    zoomButton('+', '放大', () => zoomBy(1.18));
    zoomButton('−', '缩小', () => zoomBy(1 / 1.18));
    zoomButton('⌖', '重置 / 适配视图', () => resetView());

    const footer = el('div', 'ms-graph-footer');
    footer.append(helpMenu, stats);
    if (state.scope === 'local' && linksOffset(initialData.detail?.links) != null) {
      const more = el('button', 'button secondary small', '加载更多关联');
      more.type = 'button';
      more.addEventListener('click', () => {
        more.disabled = true;
        ws.loadMoreLinks(initialData.detail, () => { more.disabled = false; });
      });
      footer.append(more);
    }
    footer.append(zoomBox);
    root.append(stage, footer);

    settingsPanel = buildSettingsPanel();
    settingsPanel.hidden = state.scope === 'local' || stage.clientWidth < 710;
    stage.append(settingsPanel);
    settingsButton = topSettingsBtn;
    topSettingsBtn.addEventListener('click', () => {
      const open = settingsPanel.hidden || !settingsPanel.querySelector('details[open]');
      settingsPanel.hidden = !open;
      topSettingsBtn.setAttribute('aria-expanded', String(open));
      if (open) {
        const sections = settingsPanel.querySelectorAll('.ms-graph-settings-section');
        sections[0].open = true;
        sections[2].open = true;
        updateDiagnostics();
      }
    });

    stageEvents = new AbortController();
    const dismissOverlays = event => {
      if (contextMenu && !contextMenu.hidden && !contextMenu.contains(event.target)) hideContextMenu();
      if (searchResults && !searchResults.hidden && !searchWrap?.contains(event.target)) hideSearchResults();
    };
    root.addEventListener('pointerdown', dismissOverlays, { capture: true, signal: stageEvents.signal });

    svg.addEventListener('wheel', event => {
      if (containsToolbarRect(event.target)) return;
      event.preventDefault();
      hideContextMenu();
      const rect = stage.getBoundingClientRect();
      const step = event.ctrlKey ? 0.008 : 0.0015;
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      zoomBy(Math.exp(-delta * step), event.clientX - rect.left, event.clientY - rect.top);
    }, { passive: false });

    svg.addEventListener('pointerdown', event => {
      if (event.button !== 0 || containsToolbarRect(event.target)) return;
      if (event.target.closest?.('.ms-gedge, .ms-gedge-hit')) return;
      hideContextMenu();
      hideSearchResults();
      hideTooltip();
      dragState = {
        pointerId: event.pointerId,
        nodeId: null,
        mode: 'pan',
        startX: event.clientX,
        startY: event.clientY,
        lastX: event.clientX,
        lastY: event.clientY,
        origPanX: panX,
        origPanY: panY,
        moved: false,
      };
      stage.classList.add('ms-dragging');
      try { svg.setPointerCapture?.(event.pointerId); } catch { /* optional */ }
    });

    svg.addEventListener('pointermove', event => {
      if (!dragState || event.pointerId !== dragState.pointerId) return;
      const dx = event.clientX - dragState.lastX;
      const dy = event.clientY - dragState.lastY;
      dragState.lastX = event.clientX;
      dragState.lastY = event.clientY;
      if (Math.abs(event.clientX - dragState.startX) + Math.abs(event.clientY - dragState.startY) > 4) {
        if (!dragState.moved) {
          dragState.moved = true;
          hideTooltip();
        }
      }
      if (!dragState.moved) return;
      if (dragState.mode === 'pan') {
        panX = dragState.origPanX + (event.clientX - dragState.startX);
        panY = dragState.origPanY + (event.clientY - dragState.startY);
        schedulePanRender();
      } else if (dragState.mode === 'node' && dragState.nodeId) {
        const item = graphNodes.get(dragState.nodeId);
        if (!item) return;
        const rect = stage.getBoundingClientRect();
        item.x2 = (event.clientX - rect.left - panX) / forceZoom;
        item.y2 = (event.clientY - rect.top - panY) / forceZoom;
        item.vx = 0; item.vy = 0;
        item.fixed2D = true;
        updateDraggedNodeGeometry(dragState.nodeId);
      }
    });

    const endPointer = event => {
      if (!dragState || event.pointerId !== dragState.pointerId) return;
      const drag = dragState;
      dragState = null;
      stage?.classList.remove('ms-dragging');
      try { svg.releasePointerCapture?.(event.pointerId); } catch { /* released */ }
      if (event.type === 'pointercancel') {
        if (drag.mode === 'node') {
          const item = graphNodes.get(drag.nodeId);
          if (drag.moved && item) {
            Object.assign(item, drag.origin);
            updateDraggedNodeGeometry(drag.nodeId);
            render();
          }
        } else {
          if (panFrame) { cancelAnimationFrame(panFrame); panFrame = 0; }
          if (panLayer) panLayer.style.transform = '';
          panX = drag.origPanX;
          panY = drag.origPanY;
          updateCamera({ syncPoints: true });
        }
        return;
      }
      if (drag.mode === 'node' && drag.nodeId) {
        const item = graphNodes.get(drag.nodeId);
        const isFocus = state.scope === 'local' && drag.nodeId === (state.focusId || state.selectedNodeId);
        if (drag.moved) {
          if (item && !isFocus) item.fixed2D = false;
          cachePositions(cacheKey, graphNodes);
          applyGeometry();
          render();
          return;
        }
        if (item) {
          selectNode(drag.nodeId);
          if (!item.node.stub) openNode(drag.nodeId);
        }
        return;
      }
      if (drag.mode === 'pan') {
        if (panFrame) { cancelAnimationFrame(panFrame); panFrame = 0; }
        if (panLayer) panLayer.style.transform = '';
        if (drag.moved) {
          manualCamera = true;
          updateCamera({ syncPoints: true });
          render();
          return;
        }
        hideContextMenu();
        hideSearchResults();
        if (selectedNodeId || selectedEdgeId) clearSelection();
      }
    };
    svg.addEventListener('pointerup', endPointer);
    svg.addEventListener('pointercancel', endPointer);

    svg.addEventListener('dblclick', event => {
      const nodeEl = event.target.closest?.('.ms-gnode');
      if (nodeEl) {
        event.preventDefault();
        const item = graphNodes.get(nodeEl.dataset.nodeId);
        if (item && !item.node.stub) openNode(nodeEl.dataset.nodeId);
        return;
      }
      if (!containsToolbarRect(event.target)) {
        event.preventDefault();
        resetView();
      }
    });

    stage.addEventListener('keydown', event => {
      if (event.target?.closest?.('input, select, textarea, [role="menu"]')) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        hideContextMenu();
        hideSearchResults();
        if (searchQuery) {
          searchQuery = '';
          if (searchInput) searchInput.value = '';
          searchSeq += 1;
          externalSearch = { query: '', loading: false, error: null, items: [] };
          render();
        } else if (selectedNodeId || selectedEdgeId) {
          clearSelection();
        }
        return;
      }
      if (event.key === '+' || event.key === '=') { event.preventDefault(); zoomBy(1.18); return; }
      if (event.key === '-' || event.key === '_') { event.preventDefault(); zoomBy(1 / 1.18); return; }
      if (event.key === '0') { event.preventDefault(); resetView(); }
    });

    rebuildGraph();

    observer = new ResizeObserver(entries => {
      if (destroyed || !stage) return;
      const box = entries[0]?.contentRect;
      if (!box) return;
      // Inspector transitions often finish with changes smaller than a node.
      // Skipping that last frame leaves the SVG viewBox offset on every return.
      if (Math.max(320, Math.round(box.width)) === stageSize.width
          && Math.max(260, Math.round(box.height)) === stageSize.height) return;
      const snapshot = manualCamera ? saveCamera(stageSize, panX, panY, forceZoom) : null;
      fitForce2D();
      applyCamera(snapshot);
      applyGeometry();
      render();
    });
    observer.observe(stage);
  }

  function destroyStage() {
    if (panFrame) { cancelAnimationFrame(panFrame); panFrame = 0; }
    layoutGeneration += 1;
    stopLayoutWorker(true);
    if (searchDebounce) cancelAnimationFrame(searchDebounce);
    hideSearchResults();
    if (toastTimer) clearTimeout(toastTimer);
    stageEvents?.abort();
    observer?.disconnect();
    observer = null;
    dragState = null;
    hoveredId = null;
    nodeElements = new Map();
    labelElements = new Map();
    edgeElements = new Map();
    graphNodes = new Map();
    visibleEdges = [];
  }

  paintRoot();

  return {
    destroy() {
      if (stage && state.views) {
        state.views.delete(viewKey);
        state.views.set(viewKey, {
          query: searchQuery, signature: activeSignature,
          camera: manualCamera ? saveCamera(stageSize, panX, panY, forceZoom) : null,
        });
        if (state.views.size > MAX_POSITION_CACHE) state.views.delete(state.views.keys().next().value);
      }
      destroyed = true;
      destroyStage();
    },
    currentGraphData() { return currentView; },
    refresh() { paintRoot(); },
    openFind() { searchInput?.focus(); },
  };
}