// Exercise actual human acceptance and a Runtime-enforced automation budget.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { botJourney } from './bot-ux-fixture.mjs';

await botJourney('outcomes', () => ({ tool: 'read', args: { path: 'README.md' } }), async f => {
  const { workspace, binary, execute, page, record, screenshot, evidence } = f;
  const cli = async (...args) => JSON.parse((await execute(binary, ['--repo', workspace, 'bot', ...args, '--json'])).stdout);
  const locate = s => page.locator(s);
  await writeFile(path.join(workspace, 'README.md'), 'Fixture');
  await f.git('add', 'README.md');
  await f.git('commit', '-qm', 'Fixture');
  await f.project();
  const bot = await cli('create', 'Outcome review', '--project', workspace);
  const review = await cli('task', 'create', bot.id, '--title', 'Check this delivery', '--project', workspace);
  await cli('task', 'start', bot.id, review.id);
  await cli('task', 'set-state', bot.id, review.id, '--state', 'needs-user', '--reason', 'Review requested');
  await locate('#nav-needs').click();
  await locate('.bot-need-row').filter({ hasText: 'Check this delivery' }).locator('button').click();
  await page.locator('details[data-item="more"] > summary').click();
  await locate('[data-bot-act=task-accept]').click();
  const confirm = page.getByRole('button', { name: '确认验收', exact: true });
  await confirm.waitFor();
  const state = async () => {
    const current = await cli('task', 'show', bot.id, review.id);
    return (current.task || current).state;
  };
  assert.equal(await state(), 'needs_user');
  await screenshot('manual-accept');
  await confirm.click();
  await locate('.bot-task-detail[data-state=done]').waitFor();
  assert.equal(await state(), 'done');
  await screenshot('accepted');
  assert.equal(evidence.loopback, 0);
  record('Human acceptance required confirmation and settled Done without model inference');
  const rule = await cli('automation', 'create', bot.id, '--name', 'One request', '--prompt', 'Read project files',
    '--every-secs', '3600', '--grant-unattended', '--allow-external-side-effects',
    '--max-model-requests', '1', '--project', workspace);
  const quick = locate('#bot-shortcuts [data-entry-id="' + bot.id + '"] .bot-quick');
  await quick.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '自动化', exact: true }).click();
  await locate('[data-bot-act=edit-rule]').first().waitFor();
  await screenshot('grant');
  const run = await cli('automation', 'trigger', bot.id, rule.id, '--wait').catch(error => {
    assert.equal(error.code, 1);
    return JSON.parse(error.stdout);
  });
  assert.equal(run.outcome, 'budget_exhausted');
  assert.equal(run.stop, 'cancelled');
  evidence.run = { state: run.state, stop: run.stop, outcome: run.outcome, requests: run.usage?.requests };
  assert.equal(run.state, 'failed');
  assert.equal(run.usage.requests, 1);
  const badge = locate('[data-bot-act=open-run][data-id="' + run.id + '"]');
  await badge.filter({ hasText: /预算耗尽/ }).waitFor();
  await screenshot('budget');
  assert.match(await badge.innerText(), /预算耗尽/);
  await badge.click();
  await locate('.bot-modal').first().waitFor();
  await screenshot('budget-details');
  assert.equal(evidence.streams, 1);
  record('Real one-request budget exhausted. Desktop identified the run and showed its usage.');
});
