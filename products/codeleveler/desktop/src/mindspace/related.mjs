// Pure grouping of Inspector related knowledge. A related entity is keyed by
// stable identity (node/asset id scoped by Space), never by title, and keeps
// every distinct relationship (formal relation type + direction, Wikilink,
// backlink and source references) instead of deleting underlying facts.
import { assetCandidate, explicitPath } from './links.mjs';
import { parseWikilinkInner, relationTypeLabel } from './store.mjs';

function slug(value) {
  return String(value ?? '').trim().toLowerCase().replace(/\.md$/i, '').replace(/\s+/g, ' ');
}

function toLookup(list, idKey) {
  if (list instanceof Map) return new Map(list);
  const map = new Map();
  for (const item of list ?? []) if (item?.[idKey]) map.set(item[idKey], item);
  return map;
}

function unavailableStatus(status) {
  return status === 'deleted' || status === 'forgotten';
}

function relationLabel(relation, direction) {
  if (relation.kind === 'wikilink') {
    if (relation.status === 'unresolved') return '未解析 Wikilink';
    return direction === 'incoming' ? '反向引用' : 'Wikilink';
  }
  return relationTypeLabel(relation.relation_type ?? relation.relationType);
}

function addRelation(entity, evidence) {
  const sources = [...new Set(evidence.sources ?? [])];
  const existing = entity.relations.find(item => item.key === evidence.key);
  if (existing) {
    for (const sourceId of sources) if (!existing.sources.includes(sourceId)) existing.sources.push(sourceId);
    if (evidence.dangling) existing.dangling = true;
    if (!existing.relationId && evidence.relationId) existing.relationId = evidence.relationId;
    if (!existing.status && evidence.status) existing.status = evidence.status;
    if (evidence.raw && !existing.raw) existing.raw = evidence.raw;
  } else {
    entity.relations.push({
      ...evidence,
      sources,
      key: evidence.key,
      directionLabel: relationLabel(evidence, evidence.direction),
    });
  }
  for (const sourceId of sources) entity.sourceIds.add(sourceId);
}

/**
 * @param {{
 *   nodeId: string,
 *   spaceId?: string|null,
 *   detail?: object|null,
 *   graph?: object|null,
 *   knownNodes?: Iterable<object>|Map<string,object>,
 *   knownAssets?: Iterable<object>|Map<string,object>,
 *   resolveWikilink?: ((parsed: object, raw: string) => ({type:'node'|'asset', node?:object, asset?:object}|null))|null,
 * }} input
 */
