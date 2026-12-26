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
  // Gaps between communities can contain isolated notes. Check clearance
  // from the actual connected nodes rather than a circumscribed circle.
  for (let i = graph.connected; i < graph.total; i++) {
    for (let j = 0; j < graph.connected; j++) {
      const distance = Math.hypot(first.positions[i * 2] - first.positions[j * 2],
        first.positions[i * 2 + 1] - first.positions[j * 2 + 1]);
      assert.ok(distance > 100, 'isolate ' + i + ' too close to connected node ' + j);
    }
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
function sparseLayout(kind) {
  const ids = Array.from({ length: 1000 }, (_, i) => 'nd_' + String(i).padStart(5, '0'));
  const pairs = [];
  let linked = 0;
  if (kind === 'chains') {
    linked = 50;
    for (let i = 0; i < linked; i++) if (i % 5 !== 4) pairs.push([i, i + 1]);
  }
  if (kind === 'hubs') {
    linked = 604;
    for (let hub = 0; hub < 4; hub++) {
      for (let i = 0; i < hub; i++) pairs.push([hub, i]);
      for (let i = 0; i < 150; i++) {
        const node = hub * 150 + 4 + i;
        pairs.push([hub, node]);
        if (i % 10) pairs.push([node - 1, node]);
      }
    }
  }
  return { layout: computeGraphLayout({ ids, pairs }, { iterations: 100 }), linked };
}

test('sparse components and isolated notes share the viewport without a hollow ring', () => {
  for (const kind of ['chains', 'isolates']) {
    const { layout, linked } = sparseLayout(kind);
    const { positions, isolateCount, bounds } = layout;
    assert.equal(isolateCount, 1000 - linked);
    const radius = Math.max(bounds.width, bounds.height) / 2;
    let inside = 0;
    let nearest = Infinity;
    for (let i = linked; i < 1000; i++) {
      const x = positions[2 * i];
      const y = positions[2 * i + 1];
      if (Math.hypot(x, y) < radius / 2) inside++;
      for (let j = 0; j < i; j++) nearest = Math.min(nearest, Math.hypot(x - positions[2 * j], y - positions[2 * j + 1]));
    }
    assert.ok(inside > isolateCount * 0.1, kind + ' inner count ' + inside);
    assert.ok(nearest / radius > 0.025, kind + ' minimum relative spacing ' + nearest / radius);
    assert.equal(layout.metrics.overlaps, 0);
  }
});

test('hub-heavy groups have space for their neighbors and retain all disconnected notes', () => {
  const { layout, linked } = sparseLayout('hubs');
  assert.equal(layout.componentCount, 397);
  assert.equal(layout.isolateCount, 396);
  const { positions, bounds } = layout;
  const extent = Math.max(bounds.width, bounds.height);
  const core = positions.slice(0, 2 * linked);
  const x = core.filter((_, index) => index % 2 === 0);
  assert.ok(Math.max(...x) - Math.min(...x) > extent * 0.55, 'hub groups occupy too little of the overview');
  assert.equal(layout.metrics.overlaps, 0);
  assert.ok(layout.metrics.iterations > 12 && layout.metrics.iterations <= 100 + 12);
});

test('real bridges in a chain of neighborhoods do not span the entire graph', () => {
  const ids = Array.from({ length: 300 }, (_, i) => String(i));
  const pairs = [];
  for (let i = 0; i < ids.length - 1; i++) {
    pairs.push([i, i + 1]);
    if (i % 2 === 0 && i % 20 < 17) pairs.push([i, i + 3]);
  }
  const input = { ids, pairs };
  const original = structuredClone(input);
  const { positions, metrics, communityCount, componentCount } = computeGraphLayout(input, { iterations: 90 });
  assert.deepEqual(input, original);
  assert.equal(componentCount, 1);
  assert.ok(communityCount > 1);
  const lengths = pairs.map(([a, b]) => Math.hypot(
    positions[2 * a] - positions[2 * b], positions[2 * a + 1] - positions[2 * b + 1],
  ));
  assert.ok(Math.max(...lengths) < 10 * metrics.edgeLengthMedian);
});

test('finite iteration budget and spatial overlap count agree with direct measurement', () => {
  const { nodes, edges } = syntheticGraph();
  const { positions, metrics } = computeGraphLayout(createLayoutInput(nodes, edges), { iterations: Infinity });
  assert.ok(positions.every(Number.isFinite));
  assert.ok(metrics.iterations > 12 && metrics.iterations <= 260 + 12);
  let overlaps = 0;
  for (let i = 0; i < nodes.length; i++) {
    for (let j = 0; j < i; j++) {
      if (Math.hypot(positions[2 * i] - positions[2 * j], positions[2 * i + 1] - positions[2 * j + 1]) < 12) overlaps++;
    }
  }
  assert.equal(metrics.overlaps, overlaps);
});

test('high-degree neighborhoods follow real leaf chains without a rigid outer rim', () => {
  const { layout: { positions } } = sparseLayout('hubs');
  const variation = [];
  for (let hub = 0; hub < 4; hub++) {
    const boundary = new Array(16).fill(0);
    for (let i = 0; i < 150; i++) {
      const node = 4 + hub * 150 + i;
      const dx = positions[node * 2] - positions[hub * 2];
      const dy = positions[node * 2 + 1] - positions[hub * 2 + 1];
      const sector = Math.floor((Math.atan2(dy, dx) + Math.PI) * 8 / Math.PI) % 16;
      boundary[sector] = Math.max(boundary[sector], Math.hypot(dx, dy));
    }
    assert.ok(boundary.every(distance => distance > 0), 'empty angular sector');
    const mean = boundary.reduce((sum, value) => sum + value, 0) / boundary.length;
    variation.push(Math.sqrt(boundary.reduce((sum, value) => sum + (value - mean) ** 2, 0) / boundary.length) / mean);
  }
  assert.ok(variation.every(cv => cv > 0.025 && cv < 0.2), 'radial spread ' + variation);
});

test('a single rounded envelope spans all communities while keeping the interior populated', () => {
  const ids = Array.from({ length: 200 }, (_, i) => String(i));
  const pairs = [];
  for (let i = 0; i < 194; i++) {
    pairs.push([i, i + 1]);
    if (i % 2 === 0 && i % 20 < 17 && i + 3 < 195) pairs.push([i, i + 3]);
  }
  const { positions, bounds } = computeGraphLayout({ ids, pairs }, { iterations: 100 });
  const radius = Math.max(bounds.width, bounds.height) / 2;
  const sectors = new Array(12).fill(0);
  let inside = 0;
  for (let i = 0; i < ids.length; i++) {
    const x = positions[2 * i];
    const y = positions[2 * i + 1];
    const r = Math.hypot(x, y) / radius;
    if (r < 0.5) inside++;
    const sector = Math.floor((Math.atan2(y, x) + Math.PI) * 6 / Math.PI) % 12;
    sectors[sector] = Math.max(sectors[sector], r);
  }
  assert.ok(inside > 30 && inside < 80, 'interior fill ' + inside);
  assert.ok(sectors.every(r => r > 0.83 && r < 1.12), 'uneven outer contour ' + sectors);
});

test('link distance responds over the entire supported slider range', () => {
  const input = { ids: ['a', 'b'], pairs: [[0, 1]] };
  const lengths = [40, 180, 220].map(linkDistance => computeGraphLayout(input, { linkDistance }).metrics.edgeLengthMedian);
  assert.ok(lengths[0] < lengths[1] && lengths[1] < lengths[2], 'link lengths ' + lengths);
});

test('iteration diagnostics include global relaxation on an all-isolated graph', () => {
  const ids = Array.from({ length: 20 }, (_, i) => String(i));
  const result = computeGraphLayout({ ids, pairs: [] });
  assert.equal(result.metrics.iterations, 12);
  assert.equal(result.communityCount, 0);
  assert.equal(result.isolateCount, ids.length);
  assert.equal(result.metrics.overlaps, 0);
});
