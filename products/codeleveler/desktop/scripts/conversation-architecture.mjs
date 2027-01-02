// Real Electron renderer + synthetic JSONL runtime peer.
//
// This is the conversation information-architecture acceptance: narration,
// collapsed execution groups, a failure that stays visible while folded, an
// approval that never hides inside a fold, confirmed Diff ownership in the
// Workbench, the turn receipt, running feedback, and durable-history resume.
// The peer is a fixture; no provider, Runtime execution or tool result is
// claimed by this script.
import { expandTurnProcess, inspectTool } from './tool-inspector.mjs';
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, chmod } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-architecture-'));
const wrapper = path.join(temporary, 'bridge');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/conversation-architecture.cjs'))}\n`);
await chmod(wrapper, 0o700);

let application;
let page;
const errors = [];
const evidence = { scope: 'test-only synthetic JSONL bridge; real Electron renderer', passed: false };

async function shot(name) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.screenshot({ path: path.join(output, `${name}.png`) });
}
async function send(text) {
  // Header metadata can already say "idle" while attachment/history work still
  // owns the action lock. Wait for the actual composer admission state.
  await page.waitForFunction(() => !document.querySelector('#attachment-add').disabled);
  await page.locator('#message').fill(text);
  await page.waitForFunction(() => !document.querySelector('#send').disabled);
  await page.locator('#message').press('Enter');
}
async function settled() {
  await page.waitForFunction(() => ['已回答', '已完成'].includes(document.querySelector('#conversation-status')?.textContent), null, { timeout: 30000 });
}
function conversationShape() {
  return page.evaluate(() => [...document.querySelector('#conversation').children].map(node => {
    if (node.classList.contains('message') && node.classList.contains('user')) return 'user';
    if (node.classList.contains('message') && node.classList.contains('narration')) return 'narration';
    if (node.classList.contains('message') && node.classList.contains('final')) return 'final';
    if (node.classList.contains('turn-process')) return 'process';
    if (node.classList.contains('execution-group')) return `execution:${node.dataset.variant ?? [...node.classList].find(name => name.startsWith('execution-'))?.slice('execution-'.length)}`;
    if (node.classList.contains('tool-row')) return 'tool';
    if (node.classList.contains('turn-receipt')) return 'receipt';
    if (node.classList.contains('turn-error-row')) return 'error';
    return node.className;
  }));
}

