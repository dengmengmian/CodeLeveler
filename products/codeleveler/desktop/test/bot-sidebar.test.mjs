import test from 'node:test';
import assert from 'node:assert/strict';
import { directoryLabels, groupRecipient, groupTaskUsage, orderedEntries } from '../src/bot-sidebar.mjs';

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
