import test from 'node:test';
import assert from 'node:assert/strict';
import { buildRelatedEntities } from '../src/mindspace/related.mjs';

const space = 'sp_one';
const nodes = [
  { node_id: 'nd_arch', title: '产品架构', path: '01/产品架构.md', status: 'active' },
  { node_id: 'nd_mem', title: 'Memory Engine', path: '01/Memory Engine.md', status: 'active' },
  { node_id: 'nd_design', title: '设计原则', path: '03/设计原则.md', status: 'active' },
];

test('merges the same node across formal relation, Wikilink and backlink into one entity', () => {
  const entities = buildRelatedEntities({
    nodeId: 'nd_arch',
    spaceId: space,
    detail: {
      relations: [
        { relation_id: 'rel_1', from_node_id: 'nd_arch', to_node_id: 'nd_mem', relation_type: 'supports', status: 'active', sources: ['src_1'] },
      ],
      wikilinks: ['Memory Engine', 'Memory Engine'],
    },
    graph: {
      space_id: space,
      nodes,
      edges: [
        { edge_id: 'rel:rel_1', kind: 'relation', relation_id: 'rel_1', from_node_id: 'nd_arch', to_node_id: 'nd_mem', relation_type: 'supports', status: 'active', sources: ['src_1'] },
        { edge_id: 'wl:1', kind: 'wikilink', from_node_id: 'nd_arch', to_node_id: 'nd_mem' },
        { edge_id: 'wl:2', kind: 'wikilink', from_node_id: 'nd_mem', to_node_id: 'nd_arch' },
      ],
    },
    knownNodes: nodes,
    resolveWikilink: () => ({ type: 'node', node: nodes[1] }),
  });
  assert.equal(entities.length, 1);
  const [entity] = entities;
  assert.equal(entity.key, `node:${space}:nd_mem`);
  assert.equal(entity.title, 'Memory Engine');
  assert.equal(entity.available, true);
  // relation id from detail and graph deduped; outgoing wikilink deduped; incoming backlink preserved.
  assert.equal(entity.relations.length, 3);
  assert.deepEqual(entity.relations.map(item => [item.kind, item.direction]).sort(), [
    ['relation', 'outgoing'], ['wikilink', 'incoming'], ['wikilink', 'outgoing'],
  ]);
  assert.deepEqual(entity.sourceIds, ['src_1']);
  const relation = entity.relations.find(item => item.kind === 'relation');
  assert.equal(relation.relationType, 'supports');
  assert.equal(relation.directionLabel, '支持');
  assert.equal(entity.relations.find(item => item.kind === 'wikilink' && item.direction === 'incoming').directionLabel, '反向引用');
});

test('keeps multiple formal relations and opposite directions separate', () => {
  const entities = buildRelatedEntities({
    nodeId: 'nd_mem',
    spaceId: space,
    detail: {
      relations: [
        { relation_id: 'rel_out', from_node_id: 'nd_mem', to_node_id: 'nd_arch', relation_type: 'depends_on', status: 'active' },
        { relation_id: 'rel_in', from_node_id: 'nd_arch', to_node_id: 'nd_mem', relation_type: 'supports', status: 'active' },
      ],
      wikilinks: [],
    },
    knownNodes: nodes,
  });
  assert.equal(entities.length, 1);
  const [entity] = entities;
  assert.equal(entity.title, '产品架构');
  assert.deepEqual(entity.relations.map(item => `${item.direction}:${item.relationType}`).sort(), ['incoming:supports', 'outgoing:depends_on']);
  assert.ok(entity.relations.some(item => item.directionLabel === '支持'));
  assert.ok(entity.relations.some(item => item.directionLabel === '依赖'));
});

