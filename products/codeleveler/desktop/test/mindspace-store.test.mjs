import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildDirectoryTree, buildLocalGraph, createTab, dedupeGraphEdges, defaultWorkspacePersisted, filterGraph, nodeTypeLabel,
  loadPersisted, parseVisualPageSelection, parseWikilinks, sanitizePersisted,
  mindSpaceInactiveView, proposalKindLabel, proposalRiskLabel, reviewActionLabel, savePersisted, sortDirectories,
  stripMarkdownFrontmatter, tabKeyFor,
  parseMemoryPath, memoryScopeText, filterMemoryItems,
} from '../src/mindspace/store.mjs';

function memoryStorage() {
  const map = new Map();
  return {
    get length() { return map.size; },
    key: index => [...map.keys()][index],
    getItem: key => map.has(key) ? map.get(key) : null,
    setItem: (key, value) => map.set(key, String(value)),
    removeItem: key => map.delete(key),
    dump: () => map,
  };
}

test('persisted workspace state is validated before restoring tabs', () => {
  const raw = {
    spaceId: 'space-1',
    tabs: [
      { key: 'note:node-1', type: 'note', id: 'node-1', title: '笔记一' },
      { key: 'note:node-1', type: 'note', id: 'node-1', title: '重复' },
      { key: 'asset:asset-1', type: 'asset', id: 'asset-1', title: '资料' },
      { key: 'graph', type: 'graph', id: null, title: '图谱' },
      { key: 'note:bad', type: 'note', id: 'other', title: 'ID 不匹配' },
      { key: 'unknown', type: 'unknown', id: null, title: '非法类型' },
      { key: 'note:evil\u0001', type: 'note', id: 'evil\u0001', title: '控制字符' },
    ],
    activeKey: 'missing',
    history: ['note:node-1', 'missing', 'asset:asset-1'],
    historyIndex: 9,
    expanded: ['01-Projects', '01-Projects', 42],
    explorerOpen: false,
    inspectorOpen: 'nope',
    inspectorTab: 'bogus',
    graphScope: 'local',
    graphRelationType: 'supports',
  };
  const clean = sanitizePersisted(raw);
  assert.deepEqual(clean.tabs.map(tab => tab.key), ['note:node-1', 'asset:asset-1', 'graph']);
  assert.equal(clean.activeKey, 'note:node-1');
  assert.deepEqual(clean.history, ['note:node-1', 'asset:asset-1']);
  assert.equal(clean.historyIndex, 1);
  assert.deepEqual(clean.expanded, ['01-Projects']);
  assert.equal(clean.explorerOpen, false);
  assert.equal(clean.inspectorOpen, true);
  assert.equal(clean.inspectorTab, 'related');
  assert.equal(clean.graphScope, 'local');
  assert.equal(clean.graphRelationType, 'supports');
});

test('empty or corrupt persisted state falls back to a single home tab', () => {
  assert.deepEqual(sanitizePersisted(null), defaultWorkspacePersisted());
  assert.deepEqual(sanitizePersisted({ tabs: [] }).tabs.map(tab => tab.key), ['home']);
  const storage = memoryStorage();
  assert.deepEqual(loadPersisted(storage, 's1'), defaultWorkspacePersisted());
  storage.setItem('codeleveler.mindspace.workspace.v1.s1', '{not json');
  assert.deepEqual(loadPersisted(storage, 's1'), defaultWorkspacePersisted());
  assert.equal(loadPersisted(storage, null).tabs[0].key, 'home');
});

test('workspace tab persistence round-trips the active tab and panel state', () => {
  const storage = memoryStorage();
  const snapshot = {
    spaceId: 'space-a',
    tabs: [createTab('home'), createTab('note', 'n1', '产品架构'), createTab('graph')],
    activeKey: tabKeyFor('note', 'n1'),
    history: ['home', tabKeyFor('note', 'n1')],
    historyIndex: 1,
    expanded: ['01-Projects'],
    explorerOpen: true,
    inspectorOpen: false,
    inspectorTab: 'sources',
    graphScope: 'local',
    graphRelationType: 'depends_on',
  };
  assert.equal(savePersisted(storage, 'session-1', snapshot), true);
  const restored = loadPersisted(storage, 'session-1');
  assert.equal(restored.activeKey, 'note:n1');
  assert.equal(restored.tabs.find(tab => tab.key === 'note:n1').title, '产品架构');
  assert.equal(restored.inspectorOpen, false);
  assert.equal(restored.inspectorTab, 'sources');
  assert.deepEqual(restored.expanded, ['01-Projects']);
});

