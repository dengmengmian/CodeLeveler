import assert from 'node:assert/strict';
import test from 'node:test';
import { botSessionTitle, botMessageText } from '../src/bots.mjs';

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
});
