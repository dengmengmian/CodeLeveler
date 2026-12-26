import { test } from 'node:test';
import assert from 'node:assert/strict';
import { renderHomeView } from '../src/mindspace/home-view.mjs';

function home(t, overrides = {}) {
  const all = [];
  function element(tag) {
    const item = {
      tag, dataset: {}, children: [], setAttribute() {},
      get lastChild() { return this.children.at(-1); },
      append(...items) { this.children.push(...items); },
      replaceChildren(...items) { this.children = items; },
      addEventListener(kind, handler) { this[kind] = handler; },
    };
    all.push(item);
    return item;
  }
  const original = globalThis.document;
  globalThis.document = { createElement: element, createElementNS: element };
  t.after(() => { globalThis.document = original; });
  const state = {
    status: { backend: 'mindspace', initialized: true, counts: { nodes: 8, revisions: 24 },
      recent_nodes: [{ node_id: 'b', title: 'B', path: 'notes/B.md' }] },
    history: ['note:b', 'note:a', 'home'], historyIndex: 2,
    tabs: [{ key: 'note:a', type: 'note', id: 'a', title: 'A' }],
    notes: {}, ...overrides,
  };
  const opened = [];
  renderHomeView({ state, statusBrowsing: () => !!state.browsingExisting, openNote: id => opened.push(id) }, element('main'));
  return { all, opened };
}

test('resume follows visits, not modification times, and the revision count does not open a random note', t => {
  const { all, opened } = home(t);
  const rows = all.filter(n => n.dataset.nodeId);
  assert.deepEqual(rows.map(n => n.dataset.nodeId), ['a', 'b']);
  rows[0].click();
  assert.deepEqual(opened, ['a']);
  assert.ok(!all.some(n => n.tag === 'button' && n.children.some(c => c.textContent === '版本修订')));
});
test('read-only home has no write affordances', t => {
  const { all } = home(t, { browsingExisting: true });
  assert.equal(all.filter(n => ['新建笔记','导入资料'].includes(n.textContent)).length, 0);
});
