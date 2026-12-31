// Scripted transport only. Execution, approval, evidence and UI all use production code.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { readFile } from 'node:fs/promises';
import path from 'node:path';

export async function saveRuleAndCapture(page, action, name) {
  await action('create-rule').click();
  let outcome;
  try {
    outcome = await page.waitForFunction(name => {
      const visible = node => !!node && node.getClientRects().length > 0 && getComputedStyle(node).visibility !== 'hidden';
      const error = document.querySelector('.bot-modal [data-bot-error], .toast[data-tone="error"]');
      if (visible(error)) return { ok: false, error: error.innerText };
      const detail = document.querySelector('.bot-detail-head h3');
      if (detail?.textContent.includes(name) && !document.querySelector('.bot-modal')) return { ok: true };
      return false;
    }, name, { timeout: 15000 }).then(handle => handle.jsonValue());
  } catch (error) {
    const surfaces = await page.locator('.bot-modal [data-bot-error], .bot-modal [role="alert"], .toast[data-tone="error"], .bot-modal').allInnerTexts().catch(() => []);
    assert.fail(`Automation "${name}" was not saved: ${surfaces.map(text => text.trim()).filter(Boolean).join(' | ') || error.message}`);
  }
  assert.equal(outcome.ok, true, `Automation "${name}" was not saved: ${outcome.error}`);
}

