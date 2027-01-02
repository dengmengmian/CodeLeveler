import test from 'node:test';
import assert from 'node:assert/strict';
import { summaryPresentation as mode } from '../src/summary.mjs';

test('even an ultrawide workspace preempts docking without changing the preference', () => {
  const layout = { summaryOpen: true, availableWidth: 2250, workspaceOpen: true, previousMode: 'dock' };
  assert.equal(mode(layout), 'none');
  assert.equal(mode({ ...layout, temporaryOpen: true }), 'float');
  assert.equal(mode({ ...layout, workspaceOpen: false }), 'dock');
});

test('a transient peek works independently of a closed dock', () => {
  const layout = { summaryOpen: false, availableWidth: 1800, temporaryOpen: true };
  assert.equal(mode({ ...layout, workspaceOpen: true }), 'float');
  assert.equal(mode({ ...layout, workspaceOpen: false }), 'none');
  assert.equal(mode({ ...layout, workspaceOpen: true, sideMode: true }), 'none');
});

test('automatic presentation needs meaningful data and respects explicit intent', () => {
  assert.equal(mode({ meaningful: true }), 'dock');
  assert.equal(mode({ meaningful: false }), 'none');
  assert.equal(mode({ meaningful: true, summaryOpen: false }), 'none');
  assert.equal(mode({ meaningful: false, summaryOpen: true }), 'dock');
});
