// Pure deterministic force layout for the MindSpace graph.
//
// Runs in a Web Worker (or main thread fallback) and has no DOM dependency.
// The layout never invents edges: it only reads node ids and the real
// undirected edge pairs from the bounded graph projection. Layout coordinates
// and preferences are UI state; Markdown and MKP metadata are never written.
//
// Algorithm (Graph UX V2.1):
//   1. Connected components are computed on real active edges.
//   2. For components with enough nodes, a deterministic multilevel Louvain
//      modularity pass finds layout communities. Communities are only used
//      for placement; they never change knowledge relations.
//   3. Each community is refined with a Fruchterman-Reingold style force pass:
//      Barnes-Hut (theta 0.9) repulsion in O(N log N), spring attraction on
//      real intra-community edges, weak local gravity and spatial-hash
//      collision cleanup. Deterministic DFS-order serpentine seeding keeps
//      graph neighbours close together before the force pass.
//   4. Communities are placed with weighted circle packing plus inter-community
//      bridge springs, components are packed as bounding circles, and isolated
//      nodes fill free space with deterministic minimum-distance sampling.
//   5. A short global force pass balances gravity and repulsion across all
//      seeds. No component or community has a hard boundary in the final view.

export function createLayoutInput(nodes, edges) {
  const ids = [];
  const index = new Map();
  for (const node of nodes ?? []) {
    if (!node?.node_id || index.has(node.node_id)) continue;
    index.set(node.node_id, ids.length);
    ids.push(node.node_id);
  }
  const pairSet = new Set();
  const pairs = [];
  const degree = new Array(ids.length).fill(0);
  for (const edge of edges ?? []) {
    const a = index.get(edge?.from_node_id);
    const b = index.get(edge?.to_node_id);
    if (a == null || b == null || a === b) continue;
    const low = a < b ? a : b;
    const high = a < b ? b : a;
    const key = low * ids.length + high;
    if (pairSet.has(key)) continue;
    pairSet.add(key);
    pairs.push([low, high]);
    degree[low] += 1;
    degree[high] += 1;
  }
  return { ids, pairs, degree };
}

