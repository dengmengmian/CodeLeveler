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