export function createWorkProbe(evidence, scenario) {
  let phase = 'setup';
  let task;
  const steps = [];
  const backgroundResponse = Promise.withResolvers();
  evidence.scriptedLoopback = steps;
  const file = 'direct-report.md';
  const content = 'Desktop delivery fixture\n';

  const source = n => `import assert from 'node:assert/strict';\nexport const double = n => n * 2;\nassert.equal(double(${n}), ${2*n});\n`;
  const filename = n => `isolated-double-${n}.test.mjs`;

  async function respond(req, res) {
    let text = '';
    for await (const chunk of req) text += chunk;
    const body = JSON.parse(text);
    if (scenario === 'runs' && body.stream) {
      if (phase === 'background') {
        steps.push({ phase: 'background', tool: 'text after client quit' });
        backgroundResponse.resolve(() => {
          assert.ok(!res.destroyed);
          const frame = { choices: [{ index: 0, delta: { content: 'Background report ready.' }, finish_reason: 'stop' }] };
          res.writeHead(200, { 'content-type': 'text/event-stream' });
          res.end(`data: ${JSON.stringify(frame)}\n\ndata: [DONE]\n\n`);
        });
        return;
      }
      // Hold a real HTTP request until the runtime cancels it.
      steps.push({ phase: 'run', tool: 'held response' });
      res.on('close', () => { evidence.closedStreams = (evidence.closedStreams || 0) + 1; });
      return;
    }
    if (!body.tools?.length || !body.stream) {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    if (steps.length >= 28 || phase === 'setup') {
      res.writeHead(403).end();
      return;
    }
    const background = phase !== 'direct' && body.tools.some(t => t.function?.name === 'task_manage');
    const index = steps.filter(step => step.phase === phase).length;
    let tool;
    if (phase.startsWith('code-') && !background) {
      const n = Number(phase.slice(5));
      if (!index) evidence.workerTools = body.tools.map(tool => tool.function?.name);
      if (index === 0) tool = ['write', { path: filename(n), content: source(n) }];
      if (index === 1) tool = ['command', { command: 'node --test ' + filename(n), reason: 'Verify the implementation' }];
      if (index === 2) tool = ['update_goal', {
        status: 'complete', summary: 'Implemented double and added a test.',
        verification: { status: 'passed', citations: [{ call_id: body.messages.filter(m => m.role === 'tool').at(-1).tool_call_id }] },
      }];
    }
    if (phase === 'direct') {
      if (index === 0) tool = ['write', { path: file, content }];
      if (index === 1) tool = ['task_manage', { action: 'complete', task_id: task.id, expected_version: task.version, evidence: [{ kind: 'workspace_file', path: file }] }];
    }
    if (phase === 'worker' && !background) {
      if (index === 0) tool = ['request_permissions', { action: 'Request isolated network permission', network: true }];
      if (index === 1) tool = ['update_goal', { status: 'complete', summary: 'Finished permission check' }];
    }
    if (phase === 'clarify' && !background) {
      if (index === 0) tool = ['request_user_input', { question: 'Choose a fixture', options: ['Alpha', 'Beta'] }];
      if (index === 1) tool = ['request_permissions', { action: 'Check approval without making any network call', network: true }];
      if (index === 2) tool = ['update_goal', { status: 'complete', summary: 'Checked user response' }];
    }
    if (phase === 'cancel' && !background && index === 0) {
      tool = ['request_user_input', { question: 'Wait for cancellation', options: ['Stay', 'Leave'] }];
    }
    const result = body.messages.filter(m => m.role === 'tool').at(-1);
    steps.push({ phase: background ? 'notification' : phase, tool: tool?.[0] || 'text', result: result?.content?.slice(0, 240) });
    const delta = tool
      ? { tool_calls: [{ index: 0, id: 'probe-' + steps.length, type: 'function', function: { name: tool[0], arguments: JSON.stringify(tool[1]) } }] }
      : { content: 'Fixture response settled.' };
    const frame = { choices: [{ index: 0, delta, finish_reason: tool ? 'tool_calls' : 'stop' }] };
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.end(`data: ${JSON.stringify(frame)}\n\ndata: [DONE]\n\n`);
  }

  async function exercise({ page, action, field, view, query, bot, screenshot, record, workspace }) {
    const tasks = async () => (await query({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks;
    await view('tasks');
    await screenshot('task-list');
    await action('new-task').click();
    await field('taskTitle').fill('Direct report');
    await field('taskDescription').fill('Write a report in the main workspace');
    await field('taskFiles').fill(file);
    await action('create-task').click();
    await action('task-chat').waitFor();
    await screenshot('task-detail');
    await action('task-chat').click();
    await page.locator('.bot-task-card').filter({ hasText: 'Direct report' }).waitFor();
    task = (await tasks())[0];
    const card = page.locator('.bot-task-card[data-id="' + task.id + '"]');
    await card.filter({ hasText: '正在处理' }).waitFor();
    assert.equal(task.state, 'working');
    assert.ok(task.execution_session_id);
    await card.click();
    await page.locator('.bot-task-detail[data-state="working"]').waitFor();
    phase = 'direct';
    await page.locator('#message').fill('Write the report and complete the task with workspace evidence.');
    await page.locator('#send').click();
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await page.locator('.bot-task-detail[data-state="done"]').waitFor();
    await card.waitFor({ state: 'detached' });
    assert.equal(await card.count(), 0);
    await page.locator('#message').fill('Preserve me through task details.');
    await page.locator('#rightbar [data-bot-act="task-list"]').click();
    const row = page.locator('.bot-task-row[data-id="' + task.id + '"]');
    await row.filter({ hasText: '已完成' }).waitFor();
    assert.equal(await row.count(), 1);
    await row.click();
    await action('task-reopen').waitFor();
    assert.equal(await page.locator('#message').inputValue(), 'Preserve me through task details.');
    task = (await tasks())[0];
    assert.equal(task.state, 'done');
    assert.equal(task.workers.length, 0);
    assert.equal(task.completion.user_acceptance, false);
    assert.ok(task.completion.evidence.some(check => check.kind === 'workspace_file' && check.path === file && check.verified));
    assert.equal(await readFile(path.join(workspace, file), 'utf8'), content);
    record('D02 executed a real write, validated workspace evidence and settled without a Worker');
    await screenshot('direct-done');
    await page.locator('.bot-evidence [data-file]').first().click();
    await page.locator('.preview-body').filter({ hasText: content.trim() }).waitFor();
    await screenshot('file-preview');
    record('D02 opened the verified deliverable in the existing preview');
    await page.locator('#rightbar .pane-tab').filter({ hasText: '任务' }).click();
    await action('task-reopen').waitFor();
    assert.equal(await page.locator('#message').inputValue(), 'Preserve me through task details.');
    await page.locator('#rightbar [aria-label="收起右侧边栏"]').click();
    await view('settings');
    await page.locator('dialog.bot-manager-dialog [data-bot-act="manager-tab"][data-tab="model"]').click();
    await action('bot-permission').click();
    await page.getByText('请求批准', { exact: true }).click();
    await action('save-config').click();
    await page.locator('.toast[data-tone="success"]').waitFor();
    assert.equal((await query({ type: 'list' })).bots[0].config.permission_mode, 'request_approval');
    await view('tasks');
    await action('new-task').click();
    await field('taskTitle').fill('Approval probe');
    await field('taskDescription').fill('Check local permission prompts');
    await action('create-task').click();
    await action('new-worker').click();
    await field('workerTitle').fill('Consent');
    await field('workerBrief').fill('Request permission without performing any network work.');
    phase = 'worker';
    await action('create-worker').click();
    await action('worker-takeover').waitFor();
    await page.locator('.bot-worker-detail[data-state="waiting_user"]').waitFor();
    await page.locator('.bot-worker-detail [data-pending=approval]').waitFor();
    await screenshot(phase + '-detail');
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    await page.locator('#nav-needs').click();
    await page.locator('.bot-need-row [data-bot-act=open-session]').first().waitFor();
    const attention = async () => {
      const items = (await query({ type: 'list' })).bots[0].attention;
      await page.locator('#nav-needs[data-count="' + items.length + '"]').waitFor({ state: 'attached' });
      (evidence.attention ||= []).push(items.map(item => [item.kind, item.key]));
      return items;
    };
    const pending = (await query({ type: 'list' })).bots[0].pending.find(n => n.state === 'pending');
    assert.equal(pending.kind, 'approval');
    // Observe the same Runtime frames the shared chat receives when a Worker
    // is opened. Session totals are not a measure of current context occupancy.
    await page.evaluate(() => {
      window.workerAccounting = new Map();
      window.desktop.onEvent(({ session_id, data }) => {
        if (data?.type === 'context_usage' || data?.type === 'context_loaded') {
          window.workerAccounting.set(session_id, data.accounting ?? null);
        }
      });
    });
    const checkWorkerTurn = async (sessionId, step, waiting) => {
      assert.ok(sessionId);
      const indicator = page.locator('#conversation-status');
      await page.waitForFunction(({ sessionId, waiting }) => {
        const status = document.querySelector('#conversation-status')?.dataset.status;
        return window.workerAccounting.has(sessionId) &&
          (waiting ? status === 'waiting_user' : ['answered', 'completed'].includes(status));
      }, { sessionId, waiting });
      const status = await indicator.getAttribute('data-status');
      const snapshot = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
      assert.equal(status, snapshot.task_status);
      if (waiting) assert.equal(await indicator.isVisible(), true, 'the Worker waiting status should be visible');
      const meter = page.locator('#context-occupancy');
      const reading = await meter.locator('.context-compact').innerText();
      const ring = meter.locator('.context-occupancy-ring');
      const accounting = await page.evaluate(id => window.workerAccounting.get(id), sessionId);
      const used = accounting?.effective_input_tokens ?? accounting?.used_tokens;
      const capacity = accounting?.input_capacity_tokens;
      (evidence.workerChat ||= []).push({ step, sessionId, status, used, capacity, reading });
      if (accounting) {
        assert.ok(used >= 0 && capacity > 0);
        const percent = Math.min(100, used * 100 / capacity);
        assert.equal(reading, used > 0 && percent < 1 ? '<1%' : Math.floor(percent) + '%');
        // Two successive requests can share a rounded label but not the exact fill.
        assert.equal(await ring.evaluate(node => node.style.getPropertyValue('--occupied')), percent + '%');
      } else {
        assert.equal(reading, '上下文未统计');
        assert.equal(await ring.isVisible(), false);
        assert.match(await meter.getAttribute('aria-label'), /暂无上下文统计/);
      }
      await screenshot('chat-' + step);
    };
    await screenshot('needs-approval');
    await page.locator('.bot-need-row [data-bot-act=open-session]').first().click();
    await checkWorkerTurn(pending.session_id, 'approval', true);
    await page.locator('.approval-card').getByText('拒绝', { exact: true }).click();
    await page.locator('.approval-card').waitFor({ state: 'hidden' });
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await checkWorkerTurn(pending.session_id, 'denied', false);
    await page.locator('#bot-back').click();
    await page.locator('.bot-need-row').filter({ hasText: '已拒绝' }).waitFor();
    assert.equal(await page.locator('.bot-need-row [data-bot-act=open-session]').count(), 0);
    const stale = (await query({ type: 'list' })).bots[0].pending.find(n => n.interaction_id === pending.interaction_id);
    assert.equal(stale.state, 'denied');
    assert.ok(!(await attention()).some(n => n.kind === 'approval'));
    record('N12 D05 denied the real Worker request in the original session and verified it was no longer actionable');
    await screenshot('approval-denied');
    const selectApprovalTask = async () => {
      await page.locator('#bot-shortcuts').getByText(bot.name, { exact: true }).click();
      await page.locator('#entry-page').waitFor({ state: 'hidden' });
      await view('tasks');
      await page.locator('.bot-task-row').filter({ hasText: 'Approval probe' }).click();
    };
    await selectApprovalTask();
    await action('new-worker').click();
    await field('workerTitle').fill('Choice');
    await field('workerBrief').fill('Ask for a fixture. Validate the confirmation prompt without using the network.');
    phase = 'clarify';
    await action('create-worker').click();
    await action('worker-takeover').waitFor();
    await page.locator('.bot-worker-detail[data-state="waiting_user"]').waitFor();
    await page.locator('.bot-worker-detail [data-pending=clarification]').waitFor();
    await screenshot(phase + '-detail');
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    await page.locator('#nav-needs').click();
    try {
      await page.locator('.bot-need-row [data-bot-act=open-session]').first().click();
    } catch (error) {
      const fresh = (await query({ type: 'list' })).bots[0];
      evidence.unanswered = {
        sessions: fresh.sessions.map(s => ({ worker: s.worker_title, pending: s.pending_count, runtime: s.runtime_state })),
        decisions: fresh.pending.map(p => ({ state: p.state, kind: p.kind })),
        workers: (await tasks()).flatMap(t => t.workers.map(w => ({ title: w.title, state: w.state, pending: w.pending_count, reason: w.result?.reason }))),
      };
      throw error;
    }
    const clarification = (await attention()).find(n => n.kind === 'clarification');
    assert.ok(clarification);
    await checkWorkerTurn(clarification.session_id, 'clarification', true);
    await page.locator('.interaction-question input[value="Alpha"]').check();
    await page.locator('.clarification-card .clarification-send').click();
    const allow = page.locator('.approval-card').getByText('允许一次', { exact: true });
    await allow.waitFor();
    const requests = await attention();
    assert.ok(!requests.some(n => n.key === clarification.key));
    assert.equal(requests.filter(n => n.kind === 'approval').length, 1);
    await checkWorkerTurn(clarification.session_id, 'followup-approval', true);
    await allow.click();
    await page.locator('.approval-card').waitFor({ state: 'hidden' });
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await checkWorkerTurn(clarification.session_id, 'approved', false);
    await page.locator('#bot-back').click();
    await page.locator('.bot-need-row').filter({ hasText: '已批准' }).waitFor();
    await page.locator('.bot-need-row').filter({ hasText: '已回答' }).waitFor();
    const decisions = (await query({ type: 'list' })).bots[0].pending.map(n => n.state);
    assert.ok(decisions.includes('approved') && decisions.includes('answered') && !decisions.includes('pending'));
    assert.ok(!(await attention()).some(n => ['approval', 'clarification'].includes(n.kind)));
    record('N13 D05 answered a real clarification and approved once in the second Worker session');
    await screenshot('approval-answered');
    await selectApprovalTask();
    const choice = page.locator('[data-bot-act="open-worker"]').filter({ hasText: 'Choice' });
    await choice.click();
    await action('worker-takeover').click();
    await page.locator('dialog.confirm-modal .button.primary').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '你控制' }).waitFor();
    await field('workerContinue').fill('Wait for a new choice.');
    phase = 'cancel';
    await action('worker-continue').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '等待你' }).waitFor();
    await action('worker-cancel').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '已取消' }).waitFor();
    const workers = (await tasks()).find(t => t.title === 'Approval probe').workers;
    const continued = workers.find(w => w.title === 'Choice');
    assert.equal(workers.length, 2);
    assert.equal(continued.state, 'cancelled');
    assert.equal(continued.attempt, 2);
    assert.notEqual(continued.controlled_by, 'bot');
    assert.notEqual(workers[0].workspace.path, workers[1].workspace.path);
    record('D03 two isolated Workers, user takeover, attempt 2 and confirmed cancellation');
    await screenshot('workers');
    evidence.workers = workers.map(w => ({ title: w.title, state: w.state, attempt: w.attempt, workspace: w.workspace.kind }));
  }
  async function code({ page, action, field, view, query, bot, screenshot, record, workspace }) {
    await view('tasks');
    await action('new-task').click();
    await field('taskTitle').fill('Review two implementations');
    await field('taskDescription').fill('Create independent arithmetic examples');
    await action('create-task').click();
    const row = n => page.locator('[data-bot-act="open-worker"]').filter({ hasText: 'Implementation ' + n });
    const workers = async () => (await query({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks[0].workers;
    for (const n of [3, 7]) {
      await action('new-worker').click();
      await field('workerTitle').fill('Implementation ' + n);
      await field('workerBrief').fill('Implement double and add a test for ' + n);
      await field('workerWorkspace').selectOption('worktree');
      await field('workerReadOnly').uncheck();
      phase = 'code-' + n;
      await action('create-worker').click();
      await action('worker-takeover').waitFor();
      await action('back-task').click();
      await row(n).filter({ hasText: '已执行' }).waitFor({ timeout: 24000 });
      const worker = (await workers()).find(w => w.title === 'Implementation ' + n);
      assert.equal(worker.workspace.kind, 'worktree');
      const cwd = worker.workspace.path;
      assert.notEqual(cwd, workspace);
      assert.equal(await readFile(path.join(cwd, filename(n)), 'utf8'), source(n));
      await assert.rejects(readFile(path.join(workspace, filename(n))), { code: 'ENOENT' });
      await assert.rejects(readFile(path.join(cwd, filename(10 - n))), { code: 'ENOENT' });
      const test = await promisify(execFile)(process.execPath, ['--test', filename(n)], { cwd, env: { PATH: process.env.PATH } });
      assert.match(test.stdout, /pass 1/);
      record('D03 verified the code and ran one passing test in isolated worktree ' + n);
    }
    const list = await workers();
    assert.notEqual(list[0].workspace.path, list[1].workspace.path);
    await row(7).click();
    await page.locator('.bot-worker-detail').getByText('独立工作区成果').waitFor();
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    const notice = page.locator('.message.user details.bot-notice').last();
    await notice.waitFor();
    assert.equal(await notice.locator('pre').isVisible(), false);
    assert.ok(!(await page.locator('#conversation').innerText()).includes('[BOT INTERNAL EVENT]'));
    await notice.locator('summary').click();
    assert.match(await notice.locator('pre').innerText(), /^\[BOT INTERNAL EVENT\].*\n\[bot-event:worker_terminal:/);
    await notice.locator('summary').click();
    record('Bot coordination text is collapsed by default and remains inspectable');
    await screenshot('isolated');
    await page.locator('#message').fill('Keep this parent draft through both diff visits.');
    await view('tasks');
    await page.locator('.bot-task-row').filter({ hasText: 'Review two implementations' }).click();
    await row(7).click();
    await page.locator('.bot-worker-detail').filter({ hasText: 'Implementation 7' }).waitFor();
    await page.locator('.bot-worker-detail [data-file="' + filename(7) + '"]').click();
    await page.locator('.review-path').filter({ hasText: filename(7) }).waitFor();
    await page.locator('.review-scope').filter({ hasText: '历史补丁' }).waitFor();
    assert.equal(await page.locator('.review-tools .open-in-app-pane').count(), 0);
    assert.equal(await page.locator('.preview-body').count(), 0);
    await page.locator('#bot-back').click();
    await page.locator('[data-bot-act="open-session"][data-diff="1"]:not([data-file])').click();
    await page.locator('.review-body').filter({ hasText: 'double(7)' }).waitFor();
    await screenshot('diff');
    record('D03 reviewed the second implementation in the existing changes panel');
    await page.locator('#bot-back').click();
    await page.locator('.bot-worker-detail').filter({ hasText: 'Implementation 7' }).waitFor();
    assert.equal(await page.locator('#message').inputValue(), 'Keep this parent draft through both diff visits.');
    await action('worker-takeover').click();
    await page.locator('dialog.confirm-modal .button.primary').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '你控制' }).waitFor();
    await field('workerContinue').fill('Wait for a new choice.');
    phase = 'cancel';
    await action('worker-continue').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '等待你' }).waitFor();
    await action('worker-cancel').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
    await page.locator('.bot-worker-detail').filter({ hasText: '已取消' }).waitFor();
    await action('worker-takeover').click();
    await page.locator('[data-bot-act="worker-takeover"][data-release="0"]').waitFor();
    await action('back-task').click();
    await row(7).filter({ hasText: '已取消' }).waitFor();
    await screenshot('cancel');
    record('D03 took over, continued and cancelled the second worktree session');
  }

  async function runs({ page, action, field, view, query, bot, screenshot, record, dispatch, finishInBackground }) {
    const allRuns = async () => (await query({ type: 'automation_runs', bot_ref: bot.id, limit: 10 })).runs;
    await view('automations');
    await action('new-rule').click();
    await field('ruleName').fill('Scheduled budget');
    await field('rulePrompt').fill('Wait for the scheduled test.');
    await field('ruleKind').selectOption('once');
    const due = new Date(Date.now() + 4500);
    const local = new Date(due.getTime() - due.getTimezoneOffset() * 60000).toISOString().slice(0, 19);
    await field('ruleValue').fill(local);
    assert.equal(await field('ruleValue').evaluate(node => node.validity.stepMismatch), false, 'the once time picker accepts second precision');
    assert.equal(Date.parse(await field('ruleValue').inputValue()), Date.parse(local));
    await page.locator('.bot-modal summary').click();
    await field('ruleDuration').fill('3');
    await field('ruleGrant').check();
    await field('ruleExternal').check();
    await saveRuleAndCapture(page, action, 'Scheduled budget');
    await action('edit-rule').waitFor();
    const rule = (await query({ type: 'automation_list', bot_ref: bot.id })).automations[0];
    assert.equal(rule.grant_valid, true);
    assert.equal((await allRuns()).length, 0);
    // The isolated profile has no OS wakeup job. Use the normal scheduler
    // dispatcher after the actual due instant, never a manual Bot trigger.
    await page.waitForFunction(at => Date.now() >= Date.parse(at), rule.next_run_at, { timeout: 14000 });
    const dispatched = await dispatch();
    assert.equal(JSON.parse(dispatched.stdout).handed_off, 1);
    await action('open-run').waitFor({ timeout: 15000 });
    await action('open-run').click();
    await page.locator('.bot-modal .bot-badge').filter({ hasText: '预算耗尽' }).waitFor({ timeout: 15000 });
    const [scheduled] = await allRuns();
    assert.equal(scheduled.source.kind, 'schedule');
    assert.equal(scheduled.outcome, 'budget_exhausted');
    assert.equal(scheduled.state, 'failed');
    assert.ok(steps.length > 0);
    record('D04/D07 due occurrence via CLI schedule dispatch and duration exhaustion reached the open run detail');
    await screenshot('budget-stop');
    await action('close-modal').click();
    await page.locator('.bot-modal').waitFor({ state: 'hidden' });
    // The run detail opened inside Bot management. Close that dialog through
    // its real control to reach the sidebar inbox, then reopen management
    // through the normal menu for the remaining automation steps.
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    await page.locator('dialog.bot-manager-dialog').waitFor({ state: 'hidden' });
    await page.locator('#nav-needs').click();
    const budget = page.locator('.bot-need-row').filter({ hasText: 'Scheduled budget' });
    await budget.filter({ hasText: '预算耗尽' }).waitFor({ timeout: 5000 });
    await budget.locator('button').click();
    await page.locator('.bot-detail-head').filter({ hasText: 'Scheduled budget' }).waitFor();
    record('Budget review opens the automation without granting or retrying');
    assert.equal((await allRuns()).length, 1);
    // Reopen Bot management through the real shortcut menu before editing.
    await view('automations');
    await action('new-rule').click();
    await field('ruleName').fill('Manual cancellation');
    await field('rulePrompt').fill('Wait for user cancellation.');
    await field('ruleKind').selectOption('event');
    await field('ruleEvent').selectOption('worker_terminal');
    await saveRuleAndCapture(page, action, 'Manual cancellation');
    await page.locator('.bot-detail-head').filter({ hasText: 'Manual cancellation' }).waitFor();
    await action('rule-trigger').click();
    await page.locator('.bot-modal .bot-badge').filter({ hasText: '运行中' }).waitFor();
    await action('run-cancel').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
    await action('open-run').filter({ hasText: '已取消' }).waitFor();
    const runs = await allRuns();
    assert.equal(runs.find(r => r.source.kind === 'manual').state, 'cancelled');
    assert.equal(runs.length, 2);
    await screenshot('cancelled');
    evidence.runs = runs.map(r => ({ source: r.source.kind, state: r.state, outcome: r.outcome, stop: r.stop }));
    record('D04 manual trigger and host-confirmed cancellation');
    phase = 'background';
    await action('rule-trigger').click();
    await page.locator('.bot-modal .bot-badge').filter({ hasText: '运行中' }).waitFor();
    const [last] = await allRuns();
    assert.equal(last.state, 'running');
    const timeout = setTimeout(() => backgroundResponse.reject(new Error('Background request missing')), 9000);
    const respond = await backgroundResponse.promise.finally(() => clearTimeout(timeout));
    await finishInBackground(last.id, respond);
    record('D06 closed Electron before the response, verified CLI completion while closed and restored the same run and chat');
  }

  // Negative counterpart for rule scenarios: MindSpace is enabled against an
  // initialized temporary vault/state, but the configured space_id is
  // mismatched and there is no workspace binding, so the Host cannot verify
  // the access policy and must reject the rule without persisting a rule or run.
  async function unbound({ page, action, field, view, query, bot, screenshot, record }) {
    await view('automations');
    await action('new-rule').click();
    await field('ruleName').fill('Unbound schedule');
    await field('rulePrompt').fill('Must be rejected while the MindSpace binding cannot be verified.');
    await field('ruleKind').selectOption('once');
    const local = '2032-03-20T09:15:30';
    await field('ruleValue').fill(local);
    assert.equal(await field('ruleValue').evaluate(node => node.validity.stepMismatch), false, 'the once time picker accepts second precision');
    await page.locator('.bot-modal summary').click();
    await field('ruleGrant').check();
    await field('ruleExternal').check();
    await action('create-rule').click();
    const alert = page.locator('.bot-modal [data-bot-error][role="alert"]');
    await alert.waitFor({ state: 'visible', timeout: 15000 });
    const text = (await alert.innerText()).trim();
    assert.ok(text.length > 0, 'the rejection is visible inside the dialog');
    assert.doesNotMatch(text, /cannot verify MindSpace access policy/i, 'the known Host error is shown as a localized prompt');
    assert.match(text, /[\u4e00-\u9fff]/, 'the prompt is localized');
    assert.match(text, /MindSpace|知识空间/, 'the prompt names the MindSpace access policy');
    assert.match(text, /初始化|配置|设置/, 'the prompt gives an actionable next step');
    assert.equal(await page.locator('.bot-modal').isVisible(), true, 'the dialog stays open for recovery');
    assert.equal(await field('ruleName').inputValue(), 'Unbound schedule', 'the name draft survives');
    assert.equal(await field('rulePrompt').inputValue(), 'Must be rejected while the MindSpace binding cannot be verified.', 'the prompt draft survives');
    assert.equal(await field('ruleValue').inputValue(), local, 'the schedule draft survives');
    assert.equal(await field('ruleGrant').isChecked(), true, 'the unattended grant draft survives');
    assert.equal(await field('ruleExternal').isChecked(), true, 'the external side-effect grant draft survives');
    assert.equal(await page.locator('.bot-detail-head').count(), 0, 'no automation detail is shown');
    assert.deepEqual((await query({ type: 'automation_list', bot_ref: bot.id })).automations, [], 'no automation rule may be persisted');
    assert.deepEqual((await query({ type: 'automation_runs', bot_ref: bot.id, limit: 10 })).runs, [], 'no automation run may exist');
    await screenshot('unbound-rejected');
    await action('close-modal').click();
    await page.locator('.bot-modal').waitFor({ state: 'hidden' });
    assert.ok(await action('new-rule').isVisible(), 'the automations view recovers after dismissing the alert');
    await action('new-rule').click();
    await page.locator('.bot-modal').waitFor({ state: 'visible' });
    await action('close-modal').click();
    await page.locator('.bot-modal').waitFor({ state: 'hidden' });
    record('D04 a configured MindSpace binding that cannot be verified rejects the schedule with a localized in-dialog alert, preserves the draft and persists neither rule nor run');
  }
  return { respond, exercise: scenario === 'runs' ? runs : scenario === 'unbound' ? unbound : scenario === 'git' ? code : exercise };
}
