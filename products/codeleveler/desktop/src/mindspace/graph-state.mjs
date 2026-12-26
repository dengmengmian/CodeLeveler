// Renderer-local state. Every graph request belongs to a Space and a specific
// generation of node details. A later refresh invalidates both together.
import { GRAPH_EDGE_LIMIT, GRAPH_NODE_LIMIT } from './store.mjs';

export function emptyGraphState() {
  return {
    graph: null, loading: false, error: null, query: null, refreshPending: false,
    scope: 'global', focusId: null,
    filters: { category: 'all', relationType: 'all', nodeType: 'all' },
    details: new Map(), detailQueries: new Map(), detailErrors: new Map(),
    neighborSummaries: new Map(), neighborQueries: new Set(),
    selectedNodeId: null, selectedEdgeId: null, views: new Map(),
  };
}

export function localFocus(state) {
  const graph = state.graph;
  const candidates = [graph.selectedNodeId, graph.focusId, state.lastNoteId];
  return candidates.find(id => id && !id.startsWith('source:')) || null;
}

export function saveCamera({ width, height }, panX, panY, zoom) {
  return { x: (width / 2 - panX) / zoom, y: (height / 2 - panY) / zoom, zoom };
}

export function restoreCamera({ width, height }, camera, fitZoom) {
  const zoom = Math.min(camera.zoom, fitZoom * 9, 4);
  return { panX: width / 2 - camera.x * zoom, panY: height / 2 - camera.y * zoom, zoom };
}

export function graphQueries({ state, sendQuery, statusReadable, bumpView, paintAll, noteBytes }) {
  function invalidateGraph() {
    bumpView('graph');
    paintAll();
  }

  function refreshFocus(id) {
    const graph = state.graph;
    if (graph.scope === 'local' && graph.focusId === id) bumpView('graph');
    paintAll();
  }

  function loadNeighbors(graph, detail) {
    const id = detail.node.node_id;
    if (graph.scope !== 'local' || graph.focusId !== id || !graph.graph) return;
    const known = new Set(graph.graph?.nodes.map(node => node.node_id));
    for (const relation of detail.relations ?? []) {
      const other = relation.from_node_id === id ? relation.to_node_id : relation.from_node_id;
      if (!other || other === id || known.has(other) || graph.neighborSummaries.has(other) || graph.neighborQueries.has(other)) continue;
      const pending = graph.neighborQueries;
      pending.add(other);
      sendQuery({ type: 'read_mind_space_node', node_id: other, max_content_bytes: 1 }, data => {
        pending.delete(other);
        if (state.graph !== graph || graph.neighborQueries !== pending || data.error || !data.node?.node) return;
        graph.neighborSummaries.set(other, data.node.node);
        if (graph.scope === 'local' && graph.focusId === id) refreshFocus(id);
      }, () => pending.delete(other), 12000);
    }
  }

  function ensureGraphDetail(nodeId) {
    const graph = state.graph;
    if (!nodeId || nodeId.startsWith('source:') || graph.detailQueries.has(nodeId)) return;
    if (graph.details.has(nodeId)) {
      loadNeighbors(graph, graph.details.get(nodeId));
      return;
    }
    graph.detailErrors.delete(nodeId);
    function finish(data, error) {
      if (state.graph !== graph || graph.detailQueries.get(nodeId) !== query) return;
      graph.detailQueries.delete(nodeId);
      if (error || !data?.node) {
        graph.detailErrors.set(nodeId, error || '节点详情不可用');
      } else {
        // Do not retain editor content or revision history for every visited node.
        const { node, links, wikilinks, sources, relations } = data.node;
        const detail = { node, links, wikilinks, sources, relations };
        graph.details.set(nodeId, detail);
        loadNeighbors(graph, detail);
      }
      refreshFocus(nodeId);
    }
    const query = sendQuery({ type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: noteBytes },
      data => finish(data, data.error), error => finish(null, error));
    graph.detailQueries.set(nodeId, query);
  }

  function refreshGraph() {
    const graph = state.graph;
    if (graph.query) { graph.refreshPending = true; return; }
    if (state.status && !statusReadable()) return;
    graph.loading = !graph.graph;
    graph.error = null;
    const invalidateDetails = Boolean(graph.graph || graph.refreshPending);
    graph.refreshPending = false;
    function finish(data, error) {
      if (state.graph !== graph) return;
      graph.query = null;
      graph.loading = false;
      if (graph.refreshPending) {
        refreshGraph();
        return;
      }
      if (error || !data?.graph) {
        graph.error = error || '知识图谱不可用';
      } else {
        graph.graph = data.graph;
        if (invalidateDetails) {
          graph.details.clear();
          graph.detailQueries.clear();
          graph.detailErrors.clear();
          graph.neighborSummaries.clear();
          graph.neighborQueries = new Set();
        }
        if (graph.scope === 'local') ensureGraphDetail(graph.focusId);
        if (graph.selectedNodeId) ensureGraphDetail(graph.selectedNodeId);
      }
      invalidateGraph();
    }
    graph.query = sendQuery({ type: 'query_mind_space_graph', max_nodes: GRAPH_NODE_LIMIT, max_edges: GRAPH_EDGE_LIMIT },
      data => finish(data, data.error), error => finish(null, error));
  }

  function ensureGraphLoaded() {
    const graph = state.graph;
    if (!graph.query && !graph.graph && !graph.error) refreshGraph();
  }

  function graphDataChanged() {
    const graph = state.graph;
    if (state.activeKey === 'graph') {
      refreshGraph();
      return;
    }
    // Drop both the previous data and its in-flight callbacks. Keep only
    // navigation state until the graph is visible again.
    const { scope, focusId, filters, selectedNodeId, views } = graph;
    state.graph = { ...emptyGraphState(), scope, focusId, filters, selectedNodeId, views };
  }

  function reloadGraph() {
    if (state.graph.query) return;
    refreshGraph();
    invalidateGraph();
  }

  function reloadGraphDetail(nodeId) {
    state.graph.details.delete(nodeId);
    state.graph.detailErrors.delete(nodeId);
    ensureGraphDetail(nodeId);
    refreshFocus(nodeId);
  }

  function graphDetailInfo(nodeId) {
    return {
      detail: state.graph.details.get(nodeId) ?? null,
      error: state.graph.detailErrors.get(nodeId) ?? null,
      loading: state.graph.detailQueries.has(nodeId),
    };
  }

  return { ensureGraphLoaded, refreshGraph, graphDataChanged, reloadGraph, ensureGraphDetail, reloadGraphDetail, graphDetailInfo };
}
