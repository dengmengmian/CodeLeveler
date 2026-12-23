// Interactive knowledge graph view. Nodes and edges come only from the host's
// QueryMindSpaceGraph projection and the focus note's real relations/sources.
// Wikilinks stay navigation edges; semantic relations keep their own type and
// direction; source edges are drawn dashed to explicit source records.
import { el, iconNode } from '../ui.mjs';
import {
  buildLocalGraph, edgeCategory, filterGraph, graphCacheKey, layoutGraph,
  nodeTypeLabel, relationTypeLabel, uniqueNodeTypes, uniqueRelationTypes, shortId,
} from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

const SVG_NS = 'http://www.w3.org/2000/svg';

function svgNode(tag, attributes = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, String(value));
  return node;
}

function truncate(text, max = 16) {
  const value = String(text ?? '');
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

export function renderGraphView(ws, host) {
  const state = ws.state.graph;
  const root = el('div', 'ms-graph-view');
  host.append(root);
  let destroyed = false;
  let stage = null;
  let camera = null;
  let edgesLayer = null;
  let nodesLayer = null;
  let observer = null;
  let nodeElements = new Map();
  let edgeElements = new Map();
  let selectedNodeId = state.selectedNodeId;
  let selectedEdgeId = state.selectedEdgeId;
  let searchQuery = '';
  let currentFull = { nodes: [], edges: [] };
  let currentView = { nodes: [], edges: [] };
  let positions = new Map();
  let layoutKey = '';
  let stageSize = { width: 960, height: 580 };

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

  function paintRoot() {
    if (destroyed) return;
    root.replaceChildren();
    nodeElements = new Map();
    edgeElements = new Map();
    camera = null;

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

    const relationTypes = uniqueRelationTypes(currentFull.edges);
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

    const nodeTypes = uniqueNodeTypes(currentFull.nodes);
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
      applySearch();
    });
    searchInput.addEventListener('keydown', event => {
      if (event.key !== 'Enter') return;
      event.preventDefault();
      const first = currentView.nodes.find(node => node.title.toLowerCase().includes(searchQuery.trim().toLowerCase()));
      if (first) {
        ws.selectGraphNode(first.node_id);
        localSelectNode(first.node_id);
      }
    });
    searchWrap.append(searchInput);
    toolbar.append(searchWrap);
    root.append(toolbar);

    currentView = filterGraph(full, {
      category: state.filters.category,
      relationType: state.filters.relationType,
      nodeType: state.filters.nodeType,
      focusId,
      local: state.scope === 'local',
    });
    const statsLine = el('div', 'ms-graph-stats');
    if (state.scope === 'local') {
      statsLine.textContent = focusId
        ? `局部图谱 · ${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边`
        : '局部图谱 · 请选择节点';
    } else if (base.truncated) {
      statsLine.textContent = `显示 ${currentView.nodes.length} / 共 ${base.total_nodes} 个节点 · ${currentView.edges.length} / 共 ${base.total_edges} 条边 · 大图已简化`;
    } else {
      statsLine.textContent = `${currentView.nodes.length} 个节点 · ${currentView.edges.length} 条边`;
    }
    toolbar.append(statsLine);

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
    stage.setAttribute('aria-label', '知识图谱画布；方向键或 Tab 选择节点，Enter 打开，拖拽画布平移，滚轮缩放');
    const svg = svgNode('svg', { class: 'ms-graph-svg', 'aria-hidden': 'true' });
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
    edgesLayer = svgNode('g', { class: 'ms-edges' });
    nodesLayer = svgNode('g', { class: 'ms-nodes' });
    camera.append(edgesLayer, nodesLayer);
    svg.append(camera);
    stage.append(svg);

    const helpMenu = el('details', 'ms-graph-help-menu');
    const helpSummary = el('summary', 'ms-tool-btn ms-graph-help-btn');
    helpSummary.title = '图谱操作帮助';
    helpSummary.setAttribute('aria-label', '图谱操作帮助');
    helpSummary.textContent = '?';
    const helpPop = el('div', 'ms-graph-help-pop', '拖拽平移 · 滚轮缩放 · 点击节点查看详情 · 双击或 Enter 打开笔记');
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
    zoomButton('⌖', '重置视图', () => resetView());
    const footer = el('div', 'ms-graph-footer');
    footer.append(helpMenu, zoomBox);
    if (currentView.nodes.length > 160) {
      stage.append(el('div', 'ms-graph-degrade', '大图简化显示：已隐藏部分标签与阴影以保证交互流畅'));
    }
    root.append(stage, footer);

    if (!currentView.nodes.length) {
      stage.append(el('div', 'ms-graph-empty', state.scope === 'local' ? '当前节点还没有已索引的关系或来源。' : '当前筛选条件下没有节点。'));
    } else {
      renderElements();
    }
    applyTransform();
    applySearch();
    observer = new ResizeObserver(entries => {
      if (destroyed) return;
      const box = entries[0]?.contentRect;
      if (!box) return;
      if (Math.abs(box.width - stageSize.width) < 24 && Math.abs(box.height - stageSize.height) < 24) return;
      stageSize = { width: Math.max(360, box.width), height: Math.max(300, box.height) };
      if (layoutKey) state.layout = null;
      renderElements();
      applyTransform();
      applySearch();
    });
    observer.observe(stage);

    function measure() {
      const rect = stage.getBoundingClientRect();
      stageSize = {
        width: Math.max(360, Math.round(rect.width || stage.clientWidth || 960)),
        height: Math.max(300, Math.round(rect.height || stage.clientHeight || 580)),
      };
    }

    function ensureLayout() {
      const key = `${graphCacheKey(full)}|${state.scope}|${focusId ?? ''}|${stageSize.width}x${stageSize.height}`;
      if (key === layoutKey && positions.size) return;
      layoutKey = key;
      positions = layoutGraph(currentView.nodes, currentView.edges, {
        width: stageSize.width, height: stageSize.height, focusId, local: state.scope === 'local',
      });
    }

    function renderElements() {
      if (!edgesLayer || !nodesLayer) return;
      measure();
      ensureLayout();
      edgesLayer.replaceChildren();
      nodesLayer.replaceChildren();
      nodeElements = new Map();
      edgeElements = new Map();
      const nodeIds = new Set(currentView.nodes.map(node => node.node_id));
      const dense = currentView.nodes.length > 160;
      const nodeById = new Map(currentView.nodes.map(node => [node.node_id, node]));

      // Offset opposite-direction pairs so both arrows remain visible.
      const pairs = new Set();
      for (const edge of currentView.edges) {
        pairs.add(`${edge.from_node_id}->${edge.to_node_id}`);
      }
      for (const edge of currentView.edges) {
        const from = positions.get(edge.from_node_id);
        const to = positions.get(edge.to_node_id);
        if (!from || !to || !nodeIds.has(edge.from_node_id) || !nodeIds.has(edge.to_node_id)) continue;
        let x1 = from.x; let y1 = from.y; let x2 = to.x; let y2 = to.y;
        if (pairs.has(`${edge.to_node_id}->${edge.from_node_id}`)) {
          const dx = x2 - x1;
          const dy = y2 - y1;
          const dist = Math.max(1, Math.hypot(dx, dy));
          const offset = edge.from_node_id < edge.to_node_id ? 7 : -7;
          const nx = -dy / dist;
          const ny = dx / dist;
          x1 += nx * offset; y1 += ny * offset; x2 += nx * offset; y2 += ny * offset;
        }
        const category = edgeCategory(edge);
        const line = svgNode('line', {
          class: `ms-gedge ms-gedge-${category}${edge.dangling ? ' ms-gedge-dangling' : ''}`,
          x1, y1, x2, y2,
          'data-edge-id': edge.edge_id,
          'marker-end': `url(#ms-arrow-${category === 'semantic' ? 'semantic' : category === 'source' ? 'source' : 'wikilink'})`,
        });
        const title = svgNode('title');
        title.textContent = edge.kind === 'relation'
          ? `${nodeById.get(edge.from_node_id)?.title ?? edge.from_node_id} → ${nodeById.get(edge.to_node_id)?.title ?? edge.to_node_id} · ${edge.relation_type ?? 'relation'}`
          : edge.kind === 'source'
            ? `来源：${nodeById.get(edge.from_node_id)?.title ?? edge.from_node_id} → ${nodeById.get(edge.to_node_id)?.title ?? edge.to_node_id}`
            : `Wikilink：${nodeById.get(edge.from_node_id)?.title ?? edge.from_node_id} → ${nodeById.get(edge.to_node_id)?.title ?? edge.to_node_id}`;
        line.append(title);
        line.addEventListener('click', event => {
          event.stopPropagation();
          selectEdge(edge.edge_id);
        });
        edgesLayer.append(line);
        edgeElements.set(edge.edge_id, line);
        if (edge.kind === 'relation' && !dense) {
          const label = svgNode('text', {
            class: 'ms-gedge-label', x: (x1 + x2) / 2, y: (y1 + y2) / 2 - 5, 'text-anchor': 'middle',
            'data-edge-id': edge.edge_id,
          });
          label.textContent = relationTypeLabel(edge.relation_type);
          edgesLayer.append(label);
          edgeElements.set(`${edge.edge_id}:label`, label);
        }
      }

      for (const node of currentView.nodes) {
        const pos = positions.get(node.node_id);
        if (!pos) continue;
        const group = svgNode('g', {
          class: `ms-gnode${node.node_type === 'source' ? ' ms-gnode-source' : ''}${node.stub ? ' ms-gnode-stub' : ''}${node.node_id === selectedNodeId ? ' selected' : ''}`,
          'data-node-id': node.node_id,
          transform: `translate(${pos.x - 74} ${pos.y - 26})`,
          tabindex: '0',
          role: 'button',
          'aria-label': `${node.title}（${nodeTypeLabel(node.node_type)}）`,
        });
        const rect = svgNode('rect', { width: 148, height: 52, rx: 10 });
        const name = svgNode('text', { class: 'ms-gnode-name', x: 12, y: node.node_type === 'source' ? 21 : 22 });
        name.textContent = truncate(node.title, 17);
        const subtitle = svgNode('text', { class: 'ms-gnode-sub', x: 12, y: 38 });
        subtitle.textContent = node.node_type === 'source'
          ? `来源${node.stub ? ' · 未加载' : ''}`
          : `${nodeTypeLabel(node.node_type)}${node.stub ? ' · 未加载' : ''}`;
        const nodeTitle = svgNode('title');
        nodeTitle.textContent = `${node.title}${node.path ? ` · ${node.path}` : ''}`;
        group.append(rect, name, subtitle, nodeTitle);
        group.addEventListener('click', event => {
          event.stopPropagation();
          selectNode(node.node_id);
        });
        group.addEventListener('dblclick', event => {
          event.stopPropagation();
          ws.openGraphNode(node.node_id);
        });
        group.addEventListener('keydown', event => {
          if (event.key === 'Enter') { event.preventDefault(); ws.openGraphNode(node.node_id); }
          else if (event.key === ' ') { event.preventDefault(); selectNode(node.node_id); }
        });
        nodesLayer.append(group);
        nodeElements.set(node.node_id, group);
      }
    }

    function selectNode(nodeId) {
      selectedNodeId = nodeId;
      selectedEdgeId = null;
      localSelectNode(nodeId);
      ws.selectGraphNode(nodeId);
    }
    function selectEdge(edgeId) {
      selectedEdgeId = edgeId;
      selectedNodeId = null;
      localApplySelection();
      ws.selectGraphEdge(edgeId);
    }
    function localSelectNode(nodeId) {
      selectedNodeId = nodeId;
      selectedEdgeId = null;
      localApplySelection();
    }
    function localApplySelection() {
      for (const [id, node] of nodeElements) node.classList.toggle('selected', id === selectedNodeId);
      for (const [id, edge] of edgeElements) {
        const edgeId = id.includes(':label') ? id.split(':label')[0] : id;
        edge.classList.toggle('selected', edgeId === selectedEdgeId);
      }
    }

    function applyTransform() {
      if (!camera) return;
      const view = state.view ?? (state.view = { x: 0, y: 0, zoom: 1 });
      view.zoom = Math.max(0.35, Math.min(2.5, Number(view.zoom) || 1));
      camera.setAttribute('transform', `translate(${view.x} ${view.y}) scale(${view.zoom})`);
    }
    function zoomBy(factor, anchorX = null, anchorY = null) {
      const view = state.view ?? (state.view = { x: 0, y: 0, zoom: 1 });
      const oldZoom = view.zoom;
      const next = Math.max(0.35, Math.min(2.5, oldZoom * factor));
      if (anchorX != null && anchorY != null) {
        const worldX = (anchorX - view.x) / oldZoom;
        const worldY = (anchorY - view.y) / oldZoom;
        view.x = anchorX - worldX * next;
        view.y = anchorY - worldY * next;
      }
      view.zoom = next;
      applyTransform();
      if (stage) stage.dataset.zoom = next.toFixed(2);
    }
    function resetView() {
      state.view = { x: 0, y: 0, zoom: 1 };
      applyTransform();
      if (stage) stage.dataset.zoom = '1.00';
    }
    function applySearch() {
      const needle = searchQuery.trim().toLowerCase();
      for (const [id, group] of nodeElements) {
        const node = currentView.nodes.find(item => item.node_id === id);
        const match = !needle || (node?.title ?? '').toLowerCase().includes(needle) || (node?.path ?? '').toLowerCase().includes(needle);
        group.classList.toggle('ms-match', Boolean(needle && match));
        group.classList.toggle('ms-dim', Boolean(needle && !match));
      }
      for (const [id, element] of edgeElements) {
        if (id.includes(':label')) continue;
        const edge = currentView.edges.find(item => item.edge_id === id);
        const fromNode = currentView.nodes.find(item => item.node_id === edge?.from_node_id);
        const toNode = currentView.nodes.find(item => item.node_id === edge?.to_node_id);
        const match = !needle || [fromNode?.title, toNode?.title, fromNode?.path, toNode?.path].some(text => (text ?? '').toLowerCase().includes(needle));
        element.classList.toggle('ms-dim', Boolean(needle && !match));
      }
    }

    let pan = null;
    stage.addEventListener('pointerdown', event => {
      if (event.button !== 0 || event.target.closest('.ms-gnode') || event.target.closest('.ms-gedge') || event.target.closest('.ms-graph-zoom')) return;
      const view = state.view ?? (state.view = { x: 0, y: 0, zoom: 1 });
      pan = { x: event.clientX, y: event.clientY, ox: view.x, oy: view.y, moved: false };
      stage.classList.add('ms-dragging');
      stage.setPointerCapture?.(event.pointerId);
    });
    stage.addEventListener('pointermove', event => {
      if (!pan) return;
      const view = state.view;
      const dx = event.clientX - pan.x;
      const dy = event.clientY - pan.y;
      if (Math.abs(dx) + Math.abs(dy) > 3) pan.moved = true;
      view.x = pan.ox + dx;
      view.y = pan.oy + dy;
      applyTransform();
    });
    const endPan = event => {
      if (!pan) return;
      pan = null;
      stage?.classList.remove('ms-dragging');
      try { stage.releasePointerCapture?.(event.pointerId); } catch { /* already released */ }
    };
    stage.addEventListener('pointerup', endPan);
    stage.addEventListener('pointercancel', endPan);
    stage.addEventListener('wheel', event => {
      event.preventDefault();
      const rect = stage.getBoundingClientRect();
      const anchorX = event.clientX - rect.left;
      const anchorY = event.clientY - rect.top;
      zoomBy(Math.exp(-event.deltaY * 0.0016), anchorX, anchorY);
    }, { passive: false });
    stage.addEventListener('click', event => {
      if (event.target !== stage && !event.target.closest('.ms-graph-svg')) return;
      if (!selectedNodeId && !selectedEdgeId) return;
      selectedNodeId = null;
      selectedEdgeId = null;
      localApplySelection();
      ws.clearGraphSelection();
    });
  }

  function paint() {
    paintRoot();
  }

  paint();

  return {
    destroy() {
      destroyed = true;
      observer?.disconnect();
      observer = null;
    },
    refresh() { paint(); },
  };
}