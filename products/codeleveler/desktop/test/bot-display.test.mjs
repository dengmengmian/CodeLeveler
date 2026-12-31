import assert from 'node:assert/strict';
import test from 'node:test';
import * as nodeModule from 'node:module';

// The shared conversation package is bundled by Desktop; the isolated unit
// sandbox substitutes only that missing module so Bot rendering logic runs.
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
const { botSessionTitle, botMessageText } = await import('../src/bots.mjs');

const id = '81121917-cf18-49ad-baae-d300e4b37dd3';
const run = `[automation-run:brun_${id}]`;
const attempt = `[worker-attempt:bworker_${id}-a1]`;

test('Desktop labels generated session titles even when the host index truncates the marker', () => {
  assert.equal(botSessionTitle(run.slice(0, 40)), '自动化运行');
  assert.equal(botSessionTitle(attempt.slice(0, 40), 'en'), 'Worker task');
  assert.equal(botSessionTitle('Worker: summary'), 'Worker: summary');
  assert.equal(botSessionTitle('[automation-run:sample]'), '[automation-run:sample]');
});

test('Bot transcript labels hide generated identifiers and preserve the assignment', () => {
  const request = 'Prepare a summary.\n\nKeep both paragraphs.';
  const automation = `${run} Proactive Bot automation "Daily" (bauto_${id}) triggered by schedule.\n\n${request}`;
  assert.equal(botMessageText(automation), '自动化 · Daily\n\n' + request);
  const worker = `${attempt}\nWorker assignment (attempt 1): Summarize\n\n${request}\n\nWorkspace: /example\nExecute this assignment directly in the workspace. Stay within the workspace.`;
  assert.equal(botMessageText(worker), 'Worker · Summarize\n\n' + request);
  const next = `${attempt}\nWorker continuation (attempt 2) for Worker bworker_${id} in workspace /example:\n\n${request}`;
  assert.equal(botMessageText(next), 'Worker · 第 2 次执行\n\n' + request);
});

test('Human messages quoting a Bot marker are left intact', () => {
  for (const text of [run + ' why did this fail?', 'Explain ' + attempt, attempt + '\nA normal question', '[automation-run:abc] hello']) {
    assert.equal(botMessageText(text), text);
  }
});

test('Only complete Worker notice envelopes in a Bot conversation can be folded', async () => {
  const { botNotice } = await import('../src/bots.mjs');
  const header = '[BOT INTERNAL EVENT] System-generated Bot coordination notice. This is not a user message and is not business completion evidence by itself.';
  const footer = "Review these structured execution facts with task_inspect / worker_inspect / worker_result. A Worker's terminal state is execution fact, not proof the BotTask is done: verify deliverables and acceptance requirements before task_manage complete, and do not repeat work whose current Worker state already records it.";
  const line = `[bot-event:worker_terminal:bworker_${id}:bworker_${id}-a1] kind=worker_terminal task=btask_${id} worker=bworker_${id} attempt=1 state=completed outcome=completed summary="test" error=null`;
  const second = line.replace('worker_terminal:', 'worker_waiting:').replace('kind=worker_terminal', 'kind=worker_waiting_user');
  const body = [header, line, second, footer].join('\n');
  assert.equal(botNotice(body, false), false);
  for (const quote of [header, body.slice(0, -1), body + '\nQuestion', 'Explain ' + body, body.replace(line, 'quoted'), body.replace('kind=worker_terminal', 'kind=worker_waiting_user')]) {
    assert.equal(botNotice(quote, true), false);
  }
  assert.equal(botNotice(body, true), true);
  assert.equal(botMessageText(body), body);
});

test('Global automation creation can retry when the initial Bot list fails', async t => {
  const { createBotsPage } = await import('../src/bots.mjs');
  globalThis.document = { activeElement: null };
  t.after(() => { delete globalThis.document; });
  const host = {
    addEventListener() {}, removeEventListener() {}, replaceChildren() {},
    contains: () => false, querySelector: () => null, querySelectorAll: () => [],
  };
  const bot = { id, name: 'Fixture', accessible_here: true, config: { workspace: '/fixture' } };
  let offline = true;
  const page = createBotsPage({
    locale: () => 'en', source: () => 'fixture', sharedSubscription: true,
    api: { onEvent() {}, async bots() {
      if (offline) throw new Error('Failed to list bots');
      return { bots: [bot], automations: [], runs: [] };
    } },
  });
  t.after(() => page.close());
  await page.open(host, { view: 'automations', selectedBot: id, modal: { type: 'new-rule', botId: id, kind: 'daily' } });
  assert.match(host.innerHTML, /Failed to list bots/);
  assert.match(host.innerHTML, /Retry/);
  assert.doesNotMatch(host.innerHTML, /data-bot-act="create-rule"/);
  offline = false;
  await page.refresh();
  assert.match(host.innerHTML, /data-bot-act="create-rule"/);
  assert.match(host.innerHTML, /Use default model/);
  assert.doesNotMatch(host.innerHTML, /MindSpace write|Allowed tools|Allowed skills|MCP servers/);
  assert.doesNotMatch(host.innerHTML, /vundefined|\[object Object\]/);
});