function hashString(text, seed = 0) {
  let hash = 2166136261 ^ seed;
  const str = String(text);
  for (let i = 0; i < str.length; i += 1) {
    hash ^= str.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function makeQuadtree(xs, ys, count) {
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (let i = 0; i < count; i += 1) {
    const x = xs[i];
    const y = ys[i];
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  if (!Number.isFinite(minX)) { minX = 0; maxX = 1; minY = 0; maxY = 1; }
  const size = Math.max(maxX - minX, maxY - minY, 1e-3) * 1.001;
  const root = { x0: minX, y0: minY, size, mass: 0, cx: 0, cy: 0, point: -1, children: null };
  const insert = (node, index, depth) => {
    node.mass += 1;
    node.cx += xs[index];
    node.cy += ys[index];
    if (node.children === null && node.point === -1) {
      node.point = index;
      return;
    }
    if (node.children === null) {
      const half = node.size / 2;
      if (half < 1e-4 || depth >= 20) {
        node.point = -2;
        return;
      }
      node.children = [
        { x0: node.x0, y0: node.y0, size: half, mass: 0, cx: 0, cy: 0, point: -1, children: null },
        { x0: node.x0 + half, y0: node.y0, size: half, mass: 0, cx: 0, cy: 0, point: -1, children: null },
        { x0: node.x0, y0: node.y0 + half, size: half, mass: 0, cx: 0, cy: 0, point: -1, children: null },
        { x0: node.x0 + half, y0: node.y0 + half, size: half, mass: 0, cx: 0, cy: 0, point: -1, children: null },
      ];
      const existing = node.point;
      node.point = -1;
      insert(node.children[(xs[existing] >= node.x0 + half ? 1 : 0) + (ys[existing] >= node.y0 + half ? 2 : 0)], existing, depth + 1);
    }
    if (node.point === -2 && node.children === null) return;
    const quadrant = (xs[index] >= node.x0 + node.size / 2 ? 1 : 0) + (ys[index] >= node.y0 + node.size / 2 ? 2 : 0);
    insert(node.children[quadrant], index, depth + 1);
  };
  for (let i = 0; i < count; i += 1) insert(root, i, 0);
  const finalize = node => {
    node.cx /= Math.max(1, node.mass);
    node.cy /= Math.max(1, node.mass);
    if (node.children) for (const child of node.children) finalize(child);
  };
  finalize(root);
  return root;
}

function accumulateRepulsion(node, self, xs, ys, charge, theta2, out) {
  const dx = node.cx - xs[self];
  const dy = node.cy - ys[self];
  const dist2 = dx * dx + dy * dy;
  if (node.children === null || (node.size * node.size) < theta2 * dist2) {
    if (dist2 < 1e-8) return;
    if (node.point === self) return;
    const strength = charge * node.mass / dist2;
    out.x -= dx * strength;
    out.y -= dy * strength;
    return;
  }
  for (const child of node.children) accumulateRepulsion(child, self, xs, ys, charge, theta2, out);
}

function connectedComponents(count, adjacency) {
  const componentOf = new Int32Array(count).fill(-1);
  const components = [];
  for (let start = 0; start < count; start += 1) {
    if (componentOf[start] !== -1) continue;
    const componentId = components.length;
    const members = [];
    const stack = [start];
    componentOf[start] = componentId;
    while (stack.length) {
      const current = stack.pop();
      members.push(current);
      for (const neighbor of adjacency[current]) {
        if (componentOf[neighbor] === -1) {
          componentOf[neighbor] = componentId;
          stack.push(neighbor);
        }
      }
    }
    members.sort((a, b) => a - b);
    components.push(members);
  }
  return { componentOf, components };
}

// Each inserted point belongs to a single bucket. All points within one
// cell width are in the 3 x 3 neighborhood, even across negative coordinates.
function spatialGrid(cell) {
  const columns = new Map();
  return {
    add(x, y, value) {
      const gx = Math.floor(x / cell);
      const gy = Math.floor(y / cell);
      let column = columns.get(gx);
      if (!column) { column = new Map(); columns.set(gx, column); }
      let bucket = column.get(gy);
      if (!bucket) { bucket = []; column.set(gy, bucket); }
      bucket.push(value);
    },
    visit(x, y, callback) {
      const gx = Math.floor(x / cell);
      const gy = Math.floor(y / cell);
      for (let i = gx - 1; i <= gx + 1; i++) {
        const column = columns.get(i);
        if (!column) continue;
        for (let j = gy - 1; j <= gy + 1; j++) {
          const bucket = column.get(j);
          if (bucket) for (const value of bucket) callback(value);
        }
      }
    },
  };
}

function resolveCollisions(count, xs, ys, minDistance) {
  const grid = spatialGrid(minDistance);
  for (let node = 0; node < count; node++) {
    grid.visit(xs[node], ys[node], other => {
      let dx = xs[other] - xs[node];
      let dy = ys[other] - ys[node];
      let dist = Math.hypot(dx, dy);
      if (dist >= minDistance) return;
      if (dist < 1e-4) {
        const angle = ((node * 37 + other * 17) % 360) * (Math.PI / 180);
        dx = Math.cos(angle);
        dy = Math.sin(angle);
        dist = 1;
      }
      const push = (minDistance - dist) * 0.5 / dist;
      xs[node] -= dx * push;
      ys[node] -= dy * push;
      xs[other] += dx * push;
      ys[other] += dy * push;
    });
    grid.add(xs[node], ys[node], node);
  }
}

function traversalOrder(count, adjacency) {
  let root = 0;
  for (let node = 1; node < count; node += 1) {
    if (adjacency[node].length > adjacency[root].length || (adjacency[node].length === adjacency[root].length && node < root)) root = node;
  }
  const visited = new Uint8Array(count);
  const order = [];
  const stack = [root];
  while (stack.length) {
    const current = stack.pop();
    if (visited[current]) continue;
    visited[current] = 1;
    order.push(current);
    const neighbors = [...adjacency[current]].sort((a, b) => a - b);
    for (let i = neighbors.length - 1; i >= 0; i -= 1) {
      if (!visited[neighbors[i]]) stack.push(neighbors[i]);
    }
  }
  for (let node = 0; node < count; node += 1) if (!visited[node]) order.push(node);
  return order;
}

function seedGroup(count, adjacency, spacing) {
  const order = traversalOrder(count, adjacency);
  const xs = new Float64Array(count);
  const ys = new Float64Array(count);
  // On a dominant hub, preserve the traversal order of real leaf chains
  // around the hub. Cartesian rows would cause their spokes to cross.
  const root = order[0];
  if (adjacency[root].length >= Math.max(24, count / 2)) {
    for (let i = 1; i < count; i++) {
      const radius = Math.sqrt(count) * spacing * (0.5 + (i * 0.6180339887 % 1) * 0.5);
      const angle = 2 * Math.PI * i / (count - 1);
      xs[order[i]] = radius * Math.cos(angle);
      ys[order[i]] = radius * Math.sin(angle);
    }
    return { xs, ys, hub: root };
  }
  const width = Math.max(1, Math.ceil(Math.sqrt(count)));
  const rows = Math.ceil(count / width);
  for (let rank = 0; rank < order.length; rank += 1) {
    const node = order[rank];
    const row = Math.floor(rank / width);
    let col = rank % width;
    if (row % 2 === 1) col = width - 1 - col;
    xs[node] = (col - (width - 1) / 2) * spacing;
    ys[node] = (row - (rows - 1) / 2) * spacing;
  }
  return { xs, ys };
}

function simulateGroup(ids, members, edges, options, communities = null) {
  const count = members.length;
  const xs = new Float64Array(count);
  const ys = new Float64Array(count);
  if (count === 1) return { members, xs, ys, metrics: { iterations: 0 } };
  const localIndex = new Map();
  for (let i = 0; i < count; i += 1) localIndex.set(members[i], i);
  let localCommunityOf = null;
  let localCommunityCount = 0;
  if (Array.isArray(communities) && communities.length >= 1) {
    localCommunityOf = new Int32Array(count).fill(-1);
    localCommunityCount = communities.length;
    for (let groupIndex = 0; groupIndex < communities.length; groupIndex += 1) {
      for (const member of communities[groupIndex]) {
        const local = localIndex.get(member);
        if (local != null) localCommunityOf[local] = groupIndex;
      }
    }
  }
  const localEdges = [];
  const localAdj = Array.from({ length: count }, () => []);
  for (const [from, to] of edges) {
    const a = localIndex.get(from);
    const b = localIndex.get(to);
    if (a == null || b == null || a === b) continue;
    localEdges.push([a, b]);
    localAdj[a].push(b);
    localAdj[b].push(a);
  }
  for (let i = 0; i < count; i += 1) localAdj[i].sort((a, b) => a - b);
  const ideal = Math.max(40, Math.min(220, Number(options.linkDistance) || 105));
  const seedSpacing = Math.max(14, Math.min(42, ideal * 0.24));
  const seeded = seedGroup(count, localAdj, seedSpacing);
  if (seeded.hub != null) {
    // Prefer short links within real branches. Break the equal-spoke
    // equilibrium with a bounded node-id-derived spring scale [0.25, 1.75).
    for (const edge of localEdges) {
      const [a, b] = edge;
      if (a !== seeded.hub && b !== seeded.hub) edge.push(3);
      else {
        const other = a === seeded.hub ? b : a;
        const hash = Math.imul(hashString(ids[members[other]], 149), 2654435761) >>> 0;
        edge.push(0.25 + 1.5 * hash / 4294967296);
      }
    }
  }
  xs.set(seeded.xs);
  ys.set(seeded.ys);
  const fx = new Float64Array(count);
  const fy = new Float64Array(count);
  const repelForce = Number.isFinite(Number(options.repelForce)) ? Number(options.repelForce) : 540;
  const linkForce = Number.isFinite(Number(options.linkForce)) ? Number(options.linkForce) : 0.08;
  const centerForce = Number.isFinite(Number(options.centerForce)) ? Number(options.centerForce) : 0.028;
  const repScale = Math.max(0.15, repelForce / 540);
  const linkScale = Math.max(0.2, linkForce / 0.08);
  const centerStrength = Math.max(0, centerForce / 0.028);
  const charge = ideal * ideal * repScale;
  const theta2 = 0.9 * 0.9;
  const budget = Number(options.iterations) || (60 + 26 * Math.log2(Math.max(2, count)));
  const iterations = Math.max(30, Math.min(260, Math.round(budget)));
  const minDistance = Math.max(10, Math.min(20, ideal * 0.17));
  const temperature0 = ideal * 0.55;
  const out = { x: 0, y: 0 };
  for (let iteration = 0; iteration < iterations; iteration += 1) {
    const progress = iteration / Math.max(1, iterations - 1);
    const temperature = temperature0 * Math.pow(1 - progress, 1.35) + 0.35;
    fx.fill(0);
    fy.fill(0);
    const tree = makeQuadtree(xs, ys, count);
    for (let i = 0; i < count; i += 1) {
      out.x = 0;
      out.y = 0;
      accumulateRepulsion(tree, i, xs, ys, charge, theta2, out);
      fx[i] += out.x;
      fy[i] += out.y;
    }
    const attractK = linkScale / ideal;
    for (const [a, b, scale = 1] of localEdges) {
      const dx = xs[b] - xs[a];
      const dy = ys[b] - ys[a];
      const dist = Math.hypot(dx, dy) || 1;
      const force = dist * dist * attractK * scale;
      const ux = dx / dist;
      const uy = dy / dist;
      fx[a] += ux * force;
      fy[a] += uy * force;
      fx[b] -= ux * force;
      fy[b] -= uy * force;
    }
    if (localCommunityOf) {
      const communityX = new Float64Array(localCommunityCount);
      const communityY = new Float64Array(localCommunityCount);
      const communitySize = new Float64Array(localCommunityCount);
      for (let i = 0; i < count; i += 1) {
        const c = localCommunityOf[i];
        if (c < 0) continue;
        communityX[c] += xs[i];
        communityY[c] += ys[i];
        communitySize[c] += 1;
      }
      for (let c = 0; c < localCommunityCount; c += 1) {
        const size = Math.max(1, communitySize[c]);
        communityX[c] /= size;
        communityY[c] /= size;
      }
      const communityGravity = centerStrength * Math.max(0, Number(options.communityGravity ?? 0.14));
      for (let i = 0; i < count; i += 1) {
        const c = localCommunityOf[i];
        if (c < 0) continue;
        fx[i] -= (xs[i] - communityX[c]) * communityGravity;
        fy[i] -= (ys[i] - communityY[c]) * communityGravity;
      }
    }
    if (centerStrength > 0) {
      let cx = 0; let cy = 0;
      for (let i = 0; i < count; i += 1) { cx += xs[i]; cy += ys[i]; }
      cx /= count; cy /= count;
      const gravity = centerStrength * 0.035;
      for (let i = 0; i < count; i += 1) {
        fx[i] -= (xs[i] - cx) * gravity;
        fy[i] -= (ys[i] - cy) * gravity;
      }
    }
    for (let i = 0; i < count; i += 1) {
      let dx = fx[i];
      let dy = fy[i];
      const magnitude = Math.hypot(dx, dy);
      if (!Number.isFinite(magnitude) || magnitude < 1e-9) continue;
      const step = Math.min(magnitude, temperature) / magnitude;
      xs[i] += dx * step;
      ys[i] += dy * step;
      if (!Number.isFinite(xs[i]) || !Number.isFinite(ys[i])) { xs[i] = 0; ys[i] = 0; }
    }
    // Fast, hot iterations are provisional. Resolve contacts more frequently
    // near convergence, when the displacement no longer exceeds clearance.
    if (iteration % 12 === 0 || iteration >= iterations - 3) resolveCollisions(count, xs, ys, minDistance);
  }
  let cx = 0; let cy = 0;
  for (let i = 0; i < count; i += 1) { cx += xs[i]; cy += ys[i]; }
  cx /= count; cy /= count;
  for (let i = 0; i < count; i++) {
    xs[i] -= cx;
    ys[i] -= cy;
  }
  return { members, xs, ys, metrics: { iterations } };
}

// Deterministic multilevel Louvain modularity pass. Layout-only; no knowledge
// relation is modified or reclassified.
function louvainCommunities(members, adjacency) {
  const count = members.length;
  const localOf = new Map();
  for (let i = 0; i < count; i += 1) localOf.set(members[i], i);
  let curEdges = [];
  for (let i = 0; i < count; i += 1) {
    const node = members[i];
    for (const neighbor of adjacency[node]) {
      if (neighbor <= node) continue;
      const other = localOf.get(neighbor);
      if (other != null) curEdges.push([i, other, 1]);
    }
  }
  let curCount = count;
  let original = Array.from({ length: count }, (_, i) => i);
  let levels = 0;
  while (curCount > 1 && levels < 6) {
    const adjMap = Array.from({ length: curCount }, () => new Map());
    const degree = new Float64Array(curCount);
    let m2 = 0;
    for (const [a, b, weight] of curEdges) {
      if (a === b) {
        degree[a] += 2 * weight;
        m2 += 2 * weight;
      } else {
        adjMap[a].set(b, (adjMap[a].get(b) ?? 0) + weight);
        adjMap[b].set(a, (adjMap[b].get(a) ?? 0) + weight);
        degree[a] += weight;
        degree[b] += weight;
        m2 += 2 * weight;
      }
    }
    if (m2 <= 0) break;
    const community = new Int32Array(curCount);
    const totals = new Float64Array(degree);
    for (let i = 0; i < curCount; i += 1) community[i] = i;
    const order = Array.from({ length: curCount }, (_, i) => i)
      .sort((a, b) => hashString(`${levels}:${a}`, 31) - hashString(`${levels}:${b}`, 31));
    for (let pass = 0; pass < 30; pass += 1) {
      let moved = 0;
      for (const node of order) {
        const previous = community[node];
        const nodeDegree = degree[node];
        totals[previous] -= nodeDegree;
        const weights = new Map();
        for (const [neighbor, weight] of adjMap[node]) {
          if (neighbor === node) continue;
          const target = community[neighbor];
          weights.set(target, (weights.get(target) ?? 0) + weight);
        }
        let best = previous;
        let bestGain = (weights.get(previous) ?? 0) - nodeDegree * totals[previous] / m2;
        for (const [candidate, weight] of weights) {
          if (candidate === previous) continue;
          const gain = weight - nodeDegree * totals[candidate] / m2;
          if (gain > bestGain + 1e-9 || (Math.abs(gain - bestGain) <= 1e-9 && candidate < best)) {
            bestGain = gain;
            best = candidate;
          }
        }
        community[node] = best;
        totals[best] += nodeDegree;
        if (best !== previous) moved += 1;
      }
      if (!moved) break;
    }
    const compact = new Map();
    const superNode = new Int32Array(curCount);
    for (let i = 0; i < curCount; i += 1) {
      const key = community[i];
      if (!compact.has(key)) compact.set(key, compact.size);
      superNode[i] = compact.get(key);
    }
    const nextCount = compact.size;
    for (let i = 0; i < count; i += 1) original[i] = superNode[original[i]];
    if (nextCount === curCount) break;
    const aggregated = new Map();
    for (const [a, b, weight] of curEdges) {
      const sa = superNode[a];
      const sb = superNode[b];
      const low = sa < sb ? sa : sb;
      const high = sa < sb ? sb : sa;
      const key = low * (curCount + 1) + high;
      aggregated.set(key, (aggregated.get(key) ?? 0) + weight);
    }
    curEdges = [];
    for (const [key, weight] of aggregated) {
      const high = key % (curCount + 1);
      const low = (key - high) / (curCount + 1);
      curEdges.push([low, high, weight]);
    }
    curCount = nextCount;
    levels += 1;
  }
  const groups = new Map();
  for (let i = 0; i < count; i += 1) {
    const label = original[i];
    let group = groups.get(label);
    if (!group) { group = []; groups.set(label, group); }
    group.push(members[i]);
  }
  return [...groups.values()].sort((a, b) => b.length - a.length || Math.min(...a) - Math.min(...b));
}

// Insert larger disks first. A disk can only contact a previously inserted
// one within that larger disk's diameter plus gap. Keep separate grids for
// each power of two so one large component cannot crowd all small disks into
// a single bucket.
function separateDisks(sorted, gap) {
  const grids = new Map();
  let moved = false;
  for (const item of sorted) {
    const cell = 2 ** Math.ceil(Math.log2(2 * item.radius + gap));
    if (!grids.has(cell)) grids.set(cell, spatialGrid(cell));
    const separate = other => {
      const dx = item.x - other.x;
      const dy = item.y - other.y;
      const dist = Math.hypot(dx, dy);
      const sum = item.radius + other.radius;
      if (dist >= sum + gap) return;
      const push = (sum + gap - dist) * 1.01;
      const ux = dist ? dx / dist : 1;
      const uy = dist ? dy / dist : 0;
      item.x += ux * push * other.radius / sum;
      item.y += uy * push * other.radius / sum;
      other.x -= ux * push * item.radius / sum;
      other.y -= uy * push * item.radius / sum;
      moved = true;
    };
    for (const grid of grids.values()) grid.visit(item.x, item.y, separate);
    grids.get(cell).add(item.x, item.y, item);
  }
  return moved;
}

const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));

function packCircles(items, gap, extraArea = 0, order = null) {
  const sorted = [...items].sort((a, b) => b.radius - a.radius || a.key.localeCompare(b.key));
  if (sorted.length === 1) { sorted[0].x = 0; sorted[0].y = 0; return sorted; }
  let area = 0;
  for (let i = 0; i < sorted.length; i++) {
    const item = order ? items[order[i]] : sorted[i];
    const weight = (item.radius + gap / 2) ** 2 + extraArea / sorted.length;
    const radius = Math.sqrt((area + weight * 0.5) * 1.2);
    // Adjacent ranks in a bridge traversal sit next to one another on a
    // continuous spiral. Disconnected components have no ordering constraint.
    const angle = order ? Math.sqrt(4 * Math.PI * i) : i * GOLDEN_ANGLE;
    item.x = Math.cos(angle) * radius;
    item.y = Math.sin(angle) * radius;
    area += weight;
  }
  for (let pass = 0; pass < 90; pass++) if (!separateDisks(sorted, gap)) break;
  return sorted;
}

function placeCommunityCenters(items, interEdges, ideal, gap) {
  const adjacency = items.map(() => []);
  for (const [a, b] of interEdges) {
    adjacency[a].push(b);
    adjacency[b].push(a);
  }
  const sorted = packCircles(items, gap, 0, traversalOrder(items.length, adjacency));
  if (sorted.length <= 1) return;
  // Bridge endpoints refer to the original Louvain indices. Radius sorting
  // is only for spatial indexing and must not change these associations.
  // Springs along inter-community edges (real bridges) pull neighbouring
  // communities toward each other while collision keeps their bounds apart.
  for (let iteration = 0; iteration < 70; iteration += 1) {
    const progress = iteration / 69;
    const step = 0.12 * (1 - progress * 0.7);
    const moveX = new Float64Array(items.length);
    const moveY = new Float64Array(items.length);
    for (const [a, b, count] of interEdges) {
      const itemA = items[a];
      const itemB = items[b];
      if (!itemA || !itemB) continue;
      const dx = itemB.x - itemA.x;
      const dy = itemB.y - itemA.y;
      const dist = Math.hypot(dx, dy) || 1;
      const target = itemA.radius + itemB.radius + gap * 0.9;
      if (dist <= target) continue;
      const pull = Math.min(ideal * 0.6, (dist - target) * 0.08 * Math.sqrt(count));
      const ux = dx / dist;
      const uy = dy / dist;
      const shareA = itemB.radius / (itemA.radius + itemB.radius);
      const shareB = itemA.radius / (itemA.radius + itemB.radius);
      moveX[a] += ux * pull * shareA;
      moveY[a] += uy * pull * shareA;
      moveX[b] -= ux * pull * shareB;
      moveY[b] -= uy * pull * shareB;
    }
    for (let i = 0; i < items.length; i += 1) {
      // Weak gravity keeps the component compact without collapsing bridges.
      moveX[i] -= items[i].x * 0.004;
      moveY[i] -= items[i].y * 0.004;
      items[i].x += moveX[i] * (0.6 + step);
      items[i].y += moveY[i] * (0.6 + step);
    }
    for (let pass = 0; pass < 2; pass++) if (!separateDisks(sorted, gap)) break;
  }
  let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
  for (const item of sorted) {
    minX = Math.min(minX, item.x - item.radius);
    maxX = Math.max(maxX, item.x + item.radius);
    minY = Math.min(minY, item.y - item.radius);
    maxY = Math.max(maxY, item.y + item.radius);
  }
  const cx = (minX + maxX) / 2;
  const cy = (minY + maxY) / 2;
  for (const item of sorted) { item.x -= cx; item.y -= cy; }
}

// Sample an expanding disk by area. Jitter breaks the visible spiral, while
// the exclusion grid prevents close pairs and leaves real connections clear.
// One shared sequence advances across all isolates, never rescanning the disk.
function placeIsolates(positions, ids, isolates, adjacency, spacing) {
  const grid = spatialGrid(spacing * 1.5);
  let coreRadius = 0;
  for (let i = 0; i < ids.length; i++) {
    if (!adjacency[i].length) continue;
    const x = positions[2 * i];
    const y = positions[2 * i + 1];
    coreRadius = Math.max(coreRadius, Math.hypot(x, y));
    grid.add(x, y, i);
  }
  const start = coreRadius * Math.max(0, 0.72 - isolates.length / ids.length);
  let occupied = coreRadius;
  const sorted = [...isolates].sort((a, b) => ids[a].localeCompare(ids[b]));
  let sample = 0;
  for (const node of sorted) {
    let x;
    let y;
    let blocked;
    do {
      const angle = sample * GOLDEN_ANGLE;
      const jitter = hashString(ids[node], sample);
      const inner = start * (0.8 + (jitter & 255) / 640);
      // Bound the search even for pathological distributions. A point past
      // the previous outermost radius plus clearance never hits the grid.
      const radius = sample < 32 * ids.length
        ? Math.sqrt(inner * inner + (sample + 0.5) * spacing * spacing * 0.35)
        : occupied + 3 * spacing;
      sample++;
      x = Math.cos(angle) * radius + spacing * ((jitter & 65535) / 65536 - 0.5) * 0.7;
      y = Math.sin(angle) * radius + spacing * ((jitter >>> 16) / 65536 - 0.5) * 0.7;
      blocked = false;
      grid.visit(x, y, other => {
        const clearance = adjacency[other].length ? 1.5 * spacing : spacing;
        if (Math.hypot(positions[2 * other] - x, positions[2 * other + 1] - y) < clearance) blocked = true;
      });
    } while (blocked);
    occupied = Math.max(occupied, Math.hypot(x, y));
    positions[2 * node] = x;
    positions[2 * node + 1] = y;
    grid.add(x, y, node);
  }
}

function groupRadius(result, ideal) {
  let radius = ideal * 0.4;
  for (let i = 0; i < result.members.length; i++) {
    radius = Math.max(radius, Math.hypot(result.xs[i], result.ys[i]));
  }
  return radius;
}

// A shared repulsive field balances isotropic gravity across all components.
// In two dimensions a uniform unit-density disk contributes pi*r radial
// repulsion at radius r. Work in those units so the force scales with area,
// without hard clipping or mapping any nodes onto a prescribed boundary.
function relaxGraph(positions, adjacency, ideal) {
  const count = adjacency.length;
  if (count < 4) return 0;
  const xs = new Float64Array(count);
  const ys = new Float64Array(count);
  const fx = new Float64Array(count);
  const fy = new Float64Array(count);
  let cx = 0;
  let cy = 0;
  for (let i = 0; i < count; i++) { cx += positions[2 * i]; cy += positions[2 * i + 1]; }
  cx /= count;
  cy /= count;
  let moment = 0;
  for (let i = 0; i < count; i++) {
    xs[i] = positions[2 * i] - cx;
    ys[i] = positions[2 * i + 1] - cy;
    moment += xs[i] * xs[i] + ys[i] * ys[i];
  }
  const scale = Math.sqrt(Math.max(moment, 1) * 2 * Math.PI) / count;
  for (let i = 0; i < count; i++) { xs[i] /= scale; ys[i] /= scale; }
  const out = { x: 0, y: 0 };
  const iterations = 12;
  const rest = 0.8 + 0.2 * ideal / 105;
  const springs = [];
  for (let a = 0; a < count; a++) {
    for (const b of adjacency[a]) {
      if (a >= b) continue;
      const degree = Math.max(adjacency[a].length, adjacency[b].length);
      // Avoid summing hundreds of equal attractions onto a single hub.
      springs.push([a, b, Math.min(0.24, 0.72 / degree)]);
    }
  }
  for (let k = 0; k < iterations; k++) {
    const tree = makeQuadtree(xs, ys, count);
    for (let i = 0; i < count; i++) {
      out.x = 0; out.y = 0;
      accumulateRepulsion(tree, i, xs, ys, 1 / Math.PI, 0.64, out);
      fx[i] = out.x - xs[i];
      fy[i] = out.y - ys[i];
    }
    for (const [a, b, weight] of springs) {
      const dx = xs[b] - xs[a];
      const dy = ys[b] - ys[a];
      const distance = Math.hypot(dx, dy) || 1;
      const pull = Math.min(1.4, (distance - rest) * weight) / distance;
      fx[a] += dx * pull;
      fy[a] += dy * pull;
      fx[b] -= dx * pull;
      fy[b] -= dy * pull;
    }
    const step = 0.28 - k / iterations * 0.18;
    for (let i = 0; i < count; i++) {
      xs[i] += fx[i] * step;
      ys[i] += fy[i] * step;
    }
    if (k % 4 === 0 || k >= iterations - 4) resolveCollisions(count, xs, ys, 0.72);
  }
  for (let i = 0; i < count; i++) {
    positions[2 * i] = xs[i] * scale;
    positions[2 * i + 1] = ys[i] * scale;
  }
  return iterations;
}

export function computeGraphLayout(input, options = {}) {
  const startedAt = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
  const ids = input?.ids ?? [];
  const count = ids.length;
  const pairs = input?.pairs ?? [];
  const positions = new Array(count * 2).fill(0);
  if (!count) {
    return {
      positions, componentCount: 0, communityCount: 0, componentSizes: [], communitySizes: [], isolateCount: 0,
      bounds: { minX: 0, maxX: 0, minY: 0, maxY: 0, width: 0, height: 0 },
      metrics: { iterations: 0, edgeLengthMedian: 0, edgeLengthP95: 0, overlaps: 0, durationMs: 0 },
    };
  }
  const adjacency = Array.from({ length: count }, () => []);
  for (const [a, b] of pairs) {
    if (a == null || b == null || a === b || a < 0 || b < 0 || a >= count || b >= count) continue;
    adjacency[a].push(b);
    adjacency[b].push(a);
  }
  for (let i = 0; i < count; i += 1) adjacency[i].sort((a, b) => a - b);
  const { componentOf, components } = connectedComponents(count, adjacency);
  const isolateNodes = [];
  for (const members of components) {
    if (members.length === 1) isolateNodes.push(members[0]);
  }
  const ideal = Math.max(40, Math.min(220, Number(options.linkDistance) || 105));
  const edgeGap = ideal * 0.42;
  const edgeMap = new Map();
  for (let componentId = 0; componentId < components.length; componentId += 1) edgeMap.set(componentId, []);
  for (const [a, b] of pairs) {
    if (a == null || b == null || a === b || a < 0 || b < 0 || a >= count || b >= count) continue;
    edgeMap.get(componentOf[a])?.push([a, b]);
  }
  let communityCount = 0;
  const communitySizes = [];
  const simulated = [];
  for (let componentId = 0; componentId < components.length; componentId += 1) {
    const members = components[componentId];
    if (members.length === 1) continue;
    const componentEdges = edgeMap.get(componentId) ?? [];
    let groups = [members];
    if (members.length >= 12) {
      const detected = louvainCommunities(members, adjacency);
      if (detected.length > 1) groups = detected;
    }
    communityCount += groups.length;
    for (const group of groups) communitySizes.push(group.length);
    if (groups.length <= 1) {
      const result = simulateGroup(ids, members, componentEdges, options);
      simulated.push({
        ...result,
        radius: groupRadius(result, ideal),
      });
      continue;
    }
    const groupOfNode = new Map();
    groups.forEach((group, index) => { for (const node of group) groupOfNode.set(node, index); });
    const groupEdges = groups.map(() => []);
    const interMap = new Map();
    for (const [a, b] of componentEdges) {
      const ga = groupOfNode.get(a);
      const gb = groupOfNode.get(b);
      if (ga == null || gb == null) continue;
      if (ga === gb) {
        groupEdges[ga].push([a, b]);
      } else {
        const low = ga < gb ? ga : gb;
        const high = ga < gb ? gb : ga;
        const key = low * groups.length + high;
        interMap.set(key, (interMap.get(key) ?? 0) + 1);
      }
    }
    const groupResults = groups.map((group, index) => {
      const result = simulateGroup(ids, group, groupEdges[index], {
        ...options,
        iterations: Math.min(Number(options.iterations) || 200, 80 + 10 * Math.log2(group.length)),
        communityGravity: options.communityGravity ?? 1.4,
      }, [group]);
      return { ...result, radius: groupRadius(result, ideal) };
    });
    const items = groupResults.map((result, index) => ({
      key: String(index).padStart(4, '0'),
      radius: result.radius,
      result,
    }));
    const interEdges = [];
    for (const [key, edgeCount] of interMap) {
      const high = key % groups.length;
      const low = (key - high) / groups.length;
      interEdges.push([low, high, edgeCount]);
    }
    placeCommunityCenters(items, interEdges, ideal, edgeGap);
    const xsAll = new Float64Array(members.length);
    const ysAll = new Float64Array(members.length);
    const componentLocal = new Map();
    for (let i = 0; i < members.length; i += 1) componentLocal.set(members[i], i);
    for (const item of items) {
      const result = item.result;
      // Rotate the group as a rigid body toward its actual bridge endpoints.
      // Sum the dot/cross products to minimize total squared bridge distance
      // to adjacent centers without changing any internal edge lengths.
      let dot = 0;
      let cross = 0;
      for (let i = 0; i < result.members.length; i++) {
        for (const other of adjacency[result.members[i]]) {
          const target = items[groupOfNode.get(other)];
          if (target === item) continue;
          const dx = target.x - item.x;
          const dy = target.y - item.y;
          dot += result.xs[i] * dx + result.ys[i] * dy;
          cross += result.xs[i] * dy - result.ys[i] * dx;
        }
      }
      const angle = Math.atan2(cross, dot);
      const cos = Math.cos(angle);
      const sin = Math.sin(angle);
      for (let i = 0; i < result.members.length; i += 1) {
        const localIndex = componentLocal.get(result.members[i]);
        if (localIndex == null) continue;
        xsAll[localIndex] = result.xs[i] * cos - result.ys[i] * sin + item.x;
        ysAll[localIndex] = result.xs[i] * sin + result.ys[i] * cos + item.y;
      }
    }
    const component = {
      members, xs: xsAll, ys: ysAll,
      metrics: { iterations: Math.max(...groupResults.map(group => group.metrics.iterations)) },
    };
    simulated.push({ ...component, radius: groupRadius(component, ideal) });
  }
  const packItems = simulated.map((result, index) => ({
    key: String(index).padStart(5, '0') + ':' + ids[result.members[0]],
    radius: result.radius,
    result,
  }));
  const linked = count - isolateNodes.length;
  const coreArea = packItems.reduce((sum, item) => sum + item.radius ** 2, 0);
  const spacing = Math.max(16, Math.min(ideal * 0.9, linked ? 1.6 * Math.sqrt(coreArea / linked) : ideal));
  // Spread disconnected fragments through the available area on sparse maps.
  packCircles(packItems, Math.max(30, edgeGap), Math.max(0, isolateNodes.length - linked) * spacing ** 2 * 0.18);
  let globalMinX = Infinity; let globalMaxX = -Infinity; let globalMinY = Infinity; let globalMaxY = -Infinity;
  for (const item of packItems) {
    const { result } = item;
    const angle = packItems.length > 1 ? hashString(ids[result.members[0]], 67) * 2 * Math.PI / 4294967296 : 0;
    const cos = Math.cos(angle);
    const sin = Math.sin(angle);
    for (let i = 0; i < result.members.length; i += 1) {
      const globalIndex = result.members[i];
      positions[globalIndex * 2] = result.xs[i] * cos - result.ys[i] * sin + item.x;
      positions[globalIndex * 2 + 1] = result.xs[i] * sin + result.ys[i] * cos + item.y;
    }
  }
  const updateBounds = () => {
    globalMinX = Infinity; globalMaxX = -Infinity; globalMinY = Infinity; globalMaxY = -Infinity;
    for (let i = 0; i < count; i += 1) {
      const x = positions[i * 2];
      const y = positions[i * 2 + 1];
      if (x < globalMinX) globalMinX = x;
      if (x > globalMaxX) globalMaxX = x;
      if (y < globalMinY) globalMinY = y;
      if (y > globalMaxY) globalMaxY = y;
    }
    if (!Number.isFinite(globalMinX)) { globalMinX = 0; globalMaxX = 0; globalMinY = 0; globalMaxY = 0; }
  };
  if (isolateNodes.length) placeIsolates(positions, ids, isolateNodes, adjacency, spacing);
  const globalIterations = relaxGraph(positions, adjacency, ideal);
  updateBounds();
  const cx = (globalMinX + globalMaxX) / 2;
  const cy = (globalMinY + globalMaxY) / 2;
  for (let i = 0; i < count; i += 1) {
    positions[i * 2] -= cx;
    positions[i * 2 + 1] -= cy;
  }
  updateBounds();
  const edgeLengths = [];
  for (const [a, b] of pairs) {
    if (a == null || b == null || a === b || a < 0 || b < 0 || a >= count || b >= count) continue;
    edgeLengths.push(Math.hypot(positions[b * 2] - positions[a * 2], positions[b * 2 + 1] - positions[a * 2 + 1]));
  }
  edgeLengths.sort((a, b) => a - b);
  const pick = p => edgeLengths.length ? edgeLengths[Math.min(edgeLengths.length - 1, Math.floor(p * (edgeLengths.length - 1)))] : 0;
  let overlaps = 0;
  const grid = spatialGrid(12);
  for (let i = 0; i < count; i++) {
    const x = positions[2 * i];
    const y = positions[2 * i + 1];
    grid.visit(x, y, other => {
      if (Math.hypot(positions[2 * other] - x, positions[2 * other + 1] - y) < 12) overlaps++;
    });
    grid.add(x, y, i);
  }
  const endedAt = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
  return {
    positions,
    componentCount: components.length,
    communityCount,
    componentSizes: components.map(members => members.length).sort((a, b) => b - a),
    communitySizes: communitySizes.sort((a, b) => b - a),
    isolateCount: isolateNodes.length,
    bounds: {
      minX: globalMinX, maxX: globalMaxX, minY: globalMinY, maxY: globalMaxY,
      width: globalMaxX - globalMinX, height: globalMaxY - globalMinY,
    },
    metrics: {
      // Maximum force rounds applied to one node, not the sum over groups.
      iterations: globalIterations + Math.max(0, ...simulated.map(group => group.metrics.iterations)),
      edgeLengthMedian: pick(0.5),
      edgeLengthP95: pick(0.95),
      overlaps,
      durationMs: Math.round((endedAt - startedAt) * 10) / 10,
    },
  };
}
