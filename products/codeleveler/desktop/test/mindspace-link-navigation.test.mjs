import test from 'node:test';
import assert from 'node:assert/strict';
import { buildLocalGraph } from '../src/mindspace/store.mjs';
import { appendLinksPage, explicitPath, linksOffset, normalizeRelativePath, noteCandidates, noteWikilink } from '../src/mindspace/links.mjs';
import { emptyGraphState, graphQueries, localFocus, restoreCamera, saveCamera } from '../src/mindspace/graph-state.mjs';
import { buildRelatedEntities } from '../src/mindspace/related.mjs';

const node = (id, title) => ({ node_id: id, title, path: id + '/' + title + '.md' });
const a = node('a', '首页');
const b = node('b', '周报');
const c = node('c', '周报');
const d = node('d', '摘要');
const stale = { nodes: [a, b], edges: [{ edge_id: 'wl:b:a', kind: 'wikilink', from_node_id: 'b', to_node_id: 'a' }] };

test('ambiguous and unresolved links never attach to the first visible node', () => {
  for (const nodes of [[b, c], [c, b], [b]]) {
    const detail = { node: a, wikilinks: ['周报'], links: { outgoing: [{ target: '周报', node: null }], incoming: [] } };
    const [related] = buildRelatedEntities({ nodeId: 'a', detail, knownNodes: nodes });
    assert.equal(related.type, 'unresolved');
    assert.equal(related.available, false);
  }
  for (const knownNodes of [[b, c], [b]]) {
    const [legacy] = buildRelatedEntities({ nodeId: 'a', detail: { wikilinks: ['周报'] }, knownNodes });
    assert.equal(legacy.type, 'unresolved');
  }
  const [path] = buildRelatedEntities({ nodeId: 'a', detail: { wikilinks: ['b/周报'] }, knownNodes: [b] });
  assert.equal(path.id, 'b');
});

test('local graph and inspector use indexed links outside the sample and discard stale links', () => {
  const links = { outgoing: [{ target: 'alias', node: c }], incoming: [d] };
  const detail = { node: a, wikilinks: ['alias'], links };
  const entities = buildRelatedEntities({ nodeId: 'a', detail, graph: stale });
  assert.deepEqual(entities.map(row => [row.id, row.relations[0].direction]).sort(), [['c', 'outgoing'], ['d', 'incoming']]);
  for (const depth of [1, 2, 3]) {
    const graph = buildLocalGraph(stale, 'a', detail, null, depth);
    assert.deepEqual(graph.nodes.map(n => n.node_id).sort(), ['a', 'c', 'd']);
    assert.deepEqual(graph.edges.map(edge => edge.edge_id).sort(), ['wl:a:c', 'wl:d:a']);
  }
  const cleared = { node: a, links: { outgoing: [], incoming: [] } };
  assert.equal(buildLocalGraph(stale, 'a', cleared).edges.length, 0);
  assert.equal(buildRelatedEntities({ nodeId: 'a', detail: cleared, graph: stale }).length, 0);
});

test('copied links preserve paths and display names, without fuzzy fallback', () => {
  assert.equal(noteWikilink(b), '[[b/周报|周报]]');
  assert.equal(noteWikilink(c), '[[c/周报|周报]]');
  assert.equal(noteWikilink({ title: 'x', path: 'unsafe#tail.md' }), null);
  assert.deepEqual(noteCandidates('周', [b, c]), []);
  assert.deepEqual(noteCandidates('周报', [b, c]), [b, c]);
  assert.deepEqual(noteCandidates('c/周报.md', [b, c]), [c]);
  assert.equal(explicitPath('周报', [b]), null);
  assert.equal(explicitPath('c/周报', [b, c]), c);
  assert.equal(normalizeRelativePath('b/notes/x.md', '../../c/周报.md'), 'c/周报.md');
  assert.equal(normalizeRelativePath('b/x.md', '../../c/周报.md'), null);
});

test('backlink pages only merge matching versions, offsets and distinct identities', () => {
  const links = { incoming: Array.from({ length: 100 }, (_, i) => node(String(i), '周报')), incoming_total: 101,
    outgoing: [{ target: 'b/周报', node: b }], outgoing_total: 1, offset: 0 };
  const current = { node: { ...a, content_hash: 'v' }, links };
  const page = { node: current.node, links: { ...links, offset: 100, incoming: [d], outgoing: [] } };
  assert.equal(linksOffset(links), 100);
  const merged = appendLinksPage(current, page);
  assert.equal(merged.incoming.length, 101);
  assert.deepEqual(merged.outgoing, links.outgoing);
  assert.equal(linksOffset(merged), null);
  assert.equal(appendLinksPage(current, { ...page, node: { ...a, content_hash: 'old' } }), null);
  assert.equal(appendLinksPage(current, { ...page, links: { ...page.links, offset: 0 } }), null);
  assert.equal(appendLinksPage(current, { ...page, links: { ...page.links, incoming: [links.incoming[0]] } }), null);
});