test('workspace restores one matching legacy draft without merging sessions or replacing newer space data', () => {
  const storage = memoryStorage();
  const saved = { spaceId: 'a', tabs: [createTab('note', 'n1', '草稿')], drafts: [{ nodeId: 'n1', draft: '旧版正文' }] };
  savePersisted(storage, 'chat-a', saved);
  savePersisted(storage, 'chat-b', { ...saved, spaceId: 'b' });
  assert.deepEqual(loadPersisted(storage, 'space:a').drafts.map(row => row.draft), ['旧版正文']);
  assert.equal(loadPersisted(storage, 'space:c').drafts.length, 0);
  savePersisted(storage, 'other-chat-a', saved);
  assert.equal(loadPersisted(storage, 'space:a').drafts.length, 0);
  savePersisted(storage, 'space:a', { ...saved, drafts: [{ nodeId: 'n1', draft: '新版正文' }] });
  assert.equal(loadPersisted(storage, 'space:a').drafts[0].draft, '新版正文');
  assert.equal(loadPersisted(storage, 'chat-a').drafts[0].draft, '旧版正文');
});

test('directory tree strips the top directory prefix and nests subfolders and assets', () => {
  const nodes = [
    { node_id: 'a', path: '01-Projects/CodeLeveler/架构.md', title: '架构' },
    { node_id: 'b', path: '01-Projects/Index.md', title: '项目索引' },
    { node_id: 'c', path: '01-Projects/CodeLeveler/发布/回滚.md', title: '回滚' },
  ];
  const assets = [{ asset_id: 'as-1', original_filename: 'manual.pdf', display_name: '手册' }];
  const tree = buildDirectoryTree(nodes, assets, '01-Projects');
  assert.deepEqual(tree.children.map(folder => folder.name), ['CodeLeveler']);
  assert.deepEqual(tree.files.map(file => file.name), ['手册', '项目索引']);
  const codeLeveler = tree.children[0];
  assert.deepEqual(codeLeveler.children.map(folder => folder.name), ['发布']);
  assert.deepEqual(codeLeveler.files.map(file => file.name), ['架构']);
  assert.equal(codeLeveler.children[0].files[0].node.node_id, 'c');
  assert.equal(tree.files[0].kind, 'asset');
});

test('reading view strips runtime MKP frontmatter but keeps user frontmatter', () => {
  const note = '---\nmkp_version: 1\nmkp_node: nd_1\n---\n# 标题\n\n正文';
  assert.equal(stripMarkdownFrontmatter(note), '# 标题\n\n正文');
  const user = '---\ntags: [a]\n---\n# 标题';
  assert.equal(stripMarkdownFrontmatter(user), user);
  assert.equal(stripMarkdownFrontmatter('正文'), '正文');
});

test('wikilink parsing keeps navigation semantics and aliases separate', () => {
  const links = parseWikilinks('参阅 [[Memory Engine]]、[[设计原则|设计]] 与 [[架构#知识边界]]；忽略 [[]]。');
  assert.deepEqual(links.map(link => [link.target, link.anchor, link.alias]), [
    ['Memory Engine', '', 'Memory Engine'],
    ['设计原则', '', '设计'],
    ['架构', '知识边界', '架构 › 知识边界'],
  ]);
});

test('local graph keeps relations directional, wikilinks navigation-only, and sources explicit', () => {
  const base = {
    nodes: [
      { node_id: 'focus', title: '焦点', node_type: 'note' },
      { node_id: 'a', title: 'A', node_type: 'note' },
      { node_id: 'b', title: 'B', node_type: 'knowledge' },
    ],
    edges: [
      { edge_id: 'wl:focus:a', kind: 'wikilink', from_node_id: 'focus', to_node_id: 'a' },
      { edge_id: 'wl:b:focus', kind: 'wikilink', from_node_id: 'b', to_node_id: 'focus' },
    ],
  };
  const detail = {
    node: { node_id: 'focus', title: '焦点', path: '03-Knowledge/焦点.md' },
    relations: [
      { relation_id: 'r1', from_node_id: 'a', to_node_id: 'focus', relation_type: 'supports', status: 'active', sources: ['src-1'] },
      { relation_id: 'r2', from_node_id: 'focus', to_node_id: 'missing', relation_type: 'depends_on', status: 'active', sources: [] },
    ],
    sources: [{ source_id: 'src-1', kind: 'asset_chunk', evidence_level: 'observed', status: 'active', locator: { asset_id: 'as-1', page: 12 } }],
  };
  const local = buildLocalGraph(base, 'focus', detail, id => id === 'as-1' ? { original_filename: '手册.pdf' } : null);
  const nodeIds = new Set(local.nodes.map(node => node.node_id));
  assert.ok(nodeIds.has('focus') && nodeIds.has('a') && nodeIds.has('b') && nodeIds.has('missing') && nodeIds.has('source:src-1'));
  const wikilinks = local.edges.filter(edge => edge.kind === 'wikilink');
  assert.equal(wikilinks.length, 2);
  const relations = local.edges.filter(edge => edge.kind === 'relation');
  assert.equal(relations.find(edge => edge.relation_id === 'r1').from_node_id, 'a');
  assert.equal(relations.find(edge => edge.relation_id === 'r1').to_node_id, 'focus');
  const sourceEdge = local.edges.find(edge => edge.kind === 'source');
  assert.equal(sourceEdge.from_node_id, 'focus');
  assert.equal(sourceEdge.to_node_id, 'source:src-1');
  assert.equal(local.nodes.find(node => node.node_id === 'source:src-1').title, '手册.pdf · 第 12 页');
  assert.equal(local.edges.filter(edge => edge.kind === 'relation').length, 2);
});

