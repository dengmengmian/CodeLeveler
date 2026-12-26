import test from 'node:test';
import assert from 'node:assert/strict';
import { createMindspaceWorkspace } from '../src/mindspace/workspace.mjs';
import { createTab, loadPersisted, MS_STORAGE_PREFIX, savePersisted } from '../src/mindspace/store.mjs';

function memoryStorage() {
  const values = new Map();
  return {
    getItem: key => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, String(value)),
  };
}

const draft = { nodeId: 'a', draft: 'my text', savedContent: 'initial', baseHash: 'hash1', baseRevision: 'rev1' };
function detail(content = 'initial', version = 1) {
  return {
    node: { node_id: 'a', title: 'A', content_hash: 'hash' + version, current_revision_id: 'rev' + version },
    content, content_truncated: false,
  };
}

function setup(t, drafts = [draft]) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const previous = globalThis.document;
  const element = () => ({
    dataset: {}, classList: { add() {}, remove() {} },
    append() {}, replaceChildren() {}, setAttribute() {},
  });
  globalThis.document = {
    querySelector: () => null, hidden: true,
    createElement: element, createElementNS: element, body: element(),
  };
  const storage = memoryStorage();
  const key = 'space:demo';
  assert.ok(savePersisted(storage, key, {
    spaceId: 'demo', tabs: [createTab('home'), createTab('note', 'a', 'A')],
    activeKey: 'note:a', history: ['home', 'note:a'], historyIndex: 1, drafts,
  }));
  const commands = [];
  const ws = createMindspaceWorkspace({ channel: 'demo', storage, deliver: async command => commands.push(command) });
  t.after(() => { ws.close(); globalThis.document = previous; });
  function reply(type, data) {
    const item = commands.findIndex(command => command.type === type);
    assert.ok(item >= 0, 'missing request ' + type);
    const { query_id } = commands.splice(item, 1)[0];
    ws.consumeEvent({ event: 'runtime', session_id: 'demo', data: { query_id, type: 'mind_space_result', ...data } });
  }
  const press = (key, mods) => ws.handleKeydown({ key, ...mods, preventDefault() {} });
  const persisted = () => { ws.flushPersisted(); return loadPersisted(storage, key); };
  ws.open();
  reply('query_mind_space', { status: { initialized: true, backend: 'mindspace', selected_space_id: 'demo' } });
  reply('read_mind_space_node', { node: detail() });
  return { ws, reply, press, persisted, commands, storage };
}

test('reading and navigating back to a note never replaces unsaved text with a disk read', t => {
  const { ws, press, reply, persisted } = setup(t);
  assert.equal(ws.unsavedDraftCount(), 1);
  assert.ok(press('e', { metaKey: true }));
  assert.ok(press('ArrowLeft', { altKey: true }));
  assert.ok(press('ArrowRight', { altKey: true }));
  reply('read_mind_space_node', { node: detail() });
  assert.equal(persisted().drafts[0]?.draft, 'my text');
  assert.equal(ws.unsavedDraftCount(), 1);
});

test('recovery keeps the active draft beyond the ordinary tab history limit and 17 simultaneous drafts', () => {
  for (const [count, dirty] of [[49, 1], [49, 17], [17, 17]]) {
    const storage = memoryStorage();
    const tabs = Array.from({ length: count }, (_, i) => createTab('note', 'n' + i, 'Title ' + i));
    const drafts = tabs.slice(-dirty).map(tab => ({ ...draft, nodeId: tab.id, draft: 'text ' + tab.id }));
    const activeKey = tabs.at(-1).key;
    assert.equal(savePersisted(storage, 'space:demo', { spaceId: 'demo', tabs, activeKey, drafts }), true);
    const restored = loadPersisted(storage, 'space:demo');
    assert.equal(restored.activeKey, activeKey);
    assert.deepEqual(restored.drafts.map(row => row.draft), drafts.map(row => row.draft));
    assert.ok(restored.drafts.every(row => restored.tabs.some(tab => tab.id === row.nodeId)));
    assert.ok(restored.tabs.length <= 48);
  }
});

test('old full-sized baselines survive the new tab limit and the next flush', () => {
  const storage = memoryStorage();
  const tabs = Array.from({ length: 16 }, (_, i) => createTab('note', String(i), 'Note ' + i));
  const drafts = tabs.map(tab => ({ ...draft, nodeId: tab.id, savedContent: 'x'.repeat(300000) }));
  const key = 'space:demo';
  storage.setItem(MS_STORAGE_PREFIX + key, JSON.stringify({ spaceId: 'demo', tabs, drafts }));
  const restored = loadPersisted(storage, key);
  assert.equal(restored.drafts.length, 16);
  assert.ok(savePersisted(storage, key, restored));
  assert.ok(loadPersisted(storage, key).drafts.every(item => item.savedContent.length === 300000));
});

test('a partial draft snapshot must fail without replacing the last safe copy', () => {
  const storage = memoryStorage();
  const tabs = Array.from({ length: 49 }, (_, i) => createTab('note', String(i), 'Note ' + i));
  const make = (count, size) => ({
    spaceId: 'demo', tabs,
    drafts: tabs.slice(0, count).map(tab => ({ ...draft, nodeId: tab.id, draft: 'x'.repeat(size) })),
  });
  assert.ok(savePersisted(storage, 'space:demo', make(1, 42)));
  for (const [count, size] of [[1, 300001], [6, 300000], [49, 80]]) {
    assert.equal(savePersisted(storage, 'space:demo', make(count, size)), false);
    assert.equal(loadPersisted(storage, 'space:demo').drafts[0].draft, 'x'.repeat(42));
  }
});

