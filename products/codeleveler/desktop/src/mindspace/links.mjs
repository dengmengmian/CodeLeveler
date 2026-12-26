// A visible subset can offer candidates, never establish that a title is unique
// in the Space. Stored links use the host's indexed identity when available.
function key(value) {
  return String(value ?? '').trim().replace(/\.md$/i, '');
}

export function noteCandidates(target, nodes) {
  const needle = key(target);
  if (!needle) return [];
  const exact = new Map();
  const folded = new Map();
  const lower = needle.toLowerCase();
  for (const node of nodes) {
    if (!node?.node_id || node.status === 'deleted') continue;
    const path = key(node.path);
    const names = [path, path.split('/').pop(), key(node.title), ...(node.aliases ?? [])];
    if (names.includes(needle)) exact.set(node.node_id, node);
    else if (names.some(name => String(name).toLowerCase() === lower)) folded.set(node.node_id, node);
  }
  return [...(exact.size ? exact : folded).values()];
}

export function assetCandidate(target, assets) {
  const needle = String(target ?? '').trim().toLowerCase();
  if (!needle) return null;
  const matches = new Map();
  for (const asset of assets) {
    if (!asset?.asset_id) continue;
    if ([asset.original_filename, asset.display_name].some(name => name?.toLowerCase() === needle)) {
      matches.set(asset.asset_id, asset);
    }
  }
  return matches.size === 1 ? matches.values().next().value : null;
}

export function noteWikilink(node) {
  const path = key(node?.path);
  if (!path || /[\[\]#|\r\n]/.test(path) || path.length > 240) return null;
  const label = String(node.title || path.split('/').pop()).replace(/[\[\]|\r\n]/g, ' ').trim();
  const alias = label && label !== path && path.length + label.length < 240 ? '|' + label : '';
  return '[[' + path + alias + ']]';
}

export function linksOffset(links) {
  if (!links) return null;
  const incoming = links.incoming.length;
  const outgoing = links.outgoing.length;
  if (incoming >= links.incoming_total && outgoing >= links.outgoing_total) return null;
  return Math.max(incoming, outgoing);
}

export function appendLinksPage(detail, page) {
  const previous = detail.links;
  const next = page?.links;
  if (!next || next.offset !== linksOffset(previous) || detail.node.node_id !== page.node?.node_id
      || detail.node.current_revision_id !== page.node.current_revision_id
      || detail.node.content_hash !== page.node.content_hash) return null;
  const combined = { offset: 0 };
  for (const direction of ['outgoing', 'incoming']) {
    const total = direction + '_total';
    if (previous[total] !== next[total]) return null;
    const rows = [...previous[direction], ...next[direction]];
    const ids = new Set(rows.map(row => direction === 'outgoing' ? row.target : row.node_id));
    if (rows.length !== ids.size || rows.length > previous[total]) return null;
    combined[direction] = rows;
    combined[total] = previous[total];
  }
  return linksOffset(combined) !== linksOffset(previous) ? combined : null;
}

// Replace the focus node's wikilinks before *any* BFS iteration, so stale
// edges cannot re-enter a multi-hop view through a neighbor.
export function withIndexedLinks(base, focusId, links) {
  if (!links) return base;
  const nodes = new Map((base?.nodes ?? []).map(node => [node.node_id, node]));
  const edges = (base?.edges ?? []).filter(edge =>
    edge.kind !== 'wikilink' || (edge.from_node_id !== focusId && edge.to_node_id !== focusId));
  const add = (node, incoming) => {
    if (!node?.node_id || node.node_id === focusId) return;
    nodes.set(node.node_id, node);
    const from = incoming ? node.node_id : focusId;
    const to = incoming ? focusId : node.node_id;
    edges.push({ edge_id: 'wl:' + from + ':' + to, kind: 'wikilink', from_node_id: from, to_node_id: to });
  };
  for (const row of links.outgoing) add(row.node, false);
  for (const node of links.incoming) add(node, true);
  return { nodes: [...nodes.values()], edges };
}

export function explicitPath(target, nodes) {
  const path = key(target);
  if (!path.includes('/')) return null;
  const candidates = [...nodes].filter(node => node.status !== 'deleted' && key(node.path) === path);
  return candidates.length === 1 ? candidates[0] : null;
}

export function normalizeRelativePath(basePath, href) {
  if (!href || href.startsWith('/') || href.includes('\\')) return null;
  const parts = String(basePath ?? '').split('/').slice(0, -1);
  for (const part of href.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') { if (!parts.length) return null; parts.pop(); continue; }
    parts.push(part);
  }
  return parts.join('/');
}
