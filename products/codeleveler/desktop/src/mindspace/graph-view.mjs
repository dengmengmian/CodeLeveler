// MindSpace Graph UX V2: Dual-mode interactive knowledge graph.
// Mode 1 ("sphere"): 3D rotatable celestial globe (Xinsu style) with depth
//   cueing, density-adaptive sizing, inertia, and front-hemisphere labels.
// Mode 2 ("force"): Obsidian-style 2D force-directed network with configurable
//   forces, zoom-to-cursor, pan, node dragging, and text fade threshold.
// Both modes share MKP typed relation provenance, edge dedup, 1..3-hop local
// graph, right-click context menu, custom color groups, and edge detail card.
import { el, iconNode } from '../ui.mjs';
import {
  buildLocalGraph, edgeCategory, filterGraph, nodeTypeLabel, relationTypeLabel,
  uniqueNodeTypes, uniqueRelationTypes,
} from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

const SVG_NS = 'http://www.w3.org/2000/svg';
const SETTINGS_KEY = 'codeleveler.mindspace.graph.settings.v5';
const DEPTH_BANDS = 5;
const FOV = 3.25;

// Muted mineral palette balanced for both Light and Dark Graphite themes.
const FOLDER_COLORS = {
  '00-Inbox': '#5b82b3',
  '01-Projects': '#5b9a7d',
  '02-Areas': '#7b78b8',
  '03-Knowledge': '#4c7aa8',
  '04-Resources': '#c06c7c',
  '05-Navigation': '#5a94a0',
  '90-Templates': '#8d96a6',
};
const EXTRA_FOLDER_PALETTE = ['#548999', '#7d77b6', '#5684b5', '#bd6f81', '#5f997e', '#8680a6'];
const SEMANTIC_COLORS = {
  supports: '#519172',
  contradicts: '#c7636b',
  depends_on: '#4b7bb0',
  supersedes: '#816fb3',
  derived_from: '#5a94a0',
};
const GROUP_SWATCHES = ['#4c7aa8', '#5b9a7d', '#c06c7c', '#7b78b8', '#5a94a0', '#b88256'];

function folderColor(folder) {
  if (!folder) return '#718096';
  if (FOLDER_COLORS[folder]) return FOLDER_COLORS[folder];
  let hash = 0;
  for (let i = 0; i < folder.length; i += 1) hash = (hash * 31 + folder.charCodeAt(i)) >>> 0;
  return EXTRA_FOLDER_PALETTE[hash % EXTRA_FOLDER_PALETTE.length];
}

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

function truncate(text, max = 16) {
  const value = String(text ?? '');
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function estimateLabelWidth(text, fontSize = 11) {
  let units = 0;
  for (let i = 0; i < text.length; i += 1) {
    units += text.charCodeAt(i) > 255 ? 1.02 : 0.58;
  }
  return Math.max(26, units * fontSize + 8);
}

// --- 3x3 orthonormal trackball rotation helpers ---
function matIdentity() { return [1, 0, 0, 0, 1, 0, 0, 0, 1]; }

function matMul(a, b) {
  return [
    a[0] * b[0] + a[1] * b[3] + a[2] * b[6],
    a[0] * b[1] + a[1] * b[4] + a[2] * b[7],
    a[0] * b[2] + a[1] * b[5] + a[2] * b[8],
    a[3] * b[0] + a[4] * b[3] + a[5] * b[6],
    a[3] * b[1] + a[4] * b[4] + a[5] * b[7],
    a[3] * b[2] + a[4] * b[5] + a[5] * b[8],
    a[6] * b[0] + a[7] * b[3] + a[8] * b[6],
    a[6] * b[1] + a[7] * b[4] + a[8] * b[7],
    a[6] * b[2] + a[7] * b[5] + a[8] * b[8],
  ];
}

function matRotAxis(ax, ay, az, angle) {
  const len = Math.hypot(ax, ay, az);
  if (len < 1e-6 || Math.abs(angle) < 1e-7) return matIdentity();
  const x = ax / len; const y = ay / len; const z = az / len;
  const c = Math.cos(angle); const s = Math.sin(angle); const t = 1 - c;
  return [
    t * x * x + c, t * x * y - s * z, t * x * z + s * y,
    t * x * y + s * z, t * y * y + c, t * y * z - s * x,
    t * x * z - s * y, t * y * z + s * x, t * z * z + c,
  ];
}

function matOrthonormalize(m) {
  const r0 = Math.hypot(m[0], m[1], m[2]) || 1;
  const x0 = m[0] / r0; const x1 = m[1] / r0; const x2 = m[2] / r0;
  const dot = x0 * m[3] + x1 * m[4] + x2 * m[5];
  let y0 = m[3] - dot * x0; let y1 = m[4] - dot * x1; let y2 = m[5] - dot * x2;
  const r1 = Math.hypot(y0, y1, y2) || 1;
  y0 /= r1; y1 /= r1; y2 /= r1;
  return [x0, x1, x2, y0, y1, y2, x1 * y2 - x2 * y1, x2 * y0 - x0 * y2, x0 * y1 - x1 * y0];
}

function initialRotation() {
  return matMul(matRotAxis(1, 0, 0, 0.22), matRotAxis(0, 1, 0, -0.34));
}

function rotatePoint(m, x, y, z) {
  return {
    x: m[0] * x + m[1] * y + m[2] * z,
    y: m[3] * x + m[4] * y + m[5] * z,
    z: m[6] * x + m[7] * y + m[8] * z,
  };
}

function fibonacciPoint(index, total) {
  const golden = Math.PI * (3 - Math.sqrt(5));
  const y = 1 - ((index + 0.5) / Math.max(1, total)) * 2;
  const r = Math.sqrt(Math.max(0, 1 - y * y));
  const theta = golden * index;
  return { x: Math.cos(theta) * r, y, z: Math.sin(theta) * r };
}

const GREAT_CIRCLES = (() => {
  const steps = 64;
  const ring = fn => Array.from({ length: steps + 1 }, (_, i) => fn((i / steps) * Math.PI * 2));
  return [
    ring(a => ({ x: Math.cos(a), y: 0, z: Math.sin(a) })),
    ring(a => ({ x: Math.cos(a), y: Math.sin(a), z: 0 })),
    ring(a => ({ x: 0, y: Math.sin(a), z: Math.cos(a) })),
  ];
})();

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
    layoutMode: 'sphere', // 'sphere' | 'force'
    localDepth: 1, // 1 | 2 | 3
    hiddenKinds: [],
    hiddenNodeTypes: [],
    showOrphans: true,
    showDangling: true,
    colorByFolder: true,
    colorGroups: [],
    showLabels: 'auto', // 'auto' | 'hover' | 'always' | 'none'
    showArrows: false,
    showShell: true,
    autoRotate: true,
    nodeSize: 1.0,
    linkThickness: 1.0,
    labelDensity: 1.0,
    textFadeThreshold: 0.95,
    centerForce: 0.028,
    repelForce: 540,
    linkForce: 0.08,
    linkDistance: 105,
    reduceMotion: null,
  };
}

function loadSettings() {
  const d = defaultGraphSettings();
  try {
    const p = JSON.parse(localStorage.getItem(SETTINGS_KEY) || 'null');
    if (!p || typeof p !== 'object') return d;
    return {
      layoutMode: p.layoutMode === 'force' ? 'force' : 'sphere',
      localDepth: [1, 2, 3].includes(Number(p.localDepth)) ? Number(p.localDepth) : 1,
      hiddenKinds: Array.isArray(p.hiddenKinds) ? p.hiddenKinds.filter(v => typeof v === 'string') : [],
      hiddenNodeTypes: Array.isArray(p.hiddenNodeTypes) ? p.hiddenNodeTypes.filter(v => typeof v === 'string') : [],
      showOrphans: p.showOrphans == null ? true : Boolean(p.showOrphans),
      showDangling: p.showDangling == null ? true : Boolean(p.showDangling),
      colorByFolder: p.colorByFolder == null ? true : Boolean(p.colorByFolder),
      colorGroups: sanitizeColorGroups(p.colorGroups),
      showLabels: ['auto', 'hover', 'always', 'none'].includes(p.showLabels) ? p.showLabels : 'auto',
      showArrows: Boolean(p.showArrows),
      showShell: p.showShell == null ? true : Boolean(p.showShell),
      autoRotate: p.autoRotate == null ? true : Boolean(p.autoRotate),
      nodeSize: Math.max(0.6, Math.min(2.0, Number(p.nodeSize) || d.nodeSize)),
      linkThickness: Math.max(0.5, Math.min(2.5, Number(p.linkThickness) || d.linkThickness)),
      labelDensity: Math.max(0.4, Math.min(2.0, Number(p.labelDensity) || d.labelDensity)),
      textFadeThreshold: Math.max(0.35, Math.min(2.2, Number(p.textFadeThreshold) || d.textFadeThreshold)),
      centerForce: Math.max(0.004, Math.min(0.14, Number(p.centerForce) || d.centerForce)),
      repelForce: Math.max(120, Math.min(1200, Number(p.repelForce) || d.repelForce)),
      linkForce: Math.max(0.02, Math.min(0.24, Number(p.linkForce) || d.linkForce)),
      linkDistance: Math.max(40, Math.min(220, Number(p.linkDistance) || d.linkDistance)),
      reduceMotion: p.reduceMotion == null ? null : Boolean(p.reduceMotion),
    };
  } catch { return d; }
}

function storeSettings(settings) {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* not persisted */ }
}

function matchColorGroup(node, groups) {
  const pathStr = String(node.path || '').toLowerCase();
  const titleStr = String(node.title || '').toLowerCase();
  const typeStr = String(node.node_type || '').toLowerCase();
  for (const grp of groups) {
    const q = grp.query.trim().toLowerCase();
    if (!q) continue;
    if (grp.matchType === 'path' && pathStr.includes(q)) return grp;
    if (grp.matchType === 'type' && (typeStr === q || nodeTypeLabel(node.node_type).toLowerCase().includes(q))) return grp;
    if (grp.matchType === 'title' && titleStr.includes(q)) return grp;
  }
  return null;
}

