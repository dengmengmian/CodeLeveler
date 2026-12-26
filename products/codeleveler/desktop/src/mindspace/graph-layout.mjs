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
//      nodes sit in an outer halo instead of being pulled into the centre.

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

function resolveCollisions(count, xs, ys, minDistance) {
  let moved = 0;
  const cell = Math.max(8, minDistance);
  const grid = new Map();
  for (let node = 0; node < count; node += 1) {
    const key = `${Math.floor(xs[node] / cell)}:${Math.floor(ys[node] / cell)}`;
    let bucket = grid.get(key);
    if (!bucket) { bucket = []; grid.set(key, bucket); }
    bucket.push(node);
  }
  for (const [key, bucket] of grid) {
    const [gxText, gyText] = key.split(':');
    const gx = Number(gxText);
    const gy = Number(gyText);
    const candidates = [bucket];
    for (let dx = -1; dx <= 1; dx += 1) {
      for (let dy = -1; dy <= 1; dy += 1) {
        if (dx === 0 && dy === 0) continue;
        const other = grid.get(`${gx + dx}:${gy + dy}`);
        if (other) candidates.push(other);
      }
    }
    for (const node of bucket) {
      for (const list of candidates) {
        for (const other of list) {
          if (other <= node) continue;
          let ox = xs[other] - xs[node];
          let oy = ys[other] - ys[node];
          let dist = Math.hypot(ox, oy);
          if (dist >= minDistance) continue;
          if (dist < 1e-4) {
            const angle = ((node * 37 + other * 17) % 360) * (Math.PI / 180);
            ox = Math.cos(angle);
            oy = Math.sin(angle);
            dist = 1;
          }
          const push = (minDistance - dist) * 0.5;
          const ux = ox / dist;
          const uy = oy / dist;
          xs[node] -= ux * push;
          ys[node] -= uy * push;
          xs[other] += ux * push;
          ys[other] += uy * push;
          moved += 1;
        }
      }
    }
  }
  return moved;
}

