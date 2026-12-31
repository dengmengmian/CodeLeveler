import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as nodeModule from 'node:module';
import vm from 'node:vm';

if (typeof nodeModule.registerHooks === 'function') {
  nodeModule.registerHooks({
    resolve(specifier, context, nextResolve) {
      try { return nextResolve(specifier, context); }
      catch (error) {
        if (error?.code !== 'ERR_MODULE_NOT_FOUND' || !specifier.endsWith('conversation-presentation/conversation.mjs')) throw error;
        return { url: 'data:text/javascript,' + encodeURIComponent('export const explorationEntries = () => []; export default {};'), shortCircuit: true };
      }
    },
  });
}
import { botConnectionBlocked, directoryLabels, groupRecipient, groupTaskUsage, orderedEntries } from '../src/bot-sidebar.mjs';
import {
  applyThinkingChoice, botModelSummary, createModelCatalog, normalizeModelCatalog, sameModelRef, thinkingChoices, thinkingCompatibility,
  thinkingLevelText, thinkingModeValue, thinkingStateFor, thinkingStrengthChoices,
} from '../src/bot-display.mjs';

function preloadApi(invokeImpl) {
  let exposed;
  const context = {
    require(id) {
      assert.equal(id, 'electron');
      return {
        contextBridge: {
          exposeInMainWorld(_name, api) {
            // contextBridge copies values and keeps only Error.message when a
            // function throws across it.
            exposed = {};
            for (const [key, value] of Object.entries(api)) {
              exposed[key] = typeof value === 'function'
                ? async (...args) => {
                    try { return structuredClone(await value(...args)); }
                    catch (error) { throw new Error(String(error?.message ?? error)); }
                  }
                : value;
            }
          },
        },
        ipcRenderer: { invoke: (...args) => invokeImpl(...args) },
      };
    },
    process: { platform: 'darwin' },
  };
  vm.runInNewContext(readFileSync(new URL('../src/preload.cjs', import.meta.url), 'utf8'), context, { filename: 'preload.cjs' });
  return exposed;
}

test('a Bot visit defers the outgoing subscription disconnect until bridge resync', () => {
  const subscription = { event: 'bots_changed', data: { reason: 'disconnected' } };
  assert.equal(botConnectionBlocked(subscription), true);
  assert.equal(botConnectionBlocked(subscription, true), false);
  assert.equal(botConnectionBlocked({ event: 'connection', state: 'disconnected' }, true), true);
  assert.equal(botConnectionBlocked({ event: 'connection', state: 'failed' }, true), true);
  assert.equal(botConnectionBlocked({ event: 'bots_changed', data: { reason: 'closed' } }, true), true);
});

const create = (id, created_at) => ({ id, created_at, name: 'QA', accessible_here: true });
const first = create('one', '2025-01');
const second = create('two', '2025-02');
const group = { ...create('team', '2025-03'), members: ['one', 'two'], sessions: { one: 's1', two: 's2' } };

test('shortcuts include global Bots and groups without duplicating pinned recent items', () => {
  const bots = [first, second, { ...create('hidden', '2025-04'), accessible_here: false },
    { ...create('archived', '2025-05'), lifecycle: 'archived' }];
  const entries = orderedEntries(bots, [group], { pins: ['one', 'removed'], recent: ['team', 'one', 'hidden'] });
  assert.deepEqual(entries.map(b => b.id), ['one', 'team', 'hidden', 'two']);
  assert.deepEqual(orderedEntries(bots, [group], { pins: [], recent: [] }).map(b => b.id), ['hidden', 'team', 'two', 'one']);
});

test('matching names or overlapping memberships cannot redirect a group session', () => {
  const other = { ...group, id: 'other', sessions: { one: 's3', two: 's4' } };
  assert.deepEqual(groupRecipient([other, group], 's2'), { group, member: 'two' });
  assert.equal(groupRecipient([other, { ...group, members: ['one'] }], 's2'), null);
  assert.equal(groupRecipient([other, group], 'home'), null);
  assert.equal(groupRecipient([other, group], undefined), null);
});

