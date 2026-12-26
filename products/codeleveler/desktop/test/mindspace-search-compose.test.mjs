import test from 'node:test';
import { createQuestionHandoff } from '../src/mindspace-question-ipc.cjs';
import assert from 'node:assert/strict';
import { createSearch, loadSearchPage, locateExcerpt } from '../src/mindspace/search.mjs';
import { buildQuestion, composeQuestion, validateQuestion } from '../src/mindspace/question.mjs';

test('search pages advance independently and keep previous hits on retry', () => {
  const search = createSearch('  周报  ');
  const requests = [];
  const request = key => loadSearchPage(search, key, (...args) => requests.push(args), () => {});
  request('notes');
  request('assets');
  assert.deepEqual(requests.map(([cmd]) => [cmd.type, cmd.query, cmd.limit, cmd.offset]), [
    ['search_mind_space', '周报', 30, 0], ['search_mind_space_assets', '周报', 30, 0],
  ]);
  const items = Array.from({ length: 30 }, (_, i) => ({ node_id: String(i) }));
  requests[0][1]({ page: { items, truncated: true } });
  requests[1][1]({ page: { items: [{ asset_id: 'a', chunk_id: '1' }], truncated: true } });
  assert.equal(search.notes.truncated, true);
  assert.equal(search.assets.truncated, true);
  request('notes');
  request('notes');
  request('assets');
  assert.deepEqual(requests.slice(2).map(([cmd]) => cmd.offset), [30, 1]);
  requests[2][2]('timeout');
  assert.equal(search.notes.hits.length, 30);
  assert.equal(search.notes.error, 'timeout');
  requests[3][1]({ page: { items: [{ asset_id: 'a', chunk_id: '2' }], truncated: false } });
  assert.equal(search.assets.hits.length, 2);
  assert.equal(search.assets.truncated, false);
  request('notes');
  assert.equal(requests[4][0].offset, 30);
  requests[4][1]({ page: { items: [items[29], { node_id: '30' }], truncated: false } });
  assert.equal(search.notes.hits.length, 31);
  assert.equal(search.notes.truncated, false);
});

test('late replies stay in the retired query and empty capped pages stop pagination', () => {
  const retired = createSearch('A');
  const active = createSearch('A');
  let late;
  loadSearchPage(retired, 'notes', (_, success) => { late = success; }, () => {});
  late({ page: { items: [{ node_id: 'old' }], truncated: true } });
  assert.deepEqual(active.notes.hits, []);
  loadSearchPage(active, 'assets', (_, success) => success({ page: { items: [], truncated: true } }), () => {});
  assert.equal(active.assets.capped, true);
  assert.equal(active.assets.truncated, false);
});

test('search prefers the returned snippet and can locate separate terms', () => {
  assert.deepEqual(locateExcerpt('test one test two', 'Test', 'test two'), { from: 9, to: 13 });
  assert.deepEqual(locateExcerpt('在第 3 段提到 Rust 和编译', 'Rust 编译'), { from: 9, to: 13 });
  assert.equal(locateExcerpt('已修改', '旧内容'), null);
});

const node = { title: '周报', path: 'B/周报.md', node_id: 'n1', current_revision_id: 'r2', content_hash: 'hash' };
const detail = { node, content: '---\nmkp_node: private\n---\n# 周报\n正文' };
const source = { intent: 'summary', spaceId: 's1', spaceName: '我的空间', note: { detail } };
test('quote the visible version and content without system properties or sending', () => {
  const request = buildQuestion(source);
  const result = composeQuestion('原草稿', request);
  assert.ok(result.startsWith('原草稿\n\n'));
  for (const text of ['总结', '我的空间', 's1', 'B/周报.md', 'n1', 'r2', '正文']) assert.ok(result.includes(text), text);
  assert.ok(!result.includes('private'));
  for (const extra of [{ send: true }, { intent: '!ls' }, { body: 'x'.repeat(50000) }, { spaceId: '' }, { path: '../bad' }]) {
    assert.throws(() => validateQuestion({ ...request, ...extra }));
  }
  for (const userDraft of ['!cat', '  /goal', 'x'.repeat(200000)]) assert.throws(() => composeQuestion(userDraft, request));
});

test('local draft is explicit, keeps its base revision and a bounded Unicode excerpt', () => {
  const note = { detail, dirty: true, draft: '# 草稿标题\n新内容' + '🐈'.repeat(16000), baseRevision: 'r1' };
  const request = buildQuestion({ ...source, note });
  const text = composeQuestion('', request);
  for (const token of ['未保存', '草稿标题', '新内容', 'r1', '节选']) assert.ok(text.includes(token), token);
  assert.ok(!text.includes('r2'));
  assert.ok(request.body.length < 16000);
  assert.ok(!/[\uD800-\uDBFF]$/.test(request.body));
  assert.throws(() => buildQuestion({ ...source, note: { detail, dirty: true, draft: '' } }));
  assert.throws(() => buildQuestion({ ...source, note: { detail, error: 'unavailable' } }));
  assert.throws(() => buildQuestion({ ...source, note: { detail: { ...detail, content_out_of_sync: true } } }), /同步/);
  const clipped = buildQuestion({ ...source, note: { detail: { ...detail, content_truncated: true } } });
  assert.match(composeQuestion('', clipped), /节选/);
});


test('handoff waits for the intended window, delivers only once and requires the matching receipt', async () => {
  const events = [];
  const target = { isDestroyed: () => false, webContents: { send: (name, data) => events.push([name, data]) } };
  const bridge = createQuestionHandoff(async () => target);
  const request = buildQuestion(source);
  await assert.rejects(bridge.ask({ ...request, send: true }));
  const pending = bridge.ask(request);
  await new Promise(resolve => setImmediate(resolve));
  await assert.rejects(bridge.ask(request), /等待/);
  assert.deepEqual(events, []);
  bridge.ready(target);
  bridge.ready(target);
  assert.equal(events.length, 1);
  assert.equal(events[0][0], 'desktop:mindspace-question');
  const { id, request: actual } = events[0][1];
  assert.deepEqual(actual, request);
  bridge.acknowledge({}, id, false);
  bridge.acknowledge(target, 'stale', false);
  bridge.acknowledge(target, id, true);
  assert.deepEqual(await pending, { ok: true });
  bridge.acknowledge(target, id, true);
  const pending2 = bridge.ask(request);
  await new Promise(resolve => setImmediate(resolve));
  bridge.acknowledge(target, id, true);
  bridge.close(target);
  await assert.rejects(pending2, /未确认/);
});

test('closed or late chat never receives an expired request', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const events = [];
  const target = { isDestroyed: () => false, webContents: { send: data => events.push(data) } };
  const bridge = createQuestionHandoff(async () => target);
  const pending = bridge.ask(buildQuestion(source));
  await new Promise(resolve => setImmediate(resolve));
  t.mock.timers.tick(15001);
  await assert.rejects(pending, /未确认/);
  bridge.ready(target);
  assert.deepEqual(events, []);
});
