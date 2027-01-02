// Isolated Electron acceptance for child follow-up input, switching and stop.
import { expandTurnProcess } from './tool-inspector.mjs';
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const temp = await mkdtemp(path.join(os.tmpdir(), 'child-followup-'));
const logPath = path.join(temp, 'bridge.log');
const shotDir = Reflect.get(globalThis.process, 'env')['CHILD_FOLLOWUP_SHOTS'] || process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temp, 'shots');
await mkdir(shotDir, { recursive: true });
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const wrapper = path.join(temp, 'bridge');
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'scripts/child-followup-peer.mjs'))} "$@"\n`, { mode: 0o700 });
let app, page;
const failures = [], errors = [];
const check = (condition, message) => { if (!condition) failures.push(message); };
const commands = async () => (await readFile(logPath, 'utf8')).split('\n').filter(Boolean).map(line => JSON.parse(line)).filter(entry => entry.command).map(entry => ({ ...entry.command, session_id: entry.session_id ?? entry.command.session_id }));
const wait = ms => page.waitForTimeout(ms);
const CHILD_B = 'Child B · 分析并验证子会话渲染复用的完整过程记录';

async function openSession(id) {
  if (!await page.locator(`.session-row[data-session-id="${id}"]`).count()) {
    await page.locator('.group-overflow').first().click();
  }
  await page.evaluate(id => document.querySelector(`.session-row[data-session-id="${id}"]`).click(), id);
  await page.waitForFunction(id => document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId === id, id);
  await page.waitForFunction(() => document.querySelector('#conversation-status').textContent !== '连接 Runtime…');
  await page.waitForFunction(() => !document.querySelector('#conversation')?.textContent?.includes('正在加载'));
}
async function openSummary() {
  if (!await page.locator('#summary-panel').isVisible()) await page.locator('#header-summary-toggle').click();
  await page.waitForFunction(() => {
    const panel = document.querySelector('#summary-panel');
    return panel && !panel.hidden && panel.childElementCount > 0;
  });
}
async function waitChildLoaded() {
  await page.waitForFunction(() => {
    const message = document.querySelector('#message');
    return message && !message.disabled;
  });
}
async function exposeChild(name) {
  const row = page.locator('#summary-panel .summary-item:not([aria-expanded])').filter({ hasText: name });
  if (await row.count()) return row.first();
  const aggregate = page.locator('#summary-panel .summary-item[aria-expanded="false"]').first();
  if (await aggregate.count()) await aggregate.click();
  return page.locator('#summary-panel .summary-item:not([aria-expanded])').filter({ hasText: name }).first();
}
async function openChild(name) {
  await openSummary();
  const row = await exposeChild(name);
  await row.waitFor();
  await row.click();
  await page.waitForFunction(expected => document.querySelector('#header-crumbs .agent-sibling-name')?.textContent === expected, name);
  await waitChildLoaded();
}
async function composerValue() { return page.locator('#message').inputValue(); }
async function typeDraft(text) {
  await page.locator('#message').fill(text);
  await page.evaluate(() => document.querySelector('#message').dispatchEvent(new Event('input', { bubbles: true })));
}
async function sendButtonDisabled() { return page.locator('#send').isDisabled(); }
async function conversationTexts() {
  return page.locator('#conversation .message .bubble, #conversation .message .markdown').allInnerTexts();
}
async function clickVisible(selector, message) {
  if (!await page.locator(selector).isVisible()) {
    failures.push(message);
    await page.locator(selector).evaluate(node => node.click());
    return;
  }
  await page.locator(selector).click();
}
async function screenshot(name) {
  await page.screenshot({ path: path.join(shotDir, name) });
}
async function toastText() {
  return page.locator('.toast').allInnerTexts().then(list => list.join('\n'));
}

async function runOrdinary() {
  await openSession('ordinary');
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('audit ordinary parent message'));
  await typeDraft('parent-draft');
  await openSummary();
  const entries = page.locator('#summary-panel .summary-item');
  await exposeChild('Child A');
  check(await entries.filter({ hasText: 'Child A' }).count() > 0, 'right summary must expose the Child A entry');
  check(await entries.filter({ hasText: 'Child B' }).count() > 0, 'right summary must expose sibling entries');
  check(await page.locator('#conversation .markdown pre code').count() > 0, 'parent transcript must show rendered Markdown code for screenshots');
  await expandTurnProcess(page);
  check(await page.locator('#conversation .tool-row, #conversation .execution-group').count() > 0, 'parent transcript must show tool records for screenshots');
  await screenshot('parent.png');

  // Entry is the concrete child in the right summary; the main chat switches
  // context and only the original header gains one path level.
  await openChild('Child A');
  check(await composerValue() === '', 'opening child drilldown must not expose the parent draft');
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('child-a initial task'));
  check(await page.locator('.agent-drilldown, .agent-crumbs, .agent-drilldown-head, .agent-drilldown-title, .agent-drilldown-facts, .agent-drilldown-history, .agent-drilldown-input-hint, .agent-history-entry').count() === 0,
    'child view must not add a second body breadcrumb, heading, fact table, history list or inner scroll surface');
  check(await page.locator('#header-crumbs .agent-crumb-back').count() === 1, 'original header must carry the parent crumb');
  check((await page.locator('#header-crumbs .agent-crumb-back').innerText()).includes('audit ordinary'), 'parent crumb must name the parent session');
  check(await page.locator('#header-crumbs .agent-sibling-button').count() === 1, 'original header must carry the child switcher');
  check((await page.locator('#header-crumbs .agent-sibling-name').innerText()) === 'Child A', 'child switcher must name the active child');
  check(await page.locator('#header-crumbs .agent-sibling-button').getAttribute('aria-haspopup') === 'menu', 'child switcher must expose a menu');
  check(await page.locator('#view-tabs').isHidden(), 'child context must not expose parent trajectory tabs');
  check(!(await page.locator('#conversation').innerText()).includes('audit ordinary parent message'), 'child page must not show parent messages');
  check(await page.locator('#conversation .message.user .bubble').filter({ hasText: 'child-a initial task' }).count() === 1, 'child history must use the main chat user bubble');
  check(await page.locator('#conversation .message.assistant .markdown h2').filter({ hasText: 'child-a initial answer' }).count() >= 1, 'child history must reuse main chat Markdown headings');
  check(await page.locator('#conversation .message.assistant .markdown pre code').count() > 0, 'child history must reuse main chat code blocks');
  check(await page.locator('#conversation .tool-row').count() > 0, 'child history must reuse main chat tool folding rows');
  check(await page.locator('#message').getAttribute('placeholder') === '描述任务，/ 调用指令', 'child composer must keep the normal input appearance');
  check(!(await page.locator('body').innerText()).includes('不会转发给父会话'), 'child page must not keep the persistent forwarding note');
  check((await page.locator('#composer-send-status').innerText()) === '', 'idle child composer must not show an extra status sentence');
  check(await page.locator('#header-summary-toggle').isVisible() && await page.locator('#header-right-toggle').isVisible(), 'child context must keep summary and right sidebar controls');
  await screenshot('child.png');

  // Child summary projects only real association facts, not parent controls.
  await openSummary();
  const summaryText = await page.locator('#summary-panel').innerText();
  check(!summaryText.includes('工作区') && await page.locator('#summary-panel .summary-section[data-section="environment"]').count() === 0, 'child summary must not project parent environment sections');
  check(await page.locator('#summary-panel .summary-section-link').count() === 0, 'child summary must not expose parent collaboration controls');
  check(summaryText.includes('Child A'), 'child summary must identify the active child');
  check(summaryText.includes('Child A 已完成') || summaryText.includes('Child A 任务'), 'child summary must only show real child facts');
  check(await page.locator('#summary-panel .summary-count').count() === 0, 'child summary agent section must not show a misleading count');

  // Rejection keeps the original draft (no success receipt).
  await typeDraft('reject-me');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(150);
  check(await composerValue() === 'reject-me', 'rejected child submit must preserve the draft');
  check(await sendButtonDisabled() === false, 'send must remain available after a rejection');

  // `!command` is direct user execution and must never be sent as a model turn.
  const beforeBang = (await commands()).filter(c => c.type === 'submit_child_message').length;
  await typeDraft('!echo child-shell');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(150);
  const afterBang = (await commands()).filter(c => c.type === 'submit_child_message');
  check(afterBang.length === beforeBang, 'child composer must not send !command to the model');
  check(await composerValue() === '!echo child-shell', 'rejected !command must keep the draft');

  // Sending waits for ChildInputAccepted; switching/returning cannot clear the
  // parent box, and the child draft clears only for the accepted child identity.
  await typeDraft('delay-accept');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(120);
  check(await composerValue() === 'delay-accept', 'child draft must remain until ChildInputAccepted arrives');
  check(await page.locator('#stop').isVisible(), 'running child follow-up must expose the stop control');
  check(await sendButtonDisabled(), 'running child follow-up must disable duplicate sends');
  await page.locator('#header-crumbs .agent-crumb-back').click();
  await page.waitForFunction(() => !document.querySelector('#header-crumbs .agent-sibling-button'));
  check(await composerValue() === 'parent-draft', 'returning from child must restore the parent draft');
  await wait(850);
  check(await composerValue() === 'parent-draft', 'late child acceptance must not clear the parent draft');
  check(!(await toastText()).includes('已接受'), 'child acceptance must not show a redundant success toast');
  await typeDraft('parent-draft-edited');
  await wait(100);
  check(await composerValue() === 'parent-draft-edited', 'parent draft remains independently editable');

  // Running stop cancels only the child activation, never the parent turn.
  await openChild('Child A');
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('child-a initial task'));
  check(await composerValue() === '', 'accepted child draft must clear in the stored child draft');
  await typeDraft('long-work');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(180);
  check(await page.locator('#stop').isVisible(), 'running child follow-up must show stop in drilldown');
  check(await sendButtonDisabled(), 'duplicate child send must be blocked while a follow-up runs');
  await clickVisible('#stop', 'child drilldown stop control must be visible');
  await wait(180);
  const all = await commands();
  check(all.some(c => c.type === 'cancel_child' && c.child_id === 'child-a' && c.session_id === 'ordinary'), 'child stop must submit cancel_child for the child');
  check(!all.some(c => c.type === 'interrupt_current_turn'), 'child stop must never interrupt the parent turn');
  check(!await page.locator('#stop').isVisible(), 'stop hides after child follow-up settles');
  await typeDraft('ok-after-stop');
  check(!await sendButtonDisabled(), 'child send must work after completion even while the parent stays running');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(420);
  check(await composerValue() === '', 'accepted follow-up clears the original child draft');
  check(!(await toastText()).includes('已接受'), 'accepted follow-up must not show an extra success toast');
  await openSummary();
  check((await page.locator('#summary-panel').innerText()).includes('summary ok-after-stop'), 'child summary reflects real child completion');
  const sent = (await commands()).filter(c => c.type === 'submit_child_message').map(c => c.content);
  check(sent.filter(content => content === 'delay-accept').length === 1, 'accepted delayed send must not be duplicated');
  check(sent.filter(content => content === 'ok-after-stop').length === 1, 'follow-up after completion must be sent once');

  // Keyboard operation: Enter opens the switcher, Escape returns focus.
  const switcher = page.locator('#header-crumbs .agent-sibling-button');
  await switcher.focus();
  await page.keyboard.press('Enter');
  await page.waitForSelector('.menu[role="menu"]');
  check(await page.locator('.menu[role="menu"] .menu-item').filter({ hasText: CHILD_B }).count() === 1, 'keyboard-opened sibling menu must list siblings');
  await screenshot('menu.png');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu[role="menu"]'));
  check(await page.evaluate(() => document.activeElement?.closest('.agent-sibling-button') !== null), 'closing the sibling menu returns keyboard focus to the switcher');

  // Late history deltas before the history answer must be merged and deduped.
  await switcher.click();
  await page.locator('.menu-item').filter({ hasText: 'Child B' }).click();
  await page.waitForFunction(name => document.querySelector('#header-crumbs .agent-sibling-name')?.textContent === name, CHILD_B);
  await waitChildLoaded();
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('late answer'));
  const texts = await conversationTexts();
  check(texts.filter(text => text.trim() === 'late question').length === 1, 'late child delta must survive history load once');
  check(texts.filter(text => text.trim() === 'late answer').length === 1, 'repeated child delta must not duplicate late answer');
  check(texts.some(text => text.trim() === 'initial task') && texts.some(text => text.trim() === 'initial answer'), 'durable child history must remain visible');
  const truncation = await page.locator('#header-crumbs .agent-sibling-name').evaluate(node => {
    const style = getComputedStyle(node);
    return { overflow: style.overflow, textOverflow: style.textOverflow, whiteSpace: style.whiteSpace };
  });
  check(truncation.overflow === 'hidden' && truncation.textOverflow === 'ellipsis' && truncation.whiteSpace === 'nowrap', 'long child names must be truncated in the header path');
  check(await page.locator('#header-crumbs .agent-sibling-button').getAttribute('title') === CHILD_B, 'long child name keeps its full value in the accessible title');
  check((await page.locator('#header-crumbs .agent-sibling-button').getAttribute('aria-label')).includes(CHILD_B), 'long child name keeps its full value in aria-label');
  await screenshot('switch.png');
  await page.locator('#header-crumbs .agent-crumb-back').click();
  await page.waitForFunction(() => !document.querySelector('#header-crumbs .agent-sibling-button'));
  check(await composerValue() === 'parent-draft-edited', 'returning to parent keeps its edited draft');

  // A duplicate acceptance with no pending submission from this window must
  // not clear a freshly typed unsent draft that happens to have the same text.
  await openChild('Child A');
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('child-a initial task'));
  await typeDraft('dupack-repeat-draft');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(320);
  check(await composerValue() === '', 'first acceptance clears the accepted child draft');
  check(!await page.locator('#stop').isVisible(), 'dupack follow-up settles before the duplicate ack');
  await typeDraft('dupack-repeat-draft');
  await wait(400);
  check(await composerValue() === 'dupack-repeat-draft', 'duplicate acceptance must not clear an unsent same-text draft');
  await page.locator('#message').fill('');
  await page.evaluate(() => document.querySelector('#message').dispatchEvent(new Event('input', { bubbles: true })));

  // Late child events without a session_id must not fall back to the current
  // session (that would start/stop the child or inject history into it).
  await typeDraft('noid-late-events');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(180);
  check(!await page.locator('#stop').isVisible(), 'late child_followup_started without session_id must not start the current child');
  check(await sendButtonDisabled() === false, 'late child_followup_started without session_id must not disable send');
  await openSummary();
  check(!(await page.locator('#summary-panel').innerText()).includes('no-session-summary'), 'late child_followup_finished without session_id must not update the current child');
  check(!(await conversationTexts()).includes('no-session-late-delta'), 'late child_history_appended without session_id must not append to the current child history');
  await page.locator('#message').fill('');
  await page.evaluate(() => document.querySelector('#message').dispatchEvent(new Event('input', { bubbles: true })));
  await page.locator('#header-crumbs .agent-crumb-back').click();
  await page.waitForFunction(() => !document.querySelector('#header-crumbs .agent-sibling-button'));
}

async function runBot() {
  // Open the Bot-owned session through the real Bot shortcut; the follow-up
  // interaction must share the exact same child drilldown path.
  await typeDraft('ordinary-parent-draft');
  const quick = page.locator('#bot-shortcuts .bot-quick').filter({ hasText: 'Alpha' }).first();
  await quick.waitFor();
  await quick.click();
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('bot-session parent message'));
  await page.waitForFunction(() => !document.querySelector('#conversation')?.textContent?.includes('正在加载'));
  await openChild('Bot Child');
  await page.waitForFunction(() => document.querySelector('#conversation')?.textContent?.includes('bot initial task'));
  check(await page.locator('#conversation .message.assistant .markdown pre code').count() > 0, 'Bot child history must reuse main chat Markdown rendering');
  check(!(await page.locator('#conversation').innerText()).includes('bot-session parent message'), 'Bot child page must not show parent messages');
  await screenshot('bot.png');
  await typeDraft('delay-bot-message');
  await clickVisible('#send', 'child drilldown send control must be visible');
  await wait(120);
  check(await composerValue() === 'delay-bot-message', 'Bot child draft must remain until ChildInputAccepted');
  await wait(650);
  check(await composerValue() === '', 'Bot child draft clears on matching ChildInputAccepted');
  check(!(await toastText()).includes('已接受'), 'Bot child acceptance must not show an extra success toast');
  const botSent = (await commands()).filter(c => c.type === 'submit_child_message' && c.session_id === 'bot-session');
  check(botSent.length === 1 && botSent[0].child_id === 'bot-child', 'Bot child follow-up must target the Bot session child');
  const botHistory = await conversationTexts();
  check(botHistory.includes('delay-bot-message') && botHistory.filter(text => text === 'delay-bot-message').length === 1, 'Bot child history shows the accepted message once');
  await page.locator('#header-crumbs .agent-crumb-back').click();
  await page.waitForFunction(() => !document.querySelector('#header-crumbs .agent-sibling-button'));
  check(await composerValue() === '', 'Bot parent composer must not receive the child draft');
}

try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temp, 'profile')}`],
    env: { ...process.env, ELECTRON_RUN_AS_NODE: undefined, LEVELER_BINARY: wrapper, LEVELER_HOME: temp, CHILD_FOLLOWUP_LOG: logPath },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('console', message => { if (message.type() === 'error') console.error('console:', message.text()); });
  page.on('response', response => { if (response.status() >= 400) console.error('http', response.status(), response.url()); });
  page.on('pageerror', error => { errors.push(error.message); console.error('pageerror:', error.message); });
  app.process().stderr?.on('data', data => process.stderr.write('electron: ' + data));
  await page.waitForSelector('.session-row', { timeout: 8000 }).catch(async error => {
    console.error('body:', (await page.locator('body').innerText().catch(() => '')).slice(0, 1000));
    throw error;
  });
  await runOrdinary();
  await runBot();
  assert.deepEqual(errors, []);
  assert.deepEqual(failures, []);
  console.log(`Child follow-up Electron acceptance passed. Screenshots: ${shotDir}`);
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0));
}
