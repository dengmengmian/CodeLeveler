import test from 'node:test';
import assert from 'node:assert/strict';
import { createRightbarModule } from '../src/renderer-rightbar.mjs';

function harness() {
  const state = new Map();
  globalThis.localStorage = { getItem: key => state.get(key), setItem: (key, value) => state.set(key, value) };
  globalThis.document = { documentElement: {} };
  globalThis.MutationObserver = class { observe() {} };
  const deps = { current: { session: { id: 's' } }, currentSource: 'A', api: {} };
  const dock = createRightbarModule(deps);
  dock.loadRightbar('s');
  return { dock, deps, state };
}

test('layout records references only and cannot share tabs across sources reusing a session id', () => {
  const { dock, deps, state } = harness();
  dock.rightbarTabs = {
    file: { id: 'file', kind: 'preview', title: 'a.md', path: 'a.md', content: 'PRIVATE', image: 'PRIVATE', loading: true },
    page: { id: 'page', kind: 'browser', title: 'PRIVATE', browserId: 'native', addressDraft: 'PRIVATE', creating: true },
    term: { id: 'term', kind: 'terminal', title: '! PRIVATE', command: 'PRIVATE', draftText: 'PRIVATE', mode: 'user-shell', executionId: 'exec' },
  };
  dock.rightbarPanes = [{ id: 'pane1', tabs: ['file','page','term'], activeId: 'page' }];
  dock.persistRightbar();
  assert.doesNotMatch(state.get('codeleveler.rightbar.v1'), /PRIVATE|loading|creating/);
  deps.currentSource = 'B';
  dock.loadRightbar('s');
  assert.equal(dock.rightbarTabs.file, undefined);
  dock.persistRightbar();
  deps.currentSource = 'A';
  dock.loadRightbar('s');
  assert.equal(dock.rightbarTabs.file.path, 'a.md');
  assert.equal(dock.rightbarTabs.page.browserId, 'native');
  assert.equal(dock.rightbarTabs.term.executionId, 'exec');
  assert.equal(dock.activePane().activeId, 'page');
});

test('first workspace tab is the reusable new tab', () => {
  const { dock } = harness();
  assert.equal(dock.rightbarTabs[dock.activePane().activeId].title, '新标签页');
});

test('running terminal entries are distinct and restricted to the active source and session', () => {
  const { dock, deps } = harness();
  dock.rightbarTabs = {
    tab2: { id: 'tab2', kind: 'terminal', title: 'zsh', terminalId: 'one' },
    tab5: { id: 'tab5', kind: 'terminal', title: 'zsh', terminalId: 'two' },
    tab6: { id: 'tab6', kind: 'terminal', title: 'zsh', terminalId: 'gone' },
  };
  dock.terminals.statusOf = tab => tab.terminalId === 'gone' ? 'exited' : 'running';
  const active = dock.liveWorkspaceTerminals();
  assert.deepEqual(active.map(tab => tab.terminalId), ['one', 'two']);
  assert.notEqual(active[0].title, active[1].title);
  deps.currentSource = 'B';
  assert.deepEqual(dock.liveWorkspaceTerminals(), []);
  deps.currentSource = 'A';
  deps.current.session.id = 'other';
  assert.deepEqual(dock.liveWorkspaceTerminals(), []);
});

test('change type and counts come from structured patch metadata', async () => {
  const { workspaceChange } = await import('../src/workspace.mjs');
  const change = patch => workspaceChange({ patch, added: 2, removed: 1 });
  assert.equal(change('--- /dev/null\n+++ b/a\n@@ -0,0 +1,2 @@').type, '新增');
  assert.equal(change('--- a/a\n+++ /dev/null\n@@ -1,1 +0,0 @@').type, '删除');
  assert.equal(change('rename from old name\nrename to new name').type, '重命名');
  assert.equal(change('--- a/a\n+++ b/a\n@@ -1,1 +1,2 @@').type, '修改');
  assert.equal(change('Binary files a/a and b/a differ').counts, false);
  assert.equal(workspaceChange({ patch: undefined }).counts, false);
  assert.equal(change('@@ -1,1 +1,2 @@').counts, true);
});

test('user width follows the owning layout and ignores invalid or absent preferences', () => {
  const { dock, deps, state } = harness();
  dock.rightbarWidth = 460;
  dock.persistRightbar();
  deps.currentSource = 'B';
  dock.loadRightbar('s');
  assert.equal(dock.rightbarWidth, null);
  dock.rightbarWidth = 700;
  dock.persistRightbar();
  deps.currentSource = 'A';
  dock.loadRightbar('s');
  assert.equal(dock.rightbarWidth, 460);
  const key = 'codeleveler.rightbar.v1';
  const layouts = JSON.parse(state.get(key));
  layouts.bySession.s.width = -15;
  state.set(key, JSON.stringify(layouts));
  dock.loadRightbar('s');
  assert.equal(dock.rightbarWidth, null);
});
