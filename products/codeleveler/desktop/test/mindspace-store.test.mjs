import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildDirectoryTree, buildLocalGraph, createTab, defaultWorkspacePersisted, filterGraph,
  layoutGraph, loadPersisted, parseVisualPageSelection, parseWikilinks, sanitizePersisted,
  mindSpaceInactiveView, proposalKindLabel, proposalRiskLabel, reviewActionLabel, savePersisted, sortDirectories,
  stripMarkdownFrontmatter, tabKeyFor,
} from '../src/mindspace/store.mjs';

function memoryStorage() {
  const map = new Map();
  return {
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

test('graph layout is deterministic, bounded and centred for local graphs', () => {
  const nodes = [
    { node_id: 'focus', title: '焦点', node_type: 'note' },
    { node_id: 'a', title: 'A', node_type: 'note' },
    { node_id: 'b', title: 'B', node_type: 'knowledge' },
    { node_id: 'source:s', title: '来源', node_type: 'source' },
  ];
  const edges = [
    { from_node_id: 'focus', to_node_id: 'a' },
    { from_node_id: 'focus', to_node_id: 'b' },
    { from_node_id: 'focus', to_node_id: 'source:s' },
  ];
  const first = layoutGraph(nodes, edges, { width: 800, height: 500 });
  const second = layoutGraph(nodes, edges, { width: 800, height: 500 });
  assert.deepEqual([...first.entries()], [...second.entries()]);
  for (const node of nodes) {
    const pos = first.get(node.node_id);
    assert.ok(Number.isFinite(pos.x) && Number.isFinite(pos.y));
    assert.ok(pos.x >= 0 && pos.x <= 800 && pos.y >= 0 && pos.y <= 500);
  }
  const placed = [...first.values()];
  for (let i = 0; i < placed.length; i += 1) {
    for (let j = i + 1; j < placed.length; j += 1) {
      assert.ok(Math.abs(placed[i].x - placed[j].x) >= 158 || Math.abs(placed[i].y - placed[j].y) >= 62);
    }
  }
  const local = layoutGraph(nodes, edges, { width: 800, height: 500, focusId: 'focus', local: true });
  assert.deepEqual(local.get('focus'), { x: 400, y: 250 });
  assert.notDeepEqual(local.get('a'), local.get('focus'));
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
  assert.equal(uninit.title, 'MindSpace 尚未初始化');
  assert.ok(!uninit.desc.includes('/private/tmp'));
  assert.equal(mindSpaceInactiveView({ backend: 'legacy_memory', initialized: true }).title, '当前使用 Legacy Memory');
  assert.match(mindSpaceInactiveView({ backend: 'disabled', enabled: false, initialized: false }).desc, /均已关闭/);
  // Reason text alone (even when it looks English) must not pick a state.
  assert.equal(mindSpaceInactiveView({ backend: 'disabled', enabled: true, initialized: false, reason: 'legacy memory rollout is off and MindSpace is disabled' }).title, 'MindSpace 尚未初始化');
});