test('graph filters distinguish semantic relations, wikilink navigation and sources', () => {
  const full = {
    nodes: [
      { node_id: 'n1', title: 'N1', node_type: 'note' },
      { node_id: 'n2', title: 'N2', node_type: 'knowledge' },
      { node_id: 's1', title: 'S1', node_type: 'source' },
    ],
    edges: [
      { edge_id: 'e1', kind: 'relation', relation_type: 'supports', from_node_id: 'n1', to_node_id: 'n2' },
      { edge_id: 'e2', kind: 'relation', relation_type: 'depends_on', from_node_id: 'n2', to_node_id: 'n1' },
      { edge_id: 'e3', kind: 'wikilink', from_node_id: 'n1', to_node_id: 'n2' },
      { edge_id: 'e4', kind: 'source', from_node_id: 'n1', to_node_id: 's1' },
    ],
  };
  assert.deepEqual(filterGraph(full, { category: 'semantic' }).edges.map(edge => edge.edge_id), ['e1', 'e2']);
  assert.deepEqual(filterGraph(full, { category: 'wikilink' }).edges.map(edge => edge.edge_id), ['e3']);
  assert.deepEqual(filterGraph(full, { category: 'source' }).edges.map(edge => edge.edge_id), ['e4']);
  assert.deepEqual(filterGraph(full, { category: 'all', relationType: 'supports' }).edges.map(edge => edge.edge_id), ['e1']);
  const filteredNodes = filterGraph(full, { nodeType: 'note' });
  assert.deepEqual(filteredNodes.nodes.map(node => node.node_id), ['n1']);
  assert.deepEqual(filteredNodes.edges, []);
});

test('visual analysis page selection rejects malformed input', () => {
  assert.deepEqual(parseVisualPageSelection('', 'pdf'), { all_pages: true });
  assert.deepEqual(parseVisualPageSelection('3', 'pdf'), { pages: [3] });
  assert.deepEqual(parseVisualPageSelection('3-5', 'pdf'), { page_range: { start: 3, end: 5 } });
  assert.deepEqual(parseVisualPageSelection('2,4', 'pdf'), { pages: [2, 4] });
  assert.deepEqual(parseVisualPageSelection('2,4', 'image'), {});
  assert.throws(() => parseVisualPageSelection('three', 'pdf'), /页码格式无效/);
});

test('canonical directories stay ordered ahead of custom directories', () => {
  const dirs = [
    { path: 'Z-Custom', system: false },
    { path: '04-Resources', system: true },
    { path: '90-Templates', system: true },
    { path: '00-Inbox', system: true },
  ];
  const sorted = sortDirectories(dirs, ['00-Inbox', '04-Resources', '90-Templates']);
  assert.deepEqual(sorted.map(dir => dir.path), ['00-Inbox', '04-Resources', '90-Templates', 'Z-Custom']);
});
test('unsaved note drafts persist across reload and reject unrelated entries', () => {
  const storage = memoryStorage();
  const snapshot = {
    spaceId: 'space-a',
    tabs: [createTab('note', 'n1', '笔记')],
    activeKey: tabKeyFor('note', 'n1'),
    history: ['note:n1'],
    historyIndex: 0,
    expanded: [],
    explorerOpen: true,
    inspectorOpen: true,
    inspectorTab: 'related',
    graphScope: 'global',
    graphRelationType: 'all',
    drafts: [
      { nodeId: 'n1', draft: '---\n未保存正文', savedContent: '---\n旧正文', baseHash: 'a'.repeat(64), baseRevision: 'rev-1' },
      { nodeId: 'orphan', draft: '不应保存' },
      { nodeId: 'n1', draft: '重复项' },
    ],
  };
  savePersisted(storage, 's-draft', snapshot);
  const restored = loadPersisted(storage, 's-draft');
  assert.deepEqual(restored.drafts.map(item => item.nodeId), ['n1']);
  assert.equal(restored.drafts[0].draft, '---\n未保存正文');
  assert.equal(restored.drafts[0].baseRevision, 'rev-1');
  assert.equal(sanitizePersisted({ tabs: [createTab('note', 'n1', '笔记')], drafts: [{ nodeId: 'n1', draft: 'x'.repeat(300001) }] }).drafts.length, 0);
});