export function buildRelatedEntities({
  nodeId,
  spaceId = null,
  detail = null,
  graph = null,
  knownNodes = [],
  knownAssets = [],
  resolveWikilink = null,
} = {}) {
  const scopeSpace = spaceId ? String(spaceId) : '';
  const nodeLookup = toLookup(knownNodes, 'node_id');
  const assetLookup = toLookup(knownAssets, 'asset_id');
  const graphData = graph && (!graph.space_id || !scopeSpace || String(graph.space_id) === scopeSpace) ? graph : null;
  for (const node of graphData?.nodes ?? []) {
    if (node?.node_id && !nodeLookup.has(node.node_id)) nodeLookup.set(node.node_id, node);
  }

  const links = detail?.links;
  for (const node of links?.incoming ?? []) nodeLookup.set(node.node_id, node);
  for (const { node } of links?.outgoing ?? []) if (node) nodeLookup.set(node.node_id, node);
  const entities = new Map();
  const nodeKey = (id, space = scopeSpace) => `node:${space}:${id}`;
  const assetKey = (id, space = scopeSpace) => `asset:${space}:${id}`;
  const unresolvedKey = target => `unresolved:${scopeSpace}:${slug(target)}`;

  function addAnchor(entity, anchor) {
    if (anchor && !entity.anchors.includes(anchor)) entity.anchors.push(anchor);
  }

  function ensureNodeEntity(id, { node = null, crossSpace = false, space = scopeSpace, title = '', path = '', anchor = '' } = {}) {
    const key = nodeKey(id, space);
    const known = crossSpace ? null : (node ?? nodeLookup.get(id));
    let entity = entities.get(key);
    if (!entity) {
      const status = known?.status ?? null;
      let unavailableReason = null;
      if (crossSpace) unavailableReason = '位于其他 Space';
      else if (!known) unavailableReason = '节点不可用或未加载';
      else if (known.available === false || unavailableStatus(status)) unavailableReason = '节点已删除或不可用';
      entity = {
        key,
        type: 'node',
        id,
        spaceId: space || null,
        title: known?.title || known?.path || title || id,
        path: known?.path || path || '',
        available: !unavailableReason,
        unavailableReason,
        relations: [],
        sourceIds: new Set(),
        anchors: [],
      };
      entities.set(key, entity);
    } else {
      if (known && (entity.title === entity.id || !entity.path)) {
        entity.title = known.title || known.path || entity.title;
        entity.path = known.path || entity.path;
      }
      if (known && !crossSpace && known.available !== false && !unavailableStatus(known.status)) {
        entity.available = true;
        entity.unavailableReason = null;
      }
      if (crossSpace) {
        entity.available = false;
        entity.unavailableReason = '位于其他 Space';
      }
    }
    addAnchor(entity, anchor);
    return entity;
  }

  function ensureAssetEntity(asset, { title = '' } = {}) {
    const key = assetKey(asset.asset_id, scopeSpace);
    let entity = entities.get(key);
    if (!entity) {
      const unavailableReason = asset.available === false ? '原件不可用' : null;
      entity = {
        key,
        type: 'asset',
        id: asset.asset_id,
        spaceId: scopeSpace || null,
        title: asset.original_filename || asset.display_name || title || asset.asset_id,
        path: asset.path || '',
        available: !unavailableReason,
        unavailableReason,
        relations: [],
        sourceIds: new Set(),
        anchors: [],
      };
      entities.set(key, entity);
    } else {
      if (!entity.path && asset.path) entity.path = asset.path;
      if (asset.available === false) {
        entity.available = false;
        entity.unavailableReason = entity.unavailableReason || '原件不可用';
      }
    }
    return entity;
  }

  // Formal relations: detail.relations is authoritative for the inspected node
  // (both directions); graph relation edges cover any relation beyond its cap.
  const relationRecords = [];
  const seenRelationIds = new Map();
  function ingestRelation(record) {
    if (!record || !record.from_node_id || !record.to_node_id) return;
    if (record.status === 'deleted') return;
    const id = record.relation_id || record.edge_id || null;
    const dedupe = id || `${record.from_node_id}|${record.to_node_id}|${record.relation_type}|${record.status}`;
    const existing = seenRelationIds.get(dedupe);
    if (existing) {
      existing.sources = [...new Set([...(existing.sources ?? []), ...(record.sources ?? [])])];
      existing.dangling = Boolean(existing.dangling || record.dangling);
      existing.target_space_id = existing.target_space_id ?? record.target_space_id ?? null;
      return;
    }
    const stored = {
      ...record,
      relation_id: id,
      sources: [...new Set(record.sources ?? [])],
      dangling: Boolean(record.dangling),
    };
    seenRelationIds.set(dedupe, stored);
    relationRecords.push(stored);
  }
  for (const relation of detail?.relations ?? []) ingestRelation(relation);
  for (const edge of graphData?.edges ?? []) {
    if (edge?.kind !== 'relation') continue;
    if (edge.from_node_id !== nodeId && edge.to_node_id !== nodeId) continue;
    ingestRelation({
      relation_id: edge.relation_id || edge.edge_id,
      from_node_id: edge.from_node_id,
      to_node_id: edge.to_node_id,
      relation_type: edge.relation_type,
      status: edge.status || 'active',
      sources: edge.sources ?? [],
      dangling: edge.dangling,
    });
  }
  for (const relation of relationRecords) {
    if (relation.from_node_id === nodeId && relation.to_node_id === nodeId) continue;
    const outgoing = relation.from_node_id === nodeId;
    const otherId = outgoing ? relation.to_node_id : relation.from_node_id;
    const crossSpace = Boolean(outgoing && relation.target_space_id && scopeSpace && String(relation.target_space_id) !== scopeSpace);
    const space = crossSpace ? String(relation.target_space_id) : scopeSpace;
    const known = crossSpace ? null : nodeLookup.get(otherId);
    const entity = ensureNodeEntity(otherId, { node: known, crossSpace, space });
    if (!crossSpace && relation.dangling && !known) {
      entity.available = false;
      entity.unavailableReason = entity.unavailableReason || '目标节点不在当前图谱视图中';
    }
    addRelation(entity, {
      key: `relation:${relation.relation_id || `${relation.from_node_id}|${relation.to_node_id}|${relation.relation_type}`}:${outgoing ? 'out' : 'in'}`,
      kind: 'relation',
      direction: outgoing ? 'outgoing' : 'incoming',
      relationType: relation.relation_type || 'related_to',
      relationId: relation.relation_id || null,
      status: relation.status || 'active',
      sources: relation.sources ?? [],
      dangling: Boolean(relation.dangling),
    });
  }

  // Outgoing Wikilinks from the inspected note's body; resolution goes through
  // the same identity lookup as normal Wikilink navigation.
  const outgoing = links?.outgoing ?? (detail?.wikilinks ?? []).map(target => ({ target }));
  for (const { target: raw, node } of outgoing) {
    const parsed = parseWikilinkInner(raw) ?? { target: String(raw ?? '').trim(), anchor: '', alias: String(raw ?? '').trim() };
    if (!parsed.target) continue;
    let resolved = node ? { type: 'node', node } : null;
    if (!links) {
      if (resolveWikilink) resolved = resolveWikilink(parsed, raw);
      else {
        const match = explicitPath(parsed.target, nodeLookup.values());
        if (match) resolved = { type: 'node', node: match };
      }
    }
    if (!resolved) {
      const asset = assetCandidate(parsed.target, assetLookup.values());
      if (asset) resolved = { type: 'asset', asset };
    }
    if (resolved?.type === 'node' && resolved.node?.node_id) {
      if (resolved.node.node_id === nodeId) continue;
      const entity = ensureNodeEntity(resolved.node.node_id, { node: resolved.node, title: parsed.alias || parsed.target, anchor: parsed.anchor });
      addRelation(entity, {
        key: `wikilink:out:${slug(parsed.target)}`,
        kind: 'wikilink',
        direction: 'outgoing',
        relationType: 'wikilink',
        relationId: null,
        status: 'resolved',
        sources: [],
        target: parsed.target,
        anchor: parsed.anchor,
        raw,
      });
      continue;
    }
    if (resolved?.type === 'asset' && resolved.asset?.asset_id) {
      const entity = ensureAssetEntity(resolved.asset, { title: parsed.alias || parsed.target });
      addAnchor(entity, parsed.anchor);
      addRelation(entity, {
        key: `wikilink:out:${slug(parsed.target)}`,
        kind: 'wikilink',
        direction: 'outgoing',
        relationType: 'wikilink',
        relationId: null,
        status: 'resolved',
        sources: [],
        target: parsed.target,
        anchor: parsed.anchor,
        raw,
      });
      continue;
    }
    const key = unresolvedKey(parsed.target);
    let entity = entities.get(key);
    if (!entity) {
      entity = {
        key,
        type: 'unresolved',
        id: parsed.target,
        spaceId: scopeSpace || null,
        title: parsed.alias || parsed.target,
        path: '',
        available: false,
        unavailableReason: 'Wikilink 目标未解析',
        relations: [],
        sourceIds: new Set(),
        anchors: [],
      };
      entities.set(key, entity);
    }
    addAnchor(entity, parsed.anchor);
    addRelation(entity, {
      key: `wikilink:out:${slug(parsed.target)}`,
      kind: 'wikilink',
      direction: 'outgoing',
      relationType: 'wikilink',
      relationId: null,
      status: 'unresolved',
      sources: [],
      target: parsed.target,
      anchor: parsed.anchor,
      raw,
    });
  }

  // Older hosts expose backlinks only inside the bounded graph.
  const backlinks = links?.incoming.map(node => ({
    kind: 'wikilink', from_node_id: node.node_id, to_node_id: nodeId,
  })) ?? graphData?.edges ?? [];
  for (const edge of backlinks) {
    if (edge?.kind !== 'wikilink' || edge.to_node_id !== nodeId || !edge.from_node_id || edge.from_node_id === nodeId) continue;
    const entity = ensureNodeEntity(edge.from_node_id);
    addRelation(entity, {
      key: `backlink:${edge.from_node_id}`,
      kind: 'wikilink',
      direction: 'incoming',
      relationType: 'wikilink',
      relationId: null,
      status: 'resolved',
      sources: [],
      dangling: Boolean(edge.dangling),
    });
  }

  return [...entities.values()].map(entity => ({
    ...entity,
    sourceIds: [...entity.sourceIds],
    relationCount: entity.relations.length,
  }));
}
