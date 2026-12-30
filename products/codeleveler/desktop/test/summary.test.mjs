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
  assert.deepEqual(sections.map(section => section.id), ['environment', 'collaboration', 'background']);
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

test('plan, changes, artifacts and sources expose real latest progress with navigation kinds', () => {
  const sections = buildSummary({
    session: { repository: '/repo', branch: 'feature/x', status: 'completed', execution_task: { objective: 'Ship feature', running: false, user_paused: false } },
    plan: { state: 'active', steps: [
      { description: 'Read', status: 'done' },
      { description: 'Write', status: 'running' },
      { description: 'Check', status: 'pending' },
    ] },
    diff: { files: [{ path: 'a.ts', added: 3, removed: 1 }] },
    diffError: null,
    confirmedChanges: [{ path: 'b.ts', added: 2, removed: 0 }],
    completionReport: { files_changed: 2, added: 5, removed: 1, success: true },
    userShells: [{ id: 's1', command: 'npm test', status: 'failed', exit_code: 1, full_output: '/tmp/out' }],
    sources: [{ id: 'src-1', label: 'Local project', available: true }],
    now,
  });
  const ids = sections.map(section => section.id);
  assert.ok(ids.includes('environment'));
  assert.ok(ids.includes('goal'));
  assert.ok(ids.includes('changes'));
  assert.ok(ids.includes('artifacts'));
  assert.ok(ids.includes('sources'));
  const goal = sections.find(section => section.id === 'goal');
  assert.equal(goal.items[0].label, '目标：Ship feature');
  const plan = goal.items.find(item => item.label === '计划');
  assert.equal(plan.detail, '1/3 · Write');
  assert.equal(plan.kind, 'plan');
  const changes = sections.find(section => section.id === 'changes');
  assert.deepEqual(changes.items.map(item => `${item.kind}:${item.label}`), ['workspace:a.ts', 'session:b.ts']);
  const artifacts = sections.find(section => section.id === 'artifacts');
  assert.ok(artifacts.items.some(item => item.label === '完成报告' && item.detail.includes('2 个文件')));
  assert.ok(artifacts.items.some(item => item.label === '终端输出' && item.tone === 'error'));
});

test('unavailable and unknown facts are shown instead of hidden or guessed', () => {
  const sections = buildSummary({
    session: { repository: null, branch: null, status: 'unknown' },
    diffError: 'not a work tree',
    sources: [{ id: 'offline', label: 'Remote', available: false, error: '不可用' }],
    now,
  });
  const env = sections.find(section => section.id === 'environment');
  assert.ok(env.items.some(item => item.detail === '未绑定工作区'));
  const changes = sections.find(section => section.id === 'changes');
  assert.equal(changes.items[0].tone, 'error');
  assert.equal(changes.items[0].detail, 'not a work tree');
  const sources = sections.find(section => section.id === 'sources');
  assert.equal(sources.items[0].tone, 'error');
  assert.equal(sources.items[0].detail, '不可用');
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
  assert.equal(summaryIndicator({ session: { status: 'running' }, children: [], backgroundTasks: [], settledBackgroundTasks: [] }).state, 'running');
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