test('a handoff shows the matching task budget, independent of new group defaults and cached tokens', () => {
  const usage = { requests: 5, input_tokens: 80, cached_input_tokens: 60, output_tokens: 10 };
  const budget = { max_model_requests: 4, max_model_tokens: 100, max_duration_secs: 90 };
  const task = { task_id: 'task', usage, budget, workers: 2, active_workers: 1, handoffs: 2, elapsed_secs: 7, exhausted: true };
  const snapshot = { ...group, budget: { ...budget, max_model_requests: 42 }, task_usage: [{ ...task, task_id: 'other', exhausted: false }, task] };
  assert.equal(groupTaskUsage(group, 'task', 'zh'), null);
  assert.equal(groupTaskUsage(snapshot, 'missing', 'zh'), null);
  const summary = groupTaskUsage(snapshot, 'task', 'zh');
  assert.match(summary, /预算耗尽/);
  assert.match(summary, /5\/4/);
  assert.match(summary, /90\/100/);
  assert.match(summary, /7\/90/);
  assert.match(summary, /1\/2/);
  assert.doesNotMatch(groupTaskUsage(snapshot, 'other', 'en'), /exhausted/);
});


test('an unbudgeted task reports real usage without fabricated limits or exotic fields', () => {
  const task = {
    task_id: 'task',
    usage: { requests: 2, input_tokens: 50, cached_input_tokens: 10, output_tokens: 5 },
    workers: 1, active_workers: 0, handoffs: 0, elapsed_secs: 9, wall_secs: 30,
    exhausted: false, exhausted_dimensions: [],
  };
  const snapshot = { ...group, task_usage: [task] };
  const zh = groupTaskUsage(snapshot, 'task', 'zh');
  assert.match(zh, /任务用量/);
  assert.match(zh, /2 次请求（未设显式上限）/);
  assert.match(zh, /55 tokens/);
  assert.match(zh, /9s 有效执行/);
  assert.doesNotMatch(zh, /undefined|null|预算耗尽/);
  const en = groupTaskUsage(snapshot, 'task', 'en');
  assert.match(en, /2 requests \(no explicit limit\)/);
  assert.match(en, /9s active/);
  const partial = { ...task, task_id: 'partial', budget: { max_duration_secs: 120 },
    exhausted: true, exhausted_dimensions: ['duration'] };
  const format = groupTaskUsage({ ...group, task_usage: [partial] }, 'partial', 'en');
  assert.match(format, /Budget exhausted/);
  assert.match(format, /2 requests \(no explicit limit\)/);
  assert.match(format, /9\/120s active/);
  assert.match(format, /exhausted: duration/);
});

test('one mixed shortcut budget preserves pins and recent order when status changes', async () => {
  const { shortcutSections } = await import('../src/bot-sidebar.mjs');
  const many = Array.from({length: 20}, (_, i) => create(String(i), '2026'));
  const prefs = {pins:['team','18'], recent:['4','team']};
  const shortcuts = shortcutSections(many, [group], prefs);
  assert.deepEqual(shortcuts.items.map(b => b.id), ['team','18','4','0','1','2']);
  assert.equal(shortcuts.total, 21);
  const changed = many.map(b => ({...b, runtime_state:'running', updated_at:'2027'}));
  assert.deepEqual(shortcutSections(changed, [group], prefs).items.map(b => b.id), shortcuts.items.map(b => b.id));
  assert.equal(shortcutSections([], [], prefs).total, 0);
});

test('a mixed directory counts the complete Host projection once with exclusive ownership', async () => {
  const { attentionIndex } = await import('../src/bot-sidebar.mjs');
  const item = { key:'approval-1', kind:'approval', group_id:'team', member_id:'two', task_id:'task' };
  const solo = { key:'grant-1', kind:'grant', automation_id:'rule' };
  const index = attentionIndex([
    { ...first, attention:[item, {...item, key:'approval-2'}, solo] },
    { ...second, attention:[item], pending:[{state:'pending'}] },
    { ...first, id:'hidden', accessible_here:false, attention:[{key:'not-visible'}] },
  ]);
  assert.equal(index.complete, true);
  assert.equal(index.rows.length, 4);
  assert.equal(index.counts.get('team'), 2);
  assert.equal(index.counts.get('one'), 1);
  assert.equal(index.counts.has('two'), false);
  assert.equal(index.counts.get('hidden'), 1);
  assert.equal(index.rows[0].bot.id, 'one');
});

