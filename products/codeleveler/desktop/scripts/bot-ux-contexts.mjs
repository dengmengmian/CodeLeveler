// A temporarily unavailable project must not silently redirect a group to
// another Host, allocate a conversation or overwrite a private draft.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdir, rename } from 'node:fs/promises';
import path from 'node:path';
import { botJourney } from './bot-ux-fixture.mjs';

await botJourney('contexts', () => { throw new Error('Unexpected inference'); }, async fixture => {
  const { page, workspace, dir, execute, query, resize, choose, screenshot, record, evidence } = fixture;
  const a = workspace;
  const b = path.join(dir, '项目资料'.repeat(10), 'project-B');
  const missing = path.join(dir, 'unavailable');
  await mkdir(b, { recursive: true });
  await execute('git', ['init', '-q'], b);
  await resize(1024, 768);
  const loc = selector => page.locator(selector);
  const hero = loc('.bot-welcome');
  const input = loc('#message');
  const picker = loc('#workspace-picker');
  for (const folder of [b, a]) {
    await choose(folder);
    await page.evaluate(async id => {
      const folder = await window.desktop.chooseFolder();
      await window.desktop.createTask(folder.id, id);
    }, randomUUID());
  }
  const create = async name => (await query({ type: 'create', create: { name, default_workspace: a }, request_id: randomUUID() })).bot;
  const left = await create('页面审阅'.repeat(14));
  const right = await create('复核人');
  const { group } = await query({ type: 'group_create', name: '工作群', members: [left.id, right.id], request_id: randomUUID() });
  const open = async id => {
    await loc('#bot-controls:not([inert])').waitFor({ state: 'attached' });
    await loc('#nav-bots').click();
    await loc('#bot-directory [data-entry-id="' + id + '"] .bot-quick').click();
  };
  const switchTo = async project => {
    const previous = await hero.getAttribute('data-session');
    await picker.click();
    await loc('.menu .menu-item').filter({ hasText: project }).first().click();
    await picker.filter({ hasText: project }).waitFor();
    await page.waitForFunction(old => {
      const current = document.querySelector('.bot-welcome')?.dataset.session;
      return current && current !== old;
    }, previous);
    await loc('#group-recipient').waitFor();
  };
  await open(left.id);
  await hero.waitFor();
  await input.fill('PRIVATE A');
  await screenshot('hidpi-long-name');
  await open(group.id);
  await loc('#group-recipient').waitFor();
  assert.equal(await input.inputValue(), '');
  await input.fill('GROUP A');
  const sidA = await hero.getAttribute('data-session');
  await switchTo(/^project-B$/);
  assert.equal(await input.inputValue(), '');
  await input.fill('GROUP B');
  const sidB = await hero.getAttribute('data-session');
  assert.notEqual(sidA, sidB);
  await screenshot('group-B');
  assert.equal(await hero.locator('.bot-muted').innerText(), 'project-B', 'Group welcome must reflect the active execution scope');
  await switchTo(/^workspace$/);
  assert.equal(await hero.getAttribute('data-session'), sidA);
  assert.equal(await input.inputValue(), 'GROUP A');
  await screenshot('group-A');
  await switchTo(/^project-B$/);
  assert.equal(await hero.getAttribute('data-session'), sidB);
  assert.equal(await input.inputValue(), 'GROUP B');
  record('H03 A and B retained distinct member sessions, drafts and recipients on return');
  await open(left.id);
  await loc('.bot-welcome[data-owner="' + left.id + '"]').waitFor();
  assert.equal(await input.inputValue(), 'PRIVATE A');
  await rename(b, missing);
  try {
    await open(group.id);
    await loc('.toast-text').first().waitFor({ state: 'attached' });
    await loc('.toast-text').first().waitFor();
    const error = await loc('.toast-text').first().innerText();
    assert.doesNotMatch(error, /Error invoking|ENOENT|SQL|\/private\//);
    assert.match(error, /不可用|无法|恢复|重新选择|unavailable/i);
    assert.equal(await input.inputValue(), 'PRIVATE A');
    assert.equal(await hero.getAttribute('data-owner'), left.id);
    assert.equal((await query({ type: 'group_list' })).groups[0].conversations.length, 2);
    await screenshot('unavailable');
  } finally { await rename(missing, b); }
  await open(group.id);
  await loc('#group-recipient').waitFor();
  assert.equal(await hero.getAttribute('data-session'), sidB);
  assert.equal(await input.inputValue(), 'GROUP B');
  await screenshot('recovered');
  assert.equal(evidence.loopback, 0);
  record('B10 Missing project reported without rerouting or losing drafts. Restoration reopened original session.');
});