test('review labels localize runtime enum strings without inventing states', () => {
  assert.equal(proposalKindLabel('create_node'), '新建笔记');
  assert.equal(proposalKindLabel('create_relation'), '新增关系');
  assert.equal(proposalRiskLabel('requires_approval'), '需审批');
  assert.equal(reviewActionLabel('defer'), '暂缓');
  assert.equal(proposalKindLabel('future_kind'), 'future_kind');
});

test('inactive MindSpace copy uses structured status fields instead of matching reasons', () => {
  const uninit = mindSpaceInactiveView({ backend: 'disabled', enabled: true, initialized: false, reason: 'MindSpace state is not initialized at /private/tmp/example' });
  assert.equal(uninit.title, '知识空间尚未初始化');
  assert.ok(!uninit.desc.includes('/private/tmp'));
  assert.equal(mindSpaceInactiveView({ backend: 'legacy_memory', initialized: true }).title, '当前使用原有记忆');
  assert.match(mindSpaceInactiveView({ backend: 'disabled', enabled: false, initialized: false }).desc, /均已关闭/);
  // Reason text alone (even when it looks English) must not pick a state.
  assert.equal(mindSpaceInactiveView({ backend: 'disabled', enabled: true, initialized: false, reason: 'legacy memory rollout is off and MindSpace is disabled' }).title, '知识空间尚未初始化');
});

test('dedupeGraphEdges removes self-loops and same-provenance duplicates while preserving distinct relations and directions', () => {
  const { edges, deduped } = dedupeGraphEdges([
    { edge_id: 'w1', from_node_id: 'a', to_node_id: 'b', kind: 'wikilink' },
    { edge_id: 'w2', from_node_id: 'a', to_node_id: 'b', kind: 'wikilink' },
    { edge_id: 'w3', from_node_id: 'b', to_node_id: 'a', kind: 'wikilink' },
    { edge_id: 'r1', from_node_id: 'a', to_node_id: 'b', kind: 'relation', relation_type: 'supports' },
    { edge_id: 'r2', from_node_id: 'a', to_node_id: 'b', kind: 'relation', relation_type: 'depends_on' },
    { edge_id: 'self', from_node_id: 'a', to_node_id: 'a', kind: 'wikilink' },
  ]);
  assert.equal(deduped, 2);
  assert.deepEqual(edges.map(e => e.edge_id), ['w1', 'w3', 'r1', 'r2']);
  assert.equal(nodeTypeLabel('asset'), '资料');
});

test('dedupeGraphEdges merges same-type relation provenance without collapsing distinct types or directions', () => {
  const { edges, deduped } = dedupeGraphEdges([
    { edge_id: 'r1', relation_id: 'rel_a', from_node_id: 'a', to_node_id: 'b', kind: 'relation', relation_type: 'supports', sources: ['src_1'] },
    { edge_id: 'r2', relation_id: 'rel_b', from_node_id: 'a', to_node_id: 'b', kind: 'relation', relation_type: 'supports', sources: ['src_2'] },
    { edge_id: 'r3', relation_id: 'rel_c', from_node_id: 'b', to_node_id: 'a', kind: 'relation', relation_type: 'supports', sources: [] },
    { edge_id: 'r4', relation_id: 'rel_d', from_node_id: 'a', to_node_id: 'b', kind: 'relation', relation_type: 'contradicts', sources: [] },
    { edge_id: 'w1', from_node_id: 'a', to_node_id: 'b', kind: 'wikilink' },
  ]);
  assert.equal(deduped, 1);
  assert.deepEqual(edges.map(edge => edge.edge_id), ['r1', 'r3', 'r4', 'w1']);
  assert.deepEqual(edges[0].merged_relation_ids, ['rel_a', 'rel_b']);
  assert.deepEqual(edges[0].sources, ['src_1', 'src_2']);
  assert.deepEqual(edges[1].merged_relation_ids, ['rel_c']);
  assert.deepEqual(edges[2].merged_relation_ids, ['rel_d']);
});

