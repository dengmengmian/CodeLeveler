import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import managedWorkspace from '../src/managed-workspace.cjs';

test('the workspace preference is independent of the system Documents path', t => {
  const root = mkdtempSync(path.join(tmpdir(), 'leveler-workspace-preference-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, 'preference.json');
  const fallback = path.join(root, 'Documents', 'Leveler');
  const custom = path.join(root, 'custom');
  mkdirSync(custom);

  assert.deepEqual(managedWorkspace.readBase(file, fallback), { path: fallback, custom: false });
  const expected = { path: realpathSync(custom), custom: true };
  assert.deepEqual(managedWorkspace.saveBase(file, custom), expected);
  assert.deepEqual(managedWorkspace.readBase(file, fallback), expected);
  rmSync(file);
  assert.deepEqual(managedWorkspace.readBase(file, fallback), { path: fallback, custom: false });
});

test('a managed workspace that has been replaced by a link cannot grant access', t => {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), 'leveler-workspace-root-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const workspace = path.join(root, 'chat-sample');
  const external = path.join(root, 'external');
  mkdirSync(workspace);
  mkdirSync(external);
  assert.throws(() => managedWorkspace.ownedRoot(workspace, 'sample'));
  writeFileSync(path.join(workspace, '.leveler-workspace-sample'), '');
  assert.equal(managedWorkspace.ownedRoot(workspace, 'sample'), workspace);

  renameSync(workspace, path.join(root, 'previous'));
  symlinkSync(external, workspace, process.platform === 'win32' ? 'junction' : 'dir');
  assert.throws(() => managedWorkspace.ownedRoot(workspace, 'sample'));
});