test('missing projections stay unknown and cannot be guessed from unrelated history', async () => {
  const { attentionIndex } = await import('../src/bot-sidebar.mjs');
  const current = { ...first, attention:[], pending:[{state:'pending'}] };
  assert.equal(attentionIndex([current]).complete, true);
  assert.equal(attentionIndex([current]).rows.length, 0);
  assert.equal(attentionIndex([current, second]).complete, false);
  assert.equal(attentionIndex([current, second]).complete, false);
  assert.equal(attentionIndex([current, { ...second, attention: [] }]).complete, true);
  assert.equal(attentionIndex([{ ...first, attention:[{summary:'No identity'}] }]).complete, false);
});

test('transfer offers active global recipients, including eligible groups', async () => {
  const { transferTargets } = await import('../src/bot-sidebar.mjs');
  const entries = [first, second].map(b => ({...b, config:{default_workspace:'/repo'}, lifecycle:'active'}));
  entries.push({...entries[0], id:'other', config:{default_workspace:'/other'}}, {...entries[0], id:'paused', lifecycle:'paused'});
  assert.deepEqual(transferTargets(entries, [group], '/repo').map(b => b.id), ['one','two','other','team']);
  assert.deepEqual(transferTargets(entries, [group], ''), []);
  assert.deepEqual(transferTargets(entries, [{...group, leader:'paused'}], '/repo').map(b => b.id), ['one','two','other']);
});

test('Bot navigation never picks a duplicate session in another store', async () => {
  const { sessionInSource } = await import('../src/bot-sidebar.mjs');
  const rows = ['other', 'here'].map(source_id => ({ source_id, id: 'shared' }));
  assert.equal(sessionInSource(rows, 'shared', 'here'), rows[1]);
  assert.equal(sessionInSource(rows, 'shared', 'unknown'), undefined);
  assert.equal(sessionInSource(rows, 'shared', null), undefined);
});

test('Bot and group labels disambiguate names and colliding short IDs without changing unique names', () => {
  const bot = { id: 'bot_1000000', name: 'Review' };
  const team = { id: 'group_2000000', name: 'Review', members: [bot.id] };
  const other = { id: 'bot_other', name: 'Docs' };
  const label = directoryLabels([bot, team, other]);
  assert.equal(label(bot), 'Review · 1000000');
  assert.equal(label(team), 'Review · 2000000');
  assert.equal(label(other), 'Docs');
  assert.equal(directoryLabels([bot])(bot), 'Review');
});

test('same member session ID in two stores never aliases another group', () => {
  const fixture = source => ({
    id: source, members: ['one'], sessions: { one: 'shared' },
    conversations: [{ source_id: source, member_sessions: { one: 'shared' } }],
  });
  const a = fixture('store-a'), b = fixture('store-b');
  assert.deepEqual(groupRecipient([a, b], 'shared', 'store-b'), { group: b, member: 'one' });
  assert.equal(groupRecipient([a, b], 'shared', 'store-c'), null);
});

test('chat tasks are scoped by session source, including a Worker without direct execution binding', async () => {
  const { chatTasks } = await import('../src/bot-tasks.mjs');
  const own = { id: 'own', execution_session_id: 'same', execution_session_source: 'b' };
  const alien = { ...own, id: 'foreign', execution_session_source: 'a' };
  const worker = { id: 'delegation', workers: [{ id:'w', session_id:'same' }] };
  assert.deepEqual(chatTasks([own, alien, worker], 'same', null, 'b'), [own]);
  assert.deepEqual(chatTasks([worker], 'same', null, 'b', 'w'), [worker]);
});

