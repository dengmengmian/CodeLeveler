// Interactive knowledge graph view. Nodes and edges come only from the host's
// QueryMindSpaceGraph projection and the focus note's real relations/sources.
// Wikilinks stay navigation edges; semantic relations keep their own type and
// direction; source edges are drawn dashed to explicit source records.
import { el, iconNode } from '../ui.mjs';
import {
  buildLocalGraph, edgeCategory, filterGraph, nodeTypeLabel, relationTypeLabel,
  uniqueNodeTypes, uniqueRelationTypes, shortId,
} from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

const SVG_NS = 'http://www.w3.org/2000/svg';
const SETTINGS_KEY = 'codeleveler.mindspace.graph.settings.v3';
const FOLDER_COLORS = {
  '00-Inbox': '#6b8afd', '01-Projects': '#38a89d', '02-Areas': '#8b7cf6',
  '03-Knowledge': '#5b8def', '04-Resources': '#d9778b', '05-Navigation': '#7c8b9e',
  '90-Templates': '#94a3b8',
};
const EXTRA_FOLDER_PALETTE = ['#4f9da6', '#7c6ff6', '#5a9cf8', '#c97b93', '#5ea880', '#8d83a8'];
function folderColor(folder) {
  if (!folder) return '#64748b';
  if (FOLDER_COLORS[folder]) return FOLDER_COLORS[folder];
  let h = 0;
  for (let i = 0; i < folder.length; i += 1) h = (h * 31 + folder.charCodeAt(i)) >>> 0;
  return EXTRA_FOLDER_PALETTE[h % EXTRA_FOLDER_PALETTE.length];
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
  for (let index = 0; index < String(text).length; index += 1) {
    hash ^= String(text).charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return ((hash >>> 0) % 10000) / 10000;
}

function truncate(text, max = 22) {
  const value = String(text ?? '');
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function defaultGraphSettings() {
  return {
    hiddenKinds: [], hiddenNodeTypes: [], showOrphans: true, colorByFolder: true,
    showLabels: 'auto', showArrows: false, textFadeThreshold: 0.65,
    nodeSize: 1.0, linkThickness: 1.15,
    charge: 880, linkDistance: 170, gravity: 0.018, reduceMotion: null,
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
      showLabels: ['auto', 'always', 'none'].includes(parsed.showLabels) ? parsed.showLabels : 'auto',
      showArrows: Boolean(parsed.showArrows),
      textFadeThreshold: Math.max(0.2, Math.min(2.2, Number(parsed.textFadeThreshold) || defaults.textFadeThreshold)),
      nodeSize: Math.max(0.6, Math.min(2.0, Number(parsed.nodeSize) || defaults.nodeSize)),
      linkThickness: Math.max(0.5, Math.min(3.0, Number(parsed.linkThickness) || defaults.linkThickness)),
      charge: Math.max(80, Math.min(1400, Number(parsed.charge) || defaults.charge)),
      linkDistance: Math.max(36, Math.min(240, Number(parsed.linkDistance) || defaults.linkDistance)),
      gravity: Math.max(0, Math.min(0.18, Number.isFinite(Number(parsed.gravity)) ? Number(parsed.gravity) : defaults.gravity)),
      reduceMotion: parsed.reduceMotion == null ? null : Boolean(parsed.reduceMotion),
    };
  } catch { return defaults; }
}

function storeSettings(settings) {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* preference not persisted */ }
}