export function renderGraphView(ws, host) {
  const state = ws.state.graph;
  state.settings = state.settings ?? loadSettings();
  const settings = state.settings;
  const root = el('div', 'ms-graph-view');
  host.append(root);

  let destroyed = false;
  let stage = null;
  let svg = null;
  let backdropCircle = null;
  let rimCircle = null;
  let wireBackLayer = null;
  let wireFrontLayer = null;
  let wireElements = [];
  let edgesLayer = null;
  let nodesLayer = null;
  let depthBands = [];
  let labelsLayer = null;
  let tooltip = null;
  let contextMenu = null;
  let edgeCard = null;
  let noticeToast = null;
  let settingsPanel = null;
  let settingsButton = null;
  let rotateButton = null;
  let legendHost = null;
  let observer = null;
  let raf = 0;
  let frameCount = 0;
  let searchDebounce = 0;
  let toastTimer = 0;

  let nodeElements = new Map();
  let labelElements = new Map();
  let edgeElements = new Map();
  let graphNodes = new Map();
  let visibleEdges = [];
  let currentFull = { nodes: [], edges: [] };
  let currentView = { nodes: [], edges: [], dedupedCount: 0 };

  let selectedNodeId = state.selectedNodeId;
  let selectedEdgeId = state.selectedEdgeId;
  let hoveredId = null;
  let searchQuery = '';
  let stageSize = { width: 960, height: 580 };

  // 3D sphere camera state
  let rotMat = initialRotation();
  let sphereZoom = 1;
  let velX = 0;
  let velY = 0;
  let focusAnim = null;

  // 2D Obsidian force-directed camera & simulation state
  let panX = 0;
  let panY = 0;
  let forceZoom = 1;
  let simAlpha = 0;
  let simSteps = 0;

  let dragState = null;
  let lastClick = null;

  const systemReducedMotion = typeof window !== 'undefined' && window.matchMedia
    ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
    : false;

  function reducedMotion() {
    return settings.reduceMotion == null ? systemReducedMotion : Boolean(settings.reduceMotion);
  }

  function isSphereMode() { return settings.layoutMode !== 'force'; }

  function shouldAutoRotate() {
    if (!isSphereMode() || !settings.autoRotate || reducedMotion()) return false;
    if (dragState || hoveredId || selectedNodeId || selectedEdgeId || focusAnim || searchQuery.trim()) return false;
    return currentView.nodes.length > 0;
  }

  function assetLookup(assetId) {
    const list = ws.state.assetsList ?? [];
    return list.find(asset => asset.asset_id === assetId) ?? null;
  }

  function fullGraphData() {
    const base = state.graph ?? { nodes: [], edges: [], total_nodes: 0, total_edges: 0, truncated: false };
    if (state.scope !== 'local') return { full: { nodes: base.nodes ?? [], edges: base.edges ?? [] }, base };
    const focusId = state.focusId || state.selectedNodeId || ws.state.lastNoteId || null;
    if (!focusId) return { full: { nodes: [], edges: [] }, base, focusId: null, detail: null };
    const detail = state.details?.get?.(focusId) ?? state.details?.[focusId] ?? null;
    const local = buildLocalGraph(base, focusId, detail, assetLookup, settings.localDepth);
    return { full: local, base, focusId, detail };
  }

  function applyLocalSettingsFilter(view) {
    const hiddenKinds = new Set(settings.hiddenKinds);
    const hiddenNodeTypes = new Set(settings.hiddenNodeTypes);
    let nodes = view.nodes.filter(node => !hiddenNodeTypes.has(node.node_type));
    const ids = new Set(nodes.map(node => node.node_id));
    const edges = view.edges.filter(edge => {
      if (!ids.has(edge.from_node_id) || !ids.has(edge.to_node_id)) return false;
      return !hiddenKinds.has(edge.kind ?? 'wikilink');
    });
    if (!settings.showOrphans && state.scope !== 'local') {
      const connected = new Set();
      for (const edge of edges) { connected.add(edge.from_node_id); connected.add(edge.to_node_id); }
      nodes = nodes.filter(node => connected.has(node.node_id) || node.node_id === selectedNodeId);
    }
    return { nodes, edges, dedupedCount: view.dedupedCount ?? 0 };
  }

  function stopLoop() {
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
  }

  function destroyStage() {
    stopLoop();
    if (searchDebounce) clearTimeout(searchDebounce);
    if (toastTimer) clearTimeout(toastTimer);
    observer?.disconnect();
    observer = null;
    dragState = null;
    focusAnim = null;
    hoveredId = null;
    nodeElements = new Map();
    labelElements = new Map();
    edgeElements = new Map();
    graphNodes = new Map();
    wireElements = [];
    depthBands = [];
  }

  function showMiniNotice(text) {
    if (!noticeToast) return;
    noticeToast.textContent = text;
    noticeToast.hidden = false;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { if (noticeToast) noticeToast.hidden = true; }, 1900);
  }

  function hideContextMenu() {
    if (contextMenu) contextMenu.hidden = true;
  }

  function measureStage() {
    if (!stage) return;
    const rect = stage.getBoundingClientRect();
    stageSize = {
      width: Math.max(360, Math.round(rect.width || stage.clientWidth || 960)),
      height: Math.max(300, Math.round(rect.height || stage.clientHeight || 580)),
    };
    svg?.setAttribute('viewBox', `0 0 ${stageSize.width} ${stageSize.height}`);
  }

  function spherePixelRadius() {
    return Math.min(stageSize.width, stageSize.height) * 0.41 * sphereZoom;
  }

  function densityScaleFor(totalNodes) {
    if (totalNodes <= 24) return 1;
    return Math.max(0.56, Math.pow(24 / totalNodes, 0.23));
  }

  function baseRadiusFor(degree, totalNodes) {
    const scale = densityScaleFor(totalNodes);
    const base = isSphereMode()
      ? (5.0 + Math.min(4.4, Math.sqrt(degree) * 1.35)) * scale
      : (4.2 + Math.min(5.2, Math.sqrt(degree) * 1.5)) * scale;
    return Math.max(2.6, base * (settings.nodeSize || 1));
  }

  function resolveNodeColor(node) {
    const custom = matchColorGroup(node, settings.colorGroups);
    if (custom) return custom.color;
    if (!settings.colorByFolder) return null;
    const folder = (node.path || '').split('/')[0] || '';
    return folder ? folderColor(folder) : null;
  }

  function computeDegree(edges) {
    const degree = new Map();
    for (const edge of edges) {
      degree.set(edge.from_node_id, (degree.get(edge.from_node_id) ?? 0) + 1);
      degree.set(edge.to_node_id, (degree.get(edge.to_node_id) ?? 0) + 1);
    }
    return degree;
  }

  function neighborsOf(id) {
    const set = new Set();
    for (const edge of visibleEdges) {
      if (edge.from_node_id === id) set.add(edge.to_node_id);
      if (edge.to_node_id === id) set.add(edge.from_node_id);
    }
    return set;
  }

  function seedNodes(focusId) {
    graphNodes = new Map();
    const degree = computeDegree(visibleEdges);
    const total = currentView.nodes.length;
    if (!total) return;

    const folders = [...new Set(currentView.nodes.map(n => (n.path || '').split('/')[0] || ''))].sort();
    const folderAnchor3D = new Map();
    const folderAngle2D = new Map();
    for (let i = 0; i < folders.length; i += 1) {
      folderAnchor3D.set(folders[i], fibonacciPoint(i, Math.max(1, folders.length)));
      folderAngle2D.set(folders[i], (i / Math.max(1, folders.length)) * Math.PI * 2);
    }

    const ordered = [...currentView.nodes].sort((a, b) => {
      const fa = (a.path || '').split('/')[0] || '';
      const fb = (b.path || '').split('/')[0] || '';
      if (fa !== fb) return fa.localeCompare(fb);
      const da = degree.get(a.node_id) ?? 0;
      const db = degree.get(b.node_id) ?? 0;
      if (db !== da) return db - da;
      return String(a.path || a.node_id).localeCompare(String(b.path || b.node_id));
    });

    const isLocal = state.scope === 'local' && Boolean(focusId);
    const golden = Math.PI * (3 - Math.sqrt(5));
    const spread2D = Math.max(180, Math.sqrt(total) * 34);
    let neighborIdx = 0;
    const neighborCount = Math.max(1, ordered.length - 1);

    for (let i = 0; i < ordered.length; i += 1) {
      const node = ordered[i];
      const deg = degree.get(node.node_id) ?? 0;
      const folder = (node.path || '').split('/')[0] || '';
      const shellR = deg > 0
        ? 0.90 + 0.10 * hash01(`${node.node_id}:shell`)
        : 0.85 + 0.13 * hash01(`${node.node_id}:shell`);

      // Deterministic 3D sphere seed
      let x3; let y3; let z3;
      if (isLocal && node.node_id === focusId) {
        x3 = 0; y3 = 0; z3 = 1;
      } else if (isLocal) {
        const angle = (neighborIdx / neighborCount) * Math.PI * 2 + 0.3;
        const hopRing = node.hop === 3 ? 1.15 : node.hop === 2 ? 0.82 : 0.5;
        x3 = Math.sin(hopRing) * Math.cos(angle);
        y3 = Math.sin(hopRing) * Math.sin(angle);
        z3 = Math.cos(hopRing);
      } else {
        const fib = fibonacciPoint(i, total);
        const anchor = folderAnchor3D.get(folder) || fib;
        const blend = folders.length > 1 ? 0.34 : 0;
        x3 = fib.x * (1 - blend) + anchor.x * blend + (hash01(`${node.node_id}:x`) - 0.5) * 0.16;
        y3 = fib.y * (1 - blend) + anchor.y * blend + (hash01(`${node.node_id}:y`) - 0.5) * 0.16;
        z3 = fib.z * (1 - blend) + anchor.z * blend + (hash01(`${node.node_id}:z`) - 0.5) * 0.16;
      }
      const len3 = Math.hypot(x3, y3, z3) || 1;

      // Deterministic 2D Obsidian force seed
      let x2; let y2;
      if (isLocal && node.node_id === focusId) {
        x2 = 0; y2 = 0;
      } else if (isLocal) {
        const angle = (neighborIdx / neighborCount) * Math.PI * 2 + 0.25;
        const hopDist = (node.hop || 1) * settings.linkDistance * 1.15;
        x2 = Math.cos(angle) * hopDist;
        y2 = Math.sin(angle) * hopDist;
      } else {
        const frac = (i + 0.5) / total;
        const baseAngle = (folderAngle2D.get(folder) ?? 0) + (i * golden) * 0.38;
        const dist = deg === 0
          ? spread2D * (0.95 + hash01(`${node.node_id}:o2`) * 0.28)
          : spread2D * Math.sqrt(frac) * 0.88;
        x2 = Math.cos(baseAngle) * dist;
        y2 = Math.sin(baseAngle) * dist;
      }
      if (isLocal && node.node_id !== focusId) neighborIdx += 1;

      graphNodes.set(node.node_id, {
        id: node.node_id,
        node,
        folder,
        degree: deg,
        baseR: baseRadiusFor(deg, total),
        shellR: isLocal && node.node_id === focusId ? 1.0 : shellR,
        fixed: isLocal && node.node_id === focusId,
        // 3D coordinates
        x: (x3 / len3) * shellR, y: (y3 / len3) * shellR, z: (z3 / len3) * shellR,
        fx: 0, fy: 0, fz: 0,
        rx: 0, ry: 0, rz: 0,
        // 2D force coordinates
        x2, y2, vx: 0, vy: 0, fixed2D: isLocal && node.node_id === focusId,
        // Projected screen coords
        sx: 0, sy: 0, sr: 4, depth01: 0.8,
      });
    }

    relaxSphere3D();
    settleForce2D(total > 180 ? 55 : 95);
  }

  function relaxSphere3D() {
    const list = [...graphNodes.values()];
    const total = list.length;
    if (total <= 2) return;
    const iterations = total > 240 ? 28 : 52;
    const repulseStrength = 0.045 / Math.pow(total, 0.55);
    const linkStrength = 0.055;
    const desiredChord = Math.max(0.14, 0.72 / Math.pow(total, 0.34));
    const sampleStride = total > 220 ? Math.ceil(total / 64) : 1;

    for (let iter = 0; iter < iterations; iter += 1) {
      const cool = 1 - iter / (iterations * 1.15);
      for (const item of list) { item.fx = 0; item.fy = 0; item.fz = 0; }
      for (let i = 0; i < total; i += 1) {
        const a = list[i];
        for (let j = i + 1; j < total; j += sampleStride) {
          const b = list[j];
          let dx = b.x - a.x; let dy = b.y - a.y; let dz = b.z - a.z;
          let d2 = dx * dx + dy * dy + dz * dz;
          if (d2 < 0.0004) { dx = 0.02; dy = 0.01; dz = 0.015; d2 = 0.000725; }
          const inv = (repulseStrength * sampleStride) / (d2 + 0.022);
          const dist = Math.sqrt(d2);
          const ux = (dx / dist) * inv; const uy = (dy / dist) * inv; const uz = (dz / dist) * inv;
          if (!a.fixed) { a.fx -= ux; a.fy -= uy; a.fz -= uz; }
          if (!b.fixed) { b.fx += ux; b.fy += uy; b.fz += uz; }
        }
      }
      for (const edge of visibleEdges) {
        const a = graphNodes.get(edge.from_node_id);
        const b = graphNodes.get(edge.to_node_id);
        if (!a || !b) continue;
        const dx = b.x - a.x; const dy = b.y - a.y; const dz = b.z - a.z;
        const dist = Math.hypot(dx, dy, dz) || 0.001;
        const pull = (dist - desiredChord) * linkStrength;
        const ux = (dx / dist) * pull; const uy = (dy / dist) * pull; const uz = (dz / dist) * pull;
        if (!a.fixed) { a.fx += ux; a.fy += uy; a.fz += uz; }
        if (!b.fixed) { b.fx -= ux; b.fy -= uy; b.fz -= uz; }
      }
      for (const item of list) {
        if (item.fixed) continue;
        const step = Math.hypot(item.fx, item.fy, item.fz);
        const cap = 0.14 * cool;
        const scale = step > cap ? cap / step : cool;
        item.x += item.fx * scale; item.y += item.fy * scale; item.z += item.fz * scale;
        const len = Math.hypot(item.x, item.y, item.z) || 1;
        item.x = (item.x / len) * item.shellR;
        item.y = (item.y / len) * item.shellR;
        item.z = (item.z / len) * item.shellR;
      }
    }
  }

  // Obsidian-style 2D force-directed physics step (bounded & NaN-safe).
  function stepForce2D(alpha) {
    const list = [...graphNodes.values()];
    const total = list.length;
    if (total <= 1) return 0;
    const density = densityScaleFor(total);
    const charge = settings.repelForce * (0.48 + 0.52 * density);
    const desiredDist = settings.linkDistance * (0.58 + 0.42 * density);
    const linkK = settings.linkForce;
    const centerK = settings.centerForce;
    const pad = total <= 30 ? 28 : Math.max(11, Math.round(26 * density));
    const stride = total > 240 ? Math.ceil(total / 80) : 1;

    for (let i = 0; i < total; i += 1) {
      const a = list[i];
      for (let j = i + 1; j < total; j += stride) {
        const b = list[j];
        let dx = b.x2 - a.x2; let dy = b.y2 - a.y2;
        let d2 = dx * dx + dy * dy;
        if (d2 < 1) { dx = 1.2; dy = 0.7; d2 = 1.93; }
        const dist = Math.sqrt(d2);
        const ux = dx / dist; const uy = dy / dist;
        const rep = Math.min(24, (charge * stride * alpha) / Math.max(d2, 90));
        if (!a.fixed2D) { a.vx -= ux * rep; a.vy -= uy * rep; }
        if (!b.fixed2D) { b.vx += ux * rep; b.vy += uy * rep; }
        const minDist = a.baseR + b.baseR + pad;
        if (dist < minDist) {
          const push = (minDist - dist) * 0.24;
          if (!a.fixed2D) { a.vx -= ux * push; a.vy -= uy * push; }
          if (!b.fixed2D) { b.vx += ux * push; b.vy += uy * push; }
        }
      }
    }

    for (const edge of visibleEdges) {
      const a = graphNodes.get(edge.from_node_id);
      const b = graphNodes.get(edge.to_node_id);
      if (!a || !b) continue;
      const dx = b.x2 - a.x2; const dy = b.y2 - a.y2;
      const dist = Math.max(1, Math.hypot(dx, dy));
      const target = desiredDist + a.baseR + b.baseR;
      const force = Math.max(-18, Math.min(18, (dist - target) * linkK * alpha));
      const ux = dx / dist; const uy = dy / dist;
      if (!a.fixed2D) { a.vx += ux * force; a.vy += uy * force; }
      if (!b.fixed2D) { b.vx -= ux * force; b.vy -= uy * force; }
    }

    let maxSpeed = 0;
    for (const item of list) {
      if (item.fixed2D) { item.vx = 0; item.vy = 0; continue; }
      const pull = centerK * (item.degree === 0 ? 0.55 : 1 + Math.min(1.2, Math.sqrt(item.degree) * 0.2));
      item.vx -= item.x2 * pull * alpha;
      item.vy -= item.y2 * pull * alpha;
      item.vx = Math.max(-42, Math.min(42, item.vx * 0.74));
      item.vy = Math.max(-42, Math.min(42, item.vy * 0.74));
      if (Number.isFinite(item.vx) && Number.isFinite(item.vy)) {
        item.x2 += item.vx;
        item.y2 += item.vy;
        maxSpeed = Math.max(maxSpeed, Math.hypot(item.vx, item.vy));
      }
    }
    return maxSpeed;
  }

  function settleForce2D(iterations = 90) {
    for (let step = 0; step < iterations; step += 1) {
      const alpha = Math.max(0.06, 1 - step / iterations);
      const speed = stepForce2D(alpha);
      if (step > 25 && speed < 0.2) break;
    }
    simAlpha = 0;
    simSteps = 0;
  }

  function fitForce2D() {
    measureStage();
    if (!graphNodes.size) { panX = stageSize.width / 2; panY = stageSize.height / 2; forceZoom = 1; return; }
    let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
    for (const item of graphNodes.values()) {
      minX = Math.min(minX, item.x2 - item.baseR - 32);
      maxX = Math.max(maxX, item.x2 + item.baseR + 32);
      minY = Math.min(minY, item.y2 - item.baseR - 28);
      maxY = Math.max(maxY, item.y2 + item.baseR + 32);
    }
    const pad = 48;
    const w = Math.max(120, maxX - minX);
    const h = Math.max(120, maxY - minY);
    const maxFit = graphNodes.size <= 24 ? 1.35 : 1.05;
    forceZoom = Math.max(0.28, Math.min(maxFit, Math.min((stageSize.width - pad * 2) / w, (stageSize.height - pad * 2) / h)));
    panX = stageSize.width / 2 - ((minX + maxX) / 2) * forceZoom;
    panY = stageSize.height / 2 - ((minY + maxY) / 2) * forceZoom;
  }

  function reheatForce2D(alpha = 0.55) {
    if (isSphereMode()) return;
    if (reducedMotion() || currentView.nodes.length > 180) {
      settleForce2D(currentView.nodes.length > 180 ? 35 : 65);
      projectAndRender();
      return;
    }
    simAlpha = Math.max(simAlpha, alpha);
    simSteps = 0;
    ensureLoop();
  }

  function buildWirePaths(cx, cy, spherePx) {
    const show = isSphereMode() && settings.showShell && currentView.nodes.length > 0;
    const densityFade = currentView.nodes.length > 140 ? 0.26 : currentView.nodes.length > 60 ? 0.58 : 1;
    if (backdropCircle) {
      backdropCircle.style.display = show ? '' : 'none';
      const rimR = spherePx * (FOV / (FOV - 0.15));
      backdropCircle.setAttribute('cx', cx.toFixed(1));
      backdropCircle.setAttribute('cy', cy.toFixed(1));
      backdropCircle.setAttribute('r', (rimR * 1.03).toFixed(1));
    }
    if (rimCircle) {
      rimCircle.style.display = show ? '' : 'none';
      const rimR = spherePx * (FOV / (FOV - 0.12));
      rimCircle.setAttribute('cx', cx.toFixed(1));
      rimCircle.setAttribute('cy', cy.toFixed(1));
      rimCircle.setAttribute('r', rimR.toFixed(1));
      rimCircle.style.opacity = String((0.18 * densityFade).toFixed(3));
    }
    for (let i = 0; i < GREAT_CIRCLES.length; i += 1) {
      const pair = wireElements[i];
      if (!pair) continue;
      if (!show) { pair.back.style.display = 'none'; pair.front.style.display = 'none'; continue; }
      pair.back.style.display = ''; pair.front.style.display = '';
      pair.back.style.opacity = String((0.06 * densityFade).toFixed(3));
      pair.front.style.opacity = String((0.13 * densityFade).toFixed(3));
      const pts = GREAT_CIRCLES[i];
      let dBack = ''; let dFront = ''; let prevFront = null;
      for (let j = 0; j < pts.length; j += 1) {
        const p = rotatePoint(rotMat, pts[j].x, pts[j].y, pts[j].z);
        const persp = FOV / (FOV - p.z);
        const sx = cx + p.x * spherePx * persp;
        const sy = cy + p.y * spherePx * persp;
        const isFront = p.z >= 0;
        const cmd = `${prevFront === isFront ? 'L' : 'M'}${sx.toFixed(1)} ${sy.toFixed(1)}`;
        if (isFront) dFront += cmd; else dBack += cmd;
        prevFront = isFront;
      }
      pair.back.setAttribute('d', dBack);
      pair.front.setAttribute('d', dFront);
    }
  }

  function activeFilterSets() {
    const query = searchQuery.trim().toLowerCase();
    const matched = new Set();
    if (query) {
      for (const node of currentView.nodes) {
        if (`${node.title || ''} ${node.path || ''}`.toLowerCase().includes(query)) matched.add(node.node_id);
      }
    }
    const hoverNeighbors = hoveredId ? neighborsOf(hoveredId) : new Set();
    const selectNeighbors = selectedNodeId ? neighborsOf(selectedNodeId) : new Set();
    return { query, matched, hoverNeighbors, selectNeighbors };
  }

  function projectAndRender() {
    if (!svg || !nodesLayer) return;
    const sphereMode = isSphereMode();
    const cx = stageSize.width / 2;
    const cy = stageSize.height / 2;
    const spherePx = spherePixelRadius();
    const zoomSizeFactor = Math.pow(sphereMode ? sphereZoom : forceZoom, 0.35);

    if (stage) {
      stage.classList.toggle('ms-graph-stage-sphere', sphereMode);
      stage.classList.toggle('ms-graph-stage-force', !sphereMode);
      stage.dataset.zoom = (sphereMode ? sphereZoom : forceZoom).toFixed(2);
      stage.dataset.mode = settings.layoutMode;
    }
    buildWirePaths(cx, cy, spherePx);

    const { query, matched, hoverNeighbors, selectNeighbors } = activeFilterSets();
    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    const hasHighlight = Boolean(hoveredId || query);

    // 1. Project nodes (3D sphere OR 2D force-directed).
    for (const item of graphNodes.values()) {
      if (sphereMode) {
        const p = rotatePoint(rotMat, item.x, item.y, item.z);
        const persp = FOV / (FOV - p.z);
        item.rx = p.x; item.ry = p.y; item.rz = p.z;
        item.sx = cx + p.x * spherePx * persp;
        item.sy = cy + p.y * spherePx * persp;
        item.depth01 = Math.max(0, Math.min(1, (p.z + 1) * 0.5));
        item.sr = Math.max(2.1, item.baseR * (0.68 + 0.46 * item.depth01) * zoomSizeFactor);
      } else {
        item.rx = 0; item.ry = 0; item.rz = 1;
        item.sx = panX + item.x2 * forceZoom;
        item.sy = panY + item.y2 * forceZoom;
        item.depth01 = 1;
        item.sr = Math.max(2.6, item.baseR * Math.max(0.75, Math.min(1.5, zoomSizeFactor)));
      }
    }

    // 2. Render edges with semantic distinction & direction arrows.
    const baseEdgeW = (settings.linkThickness || 1) * (currentView.nodes.length > 100 ? 0.72 : 0.9);
    const showGlobalArrows = Boolean(settings.showArrows);
    for (const entry of edgeElements.values()) {
      const from = graphNodes.get(entry.edge.from_node_id);
      const to = graphNodes.get(entry.edge.to_node_id);
      if (!from || !to) continue;
      const zMid = sphereMode ? (from.depth01 + to.depth01) * 0.5 : 0.85;
      const isHoverEdge = Boolean(hoveredId) && (entry.edge.from_node_id === hoveredId || entry.edge.to_node_id === hoveredId);
      const isSelEdge = Boolean(selectedNodeId) && (entry.edge.from_node_id === selectedNodeId || entry.edge.to_node_id === selectedNodeId);
      const isPickedEdge = entry.edge.edge_id === selectedEdgeId;
      const isActive = isHoverEdge || isSelEdge || isPickedEdge;
      const isDim = hasHighlight && !isHoverEdge && !(query && matched.has(entry.edge.from_node_id) && matched.has(entry.edge.to_node_id));

      // Shorten endpoint to stop cleanly at target circle edge when arrows are visible.
      const dx = to.sx - from.sx; const dy = to.sy - from.sy;
      const dist = Math.hypot(dx, dy) || 1;
      const needsArrow = showGlobalArrows || (isActive && entry.edge.kind === 'relation');
      const padEnd = needsArrow ? to.sr + 3.5 : 0;
      const x2 = dist > padEnd + 4 ? to.sx - (dx / dist) * padEnd : to.sx;
      const y2 = dist > padEnd + 4 ? to.sy - (dy / dist) * padEnd : to.sy;

      entry.line.setAttribute('x1', from.sx.toFixed(1));
      entry.line.setAttribute('y1', from.sy.toFixed(1));
      entry.line.setAttribute('x2', x2.toFixed(1));
      entry.line.setAttribute('y2', y2.toFixed(1));
      entry.line.classList.toggle('active', isActive);
      entry.line.classList.toggle('selected', isPickedEdge);
      entry.line.classList.toggle('ms-dim', isDim);

      const category = edgeCategory(entry.edge);
      if (needsArrow) {
        entry.line.setAttribute('marker-end', `url(#ms-arrow-${category === 'semantic' ? 'semantic' : category === 'source' ? 'source' : 'wikilink'})`);
      } else {
        entry.line.removeAttribute('marker-end');
      }

      const semColor = entry.edge.kind === 'relation' ? SEMANTIC_COLORS[entry.edge.relation_type] : null;
      if (semColor && isActive) entry.line.style.stroke = semColor;
      else entry.line.style.removeProperty('stroke');

      let opacity;
      if (isPickedEdge) opacity = 0.96;
      else if (isActive) opacity = 0.78;
      else if (isDim) opacity = 0.04;
      else if (sphereMode) opacity = 0.055 + 0.24 * Math.pow(zMid, 1.4);
      else opacity = entry.edge.kind === 'relation' ? 0.36 : 0.22;
      entry.line.style.strokeOpacity = opacity.toFixed(3);
      entry.line.style.strokeWidth = `${(isPickedEdge ? baseEdgeW * 2.1 : isActive ? baseEdgeW * 1.55 : baseEdgeW * (sphereMode ? 0.72 + 0.4 * zMid : 0.95)).toFixed(2)}px`;

      if (entry.label) {
        entry.label.setAttribute('x', ((from.sx + to.sx) * 0.5).toFixed(1));
        entry.label.setAttribute('y', ((from.sy + to.sy) * 0.5 - 5).toFixed(1));
        entry.label.style.opacity = isActive ? '0.92' : '0';
      }
    }

    // 3. Render nodes across 5 depth bands (zero DOM thrashing).
    for (const [id, entry] of nodeElements) {
      const item = graphNodes.get(id);
      if (!item) continue;
      const isHover = id === hoveredId;
      const isNeighbor = hoverNeighbors.has(id);
      const isSelected = id === selectedNodeId;
      const isSelNeighbor = selectNeighbors.has(id);
      const isFocus = id === focusId;
      const isMatch = matched.has(id);
      const isDim = (Boolean(hoveredId) && !isHover && !isNeighbor && !isSelected)
        || (Boolean(query) && !isMatch && !isHover && !isSelected);

      const band = isHover || isSelected
        ? DEPTH_BANDS - 1
        : sphereMode
          ? Math.max(0, Math.min(DEPTH_BANDS - 1, Math.floor(item.depth01 * DEPTH_BANDS)))
          : (isNeighbor || isFocus ? 3 : 2);
      if (entry.band !== band && depthBands[band]) {
        depthBands[band].append(entry.group);
        entry.band = band;
      }

      const r = isHover ? item.sr * 1.28 : isSelected ? item.sr * 1.2 : item.sr;
      entry.group.setAttribute('transform', `translate(${item.sx.toFixed(1)} ${item.sy.toFixed(1)})`);
      entry.circle.setAttribute('r', r.toFixed(2));
      entry.halo.setAttribute('r', (r + 3.4).toFixed(2));

      let alpha;
      if (isHover || isSelected || isMatch) alpha = 1;
      else if (isNeighbor || isSelNeighbor || isFocus) alpha = sphereMode ? Math.max(0.75, 0.3 + 0.7 * item.depth01) : 0.96;
      else if (isDim) alpha = sphereMode ? 0.08 + 0.08 * item.depth01 : 0.14;
      else alpha = sphereMode ? 0.18 + 0.80 * Math.pow(item.depth01, 1.25) : 0.92;
      entry.group.style.opacity = alpha.toFixed(3);

      entry.group.classList.toggle('ms-hovered', isHover);
      entry.group.classList.toggle('ms-neighbor', isNeighbor);
      entry.group.classList.toggle('selected', isSelected);
      entry.group.classList.toggle('ms-focus', isFocus);
      entry.group.classList.toggle('ms-match', isMatch);
      entry.group.classList.toggle('ms-dim', isDim);

      const color = resolveNodeColor(item.node);
      if (color) {
        entry.group.classList.add('ms-colored');
        entry.group.style.setProperty('--folder-color', color);
      } else {
        entry.group.classList.remove('ms-colored');
        entry.group.style.removeProperty('--folder-color');
      }
    }

    // 4. Collision-free selective labels (adaptive for both 3D sphere and 2D force).
    updateSelectiveLabels({ query, matched, hoverNeighbors, selectNeighbors, focusId });
  }

  function updateSelectiveLabels({ query, matched, hoverNeighbors, selectNeighbors, focusId }) {
    if (!labelsLayer) return;
    if (settings.showLabels === 'none') {
      for (const entry of labelElements.values()) entry.text.style.display = 'none';
      return;
    }

    const sphereMode = isSphereMode();
    const total = currentView.nodes.length;
    const placedBoxes = [];
    const shown = new Map();

    const tryPlace = (id, opacity, emphasis, checkOverlap) => {
      if (shown.has(id)) return false;
      const item = graphNodes.get(id);
      const entry = labelElements.get(id);
      if (!item || !entry) return false;
      if (item.sx < -40 || item.sx > stageSize.width + 40 || item.sy < -20 || item.sy > stageSize.height + 20) return false;
      const text = emphasis ? truncate(item.node.title, 20) : entry.shortTitle;
      const fontSize = emphasis ? 12 : 11;
      const w = estimateLabelWidth(text, fontSize);
      const h = fontSize + 5;
      const lx = item.sx;
      const ly = item.sy + item.sr + 13;
      const padX = emphasis ? 6 : 16;
      const padY = emphasis ? 4 : 11;
      const box = { x1: lx - w * 0.5 - padX, x2: lx + w * 0.5 + padX, y1: ly - h - padY * 0.5, y2: ly + padY * 0.5 };
      if (checkOverlap) {
        for (const other of placedBoxes) {
          if (box.x1 < other.x2 && box.x2 > other.x1 && box.y1 < other.y2 && box.y2 > other.y1) return false;
        }
      }
      placedBoxes.push(box);
      shown.set(id, { opacity, emphasis, text, lx, ly });
      return true;
    };

    // Priority 1: hovered, selected, local focus, and search matches.
    if (hoveredId) tryPlace(hoveredId, 1, true, false);
    if (selectedNodeId) tryPlace(selectedNodeId, 1, true, false);
    if (focusId) tryPlace(focusId, 1, true, false);
    if (query) {
      const matches = [...matched]
        .map(id => graphNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.rz - a.rz || b.degree - a.degree);
      for (const item of matches.slice(0, 12)) tryPlace(item.id, 1, true, true);
    }

    // Priority 2: direct neighbors of hovered or selected node (collision-checked).
    const activeNeighbors = hoveredId ? hoverNeighbors : (selectedNodeId ? selectNeighbors : null);
    if (activeNeighbors && activeNeighbors.size) {
      const list = [...activeNeighbors]
        .map(id => graphNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.rz - a.rz || b.degree - a.degree);
      let count = 0;
      for (const item of list) {
        if (count >= 6) break;
        if (tryPlace(item.id, 0.92, false, true)) count += 1;
      }
    }

    // Priority 3: ambient labels (front hubs in sphere mode; zoom-thresholded collision-free in force mode).
    if (!query && !hoveredId && (settings.showLabels === 'auto' || settings.showLabels === 'always')) {
      const isAll = settings.showLabels === 'always';
      if (sphereMode) {
        let baseCap;
        if (isAll) baseCap = Math.min(80, total);
        else if (total <= 10) baseCap = 4;
        else if (total <= 25) baseCap = 6;
        else if (total <= 60) baseCap = 10;
        else if (total <= 140) baseCap = 14;
        else baseCap = 18;
        const zoomBoost = sphereZoom > 1.2 ? Math.round((sphereZoom - 1.15) * 6) : 0;
        const cap = isAll ? baseCap : Math.max(3, Math.min(26, Math.round((baseCap + zoomBoost) * (settings.labelDensity || 1))));
        const minZ = isAll ? -0.15 : 0.22;
        const candidates = [...graphNodes.values()]
          .filter(item => item.rz > minZ)
          .sort((a, b) => (b.degree * 2.4 + b.rz * 1.9) - (a.degree * 2.4 + a.rz * 1.9));
        let placed = 0;
        for (const item of candidates) {
          if (placed >= cap) break;
          const fade = isAll
            ? Math.max(0.28, Math.min(0.95, (item.rz + 0.2) / 0.7))
            : Math.max(0, Math.min(0.92, (item.rz - minZ) / 0.36));
          if (fade <= 0.04) continue;
          if (tryPlace(item.id, fade, false, !isAll)) placed += 1;
        }
      } else {
        // Obsidian-style zoom fade threshold + strict collision detection in 2D force mode.
        const threshold = settings.textFadeThreshold || 0.95;
        const zoomFade = isAll
          ? 0.92
          : Math.max(0, Math.min(0.94, (forceZoom - threshold * 0.55) / Math.max(0.28, threshold * 0.65)));
        const baseCap = isAll
          ? Math.min(90, total)
          : Math.round((total <= 25 ? 7 : total <= 80 ? 12 : 18) * (0.45 + 1.1 * zoomFade) * (settings.labelDensity || 1));
        const candidates = [...graphNodes.values()].sort((a, b) => b.degree - a.degree);
        let placed = 0;
        for (const item of candidates) {
          if (placed >= baseCap) break;
          // At overview zoom below threshold, still let top hubs show softly if well-spaced.
          const op = isAll ? 0.92 : (placed < 5 && total <= 30 ? Math.max(0.75, zoomFade) : zoomFade);
          if (op <= 0.06) continue;
          if (tryPlace(item.id, op, false, true)) placed += 1;
        }
      }
    }

    for (const [id, entry] of labelElements) {
      const spec = shown.get(id);
      if (!spec) { entry.text.style.display = 'none'; continue; }
      entry.text.style.display = '';
      entry.text.setAttribute('x', spec.lx.toFixed(1));
      entry.text.setAttribute('y', spec.ly.toFixed(1));
      entry.text.style.opacity = spec.opacity.toFixed(3);
      entry.text.classList.toggle('ms-glabel-emphasis', spec.emphasis);
      if (entry.currentText !== spec.text) {
        entry.text.textContent = spec.text;
        entry.currentText = spec.text;
      }
    }
  }

  function focusNodeInView(nodeId) {
    const item = graphNodes.get(nodeId);
    if (!item) return;
    if (isSphereMode()) {
      if (reducedMotion()) return;
      const p = rotatePoint(rotMat, item.x, item.y, item.z);
      const len = Math.hypot(p.x, p.y, p.z) || 1;
      const ux = p.x / len; const uy = p.y / len; const uz = p.z / len;
      if (uz > 0.86) return;
      let ax = uy; let ay = -ux;
      if (Math.hypot(ax, ay) < 1e-4) { ax = 0; ay = 1; }
      const angle = Math.acos(Math.max(-1, Math.min(1, uz)));
      focusAnim = { ax, ay, az: 0, remaining: angle };
      velX = 0; velY = 0;
      ensureLoop();
    } else {
      forceZoom = Math.max(forceZoom, 1.05);
      panX = stageSize.width / 2 - item.x2 * forceZoom;
      panY = stageSize.height / 2 - item.y2 * forceZoom;
      projectAndRender();
    }
  }

  function stepAnimation() {
    raf = 0;
    if (destroyed || !stage) return;
    let moved = false;

    if (isSphereMode()) {
      if (focusAnim) {
        const step = Math.min(focusAnim.remaining, Math.max(0.015, focusAnim.remaining * 0.2));
        rotMat = matMul(matRotAxis(focusAnim.ax, focusAnim.ay, focusAnim.az, step), rotMat);
        focusAnim.remaining -= step;
        if (focusAnim.remaining < 0.004) focusAnim = null;
        moved = true;
      } else if (!dragState) {
        if (Math.abs(velX) > 0.00025 || Math.abs(velY) > 0.00025) {
          rotMat = matMul(matRotAxis(0, 1, 0, velX), rotMat);
          rotMat = matMul(matRotAxis(1, 0, 0, velY), rotMat);
          velX *= 0.935; velY *= 0.935;
          moved = true;
        } else {
          velX = 0; velY = 0;
          if (shouldAutoRotate()) {
            rotMat = matMul(matRotAxis(0.14, 1, 0, 0.0022), rotMat);
            moved = true;
          }
        }
      }
      if (moved) {
        frameCount += 1;
        if (frameCount % 90 === 0) rotMat = matOrthonormalize(rotMat);
        projectAndRender();
      }
      if (focusAnim || Math.abs(velX) > 0.00025 || Math.abs(velY) > 0.00025 || shouldAutoRotate()) {
        raf = requestAnimationFrame(stepAnimation);
      }
    } else if (simAlpha > 0.02 && simSteps < 90) {
      const speed = stepForce2D(simAlpha);
      simAlpha *= 0.92;
      simSteps += 1;
      projectAndRender();
      if (simAlpha > 0.02 && speed > 0.22 && simSteps < 90) {
        raf = requestAnimationFrame(stepAnimation);
      } else {
        simAlpha = 0;
      }
    }
  }

  function ensureLoop() {
    if (destroyed || raf) return;
    const needSphere = isSphereMode() && (focusAnim || Math.abs(velX) > 0.00025 || Math.abs(velY) > 0.00025 || shouldAutoRotate());
    const needForce = !isSphereMode() && simAlpha > 0.02;
    if (needSphere || needForce) raf = requestAnimationFrame(stepAnimation);
  }

  function renderEdgeCard() {
    if (!edgeCard) return;
    if (!selectedEdgeId) { edgeCard.hidden = true; return; }
    const entry = edgeElements.get(selectedEdgeId);
    if (!entry) { edgeCard.hidden = true; return; }
    const edge = entry.edge;
    const fromItem = graphNodes.get(edge.from_node_id);
    const toItem = graphNodes.get(edge.to_node_id);
    if (!fromItem || !toItem) { edgeCard.hidden = true; return; }

    edgeCard.replaceChildren();
    const head = el('div', 'ms-edge-card-head');
    const badgeText = edge.kind === 'relation'
      ? `MKP 语义关系 · ${relationTypeLabel(edge.relation_type)}`
      : edge.kind === 'source'
        ? '来源关系'
        : '双向链接（Wikilink）';
    const closeBtn = el('button', 'ms-tool-btn');
    closeBtn.type = 'button'; closeBtn.setAttribute('aria-label', '关闭关系详情');
    closeBtn.append(iconNode('close', { size: 13 }));
    closeBtn.addEventListener('click', () => { setSelectedEdge(null); ws.clearGraphSelection(); });
    head.append(el('span', 'ms-edge-card-badge', badgeText), closeBtn);

    const flow = el('div', 'ms-edge-card-flow');
    const fromBtn = el('button', 'ms-edge-card-node', truncate(fromItem.node.title, 22));
    fromBtn.type = 'button';
    fromBtn.addEventListener('click', () => { selectNode(fromItem.id); });
    const toBtn = el('button', 'ms-edge-card-node', truncate(toItem.node.title, 22));
    toBtn.type = 'button';
    toBtn.addEventListener('click', () => { selectNode(toItem.id); });
    flow.append(fromBtn, el('span', 'ms-edge-card-arrow', '→'), toBtn);

    const metaParts = [];
    if (edge.status) metaParts.push(`状态：${edge.status}`);
    if (Array.isArray(edge.sources) && edge.sources.length) metaParts.push(`${edge.sources.length} 条来源证据`);
    if (edge.dangling) metaParts.push('未解析目标');

    edgeCard.append(head, flow);
    if (metaParts.length) edgeCard.append(el('div', 'ms-edge-card-meta', metaParts.join(' · ')));
    edgeCard.hidden = false;
  }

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
    addAction('打开笔记', () => openNode(nodeId));
    addAction('查看局部关系', () => {
      if (ws.openLocalGraph) ws.openLocalGraph(nodeId);
      else { state.focusId = nodeId; ws.setGraphScope('local'); }
    });
    addAction('聚焦此节点', () => selectNode(nodeId));
    addAction('复制双链 [[标题]]', () => {
      const linkText = `[[${item.node.title || nodeId}]]`;
      if (ws.copyToClipboard) ws.copyToClipboard(linkText, '双链');
      else navigator.clipboard?.writeText?.(linkText).catch(() => {});
      showMiniNotice(`已复制 ${linkText}`);
    });

    const rect = stage.getBoundingClientRect();
    const left = Math.max(8, Math.min(rect.width - 178, clientX - rect.left));
    const top = Math.max(8, Math.min(rect.height - 156, clientY - rect.top));
    contextMenu.style.left = `${left}px`;
    contextMenu.style.top = `${top}px`;
    contextMenu.hidden = false;
  }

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
      const item = el('span', 'ms-graph-legend-item');
      const dot = el('i', 'ms-graph-legend-dot');
      dot.style.background = folderColor(folder);
      item.append(dot, el('span', undefined, folder));
      legendHost.append(item);
    }
  }

  function renderElements() {
    if (!edgesLayer || !nodesLayer || !labelsLayer) return;
    edgesLayer.replaceChildren();
    labelsLayer.replaceChildren();
    for (const band of depthBands) band.replaceChildren();
    nodeElements = new Map();
    labelElements = new Map();
    edgeElements = new Map();

    const nodeIds = new Set(currentView.nodes.map(node => node.node_id));
    const nodeById = new Map(currentView.nodes.map(node => [node.node_id, node]));

    for (const edge of currentView.edges) {
      if (!nodeIds.has(edge.from_node_id) || !nodeIds.has(edge.to_node_id)) continue;
      const category = edgeCategory(edge);
      const line = svgNode('line', {
        class: `ms-gedge ms-gedge-${category}${edge.dangling ? ' ms-gedge-dangling' : ''}${edge.edge_id === selectedEdgeId ? ' selected' : ''}`,
        'data-edge-id': edge.edge_id,
      });
      const title = svgNode('title');
      const fromTitle = nodeById.get(edge.from_node_id)?.title ?? edge.from_node_id;
      const toTitle = nodeById.get(edge.to_node_id)?.title ?? edge.to_node_id;
      title.textContent = edge.kind === 'relation'
        ? `${fromTitle} → ${toTitle} · ${relationTypeLabel(edge.relation_type)}`
        : edge.kind === 'source'
          ? `来源：${fromTitle} → ${toTitle}`
          : `双链：${fromTitle} → ${toTitle}`;
      line.append(title);
      line.addEventListener('click', event => { event.stopPropagation(); hideContextMenu(); selectEdge(edge.edge_id); });
      edgesLayer.append(line);
      let label = null;
      if (edge.kind === 'relation' && currentView.nodes.length <= 160) {
        label = svgNode('text', { class: 'ms-gedge-label', 'text-anchor': 'middle', 'data-edge-id': edge.edge_id });
        label.textContent = relationTypeLabel(edge.relation_type);
        edgesLayer.append(label);
      }
      edgeElements.set(edge.edge_id, { edge, line, label });
    }

    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    for (const node of currentView.nodes) {
      const item = graphNodes.get(node.node_id);
      if (!item) continue;
      const group = svgNode('g', {
        class: `ms-gnode${node.node_type === 'source' ? ' ms-gnode-source' : ''}${node.stub ? ' ms-gnode-stub' : ''}${node.node_id === selectedNodeId ? ' selected' : ''}${node.node_id === focusId ? ' ms-focus' : ''}`,
        'data-node-id': node.node_id,
        'data-node-type': node.node_type,
        tabindex: node.node_id === (selectedNodeId ?? currentView.nodes[0]?.node_id) ? '0' : '-1',
        role: 'button',
        'aria-label': `${node.title}（${nodeTypeLabel(node.node_type)}${item.degree ? `，${item.degree} 个连接` : ''}）`,
      });
      const halo = svgNode('circle', { class: 'ms-gnode-halo', r: (item.baseR + 3.4).toFixed(2) });
      const circle = svgNode('circle', { class: 'ms-gnode-shape', r: item.baseR.toFixed(2) });
      const nodeTitle = svgNode('title');
      nodeTitle.textContent = `${node.title}${node.path ? ` · ${node.path}` : ''}`;
      group.append(halo, circle, nodeTitle);

      group.addEventListener('pointerenter', event => {
        if (dragState?.moved) return;
        hoveredId = node.node_id;
        projectAndRender();
        updateTooltipPosition(event);
      });
      group.addEventListener('pointerleave', () => { if (hoveredId === node.node_id) clearHover(); });
      group.addEventListener('pointermove', event => { if (hoveredId === node.node_id) updateTooltipPosition(event); });
      group.addEventListener('contextmenu', event => {
        event.preventDefault();
        event.stopPropagation();
        if (tooltip) tooltip.hidden = true;
        openContextMenu(node.node_id, event.clientX, event.clientY);
      });
      group.addEventListener('focus', () => {
        for (const [id, entry] of nodeElements) entry.group.setAttribute('tabindex', id === node.node_id ? '0' : '-1');
      });
      group.addEventListener('keydown', event => handleNodeKey(event, node));

      depthBands[2].append(group);
      nodeElements.set(node.node_id, { node, group, circle, halo, band: 2 });

      const shortTitle = truncate(node.title, 14);
      const label = svgNode('text', { class: 'ms-glabel', 'text-anchor': 'middle', 'data-node-id': node.node_id });
      label.textContent = shortTitle;
      label.style.display = 'none';
      labelsLayer.append(label);
      labelElements.set(node.node_id, { text: label, shortTitle, currentText: shortTitle });
    }

    root.dataset.labels = settings.showLabels;
    root.dataset.arrows = settings.showArrows ? 'true' : 'false';
    root.dataset.mode = settings.layoutMode;
    root.dataset.settled = 'true';
    projectAndRender();
    renderEdgeCard();
    ensureLoop();
  }

  function updateTooltipPosition(event) {
    if (!tooltip || !hoveredId || !stage || (contextMenu && !contextMenu.hidden)) return;
    const item = graphNodes.get(hoveredId);
    if (!item) return;
    const rect = stage.getBoundingClientRect();
    tooltip.replaceChildren();
    tooltip.append(el('b', undefined, item.node.title || item.id));
    tooltip.append(el('span', undefined, `${nodeTypeLabel(item.node.node_type)}${item.degree ? ` · ${item.degree} 个连接` : ''}`));
    if (item.node.path) tooltip.append(el('span', 'ms-graph-tooltip-path', item.node.path));
    tooltip.hidden = false;
    const left = Math.max(8, Math.min(rect.width - 236, event.clientX - rect.left + 22));
    const top = Math.max(8, Math.min(rect.height - 86, event.clientY - rect.top - 22));
    tooltip.style.left = `${left}px`;
    tooltip.style.top = `${top}px`;
  }

  function clearHover() {
    if (!hoveredId) return;
    hoveredId = null;
    if (tooltip) tooltip.hidden = true;
    projectAndRender();
    ensureLoop();
  }

  function setSelectedNode(nodeId) {
    selectedNodeId = nodeId;
    selectedEdgeId = null;
    renderEdgeCard();
    projectAndRender();
    if (nodeId) focusNodeInView(nodeId);
    else ensureLoop();
  }

  function setSelectedEdge(edgeId) {
    selectedEdgeId = edgeId;
    selectedNodeId = null;
    renderEdgeCard();
    projectAndRender();
  }

  function selectNode(nodeId) {
    setSelectedNode(nodeId);
    ws.selectGraphNode(nodeId);
  }

  function selectEdge(edgeId) {
    setSelectedEdge(edgeId);
    ws.selectGraphEdge(edgeId);
  }

  function openNode(nodeId) {
    if (!nodeId) return;
    ws.openGraphNode(nodeId);
  }

  function zoomBy(factor, anchorX = stageSize.width / 2, anchorY = stageSize.height / 2) {
    if (isSphereMode()) {
      sphereZoom = Math.max(0.55, Math.min(2.6, sphereZoom * factor));
    } else {
      const oldZ = forceZoom;
      const nextZ = Math.max(0.25, Math.min(3.5, oldZ * factor));
      const wx = (anchorX - panX) / oldZ;
      const wy = (anchorY - panY) / oldZ;
      forceZoom = nextZ;
      panX = anchorX - wx * nextZ;
      panY = anchorY - wy * nextZ;
    }
    projectAndRender();
  }

  function resetView() {
    if (isSphereMode()) {
      rotMat = state.scope === 'local' ? matIdentity() : initialRotation();
      sphereZoom = 1; velX = 0; velY = 0; focusAnim = null;
    } else {
      fitForce2D();
    }
    projectAndRender();
    ensureLoop();
  }

  function switchLayoutMode(mode) {
    const next = mode === 'force' ? 'force' : 'sphere';
    if (settings.layoutMode === next) return;
    settings.layoutMode = next;
    storeSettings(settings);
    const total = graphNodes.size;
    for (const item of graphNodes.values()) item.baseR = baseRadiusFor(item.degree, total);
    if (next === 'force') fitForce2D();
    else { velX = 0; velY = 0; focusAnim = null; }
    updateModeUI();
    projectAndRender();
    ensureLoop();
  }

  function updateModeUI() {
    const sphereMode = isSphereMode();
    root.dataset.mode = settings.layoutMode;
    for (const btn of root.querySelectorAll('[data-layout-mode]')) {
      const active = btn.dataset.layoutMode === settings.layoutMode;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', String(active));
    }
    if (rotateButton) rotateButton.hidden = !sphereMode;
    updateRotateButtonState();
    const helpPop = root.querySelector('.ms-graph-help-pop');
    if (helpPop) {
      helpPop.textContent = sphereMode
        ? '拖拽 360° 旋转球体 · 滚轮缩放 · 点击选中并转向正面 · 右键菜单 · 双击或 Enter 打开 · Esc 清除'
        : '拖空白平移 · 拖节点微调位置 · 滚轮/双指缩放 · 右键菜单 · 双击空白适配视图 · 双击节点打开';
    }
    updateStatsLine();
  }

  function updateRotateButtonState() {
    if (!rotateButton) return;
    const active = settings.autoRotate && !reducedMotion();
    rotateButton.setAttribute('aria-pressed', String(active));
    rotateButton.title = active ? '暂停自动旋转' : '开启自动旋转';
    rotateButton.setAttribute('aria-label', rotateButton.title);
    rotateButton.classList.toggle('active', active);
  }

  function containsToolbarRect(target) {
    return Boolean(target.closest?.('.ms-graph-zoom, .ms-graph-settings, .ms-graph-toolbar, .ms-graph-help-menu, .ms-graph-context-menu, .ms-graph-edge-card'));
  }

  function handleNodeKey(event, node) {
    const key = event.key;
    if (key === ' ' || key === 'Spacebar') { event.preventDefault(); event.stopPropagation(); selectNode(node.node_id); return; }
    if (key === 'Enter') { event.preventDefault(); event.stopPropagation(); selectNode(node.node_id); openNode(node.node_id); return; }
    if (key === 'Escape') { event.preventDefault(); event.stopPropagation(); hideContextMenu(); setSelectedNode(null); ws.clearGraphSelection(); return; }
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key)) return;
    event.preventDefault();
    const current = graphNodes.get(node.node_id);
    if (!current) return;
    const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[key];
    const neighborIds = [...neighborsOf(node.node_id)];
    const candidateIds = neighborIds.length ? neighborIds : currentView.nodes.map(i => i.node_id).filter(id => id !== node.node_id);
    const candidates = candidateIds.map(id => ({ id, item: graphNodes.get(id) })).filter(e => e.item);
    if (!candidates.length) return;
    candidates.sort((left, right) => {
      const score = entry => {
        const dx = entry.item.sx - current.sx;
        const dy = entry.item.sy - current.sy;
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

  function updateStatsLine() {
    const stats = root.querySelector('.ms-graph-stats');
    if (!stats) return;
    const { base, focusId } = fullGraphData();
    const dedupNote = currentView.dedupedCount > 0 ? ` · 已去重 ${currentView.dedupedCount} 条` : '';
    const modeHint = isSphereMode() ? '拖拽可 360° 旋转球体' : '拖空白平移 · 拖节点微调 · 右键节点更多操作';
    if (state.scope === 'local') {
      stats.textContent = focusId
        ? `局部图谱（${settings.localDepth} 层） · ${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边${dedupNote}`
        : '局部图谱 · 请先选择一个节点';
      return;
    }
    if (base.truncated) {
      stats.textContent = `显示 ${currentView.nodes.length} / 共 ${base.total_nodes} 个节点 · ${currentView.edges.length} / 共 ${base.total_edges} 条边（已按渲染上限展示，可用搜索/筛选或局部图谱查看全部）`;
      return;
    }
    stats.textContent = `${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边${dedupNote} · ${modeHint}`;
  }

  function buildSettingsPanel() {
    const panel = el('aside', 'ms-graph-settings');
    panel.hidden = true;
    panel.setAttribute('aria-label', '图谱设置');
    const head = el('div', 'ms-graph-settings-head');
    const close = el('button', 'ms-tool-btn');
    close.type = 'button'; close.setAttribute('aria-label', '关闭图谱设置'); close.append(iconNode('close', { size: 14 }));
    close.addEventListener('click', () => {
      panel.hidden = true;
      settingsButton?.setAttribute('aria-expanded', 'false');
    });
    head.append(el('b', undefined, '图谱设置'), close);
    panel.append(head);

    const section = (title, open = false) => {
      const box = el('details', 'ms-graph-settings-section');
      box.open = open;
      box.append(el('summary', 'ms-graph-settings-summary', title));
      panel.append(box);
      return box;
    };

    // Section 1: 筛选 (Filters)
    const filtersSec = section('筛选', true);
    const catField = el('label', 'ms-graph-field');
    catField.append(el('span', undefined, '关系类别'));
    const catSelect = el('select', 'ms-select ms-select-small');
    for (const [id, label] of [['all', '全部关系'], ['semantic', '仅 MKP 语义关系'], ['wikilink', '仅双向链接'], ['source', '仅来源关系']]) {
      const opt = el('option', undefined, label); opt.value = id;
      if (state.filters.category === id) opt.selected = true;
      catSelect.append(opt);
    }
    catSelect.addEventListener('change', () => ws.setGraphFilter({ category: catSelect.value }));
    catField.append(catSelect);
    filtersSec.append(catField);

    const relationTypes = uniqueRelationTypes(currentFull.edges);
    if (relationTypes.length) {
      const relField = el('label', 'ms-graph-field');
      relField.append(el('span', undefined, '语义细分'));
      const relSelect = el('select', 'ms-select ms-select-small');
      const allOpt = el('option', undefined, '全部语义类型'); allOpt.value = 'all'; relSelect.append(allOpt);
      for (const type of relationTypes) {
        const opt = el('option', undefined, relationTypeLabel(type)); opt.value = type;
        if (state.filters.relationType === type) opt.selected = true;
        relSelect.append(opt);
      }
      relSelect.disabled = state.filters.category !== 'all' && state.filters.category !== 'semantic';
      relSelect.addEventListener('change', () => ws.setGraphFilter({ relationType: relSelect.value }));
      relField.append(relSelect);
      filtersSec.append(relField);
    }

    const nodeTypes = uniqueNodeTypes(currentFull.nodes);
    if (nodeTypes.length > 1) {
      const ntField = el('label', 'ms-graph-field');
      ntField.append(el('span', undefined, '节点类型'));
      const ntSelect = el('select', 'ms-select ms-select-small');
      const allOpt = el('option', undefined, '全部类型'); allOpt.value = 'all'; ntSelect.append(allOpt);
      for (const type of nodeTypes) {
        const opt = el('option', undefined, nodeTypeLabel(type)); opt.value = type;
        if (state.filters.nodeType === type) opt.selected = true;
        ntSelect.append(opt);
      }
      ntSelect.addEventListener('change', () => ws.setGraphFilter({ nodeType: ntSelect.value }));
      ntField.append(ntSelect);
      filtersSec.append(ntField);
    }

    for (const [kind, label] of [['relation', '显示语义关系'], ['wikilink', '显示双向链接'], ['source', '显示来源关系']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input'); input.type = 'checkbox'; input.checked = !settings.hiddenKinds.includes(kind);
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
      const input = el('input'); input.type = 'checkbox'; input.checked = Boolean(settings[key]);
      input.addEventListener('change', () => {
        settings[key] = input.checked;
        storeSettings(settings);
        rebuildGraph({ resetViewState: false });
      });
      row.append(input, el('span', undefined, label));
      filtersSec.append(row);
    }

    // Section 2: 颜色分组 (Color Groups)
    const colorSection = section('颜色分组', false);
    const colorRow = el('label', 'ms-graph-check');
    const colorToggle = el('input'); colorToggle.type = 'checkbox'; colorToggle.checked = settings.colorByFolder;
    colorToggle.addEventListener('change', () => {
      settings.colorByFolder = colorToggle.checked;
      storeSettings(settings);
      renderLegend();
      projectAndRender();
    });
    colorRow.append(colorToggle, el('span', undefined, '按目录自动着色'));
    colorSection.append(colorRow);

    const groupsList = el('div', 'ms-graph-groups-list');
    const renderGroupsEditor = () => {
      groupsList.replaceChildren();
      for (const grp of settings.colorGroups) {
        const row = el('div', 'ms-graph-group-row');
        const swatch = el('input', 'ms-graph-color-input');
        swatch.type = 'color'; swatch.value = grp.color; swatch.title = '选择分组颜色';
        swatch.addEventListener('input', () => { grp.color = swatch.value; storeSettings(settings); renderLegend(); projectAndRender(); });

        const typeSel = el('select', 'ms-select ms-select-xs');
        for (const [v, lbl] of [['path', '目录'], ['title', '标题'], ['type', '类型']]) {
          const opt = el('option', undefined, lbl); opt.value = v;
          if (grp.matchType === v) opt.selected = true;
          typeSel.append(opt);
        }
        typeSel.addEventListener('change', () => { grp.matchType = typeSel.value; storeSettings(settings); projectAndRender(); });

        const queryInput = el('input', 'ms-input ms-input-xs');
        queryInput.type = 'text'; queryInput.value = grp.query; queryInput.placeholder = '匹配关键词';
        queryInput.addEventListener('input', () => { grp.query = queryInput.value; storeSettings(settings); renderLegend(); projectAndRender(); });

        const delBtn = el('button', 'ms-tool-btn');
        delBtn.type = 'button'; delBtn.title = '删除分组'; delBtn.append(iconNode('close', { size: 12 }));
        delBtn.addEventListener('click', () => {
          settings.colorGroups = settings.colorGroups.filter(item => item.id !== grp.id);
          storeSettings(settings);
          renderGroupsEditor();
          renderLegend();
          projectAndRender();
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

    // Section 3: 显示 (Display)
    const displaySec = section('显示', true);
    const labelField = el('label', 'ms-graph-field');
    labelField.append(el('span', undefined, '标题显示'));
    const labelSelect = el('select', 'ms-select ms-select-small');
    for (const [value, label] of [
      ['auto', '智能精简（推荐）'],
      ['hover', '仅悬停 / 选中'],
      ['always', '全部显示'],
      ['none', '隐藏标题'],
    ]) {
      const opt = el('option', undefined, label); opt.value = value;
      if (settings.showLabels === value) opt.selected = true;
      labelSelect.append(opt);
    }
    labelSelect.addEventListener('change', () => {
      settings.showLabels = labelSelect.value;
      root.dataset.labels = settings.showLabels;
      storeSettings(settings);
      projectAndRender();
    });
    labelField.append(labelSelect);
    displaySec.append(labelField);

    for (const [key, label] of [
      ['showArrows', '显示关系方向箭头'],
      ['autoRotate', '球体微速自转'],
      ['showShell', '显示球体经纬轮廓'],
    ]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input'); input.type = 'checkbox'; input.checked = Boolean(settings[key]);
      input.addEventListener('change', () => {
        settings[key] = input.checked;
        if (key === 'showArrows') root.dataset.arrows = input.checked ? 'true' : 'false';
        storeSettings(settings);
        updateRotateButtonState();
        projectAndRender();
        ensureLoop();
      });
      row.append(input, el('span', undefined, label));
      displaySec.append(row);
    }

    const addSlider = (parent, key, label, min, max, step, format, onUpdate) => {
      const field = el('label', 'ms-graph-field ms-graph-range');
      const output = el('output', undefined, format(settings[key]));
      const input = el('input');
      input.type = 'range'; input.min = String(min); input.max = String(max); input.step = String(step); input.value = String(settings[key]);
      input.setAttribute('aria-label', label);
      input.addEventListener('input', () => {
        settings[key] = Number(input.value);
        output.textContent = format(settings[key]);
        storeSettings(settings);
        onUpdate();
      });
      field.append(el('span', undefined, label), input, output);
      parent.append(field);
    };

    addSlider(displaySec, 'labelDensity', '标题疏密度', 0.4, 2.0, 0.1, v => `${Math.round(v * 100)}%`, () => projectAndRender());
    addSlider(displaySec, 'textFadeThreshold', '文字淡化阈值', 0.35, 2.2, 0.05, v => v.toFixed(2), () => projectAndRender());
    addSlider(displaySec, 'nodeSize', '节点大小', 0.6, 2.0, 0.05, v => `${Math.round(v * 100)}%`, () => {
      const total = graphNodes.size;
      for (const item of graphNodes.values()) item.baseR = baseRadiusFor(item.degree, total);
      projectAndRender();
    });
    addSlider(displaySec, 'linkThickness', '连线粗细', 0.5, 2.5, 0.1, v => v.toFixed(1), () => projectAndRender());

    // Section 4: 布局与力学 (Forces & Layout)
    const forcesSec = section('布局与力学', false);
    addSlider(forcesSec, 'centerForce', '中心力', 0.005, 0.12, 0.005, v => v.toFixed(3), () => reheatForce2D(0.45));
    addSlider(forcesSec, 'repelForce', '斥力', 120, 1200, 20, v => String(Math.round(v)), () => reheatForce2D(0.45));
    addSlider(forcesSec, 'linkForce', '连接力', 0.02, 0.24, 0.01, v => v.toFixed(2), () => reheatForce2D(0.45));
    addSlider(forcesSec, 'linkDistance', '连线距离', 40, 220, 5, v => String(Math.round(v)), () => reheatForce2D(0.45));

    const reduceRow = el('label', 'ms-graph-check');
    const reduceToggle = el('input'); reduceToggle.type = 'checkbox'; reduceToggle.checked = reducedMotion();
    reduceToggle.addEventListener('change', () => {
      settings.reduceMotion = reduceToggle.checked;
      storeSettings(settings);
      updateRotateButtonState();
      if (reduceToggle.checked) stopLoop();
      else ensureLoop();
    });
    reduceRow.append(reduceToggle, el('span', undefined, '减少动效'));
    forcesSec.append(reduceRow);

    const actions = el('div', 'ms-graph-settings-actions');
    const resetViewBtn = el('button', 'button secondary small', '重置视角');
    resetViewBtn.type = 'button';
    resetViewBtn.addEventListener('click', () => resetView());
    const resetDefaultBtn = el('button', 'button ghost small', '恢复默认');
    resetDefaultBtn.type = 'button';
    resetDefaultBtn.addEventListener('click', () => {
      Object.assign(settings, defaultGraphSettings());
      storeSettings(settings);
      paintRoot();
    });
    actions.append(resetViewBtn, resetDefaultBtn);
    panel.append(actions);
    return panel;
  }

  function rebuildGraph({ resetViewState = false } = {}) {
    if (destroyed || !stage) return;
    stopLoop();
    hideContextMenu();
    const fullBefore = fullGraphData();
    currentFull = fullBefore.full;
    const focusId = state.scope === 'local' ? (fullBefore.focusId || state.focusId || state.selectedNodeId || null) : null;
    const baseView = filterGraph(currentFull, {
      category: state.filters.category,
      relationType: state.filters.relationType,
      nodeType: state.filters.nodeType,
      focusId,
      local: state.scope === 'local',
      includeDangling: settings.showDangling,
    });
    currentView = applyLocalSettingsFilter(baseView);
    visibleEdges = currentView.edges;

    const visibleIds = new Set(currentView.nodes.map(node => node.node_id));
    if (selectedNodeId && !visibleIds.has(selectedNodeId)) selectedNodeId = null;
    if (selectedEdgeId && !currentView.edges.some(edge => edge.edge_id === selectedEdgeId)) selectedEdgeId = null;

    measureStage();
    seedNodes(focusId);
    if (resetViewState) {
      rotMat = state.scope === 'local' ? matIdentity() : initialRotation();
      sphereZoom = 1; velX = 0; velY = 0; focusAnim = null;
      fitForce2D();
    }
    renderElements();
    renderLegend();
    updateStatsLine();

    let empty = stage.querySelector('.ms-graph-empty');
    if (!empty) { empty = el('div', 'ms-graph-empty'); stage.append(empty); }
    empty.hidden = currentView.nodes.length > 0;
    empty.replaceChildren();
    if (!currentView.nodes.length) {
      empty.append(el('span', undefined, state.scope === 'local' ? '当前节点还没有可显示的局部关系。' : '当前筛选条件下没有节点。'));
    }
  }

  function paintRoot() {
    if (destroyed) return;
    destroyStage();
    root.replaceChildren();
    root.dataset.labels = settings.showLabels;
    root.dataset.arrows = settings.showArrows ? 'true' : 'false';
    root.dataset.mode = settings.layoutMode;
    stage = null; svg = null; backdropCircle = null; rimCircle = null;
    wireBackLayer = null; wireFrontLayer = null; edgesLayer = null;
    nodesLayer = null; labelsLayer = null; tooltip = null;
    contextMenu = null; edgeCard = null; noticeToast = null;
    settingsPanel = null; settingsButton = null; rotateButton = null; legendHost = null;

    const { full, focusId } = fullGraphData();
    currentFull = full;

    // Clean, low-noise primary toolbar (Graph UX V2 §8)
    const toolbar = el('div', 'ms-graph-toolbar');
    const scope = el('div', 'ms-segmented');
    scope.setAttribute('role', 'tablist');
    scope.setAttribute('aria-label', '图谱范围');
    for (const [id, label] of [['global', '全局'], ['local', '局部']]) {
      const button = el('button', state.scope === id ? 'active' : '', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.scope === id));
      button.addEventListener('click', () => { if (state.scope !== id) ws.setGraphScope(id); });
      scope.append(button);
    }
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
        btn.addEventListener('click', () => {
          if (settings.localDepth === depth) return;
          settings.localDepth = depth;
          storeSettings(settings);
          for (const sibling of depthSeg.querySelectorAll('button')) {
            const on = sibling === btn;
            sibling.classList.toggle('active', on);
            sibling.setAttribute('aria-selected', String(on));
          }
          rebuildGraph({ resetViewState: true });
        });
        depthSeg.append(btn);
      }
      const backGlobal = el('button', 'button ghost small', '返回全局');
      backGlobal.type = 'button';
      backGlobal.addEventListener('click', () => ws.setGraphScope('global'));
      toolbar.append(depthSeg, backGlobal);
    }

    const modeSeg = el('div', 'ms-segmented ms-graph-mode');
    modeSeg.setAttribute('role', 'tablist');
    modeSeg.setAttribute('aria-label', '图谱布局模式');
    for (const [id, label] of [['sphere', '三维球体'], ['force', '力导向网络']]) {
      const btn = el('button', settings.layoutMode === id ? 'active' : '', label);
      btn.type = 'button';
      btn.dataset.layoutMode = id;
      btn.setAttribute('role', 'tab');
      btn.setAttribute('aria-selected', String(settings.layoutMode === id));
      btn.addEventListener('click', () => switchLayoutMode(id));
      modeSeg.append(btn);
    }
    toolbar.append(modeSeg);

    const searchWrap = el('label', 'ms-graph-search');
    searchWrap.append(iconNode('search', { size: 13 }));
    const searchInput = el('input', 'ms-input ms-input-small');
    searchInput.type = 'search';
    searchInput.placeholder = '搜索节点';
    searchInput.setAttribute('aria-label', '搜索图谱节点');
    searchInput.value = searchQuery;
    searchInput.addEventListener('input', () => {
      searchQuery = searchInput.value;
      if (searchDebounce) clearTimeout(searchDebounce);
      searchDebounce = setTimeout(() => { projectAndRender(); ensureLoop(); }, 70);
    });
    searchInput.addEventListener('keydown', event => {
      if (event.key !== 'Enter') return;
      event.preventDefault();
      const needle = searchQuery.trim().toLowerCase();
      if (!needle) return;
      const first = currentView.nodes.find(node => `${node.title || ''} ${node.path || ''}`.toLowerCase().includes(needle));
      if (first) {
        selectNode(first.node_id);
        const entry = nodeElements.get(first.node_id);
        if (entry) {
          for (const [id, item] of nodeElements) item.group.setAttribute('tabindex', id === first.node_id ? '0' : '-1');
          entry.group.focus();
        }
      } else {
        showMiniNotice('未找到匹配的节点');
      }
    });
    searchWrap.append(searchInput);

    const refreshBtn = el('button', 'ms-tool-btn ms-graph-refresh-btn');
    refreshBtn.type = 'button'; refreshBtn.title = '刷新图谱数据'; refreshBtn.setAttribute('aria-label', '刷新图谱数据');
    refreshBtn.append(iconNode('refresh', { size: 13 }));
    refreshBtn.addEventListener('click', () => ws.reloadGraph());

    const topSettingsBtn = el('button', 'ms-tool-btn ms-graph-settings-trigger');
    topSettingsBtn.type = 'button'; topSettingsBtn.title = '图谱设置（筛选 / 分组 / 显示 / 力学）';
    topSettingsBtn.setAttribute('aria-label', '图谱设置');
    topSettingsBtn.setAttribute('aria-expanded', 'false');
    topSettingsBtn.append(iconNode('sliders', { size: 14 }));

    toolbar.append(searchWrap, refreshBtn, topSettingsBtn);
    toolbar.append(el('div', 'ms-graph-stats'));
    root.append(toolbar);

    if (ws.statusActive && !ws.statusActive() && ws.state.status) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, '当前后端不提供知识图谱'), el('p', undefined, '启用 MindSpace 后可查看当前 Space 的全局与局部知识关系。'));
      const go = el('button', 'button secondary small', '备份与切换');
      go.type = 'button'; go.addEventListener('click', () => ws.openMaintenance('maintenance'));
      box.append(go); root.append(box); return;
    }
    if (state.loading && !state.graph) { root.append(el('div', 'ms-state ms-loading', '正在读取知识图谱…')); return; }
    if (state.error) {
      const copy = localizeRuntimeError(state.error, { context: 'graph' });
      const box = el('div', 'ms-state ms-error');
      box.append(el('strong', undefined, '知识图谱不可用'), el('p', undefined, copy.message));
      appendTechnicalDetail(box, copy.detail);
      const retry = el('button', 'button secondary small', '重试');
      retry.type = 'button'; retry.addEventListener('click', () => ws.reloadGraph());
      box.append(retry); root.append(box); return;
    }
    if (state.scope === 'local') {
      if (!focusId) {
        const empty = el('div', 'ms-state');
        empty.append(el('p', undefined, '选择一个节点查看局部关系'));
        const global = el('button', 'button secondary small', '查看全局图谱');
        global.type = 'button'; global.addEventListener('click', () => ws.setGraphScope('global'));
        empty.append(global); root.append(empty); return;
      }
      const info = ws.graphDetailInfo ? ws.graphDetailInfo(focusId) : { detail: state.details?.get?.(focusId) ?? null, error: null, loading: false };
      if (!info.detail && info.error) {
        const copy = localizeRuntimeError(info.error, { context: 'graph' });
        const box = el('div', 'ms-state ms-error');
        box.append(el('strong', undefined, '无法读取当前知识'), el('p', undefined, copy.message));
        appendTechnicalDetail(box, copy.detail);
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button'; retry.addEventListener('click', () => ws.reloadGraphDetail(focusId));
        box.append(retry); root.append(box); return;
      }
      if (!info.detail && !state.loading) {
        if (!info.loading) ws.ensureGraphDetail(focusId);
        root.append(el('div', 'ms-state ms-loading', '正在读取当前知识的关系与来源…'));
        return;
      }
    }

    stage = el('div', `ms-graph-stage ${isSphereMode() ? 'ms-graph-stage-sphere' : 'ms-graph-stage-force'}`);
    stage.tabIndex = 0;
    stage.setAttribute('role', 'application');
    stage.setAttribute('aria-label', '知识图谱画布；支持三维球体与力导向网络双模式');

    svg = svgNode('svg', { class: 'ms-graph-svg' });
    const defs = svgNode('defs');
    for (const [id, color] of [
      ['ms-arrow-semantic', 'var(--text-secondary)'],
      ['ms-arrow-wikilink', 'var(--text-tertiary)'],
      ['ms-arrow-source', 'var(--text-caption)'],
    ]) {
      const marker = svgNode('marker', {
        id, viewBox: '0 0 10 10', refX: 8.5, refY: 5, markerWidth: 6, markerHeight: 6, orient: 'auto-start-reverse',
      });
      marker.append(svgNode('path', { d: 'M 0 0 L 10 5 L 0 10 z', fill: color }));
      defs.append(marker);
    }
    const sphereGrad = svgNode('radialGradient', { id: 'ms-sphere-body-grad', cx: '36%', cy: '30%', r: '70%' });
    sphereGrad.append(
      svgNode('stop', { offset: '0%', 'stop-color': 'var(--text-primary)', 'stop-opacity': '0.025' }),
      svgNode('stop', { offset: '62%', 'stop-color': 'var(--text-tertiary)', 'stop-opacity': '0.045' }),
      svgNode('stop', { offset: '92%', 'stop-color': 'var(--text-tertiary)', 'stop-opacity': '0.08' }),
      svgNode('stop', { offset: '100%', 'stop-color': 'var(--text-tertiary)', 'stop-opacity': '0.00' }),
    );
    defs.append(sphereGrad);
    svg.append(defs);

    backdropCircle = svgNode('circle', { class: 'ms-sphere-body', cx: '480', cy: '290', r: '220' });
    rimCircle = svgNode('circle', { class: 'ms-sphere-rim', cx: '480', cy: '290', r: '220' });
    wireBackLayer = svgNode('g', { class: 'ms-sphere-wire-back' });
    edgesLayer = svgNode('g', { class: 'ms-edges' });
    wireFrontLayer = svgNode('g', { class: 'ms-sphere-wire-front' });
    nodesLayer = svgNode('g', { class: 'ms-nodes' });
    labelsLayer = svgNode('g', { class: 'ms-labels' });

    wireElements = GREAT_CIRCLES.map(() => {
      const back = svgNode('path', { class: 'ms-sphere-ring-back' });
      const front = svgNode('path', { class: 'ms-sphere-ring-front' });
      wireBackLayer.append(back); wireFrontLayer.append(front);
      return { back, front };
    });

    depthBands = [];
    for (let b = 0; b < DEPTH_BANDS; b += 1) {
      const band = svgNode('g', { class: `ms-depth-band ms-depth-band-${b}` });
      nodesLayer.append(band);
      depthBands.push(band);
    }

    svg.append(backdropCircle, rimCircle, wireBackLayer, edgesLayer, wireFrontLayer, nodesLayer, labelsLayer);
    stage.append(svg);

    tooltip = el('div', 'ms-graph-tooltip'); tooltip.hidden = true;
    contextMenu = el('div', 'ms-graph-context-menu'); contextMenu.hidden = true; contextMenu.setAttribute('role', 'menu');
    edgeCard = el('div', 'ms-graph-edge-card'); edgeCard.hidden = true;
    noticeToast = el('div', 'ms-graph-notice'); noticeToast.hidden = true;
    stage.append(tooltip, contextMenu, edgeCard, noticeToast);

    const helpMenu = el('details', 'ms-graph-help-menu');
    const helpSummary = el('summary', 'ms-tool-btn ms-graph-help-btn');
    helpSummary.title = '图谱操作帮助'; helpSummary.setAttribute('aria-label', '图谱操作帮助'); helpSummary.textContent = '?';
    helpMenu.append(helpSummary, el('div', 'ms-graph-help-pop', ''));

    const zoomBox = el('div', 'ms-graph-zoom');
    const zoomButton = (label, title, handler) => {
      const btn = el('button', undefined, label);
      btn.type = 'button'; btn.title = title; btn.setAttribute('aria-label', title);
      btn.addEventListener('click', handler);
      zoomBox.append(btn);
      return btn;
    };
    zoomButton('+', '放大', () => zoomBy(1.18));
    zoomButton('−', '缩小', () => zoomBy(1 / 1.18));
    zoomButton('⌖', '重置 / 适配视图', () => resetView());

    rotateButton = el('button', undefined);
    rotateButton.type = 'button';
    rotateButton.append(iconNode('globe', { size: 14 }));
    rotateButton.addEventListener('click', () => {
      settings.autoRotate = !settings.autoRotate;
      storeSettings(settings);
      updateRotateButtonState();
      ensureLoop();
    });
    zoomBox.append(rotateButton);

    const footer = el('div', 'ms-graph-footer');
    footer.append(helpMenu, zoomBox);
    root.append(stage, footer);

    settingsPanel = buildSettingsPanel();
    settingsPanel.hidden = true;
    stage.append(settingsPanel);
    settingsButton = topSettingsBtn;
    topSettingsBtn.addEventListener('click', () => {
      settingsPanel.hidden = !settingsPanel.hidden;
      topSettingsBtn.setAttribute('aria-expanded', String(!settingsPanel.hidden));
    });

    // Unified wheel/trackpad zoom (cursor-centered in 2D force mode, smooth in 3D sphere mode)
    svg.addEventListener('wheel', event => {
      if (containsToolbarRect(event.target)) return;
      event.preventDefault();
      hideContextMenu();
      const rect = svg.getBoundingClientRect();
      const scaleStep = event.ctrlKey ? 0.008 : 0.0015;
      zoomBy(Math.exp(-event.deltaY * scaleStep), event.clientX - rect.left, event.clientY - rect.top);
    }, { passive: false });

    svg.addEventListener('pointerdown', event => {
      if (event.button !== 0 || containsToolbarRect(event.target)) return;
      hideContextMenu();
      const nodeEl = event.target.closest?.('.ms-gnode');
      focusAnim = null;
      velX = 0; velY = 0;
      dragState = {
        pointerId: event.pointerId,
        nodeId: nodeEl?.dataset?.nodeId || null,
        mode: isSphereMode() ? 'sphere' : (nodeEl ? 'node2d' : 'pan2d'),
        startX: event.clientX, startY: event.clientY,
        lastX: event.clientX, lastY: event.clientY,
        origPanX: panX, origPanY: panY,
        moved: false,
      };
      stage.classList.add('ms-dragging');
      try { svg.setPointerCapture?.(event.pointerId); } catch { /* optional */ }
      if (nodeEl) nodeEl.focus();
    });

    svg.addEventListener('pointermove', event => {
      if (!dragState) return;
      const dx = event.clientX - dragState.lastX;
      const dy = event.clientY - dragState.lastY;
      dragState.lastX = event.clientX;
      dragState.lastY = event.clientY;
      if (Math.abs(event.clientX - dragState.startX) + Math.abs(event.clientY - dragState.startY) > 4) {
        dragState.moved = true;
        if (tooltip) tooltip.hidden = true;
      }
      if (!dragState.moved) return;

      if (dragState.mode === 'sphere') {
        const sens = 1.65 / Math.max(180, spherePixelRadius());
        const ax = dx * sens; const ay = -dy * sens;
        rotMat = matMul(matRotAxis(0, 1, 0, ax), rotMat);
        rotMat = matMul(matRotAxis(1, 0, 0, ay), rotMat);
        velX = velX * 0.45 + ax * 0.55;
        velY = velY * 0.45 + ay * 0.55;
        projectAndRender();
      } else if (dragState.mode === 'pan2d') {
        panX = dragState.origPanX + (event.clientX - dragState.startX);
        panY = dragState.origPanY + (event.clientY - dragState.startY);
        projectAndRender();
      } else if (dragState.mode === 'node2d' && dragState.nodeId) {
        const item = graphNodes.get(dragState.nodeId);
        if (!item) return;
        const rect = svg.getBoundingClientRect();
        item.x2 = (event.clientX - rect.left - panX) / forceZoom;
        item.y2 = (event.clientY - rect.top - panY) / forceZoom;
        item.vx = 0; item.vy = 0;
        item.fixed2D = true;
        projectAndRender();
      }
    });

    const endPointer = event => {
      if (!dragState) return;
      const drag = dragState;
      dragState = null;
      stage?.classList.remove('ms-dragging');
      try { svg.releasePointerCapture?.(event.pointerId); } catch { /* released */ }

      if (drag.mode === 'node2d' && drag.nodeId) {
        const item = graphNodes.get(drag.nodeId);
        const isFocus = state.scope === 'local' && drag.nodeId === (state.focusId || state.selectedNodeId);
        if (item && !isFocus) item.fixed2D = false;
        if (drag.moved) { reheatForce2D(0.24); return; }
      }
      if (drag.moved) {
        if (drag.mode === 'sphere' && !reducedMotion()) ensureLoop();
        return;
      }
      if (drag.nodeId) {
        const now = performance.now();
        if (lastClick && lastClick.id === drag.nodeId && now - lastClick.time < 420) {
          lastClick = null;
          openNode(drag.nodeId);
        } else {
          lastClick = { id: drag.nodeId, time: now };
          selectNode(drag.nodeId);
        }
        return;
      }
      setSelectedNode(null);
      ws.clearGraphSelection();
    };
    svg.addEventListener('pointerup', endPointer);
    svg.addEventListener('pointercancel', endPointer);

    svg.addEventListener('dblclick', event => {
      const nodeEl = event.target.closest?.('.ms-gnode');
      if (nodeEl) { event.preventDefault(); openNode(nodeEl.dataset.nodeId); return; }
      if (!isSphereMode() && !containsToolbarRect(event.target)) {
        event.preventDefault();
        fitForce2D();
        projectAndRender();
      }
    });

    stage.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        hideContextMenu();
        setSelectedNode(null);
        ws.clearGraphSelection();
      }
    });

    rebuildGraph({ resetViewState: true });
    updateModeUI();

    observer = new ResizeObserver(entries => {
      if (destroyed || !stage) return;
      const box = entries[0]?.contentRect;
      if (!box) return;
      if (Math.abs(box.width - stageSize.width) < 12 && Math.abs(box.height - stageSize.height) < 12) return;
      measureStage();
      if (!isSphereMode()) fitForce2D();
      projectAndRender();
    });
    observer.observe(stage);
  }

  paintRoot();

  return {
    destroy() { destroyed = true; destroyStage(); },
    refresh() { paintRoot(); },
    openFind() { root.querySelector('.ms-graph-search input')?.focus(); },
  };
}