test('global search issues one projection and only downgrades for an old bridge', async () => {
  const { taskSearch } = await import('../src/bot-sidebar.mjs');
  const bots = Array.from({ length: 100 }, (_, i) => ({ id: String(i) }));
  const task = { title: 'Alpha', description: '中文', bot_id: '9' };
  const calls = [];
  const request = async command => { calls.push(command); return { tasks: [task] }; };
  assert.deepEqual(await taskSearch(request, bots, '中文'), [task]);
  assert.deepEqual(calls, [{ type: 'task_search', query: '中文' }]);
  await assert.rejects(taskSearch(async () => { throw new Error('denied'); }, bots, 'alpha'), /denied/);
  const legacy = async command => {
    if (command.type === 'task_search') throw new Error('unknown variant `task_search`');
    return { tasks: command.bot_ref === '9' ? [task] : [] };
  };
  assert.deepEqual(await taskSearch(legacy, bots, 'alpha'), [task]);
});

test('returning to an earlier conversation projects its members even when the directory default changed', () => {
  const group = {
    id: 'team', members: ['one'], sessions: { one: 'new' },
    conversations: [
      { id: 'B', source_id: 'b', member_sessions: { one: 'new' } },
      { id: 'A', source_id: 'a', member_sessions: { one: 'previous' } },
    ],
  };
  const bound = groupRecipient([group], 'previous', 'a');
  assert.equal(bound?.group.sessions.one, 'previous');
  assert.equal(group.sessions.one, 'new');
  assert.equal(groupRecipient([group], 'previous', 'b'), null);
});

test('Thinking inheritance is distinct from explicit Auto and Off, and compatibility follows the host choices', () => {
  assert.equal(thinkingModeValue(null), 'inherit');
  assert.equal(thinkingModeValue('auto'), 'auto');
  assert.equal(thinkingModeValue('off'), 'off');
  assert.equal(thinkingModeValue('high'), 'custom');
  const adjustable = { access: 'adjustable', choices: ['auto', 'off', 'low', 'high', 'max'], configured: 'high' };
  assert.deepEqual(thinkingCompatibility(null, { access: 'unsupported', choices: [] }), { compatible: true, unknown: false, reason: null });
  assert.equal(thinkingCompatibility('auto', adjustable).compatible, true);
  assert.equal(thinkingCompatibility('off', adjustable).compatible, true);
  assert.equal(thinkingCompatibility('high', adjustable).compatible, true);
  assert.equal(thinkingCompatibility('minimal', adjustable).compatible, false);
  assert.match(thinkingCompatibility('minimal', adjustable).reason, /unsupported_level/);
  assert.equal(thinkingCompatibility('high', { access: 'fixed', choices: [] }).compatible, false);
  assert.equal(thinkingCompatibility('auto', { access: 'unsupported', choices: [] }).compatible, false);
  assert.deepEqual(thinkingCompatibility('high', null), { compatible: true, unknown: true, reason: 'unknown' });
  assert.deepEqual(thinkingStrengthChoices(adjustable), ['low', 'high', 'max']);
  assert.deepEqual(thinkingChoices({ access: 'fixed', choices: ['auto'] }), []);
  assert.equal(thinkingLevelText('off', 'between_tools', 'zh'), '关闭前置思考');
  assert.equal(thinkingLevelText('off', 'between_tools', 'en'), 'Off (up-front only)');
  assert.equal(thinkingLevelText('high', null, 'en'), 'High');
});

