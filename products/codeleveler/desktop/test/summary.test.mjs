import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildSummary, summaryPresentation, summaryIndicator,
  SUMMARY_PREVIEW_LIMIT, SUMMARY_DOCK_WIDTH, SUMMARY_CHAT_MIN, SUMMARY_HYSTERESIS,
} from '../src/summary.mjs';

const now = Date.parse('2026-01-01T00:00:10Z');
const required = SUMMARY_CHAT_MIN + SUMMARY_DOCK_WIDTH;

test('summary presentation stays hidden when closed and docks when chat plus summary fits', () => {
  assert.equal(summaryPresentation({ summaryOpen: false, availableWidth: 2000 }), 'none');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: required }), 'dock');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: 1600 }), 'dock');
});

test('summary auto-hides without dropping preference and restores with 32px hysteresis', () => {
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: required - 1, previousMode: 'none' }), 'none');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: required - SUMMARY_HYSTERESIS, previousMode: 'dock' }), 'dock');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: required - SUMMARY_HYSTERESIS - 1, previousMode: 'dock' }), 'none');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: required, previousMode: 'none' }), 'dock');
});

test('a narrow manual open floats temporarily and side mode never shows summary', () => {
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: 500, temporaryOpen: true }), 'float');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: 1600, temporaryOpen: true }), 'dock');
  assert.equal(summaryPresentation({ summaryOpen: true, availableWidth: 1600, sideMode: true }), 'none');
});

test('active and failed work stays first while settled successes collapse into one group', () => {
  const sections = buildSummary({
    session: { repository: '/repo', branch: 'main', status: 'running' },
    children: [
      { id: 'done-1', nickname: 'done-1', state: 'settled', ok: true },
      { id: 'done-2', nickname: 'done-2', state: 'settled', ok: true },
      { id: 'bad', nickname: 'bad', state: 'settled', ok: false },
      { id: 'live', nickname: 'live', state: 'running' },
      { id: 'done-3', nickname: 'done-3', state: 'settled', ok: true },
    ],
    backgroundTasks: [
      { task_id: 'slow', program: 'sleep', args: ['1'], elapsed_ms: 1000 },
    ],
    settledBackgroundTasks: [
      { task_id: 'err', program: 'false', args: [], status: 'failed', started_at: now - 5000 },
      { task_id: 'ok-1', program: 'echo', args: ['a'], status: 'completed', started_at: now - 8000, finished_at: now - 7000 },
      { task_id: 'ok-2', program: 'echo', args: ['b'], status: 'completed', started_at: now - 6000, finished_at: now - 5000 },
      { task_id: 'stopped', program: 'sleep', args: ['9'], status: 'completed', stopped: true },
    ],
    plan: null,
    diff: null,
    confirmedChanges: [],
    completionReport: null,
    sources: [],
    now,
  });
  assert.deepEqual(sections.map(section => section.id), ['collaboration', 'background']);
  const collab = sections.find(section => section.id === 'collaboration');
  assert.deepEqual(collab.items.map(item => item.id), ['bad', 'live', 'settled-success']);
  assert.deepEqual(collab.items.map(item => item.tone), ['error', 'running', 'done']);
  const childGroup = collab.items.find(item => item.kind === 'aggregate');
  assert.equal(childGroup.count, 3);
  assert.equal(childGroup.children.length, 3);
  assert.equal(collab.total, 5);
  const background = sections.find(section => section.id === 'background');
  assert.deepEqual(background.items.map(item => item.id), ['err', 'slow', 'stopped', 'settled-success']);
  assert.equal(background.items[0].tone, 'error');
  assert.equal(background.items[1].tone, 'running');
  const jobGroup = background.items.find(item => item.kind === 'aggregate');
  assert.equal(jobGroup.count, 2);
  assert.deepEqual(jobGroup.children.map(item => item.id), ['ok-1', 'ok-2']);
  assert.equal(background.items.some(item => item.id === 'stopped'), true, 'stopped tasks are not successful and stay visible');
  assert.equal(background.action, 'background');
  assert.equal(collab.action, 'collab');
});