test('workspace reports failed local storage instead of promising recovery', t => {
  const { ws, storage } = setup(t);
  storage.setItem = () => { throw new Error('no space'); };
  assert.equal(ws.flushPersisted(), false);
  assert.equal(ws.unsavedDraftCount(), 1);
});

test('conflict and unknown save remain protected across read mode, reload and recovery', t => {
  const { ws, press, reply, persisted } = setup(t, [{ ...draft, saveUnknown: true }]);
  press('e', { metaKey: true });
  press('ArrowLeft', { altKey: true });
  press('ArrowRight', { altKey: true });
  reply('read_mind_space_node', { node: detail('elsewhere', 2) });
  assert.equal(ws.unsavedDraftCount(), 1);
  assert.equal(persisted().drafts[0].saveUnknown, true);
  assert.equal(persisted().drafts[0].baseRevision, 'rev1');
});

test('reading another revision never dismisses a persisted conflict', t => {
  const conflict = { actualHash: 'hash2', actualRevisionId: 'rev2', serverContent: 'elsewhere' };
  const { press, reply, persisted } = setup(t, [{ ...draft, conflict }]);
  press('e', { metaKey: true });
  press('ArrowLeft', { altKey: true });
  press('ArrowRight', { altKey: true });
  reply('read_mind_space_node', { node: detail('elsewhere', 2) });
  assert.equal(persisted().drafts[0].conflict.actualRevisionId, 'rev2');
});

test('in-flight writes are recovered as unknown and stale reads cannot erase a later acknowledgement', t => {
  const { ws, press, commands, reply, persisted } = setup(t);
  press('ArrowLeft', { altKey: true });
  press('ArrowRight', { altKey: true });
  press('s', { metaKey: true });
  assert.equal(persisted().drafts[0].saveUnknown, true);
  reply('update_mind_space_note', { result: { status: 'applied', content_hash: 'hash2', revision_id: 'rev2' } });
  reply('read_mind_space_node', { node: detail('stale content') });
  assert.ok(commands.some(c => c.type === 'read_mind_space_node'), 'read the committed relationships');
  reply('read_mind_space_node', { node: detail('my text', 2) });
  assert.equal(ws.unsavedDraftCount(), 0);
  assert.equal(persisted().drafts.length, 0);
});

test('opening a clean saved tab starts in reading and editing remains explicit', t => {
  const { press, commands } = setup(t, []);
  assert.equal(press('s', { metaKey: true }), false);
  assert.equal(press('e', { metaKey: true }), true);
  assert.equal(press('s', { metaKey: true }), true);
  assert.equal(commands.some(c => c.type === 'update_mind_space_note' || c.type === 'query_mind_space_graph'), false);
});

test('an unknown save is checked against the host before any retry', t => {
  const { press, reply, commands, persisted } = setup(t, [{ ...draft, saveUnknown: true }]);
  press('s', { metaKey: true });
  assert.equal(commands.some(c => c.type === 'update_mind_space_note'), false);
  reply('read_mind_space_node', { node: detail('elsewhere', 2) });
  const local = persisted().drafts[0];
  assert.equal(local.saveUnknown, false);
  assert.equal(local.conflict.actualRevisionId, 'rev2');
  assert.equal(local.conflict.serverContent, 'elsewhere');
  assert.equal(local.draft, 'my text');
  t.mock.timers.tick(1200);
  assert.equal(commands.some(c => c.type === 'update_mind_space_note'), false);
});

test('a reopened workspace preserves all 17 drafts through the next flush', t => {
  const tabs = Array.from({ length: 49 }, (_, i) => createTab('note', String(i), 'Note ' + i));
  const drafts = tabs.slice(-17).map(tab => ({ ...draft, nodeId: tab.id, draft: 'text ' + tab.id }));
  const storage = memoryStorage();
  const key = 'space:demo';
  assert.ok(savePersisted(storage, key, { spaceId: 'demo', tabs, activeKey: tabs.at(-1).key, drafts }));
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const commands = [];
  const ws = createMindspaceWorkspace({ channel: 'demo', storage, deliver: async command => commands.push(command) });
  t.after(() => ws.close());
  ws.open();
  const status = { initialized: true, backend: 'mindspace', selected_space_id: 'demo' };
  ws.consumeEvent({ event: 'runtime', session_id: 'demo', data: { query_id: commands[0].query_id, type: 'mind_space_result', status } });
  assert.equal(ws.unsavedDraftCount(), 17);
  assert.ok(ws.flushPersisted());
  assert.deepEqual(loadPersisted(storage, key).drafts.map(row => row.draft), drafts.map(row => row.draft));
});

for (const disk of ['external', 'my text']) {
  test('an unindexed file cannot resolve an unknown save even when text matches: ' + disk, t => {
    const { press, reply, persisted } = setup(t, [{ ...draft, saveUnknown: true }]);
    press('s', { metaKey: true });
    reply('read_mind_space_node', { node: { ...detail(disk), content_out_of_sync: true } });
    assert.equal(persisted().drafts[0]?.saveUnknown, true);
    assert.equal(persisted().drafts[0]?.draft, 'my text');
  });
}