test('thinking select input accepts only levels offered by the current host state', () => {
  const state = { access: 'adjustable', choices: ['off', 'low', 'high'] };
  const target = { thinking: 'high' };
  assert.equal(applyThinkingChoice(target, 'thinking', 'mode', 'inherit', state), true);
  assert.equal(target.thinking, null);
  target.thinking = 'high';
  assert.equal(applyThinkingChoice(target, 'thinking', 'mode', 'auto', state), false);
  assert.equal(target.thinking, 'high', 'a level absent from state.choices is never applied');
  assert.equal(applyThinkingChoice(target, 'thinking', 'mode', 'off', state), true);
  assert.equal(target.thinking, 'off');
  assert.equal(applyThinkingChoice(target, 'thinking', 'mode', 'custom', state), false);
  assert.equal(target.thinking, 'off');
  assert.equal(applyThinkingChoice(target, 'thinking', 'strength', 'medium', state), false);
  assert.equal(target.thinking, 'off', 'an unsupported strength never silently replaces the draft');
  assert.equal(applyThinkingChoice(target, 'thinking', 'strength', 'low', state), true);
  assert.equal(target.thinking, 'low');
  target.thinking = 'high';
  assert.equal(applyThinkingChoice(target, 'thinking', 'strength', 'high', state), true);
  assert.equal(target.thinking, 'high');
  const fixedTarget = { thinking: 'high' };
  assert.equal(applyThinkingChoice(fixedTarget, 'thinking', 'strength', 'high', { access: 'fixed', choices: [] }), false);
  assert.equal(fixedTarget.thinking, 'high');
  assert.equal(applyThinkingChoice(fixedTarget, 'thinking', 'mode', 'custom', { access: 'fixed', choices: [] }), true);
  assert.equal(applyThinkingChoice(fixedTarget, 'thinking', 'mode', 'inherit', { access: 'fixed', choices: [] }), true);
  assert.equal(fixedTarget.thinking, null);
  const unknown = { thinking: 'high' };
  assert.equal(applyThinkingChoice(unknown, 'thinking', 'strength', 'low', null), false);
  assert.equal(applyThinkingChoice(unknown, 'thinking', 'mode', 'off', null), false);
  assert.equal(unknown.thinking, 'high');
  assert.equal(applyThinkingChoice(unknown, 'thinking', 'mode', 'inherit', null), true);
  assert.equal(unknown.thinking, null);
});

test('the host thinking projection is looked up by exact provider and model', () => {
  const model = { provider: 'fixture', model: 'v4' };
  const state = { access: 'adjustable', choices: ['auto', 'high', 'max'] };
  const catalog = normalizeModelCatalog({
    models: [{ provider: 'fixture', model: 'v4' }, { provider: 'other', model: 'v4' }],
    default_model: { provider: 'fixture', model: 'v4' },
    thinking: [{ model: { provider: 'other', model: 'v4' }, state: { access: 'fixed', choices: [] } }, { model, state }],
  });
  assert.equal(thinkingStateFor(catalog, model), state);
  assert.equal(thinkingStateFor(catalog, { provider: 'other', model: 'v4' }).access, 'fixed');
  assert.equal(thinkingStateFor(catalog, { provider: 'missing', model: 'v4' }), null);
  assert.equal(sameModelRef({ provider: 'p', model: 'm' }, { provider: 'p', model: 'm' }), true);
  assert.equal(sameModelRef({ provider: 'p', model: 'm' }, { provider: 'q', model: 'm' }), false);
});

test('the shared model catalog deduplicates concurrent reads and keeps per-selection failures visible', async () => {
  let calls = 0;
  const catalog = createModelCatalog({
    async listModels(selection) {
      calls += 1;
      if (selection === 'broken') throw new Error('provider offline');
      return {
        models: [{ provider: 'p', model: 'm' }],
        default_model: { provider: 'p', model: 'm' },
        thinking: [{ model: { provider: 'p', model: 'm' }, state: { access: 'adjustable', choices: ['auto', 'max'] } }],
      };
    },
  });
  const [a, b] = await Promise.all([catalog.load(null), catalog.load(null)]);
  assert.equal(calls, 1);
  assert.equal(a, b);
  assert.equal(catalog.state(null).status, 'ready');
  assert.equal(catalog.ready(null).default_model.model, 'm');
  await catalog.load('project');
  assert.equal(calls, 2);
  await catalog.load('broken').catch(error => assert.match(error.message, /provider offline/));
  assert.equal(catalog.state('broken').status, 'error');
  assert.equal(catalog.ready('broken'), null);
  await catalog.load(null, { refresh: true });
  assert.equal(calls, 4);
});