test('metadata, prose, old worktree changes and empty projections never stand for session activity', () => {
  const session = { id: 's', repository: '/repo', branch: 'main', execution_workspace: '/tmp', model: 'm', goal: 'ordinary title' };
  const meta = { session, messages: [{ role: 'user', text: 'Plan: do this' }], diff: { files: [{ path: 'user.txt' }] } };
  assert.deepEqual(buildSummary(meta), []);
  assert.deepEqual(buildSummary({ ...meta, session: { ...session, collaboration: 'goal' }, plan: { steps: [] } }), []);
  assert.deepEqual(buildSummary({ ...meta, diffError: 'not a work tree', children: [{}], backgroundTasks: [{}] }), []);
  assert.deepEqual(buildSummary({ ...meta, plan: { steps: [{ status: 'abandoned', description: 'previous' }] } }), []);
});

test('only a formal goal is visible and all live plan steps share the progress projection', () => {
  const session = { collaboration: 'goal', execution_task: { goal_id: 'g', objective: 'Ship feature', running: true } };
  const plan = { state: 'active', steps: [
    { description: 'Read', status: 'done' },
    { description: 'Write', status: 'running' },
    { description: 'Old', status: 'abandoned' },
    ...Array.from({ length: 98 }, (_, index) => ({ description: String(index), status: 'pending' })),
  ] };
  const sections = buildSummary({ session, status: 'running', plan });
  assert.deepEqual(sections.map(section => section.id), ['goal', 'plan']);
  assert.equal(sections[0].items[0].label, 'Ship feature');
  assert.equal(sections[1].items.length, 100);
  assert.equal(sections[1].items[1].label, 'Write');
  assert.equal(sections[1].items.some(item => item.label === 'Old'), false);
  assert.deepEqual(sections[1].progress, { done: 1, total: 100, phase: 'running', current: 'Write' });
  assert.equal(summaryIndicator({ session: { status: 'blocked' }, plan }).state, 'error');
  assert.equal(summaryIndicator({ session: {}, plan: { ...plan, state: 'interrupted', steps: [{ description: 'Write', status: 'failed' }] } }).state, 'error');
  assert.equal(summaryIndicator({ session: { status: 'running' }, plan: { steps: [plan.steps[0]] } }).state, null);
});

