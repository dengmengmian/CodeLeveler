import test from 'node:test';
import assert from 'node:assert/strict';
import { computeGraphLayout, createLayoutInput } from '../src/mindspace/graph-layout.mjs';

function syntheticGraph() {
  const ids = [];
  const edges = [];
  const connected = 90;
  for (let i = 0; i < 100; i += 1) ids.push(`n${String(i).padStart(3, '0')}`);
  for (let i = 0; i < connected; i += 1) {
    const cluster = Math.floor(i / 15);
    const start = cluster * 15;
    if (i < start + 14) edges.push([i, i + 1]);
    if (i % 3 === 0 && i + 4 < start + 15) edges.push([i, i + 4]);
    if (i === start && cluster < 5) edges.push([i + 14, i + 15]);
  }
  return {
    nodes: ids.map(node_id => ({ node_id })),
    edges: edges.map(([a, b]) => ({ from_node_id: ids[a], to_node_id: ids[b] })),
    connected, total: 100,
  };
}

test('createLayoutInput dedupes undirected pairs and ignores self/invalid edges', () => {
  const input = createLayoutInput(
    [{ node_id: 'a' }, { node_id: 'b' }],
    [
      { from_node_id: 'a', to_node_id: 'b' },
      { from_node_id: 'b', to_node_id: 'a' },
      { from_node_id: 'a', to_node_id: 'a' },
      { from_node_id: 'a', to_node_id: 'missing' },
    ],
  );
  assert.deepEqual(input.ids, ['a', 'b']);
  assert.deepEqual(input.pairs, [[0, 1]]);
  assert.deepEqual(input.degree, [1, 1]);
});

test('layout is deterministic, finite, collision-free and keeps isolates out of the connected core', () => {
  const graph = syntheticGraph();
  const input = createLayoutInput(graph.nodes, graph.edges);
  const first = computeGraphLayout(input, { iterations: 60 });
  const second = computeGraphLayout(input, { iterations: 60 });
  assert.equal(first.positions.length, graph.total * 2);
  assert.deepEqual(Array.from(first.positions), Array.from(second.positions));
  assert.ok(first.positions.every(Number.isFinite));
  assert.ok(first.bounds.width > 0 && first.bounds.height > 0);
  assert.equal(first.componentCount, 11, 'one connected chain of clusters + ten isolates');
  assert.equal(first.isolateCount, 10);
  assert.ok(first.metrics.overlaps === 0, `overlaps=${first.metrics.overlaps}`);
  assert.ok(first.communityCount >= 1);
  // Connected core is the first 90 ids; isolates must sit outside its center radius.
  let coreMinX = Infinity; let coreMaxX = -Infinity; let coreMinY = Infinity; let coreMaxY = -Infinity;
  for (let i = 0; i < graph.connected; i += 1) {
    coreMinX = Math.min(coreMinX, first.positions[i * 2]);
    coreMaxX = Math.max(coreMaxX, first.positions[i * 2]);
    coreMinY = Math.min(coreMinY, first.positions[i * 2 + 1]);
    coreMaxY = Math.max(coreMaxY, first.positions[i * 2 + 1]);
  }
  const coreRadius = Math.hypot(coreMaxX - coreMinX, coreMaxY - coreMinY) / 2;
  for (let i = graph.connected; i < graph.total; i += 1) {
    const distance = Math.hypot(first.positions[i * 2], first.positions[i * 2 + 1]);
    assert.ok(distance > coreRadius * 0.92, `isolate ${i} at ${distance} vs core radius ${coreRadius}`);
  }
});

test('layout handles a small component plus an isolated node with valid coordinates', () => {
  const graph = syntheticGraph();
  const subset = [...graph.nodes.slice(0, 10), graph.nodes[99]];
  const subsetIds = new Set(subset.map(node => node.node_id));
  const input = createLayoutInput(subset, graph.edges.filter(edge =>
    subsetIds.has(edge.from_node_id) && subsetIds.has(edge.to_node_id)));
  const result = computeGraphLayout(input, { iterations: 40 });
  assert.equal(result.positions.length, 22);
  assert.ok(result.positions.every(Number.isFinite));
  assert.equal(result.componentCount, 2);
  assert.equal(result.isolateCount, 1);
});