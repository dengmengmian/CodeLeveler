import test from 'node:test';
import assert from 'node:assert/strict';
import * as nodeModule from 'node:module';

// These are pure Node regressions for handoff attribution. Real renderer
// modules resolve first when present; only UI-only dependencies that are
// unavailable outside the Desktop bundle fall back to inert stubs.
const STUBS = new Map([
  ['icons.mjs', 'export const icon = () => ({ outerHTML: "", append() {} });'],
  ['conversation.mjs', 'export const explorationEntries = () => [];'],
  ['tool-text.mjs', 'export const maskArgument = value => value; export const safeToolText = value => String(value ?? ""); export const safeToolArguments = () => null; export const safeToolPatch = () => null; export const sanitizeOutputText = value => String(value ?? "");'],
  ['tool-presentation.mjs', [
    'activityClass', 'activityLabel', 'compactToolText', 'isClarificationTool', 'isStandaloneTool',
    'toolActivity', 'toolLabel', 'toolPresentation', 'toolPresentationKind', 'approvalPresentation',
  ].map(name => `export const ${name} = () => undefined;`).join(' ')],
]);
if (typeof nodeModule.registerHooks === 'function') {
  nodeModule.registerHooks({
    resolve(specifier, context, nextResolve) {
      try { return nextResolve(specifier, context); }
      catch (error) {
        if (error?.code !== 'ERR_MODULE_NOT_FOUND') throw error;
        let file = '';
        try { file = new URL(specifier, context.parentURL).pathname.split('/').pop(); } catch { /* keep original failure */ }
        const stub = STUBS.get(file);
        if (!stub) throw error;
        return { url: 'data:text/javascript,' + encodeURIComponent(stub), shortCircuit: true };
      }
    },
  });
}

const { createBotTasks, handoffHint, handoffRecipient, managerTaskRoute } = await import('../src/bot-tasks.mjs');

const handoff = Object.freeze({
  sender: 'release', recipient: 'sky', task_id: 'task-1', worker_id: 'worker-1',
  state: 'completed', base_commit: 'abc123', extra: 'ignored',
});

test('the manager task route keeps the selected handoff identity for the current Worker', () => {
  const route = managerTaskRoute({ selectedBot: 'release', view: 'tasks', taskId: 'task-1', workerId: 'worker-1', handoff });
  assert.equal(route.selectedBot, 'release');
  assert.equal(route.taskId, 'task-1');
  assert.equal(route.workerId, 'worker-1');
  assert.deepEqual(route.handoff, { sender: 'release', task_id: 'task-1', worker_id: 'worker-1', recipient: 'sky' });
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-1', workerId: 'worker-1' }), 'sky');
});

test('a handoff recipient requires the matching sender, task and Worker', () => {
  const route = managerTaskRoute({ selectedBot: 'release', view: 'tasks', taskId: 'task-1', workerId: 'worker-1', handoff });
  assert.equal(handoffRecipient({ route, sender: 'other', taskId: 'task-1', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-2', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-1', workerId: 'worker-2' }), null);
});

test('a stale worker route never shows another Worker recipient', () => {
  const route = managerTaskRoute({
    selectedBot: 'release', view: 'tasks', taskId: 'task-1', workerId: 'worker-2', handoff,
  });
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-1', workerId: 'worker-2' }), null);

  // A mismatched explicit handoff must not fall back to a bare recipient.
  const stale = {
    selectedBot: 'release', taskId: 'task-1', workerId: 'worker-1', recipient: 'sky',
    handoff: { sender: 'release', task_id: 'task-1', worker_id: 'worker-1', recipient: 'sky' },
  };
  assert.equal(handoffRecipient({ route: stale, sender: 'other', taskId: 'task-1', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ route: stale, sender: 'release', taskId: 'task-1', workerId: 'worker-2' }), null);
});