export function renderGraphView(ws, host) {
  const state = ws.state.graph;
  state.settings = state.settings ?? loadSettings();
  const settings = state.settings;
  const root = el('div', 'ms-graph-view');
  host.append(root);
  let destroyed = false;
  let stage = null;
  let camera = null;
  let edgesLayer = null;
  let nodesLayer = null;
  let svg = null;
  let tooltip = null;
  let settingsPanel = null;
  let settingsButton = null;
  let legendHost = null;
  let observer = null;
  let raf = 0;
  let nodeElements = new Map();
  let edgeElements = new Map();
  let selectedNodeId = state.selectedNodeId;
  let selectedEdgeId = state.selectedEdgeId;
  let searchQuery = '';
  let currentFull = { nodes: [], edges: [] };
  let currentView = { nodes: [], edges: [] };
  let simNodes = new Map();
  let visibleEdges = [];
  let hoveredId = null;
  let stageSize = { width: 960, height: 580 };
  let cameraState = { x: 0, y: 0, zoom: 1 };
  let animationAlpha = 0;
  let simulationTime = 0;
  let userInteracted = false;
  let hasFitted = false;
  let dragging = null;
  let panning = null;
  let lastClick = null;
  const systemReducedMotion = typeof window !== 'undefined' && window.matchMedia
    ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
    : false;

  function reducedMotion() {
    return settings.reduceMotion == null ? systemReducedMotion : Boolean(settings.reduceMotion);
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

  function stopAnimation() {
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
  }

  function destroyStage() {
    stopAnimation();
    observer?.disconnect();
    observer = null;
    if (dragging) { try { stage?.releasePointerCapture?.(dragging.pointerId); } catch { /* already released */ } }
    dragging = null;
    panning = null;
    hoveredId = null;
    nodeElements = new Map();
    edgeElements = new Map();
    simNodes = new Map();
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

  function updateZoomLabelFade() {
    if (!root) return;
    if (settings.showLabels === 'always') {
      root.style.setProperty('--ms-label-opacity', '1');
      return;
    }
    if (settings.showLabels === 'none') {
      root.style.setProperty('--ms-label-opacity', '0');
      return;
    }
    const smallGraph = currentView.nodes.length <= 40;
    const threshold = smallGraph ? Math.min(0.45, settings.textFadeThreshold) : Math.max(1.05, settings.textFadeThreshold * 1.6);
    const fade = Math.max(0, Math.min(1, (cameraState.zoom - threshold * 0.65) / Math.max(0.25, threshold * 0.55)));
    root.style.setProperty('--ms-label-opacity', fade.toFixed(3));
  }
  function applyCamera() {
    if (!camera) return;
    camera.setAttribute('transform', `translate(${cameraState.x.toFixed(2)} ${cameraState.y.toFixed(2)}) scale(${cameraState.zoom.toFixed(4)})`);
    state.view = { x: cameraState.x, y: cameraState.y, zoom: cameraState.zoom };
    if (stage) stage.dataset.zoom = cameraState.zoom.toFixed(2);
    updateZoomLabelFade();
  }

  function neighborsOf(id) {
    const set = new Set();
    for (const edge of visibleEdges) {
      if (edge.from_node_id === id) set.add(edge.to_node_id);
      if (edge.to_node_id === id) set.add(edge.from_node_id);
    }
    return set;
  }

  function computeDegree(edges) {
    const degree = new Map();
    for (const edge of edges) {
      degree.set(edge.from_node_id, (degree.get(edge.from_node_id) ?? 0) + 1);
      degree.set(edge.to_node_id, (degree.get(edge.to_node_id) ?? 0) + 1);
    }
    return degree;
  }

  function densityScaleFor(totalNodes) {
    if (totalNodes <= 24) return 1;
    return Math.max(0.34, Math.pow(24 / totalNodes, 0.38));
  }

  function nodeRadiusFor(nodeDegree, totalNodes) {
    const scale = densityScaleFor(totalNodes);
    const base = (5.6 + Math.min(8.4, Math.sqrt(nodeDegree) * 2.3)) * scale;
    return Math.max(2.1, base * (settings.nodeSize || 1));
  }

  function sphereRadiusFor(totalNodes) {
    return Math.max(150, Math.sqrt(Math.max(1, totalNodes)) * 44);
  }

  function seedSimulation(focusId) {
    simNodes = new Map();
    const degree = computeDegree(visibleEdges);
    const total = currentView.nodes.length;
    const center = state.scope === 'local' ? focusId : null;
    const maxR = sphereRadiusFor(total);
    const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));
    const ordered = [...currentView.nodes].sort((a, b) => {
      const da = degree.get(a.node_id) ?? 0;
      const db = degree.get(b.node_id) ?? 0;
      if (db !== da) return db - da;
      return String(a.path || a.node_id).localeCompare(String(b.path || b.node_id));
    });
    for (let rank = 0; rank < ordered.length; rank += 1) {
      const node = ordered[rank];
      const nodeDegree = degree.get(node.node_id) ?? 0;
      const radius = nodeRadiusFor(nodeDegree, total);
      let x;
      let y;
      if (node.node_id === center) {
        x = 0; y = 0;
      } else {
        const frac = (rank + 0.5) / Math.max(1, total);
        const dist = nodeDegree === 0
          ? maxR * (0.84 + hash01(`${node.node_id}:orb`) * 0.14)
          : maxR * Math.sqrt(frac) * 0.85;
        const angle = rank * GOLDEN_ANGLE + (hash01(`${node.node_id}:a`) - 0.5) * 0.22;
        x = Math.cos(angle) * dist;
        y = Math.sin(angle) * dist;
      }
      simNodes.set(node.node_id, {
        id: node.node_id, x, y, vx: 0, vy: 0, r: radius, degree: nodeDegree,
        fixed: node.node_id === center,
      });
    }
  }

  function simulationStep(alpha) {
    const list = [...simNodes.values()];
    const total = list.length;
    if (total <= 1) return;
    const density = densityScaleFor(total);
    const charge = settings.charge * (0.42 + 0.58 * density);
    const linkDistance = settings.linkDistance * (0.48 + 0.52 * density);
    const gravity = Math.max(settings.gravity, total > 40 ? 0.042 : 0.03);
    const sphereR = sphereRadiusFor(total);
    const pad = total <= 24 ? 46 : Math.max(9, Math.round(46 * density));

    for (let i = 0; i < total; i += 1) {
      const a = list[i];
      for (let j = i + 1; j < total; j += 1) {
        const b = list[j];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let dist2 = dx * dx + dy * dy;
        if (dist2 < 0.01) { dx = 0.6; dy = 0.3; dist2 = dx * dx + dy * dy; }
        const dist = Math.sqrt(dist2);
        const repulse = (charge * alpha) / Math.max(dist2, 36);
        const ux = dx / dist;
        const uy = dy / dist;
        if (!a.fixed) { a.vx -= ux * repulse; a.vy -= uy * repulse; }
        if (!b.fixed) { b.vx += ux * repulse; b.vy += uy * repulse; }
        const minDist = a.r + b.r + pad;
        if (dist < minDist) {
          const push = (minDist - dist) * 0.2;
          if (!a.fixed) { a.vx -= ux * push; a.vy -= uy * push; }
          if (!b.fixed) { b.vx += ux * push; b.vy += uy * push; }
        }
      }
    }
    for (const edge of visibleEdges) {
      const a = simNodes.get(edge.from_node_id);
      const b = simNodes.get(edge.to_node_id);
      if (!a || !b) continue;
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const dist = Math.max(1, Math.sqrt(dx * dx + dy * dy));
      const kind = edge.kind || 'wikilink';
      const desired = linkDistance + (kind === 'source' ? 14 : 0) + a.r + b.r;
      const strength = kind === 'source' ? 0.045 : kind === 'wikilink' ? 0.055 : 0.07;
      const force = (dist - desired) * strength * alpha;
      const ux = dx / dist;
      const uy = dy / dist;
      if (!a.fixed) { a.vx += ux * force; a.vy += uy * force; }
      if (!b.fixed) { b.vx -= ux * force; b.vy -= uy * force; }
    }
    for (const item of list) {
      if (item.fixed) { item.vx = 0; item.vy = 0; continue; }
      const hubFactor = 1 + Math.min(1.6, Math.sqrt(item.degree) * 0.35);
      item.vx -= item.x * gravity * hubFactor * alpha;
      item.vy -= item.y * gravity * hubFactor * alpha;
      const rDist = Math.hypot(item.x, item.y);
      if (rDist > sphereR) {
        const pull = ((rDist - sphereR) / Math.max(1, rDist)) * 0.28 * alpha;
        item.vx -= item.x * pull;
        item.vy -= item.y * pull;
      } else if (item.degree === 0 && rDist > 1 && rDist < sphereR * 0.74) {
        const rimPush = ((sphereR * 0.8 - rDist) / rDist) * 0.07 * alpha;
        item.vx += item.x * rimPush;
        item.vy += item.y * rimPush;
      }
      item.vx *= 0.76;
      item.vy *= 0.76;
      item.x += item.vx;
      item.y += item.vy;
    }
    simulationTime += 1;
  }

  function fitView() {
    measureStage();
    if (!simNodes.size) {
      cameraState = { x: stageSize.width / 2, y: stageSize.height / 2, zoom: 1 };
      applyCamera();
      return;
    }
    let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
    for (const item of simNodes.values()) {
      minX = Math.min(minX, item.x - item.r - 58); maxX = Math.max(maxX, item.x + item.r + 58);
      minY = Math.min(minY, item.y - item.r - 36); maxY = Math.max(maxY, item.y + item.r + 44);
    }
    const padding = 54;
    const width = Math.max(140, maxX - minX);
    const height = Math.max(140, maxY - minY);
    const maxFitZoom = simNodes.size <= 16 ? 1.35 : 1.15;
    const zoom = Math.max(0.35, Math.min(maxFitZoom, Math.min((stageSize.width - padding * 2) / width, (stageSize.height - padding * 2) / height)));
    cameraState = {
      zoom,
      x: stageSize.width / 2 - ((minX + maxX) / 2) * zoom,
      y: stageSize.height / 2 - ((minY + maxY) / 2) * zoom,
    };
    applyCamera();
    hasFitted = true;
  }

  function updatePositions() {
    for (const [id, entry] of nodeElements) {
      const item = simNodes.get(id);
      if (!item) continue;
      entry.group.setAttribute('transform', `translate(${item.x.toFixed(2)} ${item.y.toFixed(2)})`);
      entry.circle.setAttribute('r', item.r.toFixed(2));
      entry.label.setAttribute('y', (item.r + 13).toFixed(2));
      if (entry.halo) entry.halo.setAttribute('r', (item.r + 3.2).toFixed(2));
    }
    for (const entry of edgeElements.values()) {
      if (entry.labelOnly) continue;
      const from = simNodes.get(entry.edge.from_node_id);
      const to = simNodes.get(entry.edge.to_node_id);
      if (!from || !to) continue;
      entry.line.setAttribute('x1', from.x.toFixed(2));
      entry.line.setAttribute('y1', from.y.toFixed(2));
      entry.line.setAttribute('x2', to.x.toFixed(2));
      entry.line.setAttribute('y2', to.y.toFixed(2));
      if (entry.label) {
        entry.label.setAttribute('x', ((from.x + to.x) / 2).toFixed(2));
        entry.label.setAttribute('y', ((from.y + to.y) / 2 - 5).toFixed(2));
      }
    }
  }

  function applyPresentation() {
    if (!root) return;
    root.dataset.labels = settings.showLabels;
    root.dataset.arrows = settings.showArrows ? 'true' : 'false';
    root.style.setProperty('--ms-link-width', `${(settings.linkThickness || 1.15).toFixed(2)}px`);
    updateZoomLabelFade();
    const query = searchQuery.trim().toLowerCase();
    const matched = new Set();
    if (query) {
      for (const node of currentView.nodes) {
        const text = `${node.title || ''} ${node.path || ''}`.toLowerCase();
        if (text.includes(query)) matched.add(node.node_id);
      }
    }
    const hoverNeighbors = hoveredId ? neighborsOf(hoveredId) : new Set();
    for (const [id, entry] of nodeElements) {
      const isHover = id === hoveredId;
      const isNeighbor = hoverNeighbors.has(id);
      const isSelected = id === selectedNodeId;
      const isFocus = state.scope === 'local' && id === (state.focusId || state.selectedNodeId);
      const isMatch = matched.has(id);
      const dimByHover = Boolean(hoveredId) && !isHover && !isNeighbor && !isSelected;
      const dimBySearch = Boolean(query) && !isMatch && !isHover && !isSelected;
      entry.group.classList.toggle('ms-hovered', isHover);
      entry.group.classList.toggle('ms-neighbor', isNeighbor);
      entry.group.classList.toggle('selected', isSelected);
      entry.group.classList.toggle('ms-focus', isFocus);
      entry.group.classList.toggle('ms-match', isMatch);
      entry.group.classList.toggle('ms-dim', dimByHover || dimBySearch);
      const folder = (entry.node.path || '').split('/')[0] || '';
      if (settings.colorByFolder && folder) {
        entry.group.classList.add('ms-colored');
        entry.group.style.setProperty('--folder-color', folderColor(folder));
      } else {
        entry.group.classList.remove('ms-colored');
        entry.group.style.removeProperty('--folder-color');
      }
    }
    for (const entry of edgeElements.values()) {
      if (entry.labelOnly) {
        if (entry.edgeId) entry.label.classList.toggle('ms-dim', entry.edge.dangling || false);
        continue;
      }
      const active = (hoveredId && (entry.edge.from_node_id === hoveredId || entry.edge.to_node_id === hoveredId))
        || (selectedNodeId && (entry.edge.from_node_id === selectedNodeId || entry.edge.to_node_id === selectedNodeId));
      const dimByHover = Boolean(hoveredId) && !(entry.edge.from_node_id === hoveredId || entry.edge.to_node_id === hoveredId);
      entry.line.classList.toggle('active', Boolean(active));
      entry.line.classList.toggle('ms-dim', dimByHover);
      if (entry.label) entry.label.classList.toggle('ms-dim', dimByHover);
    }
  }

  function containsToolbarRect(target) {
    return Boolean(target.closest?.('.ms-graph-zoom, .ms-graph-settings, .ms-graph-toolbar, .ms-graph-help-menu'));
  }

  function updateTooltipPosition(event) {
    if (!tooltip || !hoveredId) return;
    const node = currentView.nodes.find(item => item.node_id === hoveredId);
    const item = simNodes.get(hoveredId);
    if (!node || !item) return;
    const rect = stage.getBoundingClientRect();
    tooltip.replaceChildren();
    tooltip.append(el('b', undefined, node.title || node.node_id));
    tooltip.append(el('span', undefined, `${nodeTypeLabel(node.node_type)}${item.degree ? ` · ${item.degree} 个连接` : ''}`));
    if (node.path) tooltip.append(el('span', 'ms-graph-tooltip-path', node.path));
    tooltip.hidden = false;
    const left = Math.max(8, Math.min(rect.width - 230, event.clientX - rect.left + 14));
    const top = Math.max(8, Math.min(rect.height - 80, event.clientY - rect.top + 14));
    tooltip.style.left = `${left}px`;
    tooltip.style.top = `${top}px`;
  }

  function clearHover() {
    if (!hoveredId) return;
    hoveredId = null;
    if (tooltip) tooltip.hidden = true;
    applyPresentation();
  }

  function setSelectedNode(nodeId) {
    selectedNodeId = nodeId;
    selectedEdgeId = null;
    applyPresentation();
  }

  function setSelectedEdge(edgeId) {
    selectedEdgeId = edgeId;
    selectedNodeId = null;
    applyPresentation();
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
    userInteracted = true;
    const oldZoom = cameraState.zoom;
    const nextZoom = Math.max(0.25, Math.min(4, oldZoom * factor));
    const worldX = (anchorX - cameraState.x) / oldZoom;
    const worldY = (anchorY - cameraState.y) / oldZoom;
    cameraState = { zoom: nextZoom, x: anchorX - worldX * nextZoom, y: anchorY - worldY * nextZoom };
    applyCamera();
  }

  function screenToWorld(clientX, clientY) {
    const rect = svg.getBoundingClientRect();
    return {
      x: (clientX - rect.left - cameraState.x) / cameraState.zoom,
      y: (clientY - rect.top - cameraState.y) / cameraState.zoom,
    };
  }

  function settleNow(iterations = 100) {
    stopAnimation();
    for (let step = 0; step < iterations; step += 1) {
      simulationStep(Math.max(0.08, 1 - step / iterations));
    }
    updatePositions();
    root.dataset.settled = 'true';
    if (!userInteracted || !hasFitted) fitView();
  }

  function animate() {
    stopAnimation();
    if (reducedMotion() || currentView.nodes.length > 160) {
      settleNow(currentView.nodes.length > 160 ? 70 : 160);
      return;
    }
    animationAlpha = 1;
    simulationTime = 0;
    let lastTime = performance.now();
    root.dataset.settled = 'false';
    const frame = now => {
      if (destroyed || !stage) return;
      const delta = Math.min(2.2, Math.max(0.5, (now - lastTime) / 16.67));
      lastTime = now;
      simulationStep(animationAlpha * delta);
      animationAlpha *= Math.pow(0.94, delta);
      updatePositions();
      let maxSpeed = 0;
      for (const item of simNodes.values()) maxSpeed = Math.max(maxSpeed, Math.abs(item.vx), Math.abs(item.vy));
      if (animationAlpha < 0.03 || maxSpeed < 0.28 || simulationTime > 95) {
        root.dataset.settled = 'true';
        raf = 0;
        if (!userInteracted || !hasFitted) fitView();
        return;
      }
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);
  }

  function reheat(alpha = 0.6) {
    if (!simNodes.size) return;
    if (reducedMotion() || currentView.nodes.length > 160) {
      settleNow(currentView.nodes.length > 160 ? 45 : 90);
      return;
    }
    stopAnimation();
    animationAlpha = Math.max(animationAlpha, alpha);
    if (raf) return;
    root.dataset.settled = 'false';
    let lastTime = performance.now();
    const frame = now => {
      if (destroyed || !stage) return;
      const delta = Math.min(2, Math.max(0.5, (now - lastTime) / 16.67));
      lastTime = now;
      simulationStep(animationAlpha * delta);
      animationAlpha *= Math.pow(0.94, delta);
      updatePositions();
      let maxSpeed = 0;
      for (const item of simNodes.values()) maxSpeed = Math.max(maxSpeed, Math.abs(item.vx), Math.abs(item.vy));
      if (animationAlpha < 0.03 || maxSpeed < 0.28 || simulationTime > 95) {
        root.dataset.settled = 'true';
        raf = 0;
        return;
      }
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);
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
    if (!edgesLayer || !nodesLayer) return;
    edgesLayer.replaceChildren();
    nodesLayer.replaceChildren();
    nodeElements = new Map();
    edgeElements = new Map();
    const dense = currentView.nodes.length > 160;
    const orb = camera?.querySelector('.ms-graph-orb-shell');
    if (orb) orb.setAttribute('r', String(Math.round(sphereRadiusFor(currentView.nodes.length) * 1.08)));
    const nodeIds = new Set(currentView.nodes.map(node => node.node_id));
    const nodeById = new Map(currentView.nodes.map(node => [node.node_id, node]));
    const pairs = new Set(currentView.edges.map(edge => `${edge.from_node_id}->${edge.to_node_id}`));

    for (const edge of currentView.edges) {
      const from = simNodes.get(edge.from_node_id);
      const to = simNodes.get(edge.to_node_id);
      if (!from || !to || !nodeIds.has(edge.from_node_id) || !nodeIds.has(edge.to_node_id)) continue;
      let x1 = from.x; let y1 = from.y; let x2 = to.x; let y2 = to.y;
      if (pairs.has(`${edge.to_node_id}->${edge.from_node_id}`)) {
        const dx = x2 - x1; const dy = y2 - y1;
        const dist = Math.max(1, Math.hypot(dx, dy));
        const offset = edge.from_node_id < edge.to_node_id ? 6 : -6;
        const nx = -dy / dist; const ny = dx / dist;
        x1 += nx * offset; y1 += ny * offset; x2 += nx * offset; y2 += ny * offset;
      }
      const category = edgeCategory(edge);
      const line = svgNode('line', {
        class: `ms-gedge ms-gedge-${category}${edge.dangling ? ' ms-gedge-dangling' : ''}${edge.edge_id === selectedEdgeId ? ' selected' : ''}`,
        x1, y1, x2, y2,
        'data-edge-id': edge.edge_id,
        'marker-end': `url(#ms-arrow-${category === 'semantic' ? 'semantic' : category === 'source' ? 'source' : 'wikilink'})`,
      });
      const title = svgNode('title');
      const fromTitle = nodeById.get(edge.from_node_id)?.title ?? edge.from_node_id;
      const toTitle = nodeById.get(edge.to_node_id)?.title ?? edge.to_node_id;
      title.textContent = edge.kind === 'relation'
        ? `${fromTitle} → ${toTitle} · ${edge.relation_type ?? 'relation'}`
        : edge.kind === 'source'
          ? `来源：${fromTitle} → ${toTitle}`
          : `Wikilink：${fromTitle} → ${toTitle}`;
      line.append(title);
      line.addEventListener('click', event => { event.stopPropagation(); selectEdge(edge.edge_id); });
      edgesLayer.append(line);
      edgeElements.set(edge.edge_id, { edge, line, label: null, labelOnly: false });
      if (edge.kind === 'relation' && !dense) {
        const label = svgNode('text', {
          class: 'ms-gedge-label', x: (x1 + x2) / 2, y: (y1 + y2) / 2 - 5, 'text-anchor': 'middle',
          'data-edge-id': edge.edge_id,
        });
        label.textContent = relationTypeLabel(edge.relation_type);
        edgesLayer.append(label);
        edgeElements.set(`${edge.edge_id}:label`, { edge, line, label, labelOnly: true, edgeId: edge.edge_id });
      }
    }

    for (const node of currentView.nodes) {
      const item = simNodes.get(node.node_id);
      if (!item) continue;
      const isFocus = state.scope === 'local' && node.node_id === (state.focusId || state.selectedNodeId);
      const group = svgNode('g', {
        class: `ms-gnode${node.node_type === 'source' ? ' ms-gnode-source' : ''}${node.stub ? ' ms-gnode-stub' : ''}${node.node_id === selectedNodeId ? ' selected' : ''}${isFocus ? ' ms-focus' : ''}`,
        'data-node-id': node.node_id,
        'data-node-type': node.node_type,
        transform: `translate(${item.x.toFixed(2)} ${item.y.toFixed(2)})`,
        tabindex: node.node_id === (selectedNodeId ?? currentView.nodes[0]?.node_id) ? '0' : '-1',
        role: 'button',
        'aria-label': `${node.title}（${nodeTypeLabel(node.node_type)}${item.degree ? `，${item.degree} 个连接` : ''}）`,
      });
      const halo = svgNode('circle', { class: 'ms-gnode-halo', r: (item.r + 3.2).toFixed(2) });
      const circle = svgNode('circle', { class: 'ms-gnode-shape', r: item.r.toFixed(2) });
      const label = svgNode('text', { class: 'ms-gnode-name', x: 0, y: (item.r + 13).toFixed(2), 'text-anchor': 'middle' });
      label.textContent = truncate(node.title, dense ? 14 : 22);
      const nodeTitle = svgNode('title');
      nodeTitle.textContent = `${node.title}${node.path ? ` · ${node.path}` : ''}`;
      group.append(halo, circle, label, nodeTitle);
      group.addEventListener('pointerenter', event => {
        if (dragging) return;
        hoveredId = node.node_id;
        applyPresentation();
        updateTooltipPosition(event);
      });
      group.addEventListener('pointerleave', () => { if (hoveredId === node.node_id) clearHover(); });
      group.addEventListener('pointermove', event => { if (hoveredId === node.node_id) updateTooltipPosition(event); });
      group.addEventListener('focus', () => {
        for (const [id, entry] of nodeElements) entry.group.setAttribute('tabindex', id === node.node_id ? '0' : '-1');
      });
      group.addEventListener('keydown', event => handleNodeKey(event, node));
      nodesLayer.append(group);
      nodeElements.set(node.node_id, { node, group, circle, label, halo });
    }
    applyPresentation();
    updatePositions();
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
      openNode(node.node_id);
      return;
    }
    if (key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setSelectedNode(null);
      ws.clearGraphSelection();
      return;
    }
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key)) return;
    event.preventDefault();
    const current = simNodes.get(node.node_id);
    if (!current) return;
    const dir = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[key];
    const neighborIds = [...neighborsOf(node.node_id)];
    const candidateIds = neighborIds.length ? neighborIds : currentView.nodes.map(item => item.node_id).filter(id => id !== node.node_id);
    const candidates = candidateIds.map(id => ({ id, item: simNodes.get(id) })).filter(entry => entry.item);
    if (!candidates.length) return;
    candidates.sort((left, right) => {
      const score = entry => {
        const dx = entry.item.x - current.x;
        const dy = entry.item.y - current.y;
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
      input.type = 'checkbox';
      input.dataset.kind = kind;
      input.checked = !settings.hiddenKinds.includes(kind);
      input.addEventListener('change', () => {
        const hidden = new Set(settings.hiddenKinds);
        if (input.checked) hidden.delete(kind); else hidden.add(kind);
        settings.hiddenKinds = [...hidden];
        storeSettings(settings);
        rebuildGraph({ fit: false });
      });
      row.append(input, el('span', undefined, label));
      kinds.append(row);
    }
    const nodeTypes = section('筛选节点类型');
    for (const [type, label] of [['note', '笔记'], ['asset', '资料'], ['source', '来源记录']]) {
      const row = el('label', 'ms-graph-check');
      const input = el('input');
      input.type = 'checkbox';
      input.dataset.nodeType = type;
      input.checked = !settings.hiddenNodeTypes.includes(type);
      input.addEventListener('change', () => {
        const hidden = new Set(settings.hiddenNodeTypes);
        if (input.checked) hidden.delete(type); else hidden.add(type);
        settings.hiddenNodeTypes = [...hidden];
        storeSettings(settings);
        rebuildGraph({ fit: false });
      });
      row.append(input, el('span', undefined, label));
      nodeTypes.append(row);
    }
    const orphanRow = el('label', 'ms-graph-check');
    const orphanToggle = el('input');
    orphanToggle.type = 'checkbox';
    orphanToggle.checked = settings.showOrphans;
    orphanToggle.addEventListener('change', () => {
      settings.showOrphans = orphanToggle.checked;
      storeSettings(settings);
      rebuildGraph({ fit: false });
    });
    orphanRow.append(orphanToggle, el('span', undefined, '显示孤立节点'));
    nodeTypes.append(orphanRow);
    const colorSection = section('颜色组');
    const colorRow = el('label', 'ms-graph-check');
    const colorToggle = el('input');
    colorToggle.type = 'checkbox';
    colorToggle.checked = settings.colorByFolder;
    colorToggle.addEventListener('change', () => {
      settings.colorByFolder = colorToggle.checked;
      storeSettings(settings);
      renderLegend();
      applyPresentation();
    });
    colorRow.append(colorToggle, el('span', undefined, '按文件夹着色'));
    colorSection.append(colorRow);
    legendHost = el('div', 'ms-graph-legend');
    colorSection.append(legendHost);

    const labelsSection = section('节点标签');
    const labelField = el('label', 'ms-graph-field');
    labelField.append(el('span', undefined, '显示模式'));
    const labelSelect = el('select', 'ms-select ms-select-small');
    for (const [value, label] of [['auto', '悬停 / 选中 / 匹配'], ['always', '全部显示'], ['none', '不显示']]) {
      const option = el('option', undefined, label);
      option.value = value;
      if (settings.showLabels === value) option.selected = true;
      labelSelect.append(option);
    }
    labelSelect.addEventListener('change', () => {
      settings.showLabels = labelSelect.value;
      storeSettings(settings);
      applyPresentation();
    });
    labelField.append(labelSelect);
    labelsSection.append(labelField);
    const arrowRow = el('label', 'ms-graph-check');
    const arrowToggle = el('input');
    arrowToggle.type = 'checkbox';
    arrowToggle.checked = settings.showArrows;
    arrowToggle.addEventListener('change', () => {
      settings.showArrows = arrowToggle.checked;
      storeSettings(settings);
      applyPresentation();
    });
    arrowRow.append(arrowToggle, el('span', undefined, '显示方向箭头'));
    labelsSection.append(arrowRow);
    for (const [key, label, min, max, step, format, onUpdate] of [
      ['textFadeThreshold', '标签淡出阈值', 0.2, 2.0, 0.05, v => v.toFixed(2), () => applyPresentation()],
      ['nodeSize', '节点大小', 0.6, 2.0, 0.05, v => `${Math.round(v * 100)}%`, () => {
        for (const item of simNodes.values()) item.r = nodeRadiusFor(item.degree, simNodes.size);
        updatePositions();
      }],
      ['linkThickness', '连线粗细', 0.5, 3.0, 0.1, v => v.toFixed(1), () => applyPresentation()],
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
      labelsSection.append(field);
    }

    const forces = section('力学');
    for (const [key, label, min, max, step, format] of [
      ['charge', '斥力', 80, 1400, 20, value => String(Math.round(value))],
      ['linkDistance', '连线距离', 36, 220, 4, value => String(Math.round(value))],
      ['gravity', '中心引力', 0, 0.18, 0.005, value => value.toFixed(3)],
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
        reheat(0.35);
      });
      field.append(el('span', undefined, label), input, output);
      forces.append(field);
    }
    const reduceRow = el('label', 'ms-graph-check');
    const reduceToggle = el('input');
    reduceToggle.type = 'checkbox';
    reduceToggle.checked = reducedMotion();
    reduceToggle.addEventListener('change', () => {
      settings.reduceMotion = reduceToggle.checked;
      storeSettings(settings);
      if (reduceToggle.checked) settleNow(120);
    });
    reduceRow.append(reduceToggle, el('span', undefined, '减少动效'));
    forces.append(reduceRow);
    const forceActions = el('div', 'ms-graph-force-actions');
    const replayBtn = el('button', 'button secondary small', '重新布局');
    replayBtn.type = 'button';
    replayBtn.addEventListener('click', () => { userInteracted = false; rebuildGraph({ fit: true }); });
    const resetBtn = el('button', 'button ghost small', '恢复默认');
    resetBtn.type = 'button';
    resetBtn.addEventListener('click', () => {
      Object.assign(settings, defaultGraphSettings());
      storeSettings(settings);
      paintRoot();
    });
    forceActions.append(replayBtn, resetBtn);
    forces.append(forceActions);
    const actions = el('div', 'ms-graph-settings-actions');
    const resetView = el('button', 'button secondary small', '重置视图');
    resetView.type = 'button';
    resetView.addEventListener('click', () => { userInteracted = false; fitView(); });
    const relayout = el('button', 'button secondary small', '重新布局');
    relayout.type = 'button';
    relayout.addEventListener('click', () => {
      userInteracted = false;
      hasFitted = false;
      seedSimulation(state.scope === 'local' ? (state.focusId || state.selectedNodeId) : null);
      if (reducedMotion()) settleNow(120); else {
        updatePositions();
        if (!nodeElements.size) renderElements();
        reheat(1);
      }
    });
    actions.append(resetView, relayout);
    panel.append(actions);
    return panel;
  }

  function rebuildGraph({ fit = false } = {}) {
    if (destroyed || !stage) return;
    stopAnimation();
    if (fit) userInteracted = false;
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
    // Remove selections that are no longer visible.
    const visibleIds = new Set(currentView.nodes.map(node => node.node_id));
    if (selectedNodeId && !visibleIds.has(selectedNodeId)) selectedNodeId = null;
    if (selectedEdgeId && !currentView.edges.some(edge => edge.edge_id === selectedEdgeId)) selectedEdgeId = null;
    seedSimulation(focusId);
    renderElements();
    renderLegend();
    const stats = root.querySelector('.ms-graph-stats');
    if (stats) {
      if (state.scope === 'local') {
        stats.textContent = focusId
          ? `局部图谱 · ${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边`
          : '局部图谱 · 请选择节点';
      } else if (fullBefore.base.truncated) {
        stats.textContent = `显示 ${currentView.nodes.length} / 共 ${fullBefore.base.total_nodes} 个节点 · ${currentView.edges.length} / 共 ${fullBefore.base.total_edges} 条边 · 大图已简化`;
      } else {
        stats.textContent = `${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边`;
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
    let degrade = stage.querySelector('.ms-graph-degrade');
    if (currentView.nodes.length > 160) {
      if (!degrade) {
        degrade = el('div', 'ms-graph-degrade', '大图简化显示：已隐藏部分标签与阴影以保证交互流畅');
        stage.append(degrade);
      }
    } else degrade?.remove();
    if (!hasFitted || fit) {
      measureStage();
      fitView();
    }
    if (currentView.nodes.length) {
      measureStage();
      if (reducedMotion() || currentView.nodes.length > 160) settleNow(currentView.nodes.length > 160 ? 70 : 150);
      else reheat(1);
    } else root.dataset.settled = 'true';
  }

  function paintRoot() {
    if (destroyed) return;
    destroyStage();
    root.replaceChildren();
    root.dataset.labels = settings.showLabels;
    nodeElements = new Map();
    edgeElements = new Map();
    camera = null;
    stage = null;
    settingsPanel = null;
    settingsButton = null;
    legendHost = null;
    tooltip = null;
    svg = null;
    edgesLayer = null;
    nodesLayer = null;
    hasFitted = false;
    userInteracted = false;
    cameraState = { x: 0, y: 0, zoom: 1 };
    animationAlpha = 0;

    const { full, base, focusId } = fullGraphData();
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
      button.addEventListener('click', () => {
        if (state.scope === id) return;
        ws.setGraphScope(id);
      });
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
      applyPresentation();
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

    stage = el('div', 'ms-graph-stage');
    stage.tabIndex = 0;
    stage.setAttribute('role', 'application');
    stage.setAttribute('aria-label', '知识图谱画布；方向键移动焦点，空格选中，Enter 打开，拖拽画布平移，滚轮缩放');
    svg = svgNode('svg', { class: 'ms-graph-svg' });
    const defs = svgNode('defs');
    for (const [id, color] of [
      ['ms-arrow-semantic', 'var(--text-secondary)'],
      ['ms-arrow-wikilink', 'var(--text-tertiary)'],
      ['ms-arrow-source', 'var(--text-caption)'],
    ]) {
      const marker = svgNode('marker', {
        id, viewBox: '0 0 10 10', refX: 9, refY: 5, markerWidth: 7, markerHeight: 7, orient: 'auto-start-reverse',
      });
      marker.append(svgNode('path', { d: 'M 0 0 L 10 5 L 0 10 z', fill: color }));
      defs.append(marker);
    }
    svg.append(defs);
    camera = svgNode('g', { class: 'ms-graph-camera' });
    const orbGrad = svgNode('radialGradient', { id: 'ms-orb-grad', cx: '36%', cy: '30%', r: '68%' });
    orbGrad.append(
      svgNode('stop', { offset: '0%', 'stop-color': 'var(--accent)', 'stop-opacity': '0.11' }),
      svgNode('stop', { offset: '64%', 'stop-color': 'var(--text-tertiary)', 'stop-opacity': '0.045' }),
      svgNode('stop', { offset: '100%', 'stop-color': 'var(--text-tertiary)', 'stop-opacity': '0.00' }),
    );
    defs.append(orbGrad);
    const orbBackdrop = svgNode('circle', { class: 'ms-graph-orb-shell', cx: '0', cy: '0', r: '180' });
    edgesLayer = svgNode('g', { class: 'ms-edges' });
    nodesLayer = svgNode('g', { class: 'ms-nodes' });
    camera.append(orbBackdrop, edgesLayer, nodesLayer);
    svg.append(camera);
    stage.append(svg);

    tooltip = el('div', 'ms-graph-tooltip');
    tooltip.hidden = true;
    stage.append(tooltip);

    const helpMenu = el('details', 'ms-graph-help-menu');
    const helpSummary = el('summary', 'ms-tool-btn ms-graph-help-btn');
    helpSummary.title = '图谱操作帮助';
    helpSummary.setAttribute('aria-label', '图谱操作帮助');
    helpSummary.textContent = '?';
    const helpPop = el('div', 'ms-graph-help-pop', '拖空白平移 · 滚轮缩放 · 拖节点移动 · 点击选中 · 双击或 Enter 打开 · 空格选中 · Esc 清除');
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
    zoomButton('+', '放大', () => zoomBy(1.2));
    zoomButton('−', '缩小', () => zoomBy(1 / 1.2));
    zoomButton('⌖', '适合画布', () => { userInteracted = false; fitView(); });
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

    // Interaction handlers on the fresh svg/stage.
    svg.addEventListener('wheel', event => {
      if (containsToolbarRect(event.target)) return;
      event.preventDefault();
      const rect = svg.getBoundingClientRect();
      zoomBy(Math.exp(-event.deltaY * 0.0016), event.clientX - rect.left, event.clientY - rect.top);
    }, { passive: false });
    svg.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      const nodeEl = event.target.closest?.('.ms-gnode');
      if (nodeEl) {
        const nodeId = nodeEl.dataset.nodeId;
        const item = simNodes.get(nodeId);
        if (!item) return;
        event.preventDefault();
        event.stopPropagation();
        dragging = { nodeId, pointerId: event.pointerId, startX: event.clientX, startY: event.clientY, moved: false };
        try { svg.setPointerCapture?.(event.pointerId); } catch { /* optional */ }
        nodeEl.focus();
        return;
      }
      if (containsToolbarRect(event.target)) return;
      panning = { pointerId: event.pointerId, startX: event.clientX, startY: event.clientY, ox: cameraState.x, oy: cameraState.y, moved: false };
      stage.classList.add('ms-dragging');
      try { svg.setPointerCapture?.(event.pointerId); } catch { /* optional */ }
    });
    svg.addEventListener('pointermove', event => {
      if (dragging) {
        const item = simNodes.get(dragging.nodeId);
        if (!item) return;
        if (Math.abs(event.clientX - dragging.startX) + Math.abs(event.clientY - dragging.startY) > 3) dragging.moved = true;
        if (!dragging.moved) return;
        userInteracted = true;
        const point = screenToWorld(event.clientX, event.clientY);
        item.x = point.x; item.y = point.y; item.vx = 0; item.vy = 0;
        item.fixed = true;
        if (!reducedMotion() && currentView.nodes.length <= 160) reheat(0.32);
        updatePositions();
        if (hoveredId) updateTooltipPosition(event);
        return;
      }
      if (panning) {
        const dx = event.clientX - panning.startX;
        const dy = event.clientY - panning.startY;
        if (Math.abs(dx) + Math.abs(dy) > 3) { panning.moved = true; userInteracted = true; }
        cameraState.x = panning.ox + dx;
        cameraState.y = panning.oy + dy;
        applyCamera();
      }
    });
    const endPointer = event => {
      if (dragging) {
        const drag = dragging;
        dragging = null;
        try { svg.releasePointerCapture?.(event.pointerId); } catch { /* released */ }
        const draggedItem = simNodes.get(drag.nodeId);
        if (draggedItem && !(state.scope === 'local' && drag.nodeId === (state.focusId || state.selectedNodeId))) {
          draggedItem.fixed = false;
        }
        if (drag.moved) { reheat(0.3); return; }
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
      if (panning) {
        const pan = panning;
        panning = null;
        stage?.classList.remove('ms-dragging');
        try { svg.releasePointerCapture?.(event.pointerId); } catch { /* released */ }
        if (!pan.moved) {
          setSelectedNode(null);
          ws.clearGraphSelection();
        }
      }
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

    rebuildGraph({ fit: true });
    observer = new ResizeObserver(entries => {
      if (destroyed || !stage) return;
      const box = entries[0]?.contentRect;
      if (!box) return;
      if (Math.abs(box.width - stageSize.width) < 24 && Math.abs(box.height - stageSize.height) < 24) return;
      measureStage();
      if (!userInteracted || !hasFitted) fitView();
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
