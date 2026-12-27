// Scripted transport only. Execution, approval, evidence and UI all use production code.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { readFile } from 'node:fs/promises';
import path from 'node:path';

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
    await action('new-task').click();
    await field('taskTitle').fill('Direct report');
    await field('taskDescription').fill('Write a report in the main workspace');
    await field('taskFiles').fill(file);
    await action('create-task').click();
    await action('task-chat').click();
    await page.locator('.bot-return').waitFor();
    task = (await tasks())[0];
    assert.equal(task.state, 'working');
    assert.ok(task.execution_session_id);
    phase = 'direct';
    await page.locator('#message').fill('Write the report and complete the task with workspace evidence.');
    await page.locator('#send').click();
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await page.locator('.bot-return').click();
    await action('task-reopen').waitFor();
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
    await page.locator('.bot-return').click();
    await view('settings');
    await field('permission').selectOption('request_approval');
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
    await action('close-modal').click();
    await action('view-needs').click();
    await action('open-session').waitFor();
    const pending = (await query({ type: 'list' })).bots[0].pending.find(n => n.state === 'pending');
    assert.equal(pending.kind, 'approval');
    await screenshot('needs-approval');
    await action('open-session').click();
    await page.locator('.approval-card').getByText('拒绝', { exact: true }).click();
    await page.locator('.approval-card').waitFor({ state: 'hidden' });
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await page.locator('.bot-return').click();
    await page.locator('.bot-need-row').filter({ hasText: '已拒绝' }).waitFor();
    assert.equal(await action('open-session').count(), 0);
    const stale = (await query({ type: 'list' })).bots[0].pending.find(n => n.interaction_id === pending.interaction_id);
    assert.equal(stale.state, 'denied');
    record('D05 denied the real Worker request in the original session and verified it was no longer actionable');
    await screenshot('approval-denied');
    const selectApprovalTask = async () => {
      await action('select-bot').click();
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
    await action('close-modal').click();
    await action('view-needs').click();
    try {
      await action('open-session').click();
    } catch (error) {
      const fresh = (await query({ type: 'list' })).bots[0];
      evidence.unanswered = {
        sessions: fresh.sessions.map(s => ({ worker: s.worker_title, pending: s.pending_count, runtime: s.runtime_state })),
        decisions: fresh.pending.map(p => ({ state: p.state, kind: p.kind })),
        workers: (await tasks()).flatMap(t => t.workers.map(w => ({ title: w.title, state: w.state, pending: w.pending_count, reason: w.result?.reason }))),
      };
      throw error;
    }
    await page.locator('.interaction-question input[value="Alpha"]').check();
    await page.locator('.interaction-actions').getByText('提交回答', { exact: true }).click();
    await page.locator('.approval-card').getByText('允许一次', { exact: true }).click();
    await page.locator('.approval-card').waitFor({ state: 'hidden' });
    await page.locator('.message.assistant').filter({ hasText: 'Fixture response settled.' }).first().waitFor();
    await page.locator('.bot-return').click();
    await page.locator('.bot-need-row').filter({ hasText: '已批准' }).waitFor();
    await page.locator('.bot-need-row').filter({ hasText: '已回答' }).waitFor();
    const decisions = (await query({ type: 'list' })).bots[0].pending.map(n => n.state);
    assert.ok(decisions.includes('approved') && decisions.includes('answered') && !decisions.includes('pending'));
    record('D05 answered a real clarification and approved once in the second Worker session');
    await screenshot('approval-answered');
    await selectApprovalTask();
    const choice = page.locator('[data-bot-act="open-worker"]').filter({ hasText: 'Choice' });
    await choice.click();
    await action('worker-takeover').click();
    await page.locator('dialog.confirm-modal .button.primary').click();
    await choice.filter({ hasText: '你控制' }).waitFor();
    await choice.click();
    await field('workerContinue').fill('Wait for a new choice.');
    phase = 'cancel';
    await action('worker-continue').click();
    await choice.filter({ hasText: '等待你' }).waitFor();
    await choice.click();
    await action('worker-cancel').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
    await choice.filter({ hasText: '已取消' }).waitFor();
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
      await action('close-modal').click();
      await row(n).filter({ hasText: '已完成' }).waitFor({ timeout: 24000 });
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
    await page.locator('.bot-modal [data-file="' + filename(7) + '"]').click();
    await page.locator('.review-path').filter({ hasText: filename(7) }).waitFor();
    await page.locator('.review-scope').filter({ hasText: '历史补丁' }).waitFor();
    assert.equal(await page.locator('.review-tools .open-in-app-pane').count(), 0);
    assert.equal(await page.locator('.preview-body').count(), 0);
    await page.locator('.bot-return').click();
    await page.locator('[data-bot-act="open-session"][data-diff="1"]:not([data-file])').click();
    await page.locator('.review-body').filter({ hasText: 'double(7)' }).waitFor();
    await screenshot('diff');
    record('D03 reviewed the second implementation in the existing changes panel');
    await page.locator('.bot-return').click();
    await action('worker-takeover').click();
    await page.locator('dialog.confirm-modal .button.primary').click();
    await row(7).filter({ hasText: '你控制' }).waitFor();
    await row(7).click();
    await field('workerContinue').fill('Wait for a new choice.');
    phase = 'cancel';
    await action('worker-continue').click();
    await row(7).filter({ hasText: '等待你' }).waitFor();
    await row(7).click();
    await action('worker-cancel').click();
    await page.locator('dialog.confirm-modal .button.danger').click();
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
    await field('ruleDuration').fill('3');
    await field('ruleGrant').check();
    await field('ruleExternal').check();
    await action('create-rule').click();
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
    await action('new-rule').click();
    await field('ruleName').fill('Manual cancellation');
    await field('rulePrompt').fill('Wait for user cancellation.');
    await field('ruleKind').selectOption('event');
    await field('ruleEvent').selectOption('worker_terminal');
    await action('create-rule').click();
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
  return { respond, exercise: scenario === 'runs' ? runs : scenario === 'git' ? code : exercise };
}