test('buildLocalGraph traverses depth 1, 2, and 3 without duplicate nodes', () => {
  const base = {
    nodes: ['n0', 'n1', 'n2', 'n3', 'n4'].map(id => ({ node_id: id, title: id, node_type: 'note' })),
    edges: [
      { edge_id: 'e01', from_node_id: 'n0', to_node_id: 'n1', kind: 'wikilink' },
      { edge_id: 'e12', from_node_id: 'n1', to_node_id: 'n2', kind: 'wikilink' },
      { edge_id: 'e23', from_node_id: 'n2', to_node_id: 'n3', kind: 'relation', relation_type: 'depends_on' },
      { edge_id: 'e34', from_node_id: 'n3', to_node_id: 'n4', kind: 'wikilink' },
    ],
  };
  assert.deepEqual(buildLocalGraph(base, 'n0', null, null, 1).nodes.map(n => n.node_id).sort(), ['n0', 'n1']);
  assert.deepEqual(buildLocalGraph(base, 'n0', null, null, 2).nodes.map(n => n.node_id).sort(), ['n0', 'n1', 'n2']);
  assert.deepEqual(buildLocalGraph(base, 'n0', null, null, 3).nodes.map(n => n.node_id).sort(), ['n0', 'n1', 'n2', 'n3']);
});

test('memory paths derive scope and category from the authoritative layout only', () => {
  assert.deepEqual(parseMemoryPath('06-Memory/Preferences/简洁回答.md'), { scope: 'global', category: 'Preferences' });
  assert.deepEqual(parseMemoryPath('06-Memory/Projects/CodeLeveler/Decisions/ADR.md'), { scope: 'project', projectKey: 'CodeLeveler', category: 'Decisions' });
  assert.deepEqual(parseMemoryPath('06-Memory/Bots/b1/Profile/me.md'), { scope: 'bot', botId: 'b1', category: 'Profile' });
  assert.deepEqual(parseMemoryPath('06-Memory/Bots/b1/Projects/CodeLeveler/Daily/log.md'), { scope: 'bot_project', botId: 'b1', projectKey: 'CodeLeveler', category: 'Daily' });
  assert.deepEqual(parseMemoryPath('06-Memory/Notes/unknown.md'), { scope: 'global', category: 'General' });
  assert.equal(parseMemoryPath('03-Knowledge/a.md'), null);
  assert.equal(parseMemoryPath('06-Memory/Projects/only'), null);
  assert.equal(parseMemoryPath('06-Memory/../secret.md'), null);
  assert.equal(memoryScopeText(parseMemoryPath('06-Memory/Bots/b1/Projects/p/General/x.md')), 'Bot b1 × 项目 p');
  assert.equal(memoryScopeText(parseMemoryPath('06-Memory/Preferences/x.md')), '全局');
  assert.equal(memoryScopeText(parseMemoryPath('06-Memory/Projects/p/Preferences/x.md')), '项目 p');
});

test('memory list filters use structured scope, category, status and title text', () => {
  const items = [
    { path: '06-Memory/Preferences/a.md', title: '回答偏好', status: 'active' },
    { path: '06-Memory/Projects/p/Decisions/b.md', title: '项目决策', status: 'draft' },
    { path: '06-Memory/Bots/b1/General/c.md', title: 'Bot 笔记', status: 'archived' },
    { path: '03-Knowledge/k.md', title: '不是记忆', status: 'active' },
  ];
  assert.equal(filterMemoryItems(items, {}).length, 3);
  assert.deepEqual(filterMemoryItems(items, { scope: 'project' }).map(i => i.path), ['06-Memory/Projects/p/Decisions/b.md']);
  assert.deepEqual(filterMemoryItems(items, { category: 'General' }).map(i => i.title), ['Bot 笔记']);
  assert.deepEqual(filterMemoryItems(items, { status: 'active' }).map(i => i.title), ['回答偏好']);
  assert.deepEqual(filterMemoryItems(items, { query: '项目决策' }).map(i => i.title), ['项目决策']);
  assert.equal(filterMemoryItems(items, { scope: 'all', status: 'all', category: 'all', query: '' }).length, 3);
});

test('memory tab key round-trips and persists through sanitize', () => {
  const tab = createTab('memory');
  assert.equal(tab.key, 'memory');
  assert.equal(tab.title, '记忆');
  const clean = sanitizePersisted({ spaceId: 's', tabs: [tab], activeKey: 'memory', history: ['memory'], historyIndex: 0 });
  assert.equal(clean.activeKey, 'memory');
  assert.equal(clean.tabs[0].type, 'memory');
});