test('group handoffs attribute a recipient only to the exact sender, task and Worker', () => {
  const handoffs = [
    { sender: 'release', recipient: 'ghost', task_id: 'task-1', worker_id: 'worker-9' },
    { sender: 'release', recipient: 'sky', task_id: 'task-1', worker_id: 'worker-1' },
    { sender: 'release', recipient: 'old', task_id: 'task-1', worker_id: 'worker-7' },
  ];
  assert.equal(handoffRecipient({ handoffs, route: {}, sender: 'release', taskId: 'task-1', workerId: 'worker-1' }), 'sky');
  assert.equal(handoffRecipient({ handoffs, route: {}, sender: 'other', taskId: 'task-1', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ handoffs, route: {}, sender: 'release', taskId: 'task-2', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ handoffs, route: {}, sender: 'release', taskId: 'task-1', workerId: 'worker-2' }), null);
  assert.equal(handoffRecipient({
    handoffs: [{ sender: 'release', task_id: 'task-1', worker_id: 'worker-1' }],
    route: {}, sender: 'release', taskId: 'task-1', workerId: 'worker-1',
  }), null);
});

test('the legacy recipient route still labels its matching Worker and task only', () => {
  const route = { selectedBot: 'release', taskId: 'task-1', workerId: 'worker-1', recipient: 'sky' };
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-1', workerId: 'worker-1' }), 'sky');
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-1', workerId: 'worker-2' }), null);
  assert.equal(handoffRecipient({ route, sender: 'release', taskId: 'task-2', workerId: 'worker-1' }), null);
  assert.equal(handoffRecipient({ route, sender: 'other', taskId: 'task-1', workerId: 'worker-1' }), null);
});

test('the legacy botTasks.open mapping keeps the handoff identity and leaves ordinary routes unchanged', () => {
  const previous = globalThis.document;
  globalThis.document = { createElement: () => ({ className: '', dataset: {}, textContent: '', append() {}, addEventListener() {} }) };
  try {
    let captured;
    const tasks = createBotTasks({ locale: () => 'en', openTab(kind, tab) { captured = { kind, ...tab }; } });
    tasks.open({ selectedBot: 'release', taskId: 'task-1', workerId: 'worker-1', groupId: 'group-1', handoff });
    assert.equal(captured.kind, 'bot-tasks');
    assert.deepEqual(captured.taskRoute.handoff, { sender: 'release', task_id: 'task-1', worker_id: 'worker-1', recipient: 'sky' });
    assert.equal(captured.taskRoute.recipient, 'sky');
    assert.equal(handoffRecipient({ route: captured.taskRoute, sender: 'release', taskId: 'task-1', workerId: 'worker-1' }), 'sky');

    tasks.open({ selectedBot: 'release', taskId: 'task-1', workerId: 'worker-1', groupId: 'group-1' });
    assert.equal(captured.taskRoute.recipient, undefined);
    assert.equal(Object.hasOwn(captured.taskRoute, 'handoff'), false);
    assert.equal(handoffRecipient({ route: captured.taskRoute, sender: 'release', taskId: 'task-1', workerId: 'worker-1' }), null);
  } finally {
    if (previous === undefined) delete globalThis.document;
    else globalThis.document = previous;
  }
});

test('ordinary task routes stay member-only and incomplete handoff hints are ignored', () => {
  assert.equal(managerTaskRoute({ selectedBot: 'release', view: 'tasks', taskId: 'task-1', workerId: 'worker-1' }).handoff, null);
  assert.equal(handoffHint(null), null);
  assert.equal(handoffHint({ sender: 'release', recipient: 'sky', task_id: 'task-1' }), null);
  assert.equal(handoffHint({ sender: 'release', recipient: '', task_id: 'task-1', worker_id: 'worker-1' }), null);
  assert.equal(handoffRecipient({
    route: { selectedBot: 'release', taskId: 'task-1', workerId: 'worker-1' },
    sender: 'release', taskId: 'task-1', workerId: 'worker-1',
  }), null);
});
