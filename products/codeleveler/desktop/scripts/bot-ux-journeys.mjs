// Real Desktop navigation and drafts. The transport sees only the explicit
// messages below. No model response is needed to create, edit or switch Bots.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { botJourney } from './bot-ux-fixture.mjs';
import { shortcut } from './shortcut.mjs';

const role = '帮我审查代码，重点关注测试遗漏和可能的回归。';
const ordinaryText = 'Review local README without copying the private conversation';
const sourceDraft = 'Original draft must remain in the source project';
const targetDraft = 'Existing Bot draft';
const confirmed = 'Check the changed paragraph only';
const calls = [];
function script(request, evidence) {
  const body = JSON.stringify(request.messages);
  calls.push({
    containsRole: body.includes(role), model: request.model, source: body.includes(sourceDraft),
    originalConversation: body.includes(ordinaryText), target: body.includes(targetDraft), confirmed: body.includes(confirmed),
  });
  const reply = 'Loopback reply ' + evidence.streams;
  return evidence.streams === 1 ? [reply, ...Array.from({ length: 45 }, (_, i) => 'Review note ' + (i + 1))].join('\n\n') : reply;
}

await botJourney('journeys', script, async fixture => {
  const { workspace, dir, git, project, query, screenshot, evidence, record, close, launch } = fixture;
  let page = fixture.page;
  const field = name => page.locator('[data-bot-field="' + name + '"]');
  const act = name => page.locator('[data-bot-act="' + name + '"]').first();
  const selected = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const row = id => page.locator('.session-row[data-session-id="' + id + '"]');
  async function openOrigin(id) {
    const project = page.locator('[data-workspace-path="' + workspace + '"]');
    await project.waitFor();
    if (await project.locator('.group-overflow[aria-expanded=false]').isVisible() && !await row(id).isVisible())
      await project.locator('.group-overflow[aria-expanded=false]').click();
    await row(id).click();
  }
  const botRow = id => page.locator('#bot-shortcuts [data-entry-id="' + id + '"] .bot-quick');
  const message = () => page.locator('#message');
  const snapshot = id => page.evaluate(id => window.desktop.snapshot(id), id);
  const all = async () => (await query({ type: 'list' })).bots;
  async function send(text) {
    const n = evidence.streams + 1;
    if (text) await message().fill(text);
    await page.locator('#send').click();
    await page.locator('.message.assistant').filter({ hasText: 'Loopback reply ' + n }).first().waitFor();
    await page.locator('#stop').waitFor({ state: 'hidden' });
    assert.equal(evidence.streams, n);
  }
  async function preview(text) {
    if (!await page.evaluate(() => document.body.classList.contains('rightbar-open'))) await page.keyboard.press(shortcut('Alt+b'));
    const tab = page.locator('.pane-tab').filter({ hasText: /^文件$/ });
    if (await tab.count()) await tab.first().click();
    else {
      if (!await page.locator('.start-card').count()) {
        const add = page.locator('.right-pane:has(.pane-tab[aria-selected="true"]) .add-tab').first();
        if (await add.count()) await add.click();
        else await page.locator('.right-pane .add-tab').first().click();
      }
      await page.locator('.workspace-files').click();
    }
    await page.locator('.files-row[data-path="README.md"]').click();
    await page.locator('.preview-body').filter({ hasText: text }).waitFor();
  }
  async function create(description, folder, suffix) {
    const before = await all();
    const count = evidence.loopback;
    await page.locator('#bot-add').click();
    await page.getByRole('menuitem', { name: /^(?:新建 Bot|New Bot)$/ }).click();
    await field('newDescription').waitFor();
    await page.waitForFunction(() => document.activeElement?.dataset.botField === 'newDescription');
    assert.equal(await act('choose-bot-folder').getAttribute('title'), folder);
    if (description) await field('newDescription').fill(description);
    const name = await field('newName').inputValue();
    assert.ok(name && name.length < 25);
    assert.equal(await field('newSoul').count(), 0);
    if (suffix) await screenshot(suffix);
    await act('create-bot').click();
    await page.locator('.bot-welcome').filter({ hasText: name }).waitFor();
    await page.waitForFunction(() => document.activeElement?.id === 'message');
    const bots = await all();
    const [bot] = bots.filter(b => !before.some(other => other.id === b.id));
    assert.equal(bots.length, before.length + 1);
    assert.equal(bot.name, name);
    assert.equal(bot.sessions.length, 1);
    assert.equal(bot.config.default_workspace, folder);
    assert.equal(bot.config.permission_mode, 'request_approval');
    assert.ok(!('allowed_tools' in bot.config) && !('knowledge_read' in bot.config));
    const session = await snapshot(bot.sessions[0].session_id);
    assert.equal(session.repository, folder);
    assert.equal(session.model.model, 'default');
    assert.equal(evidence.loopback, count);
    return bot;
  }
  async function transfer() {
    await page.locator('#attachment-add').click();
    await page.locator('#bot-transfer').click();
    const dialog = page.locator('#bot-transfer-dialog');
    await dialog.locator('textarea').waitFor();
    return dialog;
  }
  async function transferTo(name) {
    const dialog = await transfer();
    assert.equal(await dialog.locator('textarea').inputValue(), sourceDraft);
    await dialog.locator('textarea').fill(confirmed);
    await screenshot('transfer');
    await dialog.locator('.bot-quick').filter({ hasText: name }).click();
    await dialog.waitFor({ state: 'hidden' });
    await page.waitForFunction(text => document.querySelector('#message').value.includes(text), confirmed);
  }
  await writeFile(path.join(workspace, 'README.md'), '# Code review\n');
  await git('add', 'README.md');
  await git('commit', '-qm', 'Fixture');
  const original = '# Code review\n\nReview documentation and track deliverables.\n';
  await writeFile(path.join(workspace, 'README.md'), original);
  await page.locator('#workspace-list .sidebar-workspace').first().waitFor();
  await screenshot('01-home');
  await page.keyboard.press(shortcut(','));
  await page.locator('#settings-dialog[open]').waitFor();
  await screenshot('20-settings');
  await page.locator('#settings-close').click();
  await project();
  await screenshot('02-project');
  await send(ordinaryText);
  const origin = await selected();
  assert.equal((await snapshot(origin)).repository, workspace);
  await screenshot('03-chat');
  await page.locator('#model-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: 'alternate' }).first().click();
  await page.waitForFunction(async id => (await window.desktop.snapshot(id)).model.model === 'alternate', origin);
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await preview('track deliverables');
  await screenshot('17-file-preview');
  await message().fill('/diff');
  await message().press('Enter');
  await page.locator('.review-body').filter({ hasText: 'track deliverables' }).waitFor();
  await screenshot('18-diff');
  await page.keyboard.press(shortcut('Alt+b'));
  await page.getByRole('button', { name: '在 workspace 新建会话' }).click();
  await page.waitForFunction(() => !document.querySelector('.message.assistant'));
  await screenshot('04-new-session');
  await send('Another ordinary conversation');
  const other = await selected();
  assert.notEqual(other, origin);
  await openOrigin(origin);
  await page.locator('.message.user').filter({ hasText: ordinaryText }).waitFor();
  await close();
  page = await launch();
  await openOrigin(origin);
  await page.locator('.message.user').filter({ hasText: ordinaryText }).waitFor();
  assert.equal((await snapshot(origin)).model.model, 'alternate');
  assert.equal(evidence.streams, 2);
  record('J01 ordinary Chat, model switch, file and diff, project session switching, restart');
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem', { name: /^(?:新建 Bot|New Bot)$/ }).click();
  await field('newDescription').waitFor();
  await page.keyboard.press('Escape');
  await field('newDescription').waitFor({ state: 'hidden' });
  assert.equal((await all()).length, 0);
  const reviewer = await create(role, workspace, '07-create');
  assert.equal(reviewer.description, role);
  assert.ok(reviewer.name.includes('审查代码'));
  assert.ok(reviewer.soul.includes(role));
  evidence.reviewer = { name: reviewer.name, permission: reviewer.config.permission_mode };
  await screenshot('09-bot-chat');
  await page.locator('.bot-welcome button').first().click();
  assert.ok(await message().inputValue());
  assert.equal(evidence.streams, 2);
  await message().fill(targetDraft);
  record('J02 current project and default model, concise name, Host SOUL, focus, optional suggestion with no send');
  const general = await create('', workspace, 'zero-input');
  assert.equal(general.name, '通用助手');
  assert.equal(general.config.permission_mode, reviewer.config.permission_mode);
  await screenshot('05-shortcuts');
  record('J03 zero-input general Bot with restricted defaults and a Home Chat');
  await page.locator('#bot-edit').click();
  await field('name').waitFor();
  await screenshot('08-settings');
  await act('close-bots').click();
  await page.locator('#nav-bots').click();
  await page.locator('#bot-directory input').fill('通用');
  assert.equal(await page.locator('#bot-directory .bot-quick').count(), 1);
  await screenshot('06-directory');
  await page.keyboard.press('Escape');
  await page.locator('#bot-directory').waitFor({ state: 'hidden' });
  await openOrigin(origin);
  await page.locator('.message.user').filter({ hasText: ordinaryText }).waitFor();
  await preview('track deliverables');
  await message().fill(sourceDraft);
  const originalMode = (await snapshot(origin)).mode;
  // Wait for the source layout and the initial follow-to-end paint before
  // placing the reader at a reproducible offset in the transcript.
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.allSettled(document.getAnimations().filter(a => a.effect?.getTiming().iterations === 1).map(a => a.finished));
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  const originalScroll = await page.locator('#conversation-scroll').evaluate(el => {
    el.scrollTop = 330;
    return el.scrollTop;
  });
  assert.equal(originalScroll, 330);
  const prior = evidence.streams;
  await transferTo(reviewer.name);
  assert.ok((await message().inputValue()).includes(targetDraft));
  assert.equal(evidence.streams, prior);
  await send();
  assert.deepEqual(calls.at(-1), { containsRole: true, model: 'default', source: false, originalConversation: false, target: true, confirmed: true });
  await page.locator('#bot-back').click();
  await page.locator('.message.user').filter({ hasText: ordinaryText }).waitFor();
  assert.equal(await selected(), origin);
  assert.equal(await message().inputValue(), sourceDraft);
  assert.equal((await snapshot(origin)).mode, originalMode);
  assert.equal((await snapshot(origin)).model.model, 'alternate');
  await page.locator('.preview-body').filter({ hasText: 'track deliverables' }).waitFor();
  await page.locator('#conversation-title').filter({ hasText: 'Review local README' }).waitFor();
  await page.waitForFunction(y => document.querySelector('#conversation-scroll').scrollTop === y, originalScroll, { timeout: 5000 });
  await screenshot('transfer-restored');
  evidence.restoredScroll = await page.locator('#conversation-scroll').evaluate(el => el.scrollTop);
  assert.equal(evidence.restoredScroll, originalScroll);
  record('J05 existing target draft preserved, edited text sent explicitly, no source history, return to original draft, permissions, model and preview');
  await page.keyboard.press(shortcut('Alt+b'));
  await message().fill('');
  await botRow(reviewer.id).click();
  await page.locator('#bot-history').click();
  await page.locator('[data-bot-act="chat-bot"][data-new="1"]').click();
  await page.locator('.bot-welcome').filter({ hasText: reviewer.name }).waitFor();
  await send('Another review');
  await page.locator('#bot-history').click();
  await page.locator('[data-bot-act="open-session"][data-session="' + reviewer.sessions[0].session_id + '"]').click();
  await page.locator('.message.user').filter({ hasText: confirmed }).waitFor();
  const privateIds = (await query({ type: 'get', bot_ref: reviewer.id })).bot.sessions.map(s => s.session_id);
  assert.equal(privateIds.length, 2);
  record('History opens two distinct Bot sessions');
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem', { name: /^(?:创建群组|Create group)$/ }).click();
  const groupForm = page.locator('#bot-group-create');
  await groupForm.locator('input[type="text"]').first().fill('研发组');
  await groupForm.getByText(reviewer.name, { exact: true }).click();
  await groupForm.getByText(general.name, { exact: true }).click();
  await groupForm.getByRole('combobox', { name: '协作模式' }).selectOption('leader');
  await groupForm.getByRole('combobox', { name: '负责人' }).selectOption(reviewer.id);
  await screenshot('13-group-create');
  await groupForm.getByRole('button', { name: '创建', exact: true }).click();
  await page.locator('#group-recipient').filter({ hasText: reviewer.name }).waitFor();
  await send('Review the test coverage');
  const [group] = (await query({ type: 'group_list' })).groups;
  assert.equal(group.leader, reviewer.id);
  assert.ok(!group.budget);
  await screenshot('14-group-chat');
  record('J08 group created in Leader mode with explicit leader and no implicit budget');
  const second = path.join(dir, 'second');
  await mkdir(second);
  await writeFile(path.join(second, 'README.md'), '# Second project only\n');
  await project(second);
  await send('Second project');
  const secondId = await selected();
  assert.equal((await snapshot(secondId)).repository, second);
  await preview('Second project only');
  await page.keyboard.press(shortcut('Alt+b'));
  await message().fill(sourceDraft);
  const destinations = await transfer();
  const globalNames = [reviewer.name, general.name, group.name];
  assert.deepEqual((await destinations.locator('.bot-quick-name').allTextContents()).sort(), [...globalNames].sort());
  await destinations.locator('button').filter({ hasText: '为该项目创建 Bot' }).click();
  await field('newDescription').fill('Second review');
  await act('create-bot').click();
  await page.waitForFunction(text => document.querySelector('#message').value.includes(text), sourceDraft);
  await page.locator('.bot-welcome').waitFor();
  const secondBot = (await all()).find(b => b.config.default_workspace === second);
  assert.ok(secondBot);
  assert.equal(secondBot.sessions.length, 1);
  assert.equal(secondBot.sessions[0].workspace, second);
  await send('Retain this review after deletion');
  const sessionId = secondBot.sessions[0].session_id;
  const lookup = () => page.evaluate(async id => (await window.desktop.listTasks({ include_archived: true })).tasks.find(item => item.id === id), sessionId);
  const saved = await lookup();
  assert.equal(saved.primary_workspace, second);
  await page.locator('#bot-back').click();
  await page.locator('.message.user').filter({ hasText: 'Second project' }).waitFor();
  assert.equal(await message().inputValue(), sourceDraft);
  await page.locator('#conversation-title').filter({ hasText: 'Second project' }).waitFor();
  await screenshot('second-project-restored');
  for (const id of [...privateIds, general.sessions[0].session_id, group.sessions[reviewer.id]]) {
    assert.equal(await row(id).count(), 0, 'foreign Bot session leaked into ordinary project rows');
  }
  assert.equal(await selected(), secondId);
  const secondTransfer = await transfer();
  assert.deepEqual((await secondTransfer.locator('.bot-quick-name').allTextContents()).sort(), [...globalNames, secondBot.name].sort());
  await page.keyboard.press('Escape');
  await openOrigin(origin);
  await page.locator('.message.user').filter({ hasText: ordinaryText }).waitFor();
  await botRow(secondBot.id).waitFor();
  await botRow(reviewer.id).waitFor();
  await row(secondId).click();
  await botRow(secondBot.id).waitFor();
  await botRow(reviewer.id).waitFor();
  assert.equal((await snapshot(secondId)).repository, second);
  record('J13 two actual project roots, distinct files, global destinations, project-scoped handoff and creation, return');
  const menu = async text => {
    await botRow(secondBot.id).click({ button: 'right' });
    await page.getByRole('menuitem', { name: text, exact: true }).click();
  };
  await menu('暂停');
  await page.locator('dialog.confirm-modal .button.primary').click();
  await act('resume-bot').waitFor();
  const getSecond = async () => (await query({ type: 'get', bot_ref: secondBot.id })).bot;
  assert.equal((await getSecond()).lifecycle, 'paused');
  await act('resume-bot').click();
  await act('pause-bot').waitFor();
  assert.equal((await getSecond()).lifecycle, 'active');
  await act('delete-bot').click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  await botRow(secondBot.id).waitFor({ state: 'hidden' });
  assert.ok(!(await all()).some(bot => bot.id === secondBot.id));
  const retained = await lookup();
  assert.equal(retained.id, sessionId);
  assert.equal(retained.primary_workspace, second);
  assert.equal(retained.title, saved.title);
  assert.equal(await readFile(path.join(second, 'README.md'), 'utf8'), '# Second project only\n');
  assert.equal(await readFile(path.join(workspace, 'README.md'), 'utf8'), original);
  record('J14 paused, resumed and deleted only an isolated Bot, both workspaces unchanged');
  await close();
  page = await launch();
  await openOrigin(origin);
  await botRow(reviewer.id).waitFor();
  const restored = (await query({ type: 'get', bot_ref: reviewer.id })).bot;
  assert.equal(restored.soul, reviewer.soul);
  assert.deepEqual(restored.sessions.map(s => s.session_id).sort(), [...privateIds, group.sessions[reviewer.id]].sort());
  assert.deepEqual(restored.config, reviewer.config);
  assert.equal((await query({ type: 'get', bot_ref: general.id })).bot.name, general.name);
  evidence.transfers = calls.filter(call => call.confirmed);
  record('J02/03 restart restored SOUL, configuration, history and default Bot');
  await botRow(reviewer.id).click();
  await page.locator('#bot-history').click();
  const archive = page.locator('[data-bot-act="archive-session"][data-session="' + privateIds[0] + '"]');
  await archive.click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  const archivedState = async () => {
    const index = await page.evaluate(() => window.desktop.listTasks({include_archived:true}));
    const session = index.tasks.find(t => t.id === privateIds[0]);
    assert.equal(session.primary_workspace, workspace);
    const current = (await query({ type: 'get', bot_ref: reviewer.id })).bot;
    return { archived: session.archived_at ?? null, host: current.sessions.find(s => s.session_id === session.id)?.archived };
  };
  await page.waitForFunction(async id => (await window.desktop.listTasks({include_archived:true})).tasks
    .some(t => t.id === id && (t.archived_at || t.archived)), privateIds[0]);
  evidence.archived = await archivedState();
  assert.equal(evidence.archived.host, true);
  await botRow(reviewer.id).click({ button: 'right' });
  await page.getByRole('menuitem', { name: '历史会话' }).click();
  await archive.filter({hasText: '取消归档'}).click();
  await page.waitForFunction(async id => (await window.desktop.listTasks()).tasks.some(t => t.id === id && !t.archived_at && !t.archived), privateIds[0]);
  await page.locator('.toast').filter({ hasText: '会话已恢复' }).waitFor();
  evidence.restored = await archivedState();
  assert.deepEqual(evidence.restored, {archived:null, host:false});
  record('History archived and restored a real private session by ID');
});

// While an approval is pending, the ordinary session status owns "waiting".
// The Bot breadcrumb only carries workspace and independent lifecycle facts.
let prompted = false;
await botJourney('bot-status', () => {
  if (prompted) return 'Decision received';
  prompted = true;
  return { tool: 'request_permissions', args: { action: 'Test consent without a network request', network: true } };
}, async ({ project, page, workspace, screenshot }) => {
  await project();
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem', { name: '新建 Bot', exact: true }).click();
  await page.locator('[data-bot-act=create-bot]').click();
  await page.locator('.bot-welcome').waitFor();
  await page.locator('#message').fill('Consent check');
  await page.locator('#send').click();
  await page.locator('.approval-card').waitFor();
  await screenshot('waiting');
  const title = await page.locator('#conversation-title').innerText();
  const status = await page.locator('#conversation-status').getAttribute('data-status');
  await page.locator('.approval-card [data-decision=deny]').click();
  await page.locator('.message.assistant').filter({ hasText: 'Decision received' }).waitFor();
  assert.equal(status, 'waiting_user');
  assert.equal(title, path.basename(workspace));
});