test('does not merge same-title nodes from different Spaces and ignores stale graph Spaces', () => {
  const otherSpaceNodes = [
    ...nodes,
    { node_id: 'nd_mem_other', title: 'Memory Engine', path: '01/Memory Engine.md', status: 'active', space_id: 'sp_two' },
  ];
  const entities = buildRelatedEntities({
    nodeId: 'nd_arch',
    spaceId: space,
    detail: {
      relations: [
        { relation_id: 'rel_local', from_node_id: 'nd_arch', to_node_id: 'nd_mem', relation_type: 'supports', status: 'active' },
        { relation_id: 'rel_cross', from_node_id: 'nd_arch', to_node_id: 'nd_mem_other', relation_type: 'related_to', status: 'active', target_space_id: 'sp_two' },
      ],
      wikilinks: [],
    },
    graph: {
      space_id: 'sp_two',
      nodes: [{ node_id: 'nd_mem_other', title: 'Memory Engine', path: '01/Memory Engine.md', status: 'active' }],
      edges: [{ edge_id: 'wl:stale', kind: 'wikilink', from_node_id: 'nd_mem_other', to_node_id: 'nd_arch' }],
    },
    knownNodes: otherSpaceNodes,
    resolveWikilink: () => ({ type: 'node', node: otherSpaceNodes[3] }),
  });
  assert.equal(entities.length, 2);
  const local = entities.find(entity => entity.id === 'nd_mem');
  const cross = entities.find(entity => entity.id === 'nd_mem_other');
  assert.ok(local && cross);
  assert.equal(local.key, `node:${space}:nd_mem`);
  assert.equal(cross.key, 'node:sp_two:nd_mem_other');
  assert.equal(local.available, true);
  assert.equal(cross.available, false);
  assert.equal(cross.unavailableReason, '位于其他 Space');
  // stale graph from another Space contributes no backlinks
  assert.equal(cross.relations.some(item => item.direction === 'incoming'), false);
});

test('keeps assets, unresolved Wikilinks, deleted targets and sources visually distinct', () => {
  const asset = { asset_id: 'ast_1', original_filename: 'manual.pdf', available: true };
  const entities = buildRelatedEntities({
    nodeId: 'nd_arch',
    spaceId: space,
    detail: {
      relations: [
        { relation_id: 'rel_1', from_node_id: 'nd_arch', to_node_id: 'nd_mem', relation_type: 'supports', status: 'active', sources: ['src_a', 'src_b'] },
        { relation_id: 'rel_2', from_node_id: 'nd_arch', to_node_id: 'nd_gone', relation_type: 'depends_on', status: 'active' },
      ],
      wikilinks: ['manual.pdf', '不存在的笔记'],
    },
    graph: {
      space_id: space,
      nodes: [...nodes, { node_id: 'nd_gone', title: '已删除', path: '', status: 'deleted' }],
      edges: [{ edge_id: 'rel:rel_2', kind: 'relation', relation_id: 'rel_2', from_node_id: 'nd_arch', to_node_id: 'nd_gone', relation_type: 'depends_on', status: 'active', dangling: true }],
    },
    knownNodes: [...nodes, { node_id: 'nd_gone', title: '已删除', status: 'deleted' }],
    knownAssets: [asset],
    resolveWikilink: parsed => {
      if (parsed.target === 'manual.pdf') return { type: 'asset', asset };
      return null;
    },
  });
  const assetEntity = entities.find(entity => entity.type === 'asset' && entity.id === 'ast_1');
  const deletedEntity = entities.find(entity => entity.id === 'nd_gone');
  const unresolvedEntity = entities.find(entity => entity.type === 'unresolved');
  const nodeEntity = entities.find(entity => entity.id === 'nd_mem');
  assert.ok(assetEntity && deletedEntity && unresolvedEntity && nodeEntity);
  assert.equal(assetEntity.available, true);
  assert.equal(assetEntity.relations[0].kind, 'wikilink');
  assert.equal(deletedEntity.available, false);
  assert.equal(deletedEntity.unavailableReason, '节点已删除或不可用');
  assert.equal(unresolvedEntity.available, false);
  assert.equal(unresolvedEntity.relations[0].status, 'unresolved');
  assert.deepEqual(nodeEntity.sourceIds, ['src_a', 'src_b']);
  assert.equal(entities.length, 4);
});