function seedSerpentine(count, adjacency, spacing) {
  const xs = new Float64Array(count);
  const ys = new Float64Array(count);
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

function simulateGroup(members, edges, options, communities = null) {
  const count = members.length;
  const xs = new Float64Array(count);
  const ys = new Float64Array(count);
  if (count === 1) {
    return {
      members, xs, ys,
      bounds: { minX: 0, maxX: 0, minY: 0, maxY: 0, width: 4, height: 4 },
      metrics: { iterations: 0, edgeLengthMedian: 0, edgeLengthP95: 0 },
    };
  }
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
  const ideal = Math.max(40, Math.min(180, Number(options.linkDistance) || 105));
  const seedSpacing = Math.max(14, Math.min(42, ideal * 0.24));
  const seeded = seedSerpentine(count, localAdj, seedSpacing);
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
  const iterations = Math.max(30, Math.round(options.iterations ?? Math.min(260, 60 + 26 * Math.log2(Math.max(2, count)))));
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
    for (const [a, b] of localEdges) {
      const dx = xs[b] - xs[a];
      const dy = ys[b] - ys[a];
      const dist = Math.hypot(dx, dy) || 1;
      const force = dist * dist * attractK;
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
    if (iteration % 2 === 0 || iteration === iterations - 1) resolveCollisions(count, xs, ys, minDistance);
  }
  let cx = 0; let cy = 0;
  for (let i = 0; i < count; i += 1) { cx += xs[i]; cy += ys[i]; }
  cx /= count; cy /= count;
  let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
  for (let i = 0; i < count; i += 1) {
    xs[i] -= cx; ys[i] -= cy;
    if (xs[i] < minX) minX = xs[i];
    if (xs[i] > maxX) maxX = xs[i];
    if (ys[i] < minY) minY = ys[i];
    if (ys[i] > maxY) maxY = ys[i];
  }
  const edgeLengths = localEdges.map(([a, b]) => Math.hypot(xs[b] - xs[a], ys[b] - ys[a])).sort((a, b) => a - b);
  const pick = p => edgeLengths.length ? edgeLengths[Math.min(edgeLengths.length - 1, Math.floor(p * (edgeLengths.length - 1)))] : 0;
  return {
    members, xs, ys,
    bounds: { minX, maxX, minY, maxY, width: Math.max(4, maxX - minX), height: Math.max(4, maxY - minY) },
    metrics: { iterations, edgeLengthMedian: pick(0.5), edgeLengthP95: pick(0.95) },
  };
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

function packCircles(items, gap) {
  const sorted = [...items].sort((a, b) => b.radius - a.radius || a.key.localeCompare(b.key));
  if (!sorted.length) return sorted;
  if (sorted.length === 1) { sorted[0].x = 0; sorted[0].y = 0; return sorted; }
  const maxRadius = Math.max(...sorted.map(item => item.radius));
  const golden = Math.PI * (3 - Math.sqrt(5));
  for (let i = 0; i < sorted.length; i += 1) {
    const radius = Math.max(maxRadius * 1.3, gap) * Math.sqrt(i + 0.5);
    const angle = i * golden;
    sorted[i].x = Math.cos(angle) * radius;
    sorted[i].y = Math.sin(angle) * radius;
  }
  for (let pass = 0; pass < 90; pass += 1) {
    let moved = false;
    for (let i = 0; i < sorted.length; i += 1) {
      for (let j = i + 1; j < sorted.length; j += 1) {
        const a = sorted[i];
        const b = sorted[j];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let dist = Math.hypot(dx, dy);
        const minDist = a.radius + b.radius + gap;
        if (dist >= minDist) continue;
        if (dist < 1e-4) { dx = 1; dy = 0; dist = 1; }
        const push = (minDist - dist) * 0.55;
        const ux = dx / dist;
        const uy = dy / dist;
        const shareA = b.radius / (a.radius + b.radius);
        const shareB = a.radius / (a.radius + b.radius);
        a.x -= ux * push * shareA;
        a.y -= uy * push * shareA;
        b.x += ux * push * shareB;
        b.y += uy * push * shareB;
        moved = true;
      }
    }
    if (!moved) break;
  }
  return sorted;
}

function placeCommunityCenters(items, interEdges, ideal, gap) {
  const sorted = packCircles(items, gap);
  if (sorted.length <= 1) return sorted;
  // Springs along inter-community edges (real bridges) pull neighbouring
  // communities toward each other while collision keeps their bounds apart.
  for (let iteration = 0; iteration < 70; iteration += 1) {
    const progress = iteration / 69;
    const step = 0.12 * (1 - progress * 0.7);
    const moveX = new Float64Array(sorted.length);
    const moveY = new Float64Array(sorted.length);
    for (const [a, b, count] of interEdges) {
      const itemA = sorted[a];
      const itemB = sorted[b];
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
    for (let i = 0; i < sorted.length; i += 1) {
      // Weak gravity keeps the component compact without collapsing bridges.
      moveX[i] -= sorted[i].x * 0.004;
      moveY[i] -= sorted[i].y * 0.004;
      sorted[i].x += moveX[i] * (0.6 + step);
      sorted[i].y += moveY[i] * (0.6 + step);
    }
    for (let pass = 0; pass < 2; pass += 1) {
      for (let i = 0; i < sorted.length; i += 1) {
        for (let j = i + 1; j < sorted.length; j += 1) {
          const a = sorted[i];
          const b = sorted[j];
          let dx = b.x - a.x;
          let dy = b.y - a.y;
          let dist = Math.hypot(dx, dy);
          const minDist = a.radius + b.radius + gap;
          if (dist >= minDist) continue;
          if (dist < 1e-4) { dx = 1; dy = 0; dist = 1; }
          const push = (minDist - dist) * 0.55;
          const ux = dx / dist;
          const uy = dy / dist;
          a.x -= ux * push * 0.5;
          a.y -= uy * push * 0.5;
          b.x += ux * push * 0.5;
          b.y += uy * push * 0.5;
        }
      }
    }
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
  return sorted;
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
  const connectedComponentsList = [];
  for (const members of components) {
    if (members.length === 1) isolateNodes.push(members[0]);
    else connectedComponentsList.push(members);
  }
  connectedComponentsList.sort((a, b) => b.length - a.length || a[0] - b[0]);
  const ideal = Math.max(40, Math.min(180, Number(options.linkDistance) || 105));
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
      const result = simulateGroup(members, componentEdges, options, null);
      simulated.push({
        ...result,
        radius: Math.max(ideal * 0.5, Math.hypot(result.bounds.width, result.bounds.height) / 2),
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
    const groupIterations = Math.min(Number(options.iterations) || 200, Math.max(60, 70 + 24 * Math.log2(Math.max(2, members.length))));
    const groupResults = groups.map((group, index) => {
      const result = simulateGroup(group, groupEdges[index], {
        ...options,
        iterations: groupIterations,
        communityGravity: options.communityGravity ?? 1.4,
      }, [group]);
      return { ...result, radius: Math.max(ideal * 0.4, Math.hypot(result.bounds.width, result.bounds.height) / 2) };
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
    const placed = placeCommunityCenters(items, interEdges, ideal, edgeGap);
    const byKey = new Map(placed.map(item => [item.key, item]));
    const xsAll = new Float64Array(members.length);
    const ysAll = new Float64Array(members.length);
    const componentLocal = new Map();
    for (let i = 0; i < members.length; i += 1) componentLocal.set(members[i], i);
    for (const item of items) {
      const center = byKey.get(item.key);
      const result = item.result;
      for (let i = 0; i < result.members.length; i += 1) {
        const localIndex = componentLocal.get(result.members[i]);
        if (localIndex == null) continue;
        xsAll[localIndex] = result.xs[i] + center.x;
        ysAll[localIndex] = result.ys[i] + center.y;
      }
    }
    let minX = Infinity; let maxX = -Infinity; let minY = Infinity; let maxY = -Infinity;
    for (let i = 0; i < members.length; i += 1) {
      minX = Math.min(minX, xsAll[i]); maxX = Math.max(maxX, xsAll[i]);
      minY = Math.min(minY, ysAll[i]); maxY = Math.max(maxY, ysAll[i]);
    }
    simulated.push({
      members, xs: xsAll, ys: ysAll,
      bounds: { minX, maxX, minY, maxY, width: Math.max(4, maxX - minX), height: Math.max(4, maxY - minY) },
      metrics: { iterations: 0, edgeLengthMedian: 0, edgeLengthP95: 0 },
      radius: Math.max(ideal * 0.5, Math.hypot(Math.max(4, maxX - minX), Math.max(4, maxY - minY)) / 2),
    });
  }
  const packItems = simulated.map((result, index) => ({
    key: String(index).padStart(5, '0') + ':' + ids[result.members[0]],
    radius: result.radius,
    result,
  }));
  packCircles(packItems, Math.max(30, ideal * 0.42));
  let globalMinX = Infinity; let globalMaxX = -Infinity; let globalMinY = Infinity; let globalMaxY = -Infinity;
  for (const item of packItems) {
    const { result } = item;
    for (let i = 0; i < result.members.length; i += 1) {
      const globalIndex = result.members[i];
      positions[globalIndex * 2] = result.xs[i] + item.x;
      positions[globalIndex * 2 + 1] = result.ys[i] + item.y;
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
  updateBounds();
  if (isolateNodes.length) {
    const baseRadius = Math.max(
      Math.hypot(globalMaxX - globalMinX, globalMaxY - globalMinY) / 2,
      ...packItems.map(item => Math.hypot(item.x, item.y) + item.radius),
    );
    const spacing = Math.max(34, Math.min(96, ideal * 0.34 + baseRadius * 0.012));
    const golden = Math.PI * (3 - Math.sqrt(5));
    const sortedIsolates = [...isolateNodes].sort((a, b) => ids[a].localeCompare(ids[b]));
    for (let i = 0; i < sortedIsolates.length; i += 1) {
      const node = sortedIsolates[i];
      const angle = i * golden + (hashString(ids[node], 17) / 4294967296 - 0.5) * 0.35;
      const ring = baseRadius + spacing * (0.55 + Math.sqrt(i + 0.4));
      positions[node * 2] = Math.cos(angle) * ring;
      positions[node * 2 + 1] = Math.sin(angle) * ring;
    }
    updateBounds();
  }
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
  for (let i = 0; i < count; i += 1) {
    for (let j = i + 1; j < count; j += 1) {
      if (Math.hypot(positions[j * 2] - positions[i * 2], positions[j * 2 + 1] - positions[i * 2 + 1]) < 12) overlaps += 1;
    }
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
      iterations: 0,
      edgeLengthMedian: pick(0.5),
      edgeLengthP95: pick(0.95),
      overlaps,
      durationMs: Math.round((endedAt - startedAt) * 10) / 10,
    },
  };
}