test('Bot list model text distinguishes inherited defaults, explicit models and unavailable models', () => {
  const zh = (text, _en) => text;
  const en = (_zh, text) => text;
  const catalog = normalizeModelCatalog({
    models: [{ provider: 'fixture', model: 'fixture-v4' }, { provider: 'fixture-alt', model: 'fixture-v6' }],
    default_model: { provider: 'fixture', model: 'fixture-v4' },
    thinking: [],
  });
  const inherited = botModelSummary({ config: { model: null } }, catalog, zh);
  assert.equal(inherited.inherit, true);
  assert.equal(inherited.text, '跟随默认 · fixture-v4');
  assert.match(inherited.tooltip, /fixture-v4/);
  const explicit = botModelSummary({ config: { model: { provider: 'fixture-alt', model: 'fixture-v6' } } }, catalog, en);
  assert.equal(explicit.inherit, false);
  assert.equal(explicit.text, 'fixture-v6');
  assert.equal(explicit.unavailable, false);
  assert.match(explicit.tooltip, /fixture-alt/);
  const missing = botModelSummary({ config: { model: { provider: 'fixture-alt', model: 'retired-1' } } }, catalog, zh);
  assert.equal(missing.unavailable, true);
  assert.match(missing.text, /不可用/);
  assert.match(missing.tooltip, /模型不可用/);
  const unknown = botModelSummary({ config: { model: null } }, null, en);
  assert.equal(unknown.text, 'Follow default');
  assert.equal(unknown.inherit, true);
});

test('connectBotProject carries structured IPC failure data across contextBridge', async () => {
  const calls = [];
  const api = preloadApi(async (channel, selection) => {
    calls.push([channel, selection]);
    return { __levelerIpcError: { message: 'Permission denied (os error 13)', kind: 'rejected', code: 'EACCES' } };
  });
  const result = await api.connectBotProject({ workspace: '/repo' });
  assert.deepEqual(calls, [['desktop:connect-bot-project', { workspace: '/repo' }]]);
  assert.equal(result.__levelerIpcError.code, 'EACCES');
  assert.equal(result.__levelerIpcError.kind, 'rejected');
  assert.equal(result.__levelerIpcError.message, 'Permission denied (os error 13)');
});

test('connectBotProject strips transport prefixes and returns failures as data', async () => {
  const api = preloadApi(async () => {
    throw new Error("Error invoking remote method 'desktop:connect-bot-project': Error: backend unavailable");
  });
  const result = await api.connectBotProject(null);
  assert.equal(result.__levelerIpcError.message, 'backend unavailable');
});

test('connectBotProject keeps successful connections unchanged', async () => {
  const api = preloadApi(async channel => {
    assert.equal(channel, 'desktop:connect-bot-project');
    return { source_id: 'source-1' };
  });
  const result = await api.connectBotProject(null);
  assert.equal(result.source_id, 'source-1');
  assert.equal(Object.hasOwn(result, '__levelerIpcError'), false);
});

test('restored connectBotProject failures retain machine codes for navigation', async () => {
  const { restoreBotProjectResult } = await import('../src/bot-sidebar.mjs');
  assert.equal(typeof restoreBotProjectResult, 'function');
  const result = { __levelerIpcError: { message: 'Permission denied (os error 13)', kind: 'rejected', code: 'EACCES' } };
  assert.throws(() => restoreBotProjectResult(result), error => {
    assert.ok(error instanceof Error);
    assert.equal(error.message, 'Permission denied (os error 13)');
    assert.equal(error.kind, 'rejected');
    assert.equal(error.code, 'EACCES');
    assert.equal(Object.hasOwn(error, 'state'), false);
    assert.equal(Object.hasOwn(error, 'nextStep'), false);
    return true;
  });
  const connected = { source_id: 'source-1' };
  assert.equal(restoreBotProjectResult(connected), connected);
});
