// Interactive 3D spherical knowledge graph view (celestial globe style).
// Nodes and edges come only from the host's QueryMindSpaceGraph projection and
// the focus note's real relations/sources. Supports smooth trackball 3D
// rotation with inertia, depth cueing, density-adaptive node sizing, and
// selective anti-overlap front-hemisphere labels.
import { el, iconNode } from '../ui.mjs';
import {
  buildLocalGraph, edgeCategory, filterGraph, nodeTypeLabel, relationTypeLabel,
  uniqueNodeTypes, uniqueRelationTypes,
} from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

const SVG_NS = 'http://www.w3.org/2000/svg';
const SETTINGS_KEY = 'codeleveler.mindspace.graph.settings.v4';
const DEPTH_BANDS = 5;
const FOV = 3.25;

// Muted mineral palette balanced for both light and dark themes.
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

// --- 3x3 orthonormal rotation matrix helpers (gimbal-lock free trackball) ---
function matIdentity() {
  return [1, 0, 0, 0, 1, 0, 0, 0, 1];
}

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
  const x = ax / len;
  const y = ay / len;
  const z = az / len;
  const c = Math.cos(angle);
  const s = Math.sin(angle);
  const t = 1 - c;
  return [
    t * x * x + c, t * x * y - s * z, t * x * z + s * y,
    t * x * y + s * z, t * y * y + c, t * y * z - s * x,
    t * x * z - s * y, t * y * z + s * x, t * z * z + c,
  ];
}

function matOrthonormalize(m) {
  const r0Len = Math.hypot(m[0], m[1], m[2]) || 1;
  const x0 = m[0] / r0Len; const x1 = m[1] / r0Len; const x2 = m[2] / r0Len;
  const dot = x0 * m[3] + x1 * m[4] + x2 * m[5];
  let y0 = m[3] - dot * x0; let y1 = m[4] - dot * x1; let y2 = m[5] - dot * x2;
  const r1Len = Math.hypot(y0, y1, y2) || 1;
  y0 /= r1Len; y1 /= r1Len; y2 /= r1Len;
  const z0 = x1 * y2 - x2 * y1;
  const z1 = x2 * y0 - x0 * y2;
  const z2 = x0 * y1 - x1 * y0;
  return [x0, x1, x2, y0, y1, y2, z0, z1, z2];
}

function initialRotation() {
  const ry = matRotAxis(0, 1, 0, -0.34);
  const rx = matRotAxis(1, 0, 0, 0.22);
  return matMul(rx, ry);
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

function estimateLabelWidth(text, fontSize = 11) {
  let units = 0;
  for (let i = 0; i < text.length; i += 1) {
    units += text.charCodeAt(i) > 255 ? 1.02 : 0.58;
  }
  return Math.max(26, units * fontSize + 8);
}

function defaultGraphSettings() {
  return {
    hiddenKinds: [],
    hiddenNodeTypes: [],
    showOrphans: true,
    colorByFolder: true,
    showLabels: 'auto',
    showArrows: false,
    showShell: true,
    autoRotate: true,
    nodeSize: 1.0,
    linkThickness: 1.0,
    labelDensity: 1.0,
    reduceMotion: null,
  };
}

function loadSettings() {
  const defaults = defaultGraphSettings();
  try {
    const parsed = JSON.parse(localStorage.getItem(SETTINGS_KEY) || 'null');
    if (!parsed || typeof parsed !== 'object') return defaults;
    return {
      hiddenKinds: Array.isArray(parsed.hiddenKinds) ? parsed.hiddenKinds.filter(item => typeof item === 'string') : [],
      hiddenNodeTypes: Array.isArray(parsed.hiddenNodeTypes) ? parsed.hiddenNodeTypes.filter(item => typeof item === 'string') : [],
      showOrphans: parsed.showOrphans == null ? true : Boolean(parsed.showOrphans),
      colorByFolder: parsed.colorByFolder == null ? true : Boolean(parsed.colorByFolder),
      showLabels: ['auto', 'hover', 'always', 'none'].includes(parsed.showLabels) ? parsed.showLabels : 'auto',
      showArrows: Boolean(parsed.showArrows),
      showShell: parsed.showShell == null ? true : Boolean(parsed.showShell),
      autoRotate: parsed.autoRotate == null ? true : Boolean(parsed.autoRotate),
      nodeSize: Math.max(0.6, Math.min(2.0, Number(parsed.nodeSize) || defaults.nodeSize)),
      linkThickness: Math.max(0.5, Math.min(2.5, Number(parsed.linkThickness) || defaults.linkThickness)),
      labelDensity: Math.max(0.4, Math.min(2.0, Number(parsed.labelDensity) || defaults.labelDensity)),
      reduceMotion: parsed.reduceMotion == null ? null : Boolean(parsed.reduceMotion),
    };
  } catch { return defaults; }
}

function storeSettings(settings) {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* preference not persisted */ }
}