try {
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_BINARY: wrapper },
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.stack ?? error.message));
  await application.evaluate(async ({ clipboard, ClipboardItem, BrowserWindow }) => {
    const saved = [];
    for (const item of await clipboard.read()) {
      const parts = Object.create(null);
      for (const type of item.types) parts[type] = await item.getType(type);
      saved.push(new ClipboardItem(parts));
    }
    globalThis.savedClipboard = saved;
    BrowserWindow.getAllWindows()[0].setSize(1240, 900);
  });
  await page.waitForFunction(() => document.querySelector('.session-row[data-session-id="architecture"]'));
  await page.locator('.session-row[data-session-id="architecture"]').click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent === '就绪');

  // ── 1. Pure chat: no execution group, no fabricate. ─────────────────────
  await send('纯聊天');
  await settled();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant.final')].some(node => node.textContent.includes('这是纯聊天回答')));
  let shape = await conversationShape();
  evidence.pureChatShape = shape;
  assert.deepEqual(shape, ['user', 'final', 'receipt']);
  assert.equal(await page.locator('.execution-group').count(), 0, 'a pure chat grew an execution card');
  const firstReceipt = page.locator('.turn-receipt').first();
  assert.equal(await firstReceipt.getAttribute('data-status'), 'answered');
  assert.match(await firstReceipt.innerText(), /回答结束/);
  assert.equal(await firstReceipt.locator('.turn-receipt-stats').count(), 0);
  assert.doesNotMatch(await page.locator('#conversation').innerText(), /后台工作已记录/);
  await page.getByRole('tab', { name: '轨迹' }).click();
  const firstTraceTerminal = page.locator('#trajectory-root .trajectory-row[data-kind="terminal"]');
  assert.match(await firstTraceTerminal.innerText(), /回答结束/);
  assert.match(await firstTraceTerminal.innerText(), /1 轮/);
  const traceNotice = page.locator('#trajectory-root .trajectory-row[data-kind="context"]').filter({ hasText: '后台工作已记录' });
  assert.equal(await traceNotice.count(), 1);
  await shot('architecture-trajectory');
  await page.getByRole('tab', { name: '消息视图' }).click();

  // ── 2. Narration, exploration, commands, failure and a real edit. ───────
  await send('调查配置和测试');
  await settled();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant.final')].some(node => node.textContent.includes('已定位问题')));
  const processes = page.locator('#conversation button.turn-process-toggle');
  await expandTurnProcess(page);
  shape = await conversationShape();
  evidence.investigationShape = shape;
  assert.deepEqual(shape, [
    'user', 'final', 'receipt',
    'user', 'process', 'narration', 'execution:tools', 'narration', 'execution:edit', 'final', 'receipt',
  ]);
  // One contiguous run can include a failed operation. Do not claim that
  // every action took effect or repeat failure counters beside the icon.
  const commands = page.locator('.execution-group.execution-tools').last();
  const edit = page.locator('.execution-group.execution-edit').last();
  assert.equal(await commands.evaluate(node => node.open), false, 'the process group is not collapsed');
  assert.equal(await edit.evaluate(node => node.open), false, 'the edit group is not collapsed');
  const commandSummary = await commands.locator('.execution-summary').innerText();
  assert.match(commandSummary, /共 5 项操作/);
  assert.equal(await commands.getAttribute('data-status'), 'failed');
  assert.deepEqual(commandSummary.match(/\d+ 项失败/g), ['1 项失败']);
  assert.match(await commands.locator('.execution-summary').getAttribute('aria-label'), /1 项失败/);
  assert.doesNotMatch(commandSummary, /test mapping::recommended \.\.\. FAILED/, 'raw diagnostics belong in the expanded details');
  assert.equal(await commands.locator('.execution-label').evaluate(node => getComputedStyle(node).color === getComputedStyle(node.closest('summary')).color), true, 'one failed tool must not color the entire activity label');
  assert.match(await edit.locator('.execution-label').innerText(), /修改 3 个文件 · \+4 \/ -4/);
  assert.equal(await edit.locator('.execution-hint').innerText(), '查看变更');
  assert.equal(await page.locator('.message.user').count(), 2);
  assert.equal(await page.locator('.turn-receipt').count(), 2);
  assert.equal(await page.locator('.answer-file').count(), 0, 'a duplicate answer file card exists');
  assert.equal(await page.locator('.confirmed-diff').count(), 0, 'a full Diff is painted in the conversation');
  await shot('architecture-collapsed');

  // Opening a group reveals real rows; it must stay open across later updates
  // and must not move the reader's scroll position.
  await commands.scrollIntoViewIfNeeded();
  const scrollBeforeExpand = await page.evaluate(() => document.querySelector('#conversation-scroll').scrollTop);
  await commands.locator('.execution-summary').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.execution-group.execution-tools')].at(-1)?.open);
  const scrollAfterExpand = await page.evaluate(() => document.querySelector('#conversation-scroll').scrollTop);
  assert.ok(Math.abs(scrollAfterExpand - scrollBeforeExpand) <= 2, `expanding moved the reader from ${scrollBeforeExpand} to ${scrollAfterExpand}`);
  await page.waitForFunction(() => document.querySelector('.execution-group.execution-tools .tool-row[data-tool-id="c2"]'));
  assert.equal(await commands.locator('.execution-glyph').evaluate(node => getComputedStyle(node).opacity), '1',
    'expanding a failed group hides its alert icon');
  const expandedCommands = await page.evaluate(() => {
    const groups = [...document.querySelectorAll('.execution-group.execution-tools')];
    const group = groups.at(-1);
    return {
      rows: [...group.querySelectorAll('.tool-row')].map(row => ({ id: row.dataset.toolId, status: row.dataset.status, text: row.querySelector('.tool-summary').innerText })),
      collapsedRowsBefore: groups.slice(0, -1).reduce((sum, item) => sum + item.querySelectorAll('.tool-row').length, 0),
    };
  });
  evidence.expandedCommands = expandedCommands;
  assert.deepEqual(expandedCommands.rows.map(row => row.id), ['r1', 'r2', 's1', 'c1', 'c2']);
  const commandRows = expandedCommands.rows.filter(row => row.id.startsWith('c'));
  assert.equal(commandRows[0].status, 'ok');
  assert.equal(commandRows[1].status, 'failed');
  assert.match(commandRows[1].text, /cargo test -p demo/);
  assert.match(commandRows[1].text, /退出码 1/);
  assert.equal(expandedCommands.collapsedRowsBefore, 0, 'a collapsed group painted its child rows');
  await page.locator('.tool-row[data-tool-id="c2"] .tool-summary').click();
  const inspectRow = (id, read) => inspectTool(page, page.locator(`.tool-row[data-tool-id="${id}"]`), read);
  assert.match(await inspectRow('c2', dialog => dialog.locator('.tool-terminal-output').innerText()),
    /test mapping::recommended \.\.\. FAILED/, 'the inspector must retain the real failure');
  await page.locator('.tool-row[data-tool-id="c1"] .tool-summary').click();
  await inspectRow('c1', dialog => dialog.getByRole('button', { name: '复制命令输出' }).click());
  await page.waitForTimeout(150);
  assert.equal(await application.evaluate(({ clipboard }) => clipboard.readText()), '## main');
  await shot('architecture-expanded-command');

  // ── 3. Approval: one decision entry, visible while the tool waits. ──────
  await send('审批写入');
  await page.waitForFunction(() => document.querySelector('#takeover')?.children.length === 1);
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent === '等待你处理');
  await page.waitForFunction(() => document.querySelectorAll('.message.user').length === 3
    && document.querySelector('.tool-row[data-tool-id="w1"] .tool-summary')?.textContent.includes('等待审批'));
  const approval = await page.evaluate(() => {
    const writing = document.querySelector('.tool-row[data-tool-id="w1"]');
    return {
      decisionCards: document.querySelectorAll('#takeover .approval-card').length,
      inTranscript: document.querySelectorAll('#conversation .approval-card').length,
      rowStatus: writing?.dataset.status ?? null,
      rowText: writing?.querySelector('.tool-summary')?.innerText ?? null,
      commandGroupStillOpen: [...document.querySelectorAll('.execution-group.execution-tools')].at(-1)?.open ?? null,
    };
  });
  evidence.approval = approval;
  assert.equal(approval.decisionCards, 1, 'the approval has no single decision entry');
  assert.equal(approval.inTranscript, 0, 'the approval is duplicated into the transcript');
  assert.match(approval.rowText ?? '', /等待审批/, 'the waiting tool is invisible');
  assert.equal(approval.rowStatus, 'waiting');
  assert.equal(await page.locator('.tool-row[data-tool-id="w1"] .tool-label').evaluate(node => getComputedStyle(node).animationName), 'none');
  assert.equal(approval.commandGroupStillOpen, true, 'a later event closed the group the reader opened');
  await shot('architecture-approval');

  await page.getByRole('button', { name: '拒绝', exact: true }).click();
  await settled();
  await page.waitForFunction(() => document.querySelector('#takeover')?.children.length === 0);
  await expandTurnProcess(page, processes.nth(1));
  assert.equal(await page.locator('.tool-row[data-tool-id="w1"]').getAttribute('data-status'), 'failed');
  assert.match(await page.locator('.tool-row[data-tool-id="w1"] .tool-summary').innerText(), /失败/);
  await page.locator('.tool-row[data-tool-id="w1"] .tool-summary').click();
  await page.locator('.tool-row[data-tool-id="w1"] .tool-details').waitFor();
  assert.match(await inspectRow('w1', dialog => dialog.innerText()), /denied by user/);
  assert.equal(await page.getByRole('button', { name: '拒绝', exact: true }).count(), 0);
  assert.equal(await page.locator('.execution-group.execution-tools').last().evaluate(node => node.open), true, 'the reader-opened group closed after approval resolution');

  // ── 4. A running turn keeps live feedback while its group stays folded. ─
  await send('运行中');
  await page.waitForFunction(() => document.querySelector('.tool-row[data-tool-id="run-1"]'));
  const running = await page.evaluate(() => ({
    rowStatus: document.querySelector('.tool-row[data-tool-id="run-1"]')?.dataset.status,
    rowText: document.querySelector('.tool-row[data-tool-id="run-1"] .tool-summary')?.innerText ?? null,
    running: document.querySelector('.running-row .running-text')?.textContent ?? null,
    rowOpen: document.querySelector('.tool-row[data-tool-id="run-1"]')?.open ?? null,
  }));
  evidence.running = running;
  assert.equal(running.rowStatus, 'running');
  assert.match(running.rowText ?? '', /正在执行/);
  assert.match(running.rowText ?? '', /sleep 2/);
  assert.match(running.rowText ?? '', /\d+s/, 'the live tool does not show its elapsed time');
  assert.equal(running.running, null, 'the running line repeats the active tool');
  assert.equal(running.rowOpen, false, 'a running single command auto-opened its details');
  await shot('architecture-running');
  await page.getByRole('tab', { name: '轨迹' }).click();
  const commandProgress = page.locator('#trajectory-root .trajectory-row[data-kind="progress"]').filter({ hasText: '命令进度' });
  assert.match(await commandProgress.innerText(), /sleep 2/);
  await page.getByRole('tab', { name: '消息视图' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant.final')].some(node => node.textContent.includes('命令执行完成')), null, { timeout: 30000 });
  await settled();
  await page.waitForFunction(() => !document.querySelector('.running-row'));
  assert.equal(await page.locator('.turn-receipt').last().getAttribute('data-status'), 'answered');

  // ── 5. Confirmed Diff → Workbench; workspace Diff is a different source. ─
  await edit.locator('.execution-toggle').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.execution-group.execution-edit')].at(-1)?.open);
  await page.waitForFunction(() => document.querySelectorAll('.execution-group.execution-edit .execution-file-row').length === 3);
  assert.equal(await edit.locator('.execution-glyph').evaluate(node => getComputedStyle(node).opacity), '1');
  assert.equal(await edit.locator('.execution-toggle').getAttribute('aria-expanded'), 'true');
  const fileRows = await page.evaluate(() => [...document.querySelectorAll('.execution-group.execution-edit .execution-file-row')].map(node => node.innerText));
  evidence.fileRows = fileRows;
  assert.equal(fileRows.length, 3, `the edit summary lists ${fileRows.length} files`);
  await page.locator('.execution-group.execution-edit .execution-file-row').filter({ hasText: 'src/b.ts' }).last().click();
  await page.waitForFunction(() => document.body.classList.contains('rightbar-open'));
  await page.waitForFunction(() => document.querySelector('.review-scope')?.textContent.includes('已确认'));
  const confirmedView = await page.evaluate(() => ({
    scope: document.querySelector('.review-scope')?.textContent ?? '',
    file: document.querySelector('.review-path')?.textContent ?? '',
    counts: document.querySelector('.review-counts')?.textContent ?? '',
    lines: [...document.querySelectorAll('.review-body .review-line')].map(node => node.innerText),
    source: document.querySelector('.review-file')?.title ?? null,
  }));
  evidence.confirmedView = { ...confirmedView, lines: confirmedView.lines.length };
  assert.match(confirmedView.scope, /工具已确认的历史补丁/);
  assert.equal(confirmedView.file, 'src/b.ts');
  assert.match(confirmedView.counts, /\+2/);
  assert.ok(confirmedView.lines.some(line => line.includes('new-b1')), 'the selected file is not located in the diff');
  assert.ok(confirmedView.lines.some(line => line.includes('old-b2')));
  // The confirmed viewer keeps every file, and every line, without a cap.
  await page.locator('.review-file').click();
  await page.waitForFunction(() => document.querySelectorAll('.menu .menu-item').length >= 3);
  assert.equal(await page.locator('.menu .menu-item').count(), 3);
  await page.keyboard.press('Escape');
  await page.locator('.pane-chrome button[aria-label="收起右侧边栏"]').first().click();
  await page.waitForFunction(() => !document.body.classList.contains('rightbar-open'));

  // `/diff` opens the same viewer with the WORKSPACE source.
  await page.locator('#message').fill('/diff');
  await page.locator('#message').press('Enter');
  await page.waitForFunction(() => document.querySelector('.review-scope')?.textContent.includes('当前工作区'));
  await page.waitForFunction(() => document.querySelector('.review-path')?.textContent === 'src/workspace-only.ts');
  const workspaceView = await page.evaluate(() => ({
    scope: document.querySelector('.review-scope')?.textContent ?? '',
    file: document.querySelector('.review-path')?.textContent ?? '',
    lines: document.querySelectorAll('.review-body .review-line').length,
  }));
  evidence.workspaceView = workspaceView;
  assert.match(workspaceView.scope, /当前工作区 Git 变更/);
  assert.equal(workspaceView.file, 'src/workspace-only.ts');
  assert.ok(workspaceView.lines >= 3);
  // Copy the complete patch from the viewer.
  await page.locator('.review-tools button[aria-label="复制完整 diff"]').click();
  await page.waitForTimeout(150);
  const copiedDiff = await application.evaluate(({ clipboard }) => clipboard.readText());
  assert.match(copiedDiff, /\+workspace/, 'the copied Diff is not the selected patch');
  await shot('architecture-workspace-diff');
  await page.locator('.pane-chrome button[aria-label="收起右侧边栏"]').first().click();

  // Only the final answer carries message actions (reference AssistantNodeView
  // renders none for interim narration); copying it must be undecorated.
  const finals = await page.locator('.message.assistant.final .markdown').allInnerTexts();
  await page.locator('.message.assistant.final').last().locator('.message-copy').first().click();
  await page.waitForTimeout(150);
  assert.equal(await application.evaluate(({ clipboard }) => clipboard.readText()), finals.at(-1));

  // ── 6. Desktop widths. ──────────────────────────────────────────────────
  await page.waitForFunction(() => !document.querySelector('.toast'));
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(960, 600));
  await page.waitForFunction(() => innerWidth === 960 && innerHeight === 600);
  if (await page.evaluate(() => document.body.classList.contains('sidebar-open'))) await page.locator('#sidebar-toggle').click();
  await page.waitForFunction(() => !document.body.classList.contains('sidebar-open'));
  await page.waitForFunction(() => document.querySelector('#sidebar').getBoundingClientRect().right <= 0);
  evidence.narrowLayout = await page.evaluate(() => ({
    body: document.body.className,
    sidebarTransform: getComputedStyle(document.querySelector('#sidebar')).transform,
    sidebarWidth: getComputedStyle(document.querySelector('#sidebar')).width,
    mainLeft: document.querySelector('#main').getBoundingClientRect().left,
  }));
  await page.evaluate(() => { const scroller = document.querySelector('#conversation-scroll'); scroller.scrollTop = scroller.scrollHeight; });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, '960×600 overflows horizontally');
  await shot('architecture-960x600');
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(700, 900));
  await page.waitForFunction(() => innerWidth === 700);
  await page.evaluate(() => { const scroller = document.querySelector('#conversation-scroll'); scroller.scrollTop = scroller.scrollHeight; });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, 'the narrow window overflows horizontally');
  await shot('architecture-narrow');
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1240, 900));
  await page.waitForFunction(() => innerWidth === 1240);

  // ── 7. Durable-history resume: whole order, no duplicates. ──────────────
  const beforeReload = await conversationShape();
  const beforeCounts = await page.evaluate(() => ({
    users: document.querySelectorAll('.message.user').length,
    groups: document.querySelectorAll('.execution-group').length,
    edits: document.querySelectorAll('.execution-group.execution-edit').length,
    receipts: document.querySelectorAll('.turn-receipt').length,
    finals: document.querySelectorAll('.message.assistant.final').length,
    rows: document.querySelectorAll('.tool-row').length,
  }));
  await page.reload();
  await page.waitForFunction(() => document.querySelector('.session-row[data-session-id="architecture"]'));
  await page.locator('.session-row[data-session-id="architecture"]').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant.final')].some(node => node.textContent.includes('命令执行完成')));
  await page.waitForFunction(() => document.querySelectorAll('.turn-receipt').length >= 4);
  // Match the two turns the reader had expanded before reloading.
  await expandTurnProcess(page, processes.nth(0));
  await expandTurnProcess(page, processes.nth(1));
  const afterReload = await conversationShape();
  const afterCounts = await page.evaluate(() => ({
    users: document.querySelectorAll('.message.user').length,
    groups: document.querySelectorAll('.execution-group').length,
    edits: document.querySelectorAll('.execution-group.execution-edit').length,
    receipts: document.querySelectorAll('.turn-receipt').length,
    finals: document.querySelectorAll('.message.assistant.final').length,
    rows: document.querySelectorAll('.tool-row').length,
  }));
  const { rows: beforeRows, ...beforeStable } = beforeCounts;
  const { rows: afterRows, ...afterStable } = afterCounts;
  evidence.resume = { beforeCounts, afterCounts, sameShape: JSON.stringify(beforeReload) === JSON.stringify(afterReload) };
  assert.deepEqual(afterStable, beforeStable, 'resume duplicated or dropped conversation items');
  assert.ok(afterRows <= beforeRows, `resume painted more collapsed rows (${afterRows} > ${beforeRows})`);
  assert.deepEqual(afterReload, beforeReload, 'resume changed the event order');
  assert.equal(await page.locator('.message.assistant.narration').count(), 2, 'narration was duplicated on replay');
  await shot('architecture-resume');

  // Readable prose and a structured refusal: the full diagnostic is reversible.
  await send('排版验收');
  await page.getByText('这是排版验收样例', { exact: false }).waitFor();
  await settled();
  await expandTurnProcess(page, processes.nth(3));
  const refusal = page.locator('.tool-row[data-tool-id="layout-refusal"]');
  assert.match(await refusal.locator('.tool-summary').getAttribute('aria-label'), /失败.*验收证据不成立/);
  assert.doesNotMatch(await refusal.locator('.tool-summary').innerText(), /goal_refused|verification_refused/);
  const typography = await page.evaluate(() => {
    const prose = getComputedStyle(document.querySelector('.message.narration:last-of-type .markdown') ?? [...document.querySelectorAll('.message.narration .markdown')].at(-1));
    const answer = getComputedStyle([...document.querySelectorAll('.message.assistant.final .markdown')].at(-1));
    return { prose: { font: prose.fontSize, line: prose.lineHeight, color: prose.color }, answer: { font: answer.fontSize, line: answer.lineHeight, color: answer.color } };
  });
  assert.equal(typography.prose.font, typography.answer.font);
  assert.equal(typography.prose.line, typography.answer.line);
  assert.notEqual(typography.prose.color, typography.answer.color, 'interim narration must remain distinct from the final answer');
  evidence.typography = typography;
  await page.locator('.message.assistant.final').last().scrollIntoViewIfNeeded();
  await shot('typography-light');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await shot('typography-dark');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(700, 900));
  await page.waitForFunction(() => innerWidth === 700);
  await page.waitForFunction(() => document.querySelector('#sidebar').getBoundingClientRect().right <= 0);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, 'prose or table caused narrow-window overflow');
  await shot('typography-narrow');
  await checkToolDisclosure(page, refusal);

  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(520, 900));
  await page.waitForFunction(() => innerWidth === 520);
  await send('混合进度');
  const mixed = page.locator('.execution-group[data-group-id="missing"]');
  const summary = mixed.locator('.execution-summary');
  await summary.waitFor();
  const status = await summary.getAttribute('aria-label');
  assert.deepEqual((await summary.innerText()).match(/\d+ 项(?:失败|已取消)/g), ['1 项失败', '1 项已取消']);
  for (const outcome of ['运行中', '1 项失败', '1 项已停止', '1 项结果未知']) {
    assert.ok(status.includes(outcome), `missing ${outcome} in ${status}`);
  }
  assert.equal(await summary.evaluate(node => node.scrollWidth <= node.clientWidth), true, 'mixed status clips the disclosure arrow');
  assert.equal(await summary.evaluate(node => {
    const center = selector => {
      const rect = node.querySelector(selector).getBoundingClientRect();
      return rect.top + rect.height / 2;
    };
    return ['.execution-label', '.execution-duration', '.execution-chevron-wrap'].every(selector =>
      Math.abs(center(selector) - center('.execution-glyph')) < 1);
  }), true, 'a long tool name pushed the clock or arrow off the activity line');
  await mixed.scrollIntoViewIfNeeded();
  await shot('architecture-mixed-collapsed');
  await summary.press('Enter');
  const missing = mixed.locator('.tool-row[data-tool-id="missing"]');
  await missing.waitFor();
  assert.equal(await missing.evaluate(node => node.querySelector('.tool-state').getBoundingClientRect().top
    - node.querySelector('.tool-label').getBoundingClientRect().top), 0, 'the failure reason must stay on the same line');
  await mixed.scrollIntoViewIfNeeded();
  await shot('architecture-mixed-progress');

  assert.deepEqual(errors, []);
  evidence.passed = true;
  await writeFile(path.join(output, 'conversation-architecture-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.error = error.message;
  if (page && !page.isClosed()) {
    evidence.observed = await page.evaluate(() => ({
      shape: [...document.querySelector('#conversation').children].map(node => node.className),
      text: document.querySelector('#conversation')?.innerText.slice(0, 1200),
      status: document.querySelector('#conversation-status')?.textContent,
    })).catch(observationError => ({ observationError: observationError.message }));
    await page.screenshot({ path: path.join(output, 'architecture-failure.png') }).catch(() => {});
  }
  await writeFile(path.join(output, 'conversation-architecture-evidence.json'), JSON.stringify({ ...evidence, page_errors: errors }, null, 2) + '\n');
  throw error;
} finally {
  if (application) await application.evaluate(async ({ app, clipboard }) => {
    try {
      if (globalThis.savedClipboard?.length) await clipboard.write(globalThis.savedClipboard);
      else if (globalThis.savedClipboard) clipboard.clear();
    } finally { app.exit(0); }
  }).catch(() => {});
}

async function checkToolDisclosure(page, row) {
  const summary = row.locator('summary.tool-summary'), details = row.locator('.tool-details');
  const inspect = details.locator('.tool-inspect'), dialog = page.locator('dialog.tool-inspector');
  const width = () => page.evaluate(() => [document.documentElement.clientWidth, document.documentElement.scrollWidth, document.querySelector('#conversation').getBoundingClientRect().width]);
  const sameWidth = async (stage, base) => assert.ok((await width()).every((v, i) => Math.abs(v - base[i]) <= 0.5), `page width shifts at ${stage}`);
  const clean = (s) => !s.includes('layout-refusal') && !s.includes('[progress]');
  const state = async (open) => {
    await row.evaluate(el => new Promise(resolve => requestAnimationFrame(() => resolve(el.open))));
    assert.deepEqual([await summary.getAttribute('aria-expanded'), await row.evaluate((el) => el.open)], [String(open), open]);
  };
  const base = await width();
  assert.ok(await row.isVisible());
  await state(false);
  assert.ok(!(await details.isVisible()) && clean(await summary.innerText()), 'collapsed state');
  const [ib, lb, sb, cb] = await Promise.all([summary.locator('.tool-status > svg').boundingBox(), summary.locator('.tool-label').boundingBox(), summary.boundingBox(), summary.locator('.tool-chevron').boundingBox()]);
  assert.ok(ib && lb && sb && cb && Math.abs(ib.y + ib.height / 2 - lb.y - lb.height / 2) <= 1, 'icon/body offset <=1px');
  assert.ok(sb.height <= 30 && lb.height <= 30, 'single-line summary <=30px');
  assert.ok(cb.width > 0 && cb.height > 0 && cb.x >= sb.x - 1 && cb.x + cb.width <= sb.x + sb.width + 1 && cb.y >= sb.y - 1 && cb.y + cb.height <= sb.y + sb.height + 1, 'chevron clipped');
  assert.ok(await summary.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), 'summary overflow');
  await summary.focus();
  await summary.press('Enter'); await state(true);
  await summary.press('Space'); await state(false);
  await summary.press('Space'); await state(true);
  await details.waitFor({ state: 'visible' }); await sameWidth('expand', base);
  assert.ok(clean(await summary.innerText()), 'expanded summary');
  const original = await details.innerText();
  assert.ok(clean(original) && !original.includes('UxDummyPass99'), 'details leaked id, progress or password');
  await inspect.click(); await dialog.waitFor({ state: 'visible' }); await sameWidth('inspector open', base);
  assert.ok(await dialog.evaluate((el) => !el.closest('details.tool-row')), 'independent dialog');
  const diag = await dialog.innerText(), count = (s, v) => s.split(v).length - 1;
  assert.ok(!diag.includes('UxDummyPass99') && diag.includes('layout-refusal') && diag.includes('[progress] building project...'), 'diag privacy/id/progress');
  assert.deepEqual([count(diag, '[goal_refused:verification_refused]'), count(diag, '[progress] Same failure again')], [1, 1], 'one error record');
  assert.ok(await dialog.evaluate((el) => [...el.querySelectorAll('*')].some((n) => {
    try { const t = n.textContent.trim(); return /^[\[{]/.test(t) && !!JSON.parse(t); } catch { return false; }
  })), 'parameter JSON');
  assert.ok((await dialog.getByRole('button', { name: /copy|复制/i }).count()) >= 2, 'copy buttons present');
  await page.keyboard.press('Escape'); await dialog.waitFor({ state: 'hidden' });
  assert.ok(await inspect.evaluate((el) => document.activeElement === el) && await details.isVisible() && (await details.innerText()) === original, 'Esc focus/output');
  await sameWidth('inspector close', base);
  await summary.focus(); await summary.press('Enter'); await state(false);
  assert.ok(!(await details.isVisible()), 'collapsed at end'); await sameWidth('collapse', base);
}