test('Inbox opens the exact task or session for automated work and hides private projection data', async t => {
  const { createBotsPage } = await import('../src/bots.mjs');
  globalThis.document = { activeElement: null };
  t.after(() => { delete globalThis.document; });
  const host = {
    addEventListener() {}, removeEventListener() {}, replaceChildren() {},
    contains: () => false, querySelector: () => null, querySelectorAll: () => [],
  };
  const work = { automation_id: 'rule', task_id: 'task', group_id: 'team', task_title: 'Validate changes', worker_id: 'child' };
  const bot = { id, name: 'Member', accessible_here: true, config: { workspace: '/fixture' }, attention: [
    { ...work, key: 'a', kind: 'approval', session_id: 'chat', summary: '{"actor_id":"private"}' },
    { ...work, key: 'b', kind: 'worker', summary: 'Review changes', worker_title: 'bworker_' + id },
    { key: 'c', kind: 'grant', summary: 'Every morning', automation_id: 'rule' },
  ] };
  const other = { ...bot, id: 'other', name: 'Other workspace', accessible_here: false,
    config: { default_workspace: null },
    attention: [{ key: 'other', kind: 'grant', summary: 'Other automation' }] };
  const page = createBotsPage({
    locale: () => 'en', source: () => 'fixture', sharedSubscription: true, groupName: () => 'Review team',
    api: { onEvent() {}, async bots() { return { bots: [other, bot] }; } },
  });
  t.after(() => page.close());
  await page.open(host, { view: 'needs' });
  const html = host.innerHTML;
  assert.equal(html.match(/data-bot-act="select-bot-task"[^>]*data-id="task"[^>]*data-worker="child"[^>]*data-group="team"/g)?.length, 2);
  assert.match(html, /data-bot-act="open-session"[^>]*data-session="chat"/);
  assert.match(html, /data-bot-act="select-bot-rule"[^>]*data-id="rule"/);
  assert.match(html, /Review team · Member · No project · Validate changes/);
  assert.match(html, /Other automation/);
  assert.doesNotMatch(html, /actor_id|bworker_/);
  await page.open(host, { view: 'needs', attentionOwner: 'team' });
  assert.match(host.innerHTML, /Review changes/);
  assert.doesNotMatch(host.innerHTML, /Every morning/);
});

test('Inbox waits for both channels and a fresh list, discarding pre-disconnect reads', async t => {
  const { createBotsPage } = await import('../src/bots.mjs');
  globalThis.document = { activeElement: null };
  t.after(() => { delete globalThis.document; });
  let notify, action, read;
  const host = {
    addEventListener() {}, removeEventListener() {}, replaceChildren() {},
    contains: () => false, querySelector: () => null,
    querySelectorAll: selector => selector === '[data-bot-act]' ? [action] : [],
    set innerHTML(value) { this.html = value; action = { dataset: { botAct: 'open-session' }, disabled: false }; },
  };
  const result = summary => ({ bots: [{ id, name: 'Member', accessible_here: true, config: { workspace: '/fixture' },
    attention: [{ key: 'approval', kind: 'approval', session_id: 'chat', summary }] }] });
  const page = createBotsPage({
    locale: () => 'en', source: () => 'fixture', sharedSubscription: true,
    api: { onEvent(handler) { notify = handler; }, bots() { return read(); } },
  });
  t.after(() => page.close());
  const connection = (runtime, state = 'connected') => notify({ event: 'connection', state, runtime: { state: runtime } });
  const stream = reason => notify({ event: 'bots_changed', data: { reason } });
  read = () => result('Original');
  await page.open(host, { view: 'needs' });
  assert.equal(action.disabled, false);
  const stale = Promise.withResolvers();
  read = () => stale.promise;
  const old = page.refresh();
  connection('reconnecting');
  assert.equal(action.disabled, true);
  assert.match(host.html, /Disconnected/);
  stale.resolve(result('Stale'));
  await old;
  assert.doesNotMatch(host.html, /Stale/);
  assert.equal(action.disabled, true);
  for (const state of ['closed', 'failed', 'restore_failed']) {
    connection('ready', state);
    assert.equal(action.disabled, true, state);
  }
  let calls = 0;
  const fresh = Promise.withResolvers();
  read = () => { ++calls; return fresh.promise; };
  stream('disconnected');
  connection('ready');
  await page.refresh();
  assert.equal(calls, 0);
  connection('handshaking');
  stream('resync');
  await page.refresh();
  assert.equal(calls, 0);
  connection('ready');
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls, 1);
  assert.equal(action.disabled, true);
  fresh.reject(new Error('List failed'));
  await new Promise(resolve => setImmediate(resolve));
  assert.match(host.html, /List failed/);
  assert.equal(action.disabled, true);
  read = () => result('Fresh');
  await page.refresh();
  assert.match(host.html, /Fresh/);
  assert.doesNotMatch(host.html, /Disconnected/);
  assert.equal(action.disabled, false);
  for (const [runtime, bridge] of [['unavailable'], ['restore_failed'], ['incompatible'], ['ready', 'closed'], ['ready', 'failed'], ['ready', 'restore_failed']]) {
    connection(runtime, bridge);
    assert.equal(action.disabled, true, bridge || runtime);
    connection('ready');
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(action.disabled, false);
  }
  const firstList = Promise.withResolvers();
  const started = Promise.withResolvers();
  read = () => { started.resolve(); return firstList.promise; };
  const opening = page.open(host, { view: 'needs' });
  await started.promise;
  connection('unavailable');
  firstList.resolve(result('Old startup snapshot'));
  await opening;
  assert.match(host.html, /Disconnected/);
  assert.match(host.html, /close-bots/);
  assert.doesNotMatch(host.html, /Old startup snapshot|Nothing needs your attention/);
});
