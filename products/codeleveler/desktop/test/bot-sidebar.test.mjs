import test from 'node:test';
import assert from 'node:assert/strict';
import { botConnectionBlocked, directoryLabels, groupRecipient, groupTaskUsage, orderedEntries } from '../src/bot-sidebar.mjs';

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
