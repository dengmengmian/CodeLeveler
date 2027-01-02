import {test} from 'node:test';
import assert from 'node:assert/strict';
import {confirmedChangeFiles, diffFiles, messageTime, validDiffPath} from '../src/presentation.mjs';
const patch='--- a/src/util.ts\n+++ b/src/util.ts\n@@ -1 +1 @@\n-old\n+new';

test('confirmed change files come only from the runtime applied diff',()=>{
 const tools=[
  {id:'t',status:'success',appliedDiff:patch},
  {id:'bad',status:'failed',appliedDiff:patch.replaceAll('util','failed')},
  {id:'other',status:'success'},
 ];
 assert.deepEqual(confirmedChangeFiles(['t'],tools),[{path:'src/util.ts',added:1,removed:1,patch}]);
 assert.deepEqual(confirmedChangeFiles(['bad'],tools),[]);
 assert.deepEqual(confirmedChangeFiles(['other'],tools),[]);
});

test('one patch keeps every section and merges repeated paths',()=>{
 const two='--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-a\n+b\n--- a/b.ts\n+++ b/b.ts\n@@ -1,2 +1,2 @@\n-c\n+d\n e\n';
 assert.deepEqual(diffFiles(two).map(file=>[file.path,file.added,file.removed]),[['a.ts',1,1],['b.ts',1,1]]);
 const merged=diffFiles(two+two);
 assert.deepEqual(merged.map(file=>[file.path,file.added,file.removed]),[['a.ts',2,2],['b.ts',2,2]]);
 assert.equal((merged[0].patch.match(/^\+\+\+ /gm)??[]).length,2,'both historical sections are kept');
});

test('unsafe or deleted diff paths never become change entries',()=>{
 for(const path of ['../../escape.ts','/tmp/absolute.ts','/dev/null','C:\\tmp\\file.ts']) assert.equal(validDiffPath(path),false,path);
 const tools=['../../escape.ts','/tmp/absolute.ts','/dev/null'].map((path,i)=>({id:String(i),status:'success',appliedDiff:`--- a/old.ts\n+++ ${path}\n@@ -0,0 +1 @@\n+x`}));
 assert.deepEqual(confirmedChangeFiles(['0','1','2'],tools),[]);
});

test('only a supplied valid non-epoch message timestamp is shown',()=>{
 for(const value of [undefined,null,'','invalid','1970-01-01T00:00:00Z'])assert.equal(messageTime({time:value}),null);
 assert.equal(messageTime({created_at:'2026-10-21T01:02:03Z'}),'2026-10-21T01:02:03.000Z');
});

test('confirmed absolute paths inside the session root open the same historical diff as relative paths', async () => {
  const {conversationItems, turnDelivery} = await import('../src/presentation.mjs');
  const root = '/private/tmp/project';
  const file = root + '/a.txt';
  const appliedDiff = `--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-1\n+7\n`;
  const tools = [{id:'change', name:'edit', status:'success', seq:1, appliedDiff}];
  const expected = [{path:'a.txt', added:1, removed:1, patch:appliedDiff}];
  for (const session of [{repository:root}, {execution_workspace:root+'/',repository:'/elsewhere'}]) {
    assert.deepEqual(confirmedChangeFiles(['change'],tools,session),expected);
    const state = {session,tools};
    assert.deepEqual(turnDelivery(state).changed,expected);
    assert.deepEqual(conversationItems(state).find(item => item.execution)?.execution.files,expected);
  }
  assert.deepEqual(confirmedChangeFiles(['change'],tools),[]);
  assert.deepEqual(confirmedChangeFiles(['change'],tools,{repository:root,execution_workspace:'/elsewhere'}),[]);
  assert.equal(validDiffPath(file),false);
});

test('absolute patch headers cannot escape, collide with a sibling directory or invent an open target', () => {
  for (const file of ['/work-any/a','/work/../outer','/work//etc/passwd','/work/./inner',
    '/work/C:/bad', '/work/https://example.org', '/work/dir\\entry', '/work/', '/dev/null']) {
    const appliedDiff = `--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-1\n+7\n`;
    assert.deepEqual(confirmedChangeFiles(['edit'],[{id:'edit',status:'success',appliedDiff}],{repository:'/work'}),[],file);
  }
});

test('the displayed and copied patch keeps each line marker when private text spans several lines', async () => {
  const presentation = await import('../src/presentation.mjs');
  const raw = '--- a/path\n+++ b/path\n@@ -1 +1,4 @@\n-password=oldvalue\n+-----BEGIN PRIVATE KEY-----\n+secretmaterial\n+-----END PRIVATE KEY-----\n+public\n';
  const safe = presentation.safeToolPatch(raw);
  assert.doesNotMatch(safe,/oldvalue|secretmaterial/);
  assert.deepEqual(safe.split('\n').map(line => line[0]), raw.split('\n').map(line => line[0]));
  assert.match(safe,/\+public/);
});

test('a confirmed deletion identifies only a safe source with an empty destination hunk', () => {
  const deleted = source => `--- a/${source}\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n`;
  const session = { repository: '/work' };
  assert.deepEqual(diffFiles(deleted('src/old.ts'), session), [{ path: 'src/old.ts', added: 0, removed: 2, patch: deleted('src/old.ts') }]);
  assert.equal(diffFiles(deleted('/work/src/old.ts'), session)[0].path, 'src/old.ts');
  for (const path of ['../out', '/work-copy/old.ts', '/private/x', '/work/../old.ts', 'C:/x']) {
    assert.deepEqual(diffFiles(deleted(path), session), []);
  }
  assert.deepEqual(diffFiles(deleted('src/old.ts') + '+new\n', session), []);
});