test('session changes use successful tool evidence including deletion, never the whole Git diff', () => {
  const session = { repository: '/repo', branch: 'feature/x' };
  const edit = { id: 'saved', status: 'success', appliedDiff: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-before\n+after\n' };
  const del = { id: 'del', status: 'success', appliedDiff: '--- a/b.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-before\n' };
  const failed = { ...edit, id: 'failed', status: 'failed' };
  const diff = { files: [{ path: 'user.txt', added: 999 }] };
  assert.deepEqual(buildSummary({ session, diff, tools: [failed] }), []);
  const [changes] = buildSummary({ session, tools: [edit, del, failed], diff });
  assert.equal(changes.id, 'changes');
  assert.equal(changes.items.length, 1);
  assert.equal(changes.items[0].label, 'repo · feature/x');
  assert.deepEqual(changes.items[0].toolIds, ['saved', 'del']);
  assert.equal(changes.items[0].added, 1);
  assert.equal(changes.items[0].removed, 2);
  const binary = { ...edit, appliedDiff: '--- a/a.png\n+++ b/a.png\nBinary files differ\n' };
  assert.equal(buildSummary({ session, tools: [binary] })[0].items[0].added, null);
});

test('real images, file paths and web evidence deduplicate by identity, not basename', () => {
  const image = { name: 'file.png', sha256: 'a'.repeat(64) };
  const messages = [{ role: 'user', image_refs: [image, image, { sha256: 'bad' }], references: [
    { path: 'a/notes.md' }, { path: 'b/notes.md' }, { path: 'a/notes.md' }, { path: '../secret' },
    { url: 'file:///etc/passwd' }, { url: 'https://user:pass@example.test/' }, { url: 'https://example.test/hello' },
  ] }];
  const tools = [{ name: 'web_search', status: 'success', preview: JSON.stringify({ sources: [{ title: 'Web', url: 'https://example.test/two' }] }) }];
  const [sources] = buildSummary({ session: {}, messages, tools, attachments: [{ status: 'ready', attachment: { ...image, kind: 'image' } }] });
  assert.equal(sources.id, 'sources');
  assert.equal(sources.total, 5);
  assert.equal(sources.preview.length, SUMMARY_PREVIEW_LIMIT);
  assert.equal(sources.items.filter(item => item.label === 'notes.md').length, 2);
  assert.equal(sources.items.filter(item => item.kind === 'image').length, 1);
});

test('a live terminal points to the existing tab and child drilldown has no parent facts', () => {
  const session = { id: 'session', repository: 'parent' };
  const terminals = [{ terminalId: 'pty', title: 'shell' }];
  const [background] = buildSummary({ session, terminals });
  assert.equal(background.items[0].id, 'pty');
  assert.equal(background.items[0].kind, 'terminal');
  const [child] = buildSummary({ session, terminals, child: { id: 'child', nickname: 'one', state: 'settled', summary: 'result' } });
  assert.equal(child.id, 'agent');
  assert.deepEqual(child.items.map(item => item.label), ['one', 'result']);
});

test('preview limit keeps three to five visible priority items and counts grouped sources', () => {
  const children = Array.from({ length: 9 }, (_, index) => ({ id: `c${index}`, nickname: `child-${index}`, state: index === 0 ? 'running' : 'settled', ok: index === 0 ? false : true }));
  const section = buildSummary({ session: {}, children, now }).find(item => item.id === 'collaboration');
  assert.ok(SUMMARY_PREVIEW_LIMIT >= 3 && SUMMARY_PREVIEW_LIMIT <= 5);
  assert.equal(section.total, 9);
  assert.equal(section.preview.length, 2);
  assert.equal(section.items[1].kind, 'aggregate');
});

test('summary indicator reports running or error state with error taking priority', () => {
  assert.equal(summaryIndicator({ session: { status: 'running' }, children: [], backgroundTasks: [], settledBackgroundTasks: [] }).state, null);
  assert.equal(summaryIndicator({
    session: { status: 'answered' },
    children: [{ id: 'live', state: 'running' }],
  }).state, 'running');
  assert.equal(summaryIndicator({
    session: { status: 'running' },
    children: [{ id: 'bad', state: 'settled', done: true, ok: false }],
  }).state, 'error');
  assert.equal(summaryIndicator({
    session: { status: 'answered' },
    settledBackgroundTasks: [{ task_id: 'err', status: 'failed' }],
  }).state, 'error');
  assert.equal(summaryIndicator({
    session: { status: 'answered' },
    backgroundTasks: [{ task_id: 'run' }],
  }).state, 'running');
  assert.equal(summaryIndicator({
    session: { status: 'answered' },
    settledBackgroundTasks: [{ task_id: 'ok', status: 'completed' }],
  }).state, null);
});

test('only successful structured file reads in the active root become sources', () => {
  const session = { id: 's', repository: '/repo', execution_workspace: '/managed' };
  const read = (path, name = 'read', status = 'success') => ({ name, status, arguments: JSON.stringify({ path }) });
  const rejected = [read('/repo/other.md'), read('/managed2/other.md'), read('/managed/../other.md'),
    read('/managed'), read('..'), read('dir/'), read('.'), read('dir/.'), read('[已脱敏]'), read('token=fixture'),
    read('x', 'read', 'failed'), read('x', 'read', 'running'), read('dir', 'list_directory'), read('x', 'mcp__fs__read'),
    { name: 'read', status: 'success', arguments: '{"path":', preview: 'src/file.md:1' }];
  assert.deepEqual(buildSummary({ session, tools: rejected }), []);
  assert.deepEqual(buildSummary({ session: { id: 's' }, tools: [read('README.md')] }), []);
  const [files] = buildSummary({ session, tools: [
    ...rejected, read('src/a.md'), read('/managed/src/a.md', 'read_file'),
    { name: 'read', status: 'success', arguments: { path: 'docs/a.md' } },
  ] });
  assert.equal(files?.id, 'sources');
  assert.deepEqual(files.items.map(file => file.path), ['src/a.md', 'docs/a.md']);
  const [project] = buildSummary({ session: { repository: '/repo' }, tools: [read('/repo/README.md')] });
  assert.deepEqual(project.items.map(file => file.path), ['README.md']);
});