test('current selection takes precedence over an earlier local focus, sources cannot become a center', () => {
  const state = { graph: { selectedNodeId: 'b', focusId: 'a' } };
  assert.equal(localFocus(state), 'b');
  state.graph.selectedNodeId = 'source:123';
  assert.equal(localFocus(state), 'a');
  state.graph.focusId = null;
  assert.equal(localFocus(state), null);
});

test('camera preserves world center across an inspector resize and a round trip', () => {
  const size = { width: 960, height: 620 };
  const camera = saveCamera(size, 120, -15, 2);
  assert.deepEqual(restoreCamera(size, camera, 0.5), { zoom: 2, panX: 120, panY: -15 });
  assert.deepEqual(restoreCamera({ ...size, width: 700 }, camera, 0.5), { zoom: 2, panX: -10, panY: -15 });
});

function graphHarness() {
  const state = { graph: emptyGraphState() };
  const requests = [];
  const remounts = [];
  const api = graphQueries({
    state,
    sendQuery(command, ok, fail) { return requests.push({ command, ok, fail }); },
    statusReadable: () => true, paintAll() {}, bumpView: key => remounts.push(key), noteBytes: 20,
  });
  return { state, requests, remounts, api };
}

test('initial failure and local timeout both replace loading and permit retry', () => {
  const { state, requests, remounts, api } = graphHarness();
  api.ensureGraphLoaded();
  requests[0].ok({ error: 'offline' });
  assert.equal(state.graph.error, 'offline');
  assert.equal(state.graph.loading, false);
  assert.deepEqual(remounts, ['graph']);
  api.reloadGraph();
  requests[1].ok({ graph: stale });
  Object.assign(state.graph, { scope: 'local', focusId: 'a' });
  api.ensureGraphDetail('a');
  const before = remounts.length;
  requests[2].fail('timeout');
  assert.equal(api.graphDetailInfo('a').error, 'timeout');
  assert.equal(remounts.length, before + 1);
  api.reloadGraphDetail('a');
  requests[3].ok({ node: { node: a, content: 'long body', revisions: [{ content: 'long history' }] } });
  const { detail } = api.graphDetailInfo('a');
  assert.equal(detail.node, a);
  assert.ok(!('content' in detail || 'revisions' in detail));
});

test('a save during refresh coalesces queries and late details cannot repopulate cleared edges', () => {
  const { state, requests, api } = graphHarness();
  Object.assign(state.graph, { scope: 'local', focusId: 'a', graph: stale });
  api.ensureGraphDetail('a');
  api.refreshGraph();
  api.refreshGraph();
  assert.equal(requests.length, 2);
  requests[1].ok({ graph: stale });
  requests[2].ok({ graph: { nodes: [a, b], edges: [] } });
  requests[0].ok({ node: { node: a, wikilinks: ['周报'] } });
  assert.equal(api.graphDetailInfo('a').detail, null);
  requests[3].ok({ node: { node: a, wikilinks: [] } });
  assert.deepEqual(api.graphDetailInfo('a').detail.wikilinks, []);
  assert.equal(state.graph.graph.edges.length, 0);
});

test('a page from an older revision cannot be attached to identical content', () => {
  const links = { incoming: [b], outgoing: [], incoming_total: 2, outgoing_total: 0, offset: 0 };
  const node = { ...a, content_hash: 'same', current_revision_id: 'rev2' };
  const previous = { node: { ...node, current_revision_id: 'rev1' }, links: { ...links, offset: 1, incoming: [c] } };
  assert.equal(appendLinksPage({ node, links }, previous), null);
});

test('hidden graph drops obsolete replies and waits for the next visit before reloading', () => {
  const { state, requests, api } = graphHarness();
  const camera = { zoom: 2, x: 32, y: 61 };
  state.activeKey = 'note:a';
  state.graph.views.set('global', camera);
  state.graph.graph = stale;
  state.graph.details.set('a', { node: a });
  api.refreshGraph();
  api.graphDataChanged();
  requests[0].ok({ graph: stale });
  assert.equal(state.graph.graph, null);
  assert.equal(state.graph.details.size, 0);
  assert.equal(requests.length, 1);
  state.activeKey = 'graph';
  api.ensureGraphLoaded();
  assert.equal(requests.length, 2);
  assert.deepEqual(state.graph.views.get('global'), camera);
});