// Precompute 3 orthogonal great-circle ring samples on the unit sphere.
const GREAT_CIRCLES = (() => {
  const steps = 64;
  const ring = fn => {
    const pts = [];
    for (let i = 0; i <= steps; i += 1) {
      const a = (i / steps) * Math.PI * 2;
      pts.push(fn(a));
    }
    return pts;
  };
  return [
    ring(a => ({ x: Math.cos(a), y: 0, z: Math.sin(a) })), // equator
    ring(a => ({ x: Math.cos(a), y: Math.sin(a), z: 0 })), // prime meridian
    ring(a => ({ x: 0, y: Math.sin(a), z: Math.cos(a) })), // orthogonal meridian
  ];
})();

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
  let settingsPanel = null;
  let settingsButton = null;
  let rotateButton = null;
  let legendHost = null;
  let observer = null;
  let raf = 0;
  let frameCount = 0;

  let nodeElements = new Map();
  let labelElements = new Map();
  let edgeElements = new Map();
  let sphereNodes = new Map();
  let visibleEdges = [];
  let currentFull = { nodes: [], edges: [] };
  let currentView = { nodes: [], edges: [] };

  let selectedNodeId = state.selectedNodeId;
  let selectedEdgeId = state.selectedEdgeId;
  let hoveredId = null;
  let searchQuery = '';
  let stageSize = { width: 960, height: 580 };

  let rotMat = initialRotation();
  let zoom = 1;
  let velX = 0;
  let velY = 0;
  let focusAnim = null;
  let dragState = null;
  let lastClick = null;

  const systemReducedMotion = typeof window !== 'undefined' && window.matchMedia
    ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
    : false;

  function reducedMotion() {
    return settings.reduceMotion == null ? systemReducedMotion : Boolean(settings.reduceMotion);
  }

  function shouldAutoRotate() {
    if (!settings.autoRotate || reducedMotion()) return false;
    if (dragState || hoveredId || selectedNodeId || focusAnim || searchQuery.trim()) return false;
    return currentView.nodes.length > 0;
  }

  function assetLookup(assetId) {
    const list = ws.state.assetsList ?? [];
    return list.find(asset => asset.asset_id === assetId) ?? null;
  }

  function fullGraphData() {
    const base = state.graph ?? { nodes: [], edges: [], total_nodes: 0, total_edges: 0 };
    if (state.scope !== 'local') return { full: { nodes: base.nodes ?? [], edges: base.edges ?? [] }, base };
    const focusId = state.focusId || state.selectedNodeId || ws.state.lastNoteId || null;
    if (!focusId) return { full: { nodes: [], edges: [] }, base, focusId: null, detail: null };
    const detail = state.details?.get?.(focusId) ?? state.details?.[focusId] ?? null;
    const local = buildLocalGraph(base, focusId, detail, assetLookup);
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
    return { nodes, edges };
  }

  function stopLoop() {
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
  }

  function destroyStage() {
    stopLoop();
    observer?.disconnect();
    observer = null;
    dragState = null;
    focusAnim = null;
    hoveredId = null;
    nodeElements = new Map();
    labelElements = new Map();
    edgeElements = new Map();
    sphereNodes = new Map();
    wireElements = [];
    depthBands = [];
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
    return Math.min(stageSize.width, stageSize.height) * 0.41 * zoom;
  }

  function densityScaleFor(totalNodes) {
    if (totalNodes <= 24) return 1;
    return Math.max(0.56, Math.pow(24 / totalNodes, 0.23));
  }

  function baseRadiusFor(degree, totalNodes) {
    const scale = densityScaleFor(totalNodes);
    const base = (5.0 + Math.min(4.4, Math.sqrt(degree) * 1.35)) * scale;
    return Math.max(2.8, base * (settings.nodeSize || 1));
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

  function seedSphere3D(focusId) {
    sphereNodes = new Map();
    const degree = computeDegree(visibleEdges);
    const total = currentView.nodes.length;
    if (!total) return;

    const folders = [...new Set(currentView.nodes.map(n => (n.path || '').split('/')[0] || ''))].sort();
    const folderAnchor = new Map();
    for (let i = 0; i < folders.length; i += 1) {
      folderAnchor.set(folders[i], fibonacciPoint(i, Math.max(1, folders.length)));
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
    let neighborIdx = 0;
    const neighborCount = Math.max(1, ordered.length - 1);

    for (let i = 0; i < ordered.length; i += 1) {
      const node = ordered[i];
      const deg = degree.get(node.node_id) ?? 0;
      const folder = (node.path || '').split('/')[0] || '';
      const shellR = deg > 0
        ? 0.90 + 0.10 * hash01(`${node.node_id}:shell`)
        : 0.85 + 0.13 * hash01(`${node.node_id}:shell`);
      let x; let y; let z;
      if (isLocal && node.node_id === focusId) {
        x = 0; y = 0; z = 1;
      } else if (isLocal) {
        const angle = (neighborIdx / neighborCount) * Math.PI * 2 + 0.3;
        const ringPolar = 0.48 + 0.36 * ((neighborIdx % 3) / 2);
        x = Math.sin(ringPolar) * Math.cos(angle);
        y = Math.sin(ringPolar) * Math.sin(angle);
        z = Math.cos(ringPolar);
        neighborIdx += 1;
      } else {
        const fib = fibonacciPoint(i, total);
        const anchor = folderAnchor.get(folder) || fib;
        const blend = folders.length > 1 ? 0.34 : 0;
        const jx = (hash01(`${node.node_id}:x`) - 0.5) * 0.16;
        const jy = (hash01(`${node.node_id}:y`) - 0.5) * 0.16;
        const jz = (hash01(`${node.node_id}:z`) - 0.5) * 0.16;
        x = fib.x * (1 - blend) + anchor.x * blend + jx;
        y = fib.y * (1 - blend) + anchor.y * blend + jy;
        z = fib.z * (1 - blend) + anchor.z * blend + jz;
      }
      const len = Math.hypot(x, y, z) || 1;
      sphereNodes.set(node.node_id, {
        id: node.node_id,
        node,
        folder,
        degree: deg,
        baseR: baseRadiusFor(deg, total),
        shellR: isLocal && node.node_id === focusId ? 1.0 : shellR,
        fixed: isLocal && node.node_id === focusId,
        x: (x / len) * shellR,
        y: (y / len) * shellR,
        z: (z / len) * shellR,
        fx: 0, fy: 0, fz: 0,
        rx: 0, ry: 0, rz: 0,
        sx: 0, sy: 0, sr: 4, depth01: 0.5,
      });
    }

    relaxSphere3D();
  }

  // Fast 3D spherical force relaxation so linked clusters coalesce naturally
  // while the whole constellation preserves a crisp 3D spherical shell.
  function relaxSphere3D() {
    const list = [...sphereNodes.values()];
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
        const jStart = i + 1;
        for (let j = jStart; j < total; j += sampleStride) {
          const b = list[j];
          let dx = b.x - a.x;
          let dy = b.y - a.y;
          let dz = b.z - a.z;
          let d2 = dx * dx + dy * dy + dz * dz;
          if (d2 < 0.0004) { dx = 0.02; dy = 0.01; dz = 0.015; d2 = 0.000725; }
          const inv = (repulseStrength * sampleStride) / (d2 + 0.022);
          const dist = Math.sqrt(d2);
          const ux = (dx / dist) * inv;
          const uy = (dy / dist) * inv;
          const uz = (dz / dist) * inv;
          if (!a.fixed) { a.fx -= ux; a.fy -= uy; a.fz -= uz; }
          if (!b.fixed) { b.fx += ux; b.fy += uy; b.fz += uz; }
        }
      }

      for (const edge of visibleEdges) {
        const a = sphereNodes.get(edge.from_node_id);
        const b = sphereNodes.get(edge.to_node_id);
        if (!a || !b) continue;
        const dx = b.x - a.x;
        const dy = b.y - a.y;
        const dz = b.z - a.z;
        const dist = Math.hypot(dx, dy, dz) || 0.001;
        const pull = (dist - desiredChord) * linkStrength;
        const ux = (dx / dist) * pull;
        const uy = (dy / dist) * pull;
        const uz = (dz / dist) * pull;
        if (!a.fixed) { a.fx += ux; a.fy += uy; a.fz += uz; }
        if (!b.fixed) { b.fx -= ux; b.fy -= uy; b.fz -= uz; }
      }

      for (const item of list) {
        if (item.fixed) continue;
        const step = Math.hypot(item.fx, item.fy, item.fz);
        const cap = 0.14 * cool;
        const scale = step > cap ? cap / step : cool;
        item.x += item.fx * scale;
        item.y += item.fy * scale;
        item.z += item.fz * scale;
        const len = Math.hypot(item.x, item.y, item.z) || 1;
        item.x = (item.x / len) * item.shellR;
        item.y = (item.y / len) * item.shellR;
        item.z = (item.z / len) * item.shellR;
      }
    }
  }

  function buildWirePaths(cx, cy, spherePx) {
    const show = settings.showShell && currentView.nodes.length > 0;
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
      if (!show) {
        pair.back.style.display = 'none';
        pair.front.style.display = 'none';
        continue;
      }
      pair.back.style.display = '';
      pair.front.style.display = '';
      pair.back.style.opacity = String((0.06 * densityFade).toFixed(3));
      pair.front.style.opacity = String((0.13 * densityFade).toFixed(3));
      const pts = GREAT_CIRCLES[i];
      let dBack = '';
      let dFront = '';
      let prevFront = null;
      for (let j = 0; j < pts.length; j += 1) {
        const p = rotatePoint(rotMat, pts[j].x, pts[j].y, pts[j].z);
        const persp = FOV / (FOV - p.z);
        const sx = cx + p.x * spherePx * persp;
        const sy = cy + p.y * spherePx * persp;
        const isFront = p.z >= 0;
        const cmd = `${prevFront === isFront ? 'L' : 'M'}${sx.toFixed(1)} ${sy.toFixed(1)}`;
        if (isFront) dFront += cmd;
        else dBack += cmd;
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
    const cx = stageSize.width / 2;
    const cy = stageSize.height / 2;
    const spherePx = spherePixelRadius();
    const zoomSizeFactor = Math.pow(zoom, 0.35);

    buildWirePaths(cx, cy, spherePx);

    const { query, matched, hoverNeighbors, selectNeighbors } = activeFilterSets();
    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    const hasHighlight = Boolean(hoveredId || query);

    // 1. Project every node in 3D -> 2D perspective.
    for (const item of sphereNodes.values()) {
      const p = rotatePoint(rotMat, item.x, item.y, item.z);
      const persp = FOV / (FOV - p.z);
      item.rx = p.x;
      item.ry = p.y;
      item.rz = p.z;
      item.sx = cx + p.x * spherePx * persp;
      item.sy = cy + p.y * spherePx * persp;
      item.depth01 = Math.max(0, Math.min(1, (p.z + 1) * 0.5));
      item.sr = Math.max(2.1, item.baseR * (0.68 + 0.46 * item.depth01) * zoomSizeFactor);
    }

    // 2. Update edges with depth-cued opacity.
    const baseEdgeW = (settings.linkThickness || 1) * (currentView.nodes.length > 100 ? 0.72 : 0.9);
    for (const entry of edgeElements.values()) {
      if (entry.labelOnly) continue;
      const from = sphereNodes.get(entry.edge.from_node_id);
      const to = sphereNodes.get(entry.edge.to_node_id);
      if (!from || !to) continue;
      const zMid = (from.depth01 + to.depth01) * 0.5;
      const isHoverEdge = Boolean(hoveredId) && (entry.edge.from_node_id === hoveredId || entry.edge.to_node_id === hoveredId);
      const isSelEdge = Boolean(selectedNodeId) && (entry.edge.from_node_id === selectedNodeId || entry.edge.to_node_id === selectedNodeId);
      const isActive = isHoverEdge || isSelEdge || entry.edge.edge_id === selectedEdgeId;
      const isDim = hasHighlight && !isHoverEdge && !(query && matched.has(entry.edge.from_node_id) && matched.has(entry.edge.to_node_id));

      entry.line.setAttribute('x1', from.sx.toFixed(1));
      entry.line.setAttribute('y1', from.sy.toFixed(1));
      entry.line.setAttribute('x2', to.sx.toFixed(1));
      entry.line.setAttribute('y2', to.sy.toFixed(1));
      entry.line.classList.toggle('active', isActive);
      entry.line.classList.toggle('ms-dim', isDim);

      let opacity;
      if (isActive) opacity = 0.78;
      else if (isDim) opacity = 0.035;
      else opacity = 0.055 + 0.25 * Math.pow(zMid, 1.4);
      entry.line.style.strokeOpacity = opacity.toFixed(3);
      entry.line.style.strokeWidth = `${(isActive ? baseEdgeW * 1.55 : baseEdgeW * (0.72 + 0.4 * zMid)).toFixed(2)}px`;

      if (entry.label) {
        entry.label.setAttribute('x', ((from.sx + to.sx) * 0.5).toFixed(1));
        entry.label.setAttribute('y', ((from.sy + to.sy) * 0.5 - 5).toFixed(1));
        entry.label.style.opacity = isActive ? '0.92' : '0';
      }
    }

    // 3. Update nodes + move across 5 depth bands only when depth band changes.
    for (const [id, entry] of nodeElements) {
      const item = sphereNodes.get(id);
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
        : Math.max(0, Math.min(DEPTH_BANDS - 1, Math.floor(item.depth01 * DEPTH_BANDS)));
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
      else if (isNeighbor || isSelNeighbor || isFocus) alpha = Math.max(0.75, 0.3 + 0.7 * item.depth01);
      else if (isDim) alpha = 0.08 + 0.08 * item.depth01;
      else alpha = 0.18 + 0.80 * Math.pow(item.depth01, 1.25);
      entry.group.style.opacity = alpha.toFixed(3);

      entry.group.classList.toggle('ms-hovered', isHover);
      entry.group.classList.toggle('ms-neighbor', isNeighbor);
      entry.group.classList.toggle('selected', isSelected);
      entry.group.classList.toggle('ms-focus', isFocus);
      entry.group.classList.toggle('ms-match', isMatch);
      entry.group.classList.toggle('ms-dim', isDim);
      if (settings.colorByFolder && item.folder) {
        entry.group.classList.add('ms-colored');
        entry.group.style.setProperty('--folder-color', folderColor(item.folder));
      } else {
        entry.group.classList.remove('ms-colored');
        entry.group.style.removeProperty('--folder-color');
      }
    }

    // 4. Selective, collision-free front-hemisphere labels.
    updateSelectiveLabels({ query, matched, hoverNeighbors, focusId });
  }

  function updateSelectiveLabels({ query, matched, hoverNeighbors, focusId }) {
    if (!labelsLayer) return;
    if (settings.showLabels === 'none') {
      for (const entry of labelElements.values()) entry.text.style.display = 'none';
      return;
    }

    const total = currentView.nodes.length;
    const placedBoxes = [];
    const shown = new Map();

    const tryPlace = (id, opacity, emphasis, checkOverlap) => {
      if (shown.has(id)) return false;
      const item = sphereNodes.get(id);
      const entry = labelElements.get(id);
      if (!item || !entry) return false;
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
        .map(id => sphereNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.rz - a.rz);
      for (const item of matches.slice(0, 10)) tryPlace(item.id, 1, true, true);
    }

    // Priority 2: hovered node's direct neighbors (collision-checked).
    if (hoveredId) {
      const neighbors = [...hoverNeighbors]
        .map(id => sphereNodes.get(id))
        .filter(Boolean)
        .sort((a, b) => b.rz - a.rz);
      let placedNeighbors = 0;
      for (const item of neighbors) {
        if (placedNeighbors >= 6) break;
        if (tryPlace(item.id, 0.92, false, true)) placedNeighbors += 1;
      }
    }

    // Priority 3: ambient front-hemisphere hub labels (only when not filtering).
    if (!query && !hoveredId && (settings.showLabels === 'auto' || settings.showLabels === 'always')) {
      const isAll = settings.showLabels === 'always';
      let baseCap;
      if (isAll) baseCap = Math.min(80, total);
      else if (total <= 10) baseCap = 4;
      else if (total <= 25) baseCap = 6;
      else if (total <= 60) baseCap = 10;
      else if (total <= 140) baseCap = 14;
      else baseCap = 18;
      const zoomBoost = zoom > 1.2 ? Math.round((zoom - 1.15) * 6) : 0;
      const ambientCap = isAll
        ? baseCap
        : Math.max(3, Math.min(26, Math.round((baseCap + zoomBoost) * (settings.labelDensity || 1))));
      const minZ = isAll ? -0.15 : 0.22;

      const candidates = [...sphereNodes.values()]
        .filter(item => item.rz > minZ)
        .sort((a, b) => {
          const sa = a.degree * 2.4 + a.rz * 1.9;
          const sb = b.degree * 2.4 + b.rz * 1.9;
          return sb - sa;
        });

      let placed = 0;
      for (const item of candidates) {
        if (placed >= ambientCap) break;
        const fade = isAll
          ? Math.max(0.28, Math.min(0.95, (item.rz + 0.2) / 0.7))
          : Math.max(0, Math.min(0.92, (item.rz - minZ) / 0.36));
        if (fade <= 0.04) continue;
        if (tryPlace(item.id, fade, false, !isAll)) placed += 1;
      }
    }

    for (const [id, entry] of labelElements) {
      const spec = shown.get(id);
      if (!spec) {
        entry.text.style.display = 'none';
        continue;
      }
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

  function startFocusToNode(nodeId) {
    const item = sphereNodes.get(nodeId);
    if (!item || reducedMotion()) return;
    const p = rotatePoint(rotMat, item.x, item.y, item.z);
    const len = Math.hypot(p.x, p.y, p.z) || 1;
    const ux = p.x / len; const uy = p.y / len; const uz = p.z / len;
    if (uz > 0.86) return;
    // Rotation axis = currentVec x (0, 0, 1) = (uy, -ux, 0).
    let ax = uy; let ay = -ux; const az = 0;
    const sinA = Math.hypot(ax, ay);
    if (sinA < 1e-4) { ax = 0; ay = 1; }
    const angle = Math.acos(Math.max(-1, Math.min(1, uz)));
    focusAnim = { ax, ay, az, remaining: angle, total: angle };
    velX = 0; velY = 0;
    ensureLoop();
  }

  function stepAnimation() {
    raf = 0;
    if (destroyed || !stage) return;
    let moved = false;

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
        velX *= 0.935;
        velY *= 0.935;
        moved = true;
      } else {
        velX = 0;
        velY = 0;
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
  }

  function ensureLoop() {
    if (destroyed || raf) return;
    if (focusAnim || Math.abs(velX) > 0.00025 || Math.abs(velY) > 0.00025 || shouldAutoRotate()) {
      raf = requestAnimationFrame(stepAnimation);
    }
  }

  function renderLegend() {
    if (!legendHost) return;
    legendHost.replaceChildren();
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
        'marker-end': `url(#ms-arrow-${category === 'semantic' ? 'semantic' : category === 'source' ? 'source' : 'wikilink'})`,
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
      line.addEventListener('click', event => { event.stopPropagation(); selectEdge(edge.edge_id); });
      edgesLayer.append(line);
      let label = null;
      if (edge.kind === 'relation' && currentView.nodes.length <= 140) {
        label = svgNode('text', { class: 'ms-gedge-label', 'text-anchor': 'middle', 'data-edge-id': edge.edge_id });
        label.textContent = relationTypeLabel(edge.relation_type);
        edgesLayer.append(label);
      }
      edgeElements.set(edge.edge_id, { edge, line, label, labelOnly: false });
    }

    const focusId = state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null;
    for (const node of currentView.nodes) {
      const item = sphereNodes.get(node.node_id);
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
    root.dataset.settled = 'true';
    projectAndRender();
    ensureLoop();
  }

  function updateTooltipPosition(event) {
    if (!tooltip || !hoveredId || !stage) return;
    const item = sphereNodes.get(hoveredId);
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
    projectAndRender();
    if (nodeId) startFocusToNode(nodeId);
    else ensureLoop();
  }

  function setSelectedEdge(edgeId) {
    selectedEdgeId = edgeId;
    selectedNodeId = null;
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

  function zoomBy(factor) {
    zoom = Math.max(0.55, Math.min(2.6, zoom * factor));
    if (stage) stage.dataset.zoom = zoom.toFixed(2);
    projectAndRender();
  }

  function resetView() {
    rotMat = state.scope === 'local' ? matIdentity() : initialRotation();
    zoom = 1;
    velX = 0;
    velY = 0;
    focusAnim = null;
    if (stage) stage.dataset.zoom = '1.00';
    projectAndRender();
    ensureLoop();
  }

  function containsToolbarRect(target) {
    return Boolean(target.closest?.('.ms-graph-zoom, .ms-graph-settings, .ms-graph-toolbar, .ms-graph-help-menu'));
  }

  function handleNodeKey(event, node) {
    const key = event.key;
    if (key === ' ' || key === 'Spacebar') {
      event.preventDefault(); event.stopPropagation(); selectNode(node.node_id); return;
    }
    if (key === 'Enter') {
      event.preventDefault(); event.stopPropagation(); selectNode(node.node_id); openNode(node.node_id); return;
    }
    if (key === 'Escape') {
      event.preventDefault(); event.stopPropagation(); setSelectedNode(null); ws.clearGraphSelection(); return;
    }
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key)) return;
    event.preventDefault();
    const current = sphereNodes.get(node.node_id);
    if (!current) return;
    const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[key];
    const neighborIds = [...neighborsOf(node.node_id)];
    const candidateIds = neighborIds.length ? neighborIds : currentView.nodes.map(i => i.node_id).filter(id => id !== node.node_id);
    const candidates = candidateIds.map(id => ({ id, item: sphereNodes.get(id) })).filter(e => e.item);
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

  function updateRotateButtonState() {
    if (!rotateButton) return;
    const active = settings.autoRotate && !reducedMotion();
    rotateButton.setAttribute('aria-pressed', String(active));
    rotateButton.title = active ? '暂停自动旋转' : '开启自动旋转';
    rotateButton.setAttribute('aria-label', rotateButton.title);
    rotateButton.classList.toggle('active', active);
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
    head.append(el('b', undefined, '球体图谱设置'), close);
    panel.append(head);

    const section = (title, open = true) => {
      const box = el('details', 'ms-graph-settings-section');
      box.open = open;
      box.append(el('summary', 'ms-graph-settings-summary', title));
      panel.append(box);
      return box;
    };

    const kinds = section('筛选关系类型');
    for (const [kind, label] of [['relation', '语义关系'], ['wikilink', '双向链接'], ['source', '来源']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox'; input.dataset.kind = kind;
      input.checked = !settings.hiddenKinds.includes(kind);
      input.addEventListener('change', () => {
        const hidden = new Set(settings.hiddenKinds);
        if (input.checked) hidden.delete(kind); else hidden.add(kind);
        settings.hiddenKinds = [...hidden];
        storeSettings(settings);
        rebuildGraph({ resetRotation: false });
      });
      row.append(input, el('span', undefined, label));
      kinds.append(row);
    }

    const nodeTypes = section('筛选节点类型');
    for (const [type, label] of [['note', '笔记'], ['asset', '资料'], ['source', '来源记录']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox'; input.dataset.nodeType = type;
      input.checked = !settings.hiddenNodeTypes.includes(type);
      input.addEventListener('change', () => {
        const hidden = new Set(settings.hiddenNodeTypes);
        if (input.checked) hidden.delete(type); else hidden.add(type);
        settings.hiddenNodeTypes = [...hidden];
        storeSettings(settings);
        rebuildGraph({ resetRotation: false });
      });
      row.append(input, el('span', undefined, label));
      nodeTypes.append(row);
    }
    const orphanRow = el('label', 'ms-graph-check');
    const orphanToggle = el('input');
    orphanToggle.type = 'checkbox'; orphanToggle.checked = settings.showOrphans;
    orphanToggle.addEventListener('change', () => {
      settings.showOrphans = orphanToggle.checked;
      storeSettings(settings);
      rebuildGraph({ resetRotation: false });
    });
    orphanRow.append(orphanToggle, el('span', undefined, '显示孤立节点'));
    nodeTypes.append(orphanRow);

    const colorSection = section('颜色分组');
    const colorRow = el('label', 'ms-graph-check');
    const colorToggle = el('input');
    colorToggle.type = 'checkbox'; colorToggle.checked = settings.colorByFolder;
    colorToggle.addEventListener('change', () => {
      settings.colorByFolder = colorToggle.checked;
      storeSettings(settings);
      renderLegend();
      projectAndRender();
    });
    colorRow.append(colorToggle, el('span', undefined, '按文件夹着色'));
    colorSection.append(colorRow);
    legendHost = el('div', 'ms-graph-legend');
    colorSection.append(legendHost);

    const appearance = section('球体与标题外观');
    const labelField = el('label', 'ms-graph-field');
    labelField.append(el('span', undefined, '标题显示'));
    const labelSelect = el('select', 'ms-select ms-select-small');
    for (const [value, label] of [
      ['auto', '智能精简（推荐）'],
      ['hover', '仅悬停 / 选中'],
      ['always', '前景全部显示'],
      ['none', '隐藏标题'],
    ]) {
      const option = el('option', undefined, label);
      option.value = value;
      if (settings.showLabels === value) option.selected = true;
      labelSelect.append(option);
    }
    labelSelect.addEventListener('change', () => {
      settings.showLabels = labelSelect.value;
      root.dataset.labels = settings.showLabels;
      storeSettings(settings);
      projectAndRender();
    });
    labelField.append(labelSelect);
    appearance.append(labelField);

    for (const [key, label] of [
      ['autoRotate', '微速自动旋转'],
      ['showShell', '显示球体经纬轮廓'],
      ['showArrows', '显示关系方向箭头'],
    ]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox'; input.checked = Boolean(settings[key]);
      input.addEventListener('change', () => {
        settings[key] = input.checked;
        if (key === 'showArrows') root.dataset.arrows = input.checked ? 'true' : 'false';
        storeSettings(settings);
        updateRotateButtonState();
        projectAndRender();
        ensureLoop();
      });
      row.append(input, el('span', undefined, label));
      appearance.append(row);
    }

    for (const [key, label, min, max, step, format, onUpdate] of [
      ['labelDensity', '标题疏密度', 0.4, 2.0, 0.1, v => `${Math.round(v * 100)}%`, () => projectAndRender()],
      ['nodeSize', '星点大小', 0.6, 2.0, 0.05, v => `${Math.round(v * 100)}%`, () => {
        const total = sphereNodes.size;
        for (const item of sphereNodes.values()) item.baseR = baseRadiusFor(item.degree, total);
        projectAndRender();
      }],
      ['linkThickness', '连线粗细', 0.5, 2.5, 0.1, v => v.toFixed(1), () => projectAndRender()],
    ]) {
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
      appearance.append(field);
    }

    const reduceRow = el('label', 'ms-graph-check');
    const reduceToggle = el('input');
    reduceToggle.type = 'checkbox'; reduceToggle.checked = reducedMotion();
    reduceToggle.addEventListener('change', () => {
      settings.reduceMotion = reduceToggle.checked;
      storeSettings(settings);
      updateRotateButtonState();
      if (reduceToggle.checked) stopLoop();
      else ensureLoop();
    });
    reduceRow.append(reduceToggle, el('span', undefined, '减少动效'));
    appearance.append(reduceRow);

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

  function rebuildGraph({ resetRotation = false } = {}) {
    if (destroyed || !stage) return;
    stopLoop();
    const fullBefore = fullGraphData();
    currentFull = fullBefore.full;
    const focusId = state.scope === 'local' ? (fullBefore.focusId || state.focusId || state.selectedNodeId || null) : null;
    const baseView = filterGraph(currentFull, {
      category: state.filters.category,
      relationType: state.filters.relationType,
      nodeType: state.filters.nodeType,
      focusId,
      local: state.scope === 'local',
    });
    currentView = applyLocalSettingsFilter({ nodes: baseView.nodes, edges: baseView.edges });
    visibleEdges = currentView.edges;

    const visibleIds = new Set(currentView.nodes.map(node => node.node_id));
    if (selectedNodeId && !visibleIds.has(selectedNodeId)) selectedNodeId = null;
    if (selectedEdgeId && !currentView.edges.some(edge => edge.edge_id === selectedEdgeId)) selectedEdgeId = null;

    if (resetRotation) {
      rotMat = state.scope === 'local' ? matIdentity() : initialRotation();
      zoom = 1;
      velX = 0;
      velY = 0;
      focusAnim = null;
    }

    measureStage();
    seedSphere3D(focusId);
    renderElements();
    renderLegend();

    const stats = root.querySelector('.ms-graph-stats');
    if (stats) {
      if (state.scope === 'local') {
        stats.textContent = focusId
          ? `局部球体 · ${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边`
          : '局部球体 · 请选择节点';
      } else if (fullBefore.base.truncated) {
        stats.textContent = `显示 ${currentView.nodes.length} / 共 ${fullBefore.base.total_nodes} 个节点 · ${currentView.edges.length} / 共 ${fullBefore.base.total_edges} 条边`;
      } else {
        stats.textContent = `${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边 · 拖拽可 360° 旋转球体`;
      }
    }

    let empty = stage.querySelector('.ms-graph-empty');
    if (!empty) {
      empty = el('div', 'ms-graph-empty');
      stage.append(empty);
    }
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
    stage = null;
    svg = null;
    backdropCircle = null;
    rimCircle = null;
    wireBackLayer = null;
    wireFrontLayer = null;
    edgesLayer = null;
    nodesLayer = null;
    labelsLayer = null;
    tooltip = null;
    settingsPanel = null;
    settingsButton = null;
    rotateButton = null;
    legendHost = null;

    const { full, focusId } = fullGraphData();
    currentFull = full;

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

    const category = el('select', 'ms-select ms-select-small');
    category.setAttribute('aria-label', '关系类型过滤');
    for (const [id, label] of [['all', '全部关系'], ['semantic', '语义关系'], ['wikilink', '双链导航'], ['source', '来源']]) {
      const option = el('option', undefined, label);
      option.value = id;
      if (state.filters.category === id) option.selected = true;
      category.append(option);
    }
    category.addEventListener('change', () => ws.setGraphFilter({ category: category.value }));
    toolbar.append(category);

    const relationTypes = uniqueRelationTypes(full.edges);
    if (relationTypes.length) {
      const relationSelect = el('select', 'ms-select ms-select-small');
      relationSelect.setAttribute('aria-label', '语义关系类型');
      const all = el('option', undefined, '全部语义类型');
      all.value = 'all';
      relationSelect.append(all);
      for (const type of relationTypes) {
        const option = el('option', undefined, relationTypeLabel(type));
        option.value = type;
        if (state.filters.relationType === type) option.selected = true;
        relationSelect.append(option);
      }
      relationSelect.disabled = state.filters.category !== 'all' && state.filters.category !== 'semantic';
      relationSelect.addEventListener('change', () => ws.setGraphFilter({ relationType: relationSelect.value }));
      toolbar.append(relationSelect);
    }

    const nodeTypes = uniqueNodeTypes(full.nodes);
    if (nodeTypes.length > 1) {
      const nodeSelect = el('select', 'ms-select ms-select-small');
      nodeSelect.setAttribute('aria-label', '节点类型过滤');
      const all = el('option', undefined, '全部节点类型');
      all.value = 'all';
      nodeSelect.append(all);
      for (const type of nodeTypes) {
        const option = el('option', undefined, nodeTypeLabel(type));
        option.value = type;
        if (state.filters.nodeType === type) option.selected = true;
        nodeSelect.append(option);
      }
      nodeSelect.addEventListener('change', () => ws.setGraphFilter({ nodeType: nodeSelect.value }));
      toolbar.append(nodeSelect);
    }

    const searchWrap = el('label', 'ms-graph-search');
    searchWrap.append(iconNode('search', { size: 13 }));
    const searchInput = el('input', 'ms-input ms-input-small');
    searchInput.type = 'search';
    searchInput.placeholder = '搜索节点';
    searchInput.setAttribute('aria-label', '搜索图谱节点');
    searchInput.value = searchQuery;
    searchInput.addEventListener('input', () => {
      searchQuery = searchInput.value;
      projectAndRender();
      ensureLoop();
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
      }
    });
    searchWrap.append(searchInput);

    const refreshBtn = el('button', 'ms-tool-btn ms-graph-refresh-btn');
    refreshBtn.type = 'button';
    refreshBtn.title = '刷新图谱数据';
    refreshBtn.setAttribute('aria-label', '刷新图谱数据');
    refreshBtn.append(iconNode('refresh', { size: 13 }));
    refreshBtn.addEventListener('click', () => ws.reloadGraph());
    toolbar.append(searchWrap, refreshBtn);

    const statsLine = el('div', 'ms-graph-stats');
    toolbar.append(statsLine);
    root.append(toolbar);

    if (ws.statusActive && !ws.statusActive() && ws.state.status) {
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
    if (state.scope === 'local') {
      if (!focusId) {
        const empty = el('div', 'ms-state');
        empty.append(el('p', undefined, '选择一个节点查看局部关系'));
        const global = el('button', 'button secondary small', '查看全局图谱');
        global.type = 'button';
        global.addEventListener('click', () => ws.setGraphScope('global'));
        empty.append(global);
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
        box.append(retry);
        root.append(box);
        return;
      }
      if (!info.detail && !state.loading) {
        if (!info.loading) ws.ensureGraphDetail(focusId);
        root.append(el('div', 'ms-state ms-loading', '正在读取当前知识的关系与来源…'));
        return;
      }
    }

    stage = el('div', 'ms-graph-stage ms-graph-stage-sphere');
    stage.tabIndex = 0;
    stage.setAttribute('role', 'application');
    stage.setAttribute('aria-label', '三维知识球体图谱；拖拽旋转球体，滚轮缩放，点击选中节点，双击或 Enter 打开');

    svg = svgNode('svg', { class: 'ms-graph-svg' });
    const defs = svgNode('defs');
    for (const [id, color] of [
      ['ms-arrow-semantic', 'var(--text-secondary)'],
      ['ms-arrow-wikilink', 'var(--text-tertiary)'],
      ['ms-arrow-source', 'var(--text-caption)'],
    ]) {
      const marker = svgNode('marker', {
        id, viewBox: '0 0 10 10', refX: 9, refY: 5, markerWidth: 6.5, markerHeight: 6.5, orient: 'auto-start-reverse',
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
      wireBackLayer.append(back);
      wireFrontLayer.append(front);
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

    tooltip = el('div', 'ms-graph-tooltip');
    tooltip.hidden = true;
    stage.append(tooltip);

    const helpMenu = el('details', 'ms-graph-help-menu');
    const helpSummary = el('summary', 'ms-tool-btn ms-graph-help-btn');
    helpSummary.title = '图谱操作帮助';
    helpSummary.setAttribute('aria-label', '图谱操作帮助');
    helpSummary.textContent = '?';
    const helpPop = el('div', 'ms-graph-help-pop', '拖拽 360° 旋转球体 · 滚轮缩放 · 点击选中并转向正面 · 双击或 Enter 打开笔记 · Esc 清除选中');
    helpMenu.append(helpSummary, helpPop);

    const zoomBox = el('div', 'ms-graph-zoom');
    const zoomButton = (label, title, handler) => {
      const button = el('button', undefined, label);
      button.type = 'button';
      button.title = title;
      button.setAttribute('aria-label', title);
      button.addEventListener('click', handler);
      zoomBox.append(button);
      return button;
    };
    zoomButton('+', '放大', () => zoomBy(1.18));
    zoomButton('−', '缩小', () => zoomBy(1 / 1.18));
    zoomButton('⌖', '重置视角', () => resetView());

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
    updateRotateButtonState();

    const settingsToggle = el('button', undefined);
    settingsToggle.type = 'button';
    settingsToggle.title = '图谱设置';
    settingsToggle.setAttribute('aria-label', '图谱设置');
    settingsToggle.setAttribute('aria-expanded', 'false');
    settingsToggle.append(iconNode('sliders', { size: 14 }));
    zoomBox.append(settingsToggle);
    settingsButton = settingsToggle;

    const footer = el('div', 'ms-graph-footer');
    footer.append(helpMenu, zoomBox);
    root.append(stage, footer);

    settingsPanel = buildSettingsPanel();
    settingsPanel.hidden = true;
    stage.append(settingsPanel);
    settingsToggle.addEventListener('click', () => {
      settingsPanel.hidden = !settingsPanel.hidden;
      settingsToggle.setAttribute('aria-expanded', String(!settingsPanel.hidden));
    });

    // 3D trackball drag rotation + zoom + node click/dblclick.
    svg.addEventListener('wheel', event => {
      if (containsToolbarRect(event.target)) return;
      event.preventDefault();
      zoomBy(Math.exp(-event.deltaY * 0.0014));
    }, { passive: false });


    svg.addEventListener('pointerdown', event => {
      if (event.button !== 0 || containsToolbarRect(event.target)) return;
      const nodeEl = event.target.closest?.('.ms-gnode');
      focusAnim = null;
      velX = 0;
      velY = 0;
      dragState = {
        pointerId: event.pointerId,
        nodeId: nodeEl?.dataset?.nodeId || null,
        startX: event.clientX,
        startY: event.clientY,
        lastX: event.clientX,
        lastY: event.clientY,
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
      const sens = 1.65 / Math.max(180, spherePixelRadius());
      const ax = dx * sens;
      const ay = -dy * sens;
      rotMat = matMul(matRotAxis(0, 1, 0, ax), rotMat);
      rotMat = matMul(matRotAxis(1, 0, 0, ay), rotMat);
      velX = velX * 0.45 + ax * 0.55;
      velY = velY * 0.45 + ay * 0.55;
      projectAndRender();
    });

    const endPointer = event => {
      if (!dragState) return;
      const drag = dragState;
      dragState = null;
      stage?.classList.remove('ms-dragging');
      try { svg.releasePointerCapture?.(event.pointerId); } catch { /* released */ }

      if (drag.moved) {
        if (!reducedMotion()) ensureLoop();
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
      if (!nodeEl) return;
      event.preventDefault();
      openNode(nodeEl.dataset.nodeId);
    });

    stage.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setSelectedNode(null);
        ws.clearGraphSelection();
      }
    });

    rebuildGraph({ resetRotation: true });

    observer = new ResizeObserver(entries => {
      if (destroyed || !stage) return;
      const box = entries[0]?.contentRect;
      if (!box) return;
      if (Math.abs(box.width - stageSize.width) < 12 && Math.abs(box.height - stageSize.height) < 12) return;
      measureStage();
      projectAndRender();
    });
    observer.observe(stage);
  }

  paintRoot();

  return {
    destroy() {
      destroyed = true;
      destroyStage();
    },
    refresh() { paintRoot(); },
    openFind() {},
  };
}
