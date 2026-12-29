// One temporary Bot directory, two local projects, real Electron, PTY and CLI.
// The loopback transport supplies only model replies. All business actions use
// production clients, including approvals, acceptance and daemon recovery.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { botJourney } from './bot-ux-fixture.mjs';

const driver = fileURLToPath(new URL('./bot-ux-pty.py', import.meta.url));
const out = path.resolve(process.env.LEVELER_ACCEPTANCE_OUTPUT || fileURLToPath(new URL('../../../../test-output/desktop/bot-ux', import.meta.url)), 'joint');
const enter = '\r', esc = '\x1b', tab = '\t', bots = '\x10';
const pending = new Map();
let phase = 'parallel';
const paired = Promise.withResolvers();

async function script(req) {
  const latest = JSON.stringify(req.messages.findLast(item => item.role === 'user'));
  if (phase === 'parallel') {
    const project = latest.includes('PARALLEL_A') ? 'A' : 'B';
    assert.ok(latest.includes('PARALLEL_' + project));
    assert.equal(pending.has(project), false);
    pending.set(project, true);
    if (pending.size === 2) paired.resolve();
    await paired.promise;
    return 'REPLY_' + project;
  }
  if (phase === 'worker' && req.tools?.some(t => t.function.name === 'task_manage')) return 'Notification received.';
  if (phase === 'worker') return { tool: 'request_user_input', args: { question: 'Wait for cancellation', options: ['Stay', 'Leave'] } };
  if (phase === 'automation') return 'Reminder sent to fixture only.';
  if (phase === 'budget') return { tool: 'read', args: { path: 'README.md' } };
  if (req.messages.slice(req.messages.findLastIndex(m => m.role === 'user')).some(m => m.role === 'tool')) {
    return 'SETTLED_' + phase;
  }
  if (phase === 'clarify') return { tool: 'request_user_input', args: { question: 'Select local fixture', options: ['Alpha', 'Beta'] } };
  return { tool: 'request_permissions', args: { action: 'Decision ' + phase, network: true } };
}

async function until(read, description) {
  const end = Date.now() + 15000;
  while (Date.now() < end) {
    const value = await read();
    if (value) return value;
    await delay(80);
  }
  assert.fail(description);
}

await botJourney('joint', script, async f => {
  const { workspace, dir, home, binary, env, execute, page, record, screenshot, query, evidence } = f;
  const projectB = path.join(dir, 'project-b');
  await mkdir(projectB);
  await execute('git', ['init', '-q'], projectB);
  await writeFile(path.join(workspace, 'README.md'), 'Project A');
  await f.git('add', 'README.md');
  await f.git('commit', '-qm', 'Initial');
  const config = path.join(home, 'config.toml');
  await writeFile(config, 'lang="zh"\n' + await readFile(config, 'utf8'));
  const cli = async (...args) => JSON.parse((await execute(binary, ['--repo', workspace, 'bot', ...args, '--json'])).stdout);
  const locate = s => page.locator(s);
  const action = id => locate('[data-bot-act="' + id + '"]').first();
  const send = async text => {
    await locate('#message').fill(text);
    await locate('#send').click();
  };
  const reply = text => locate('.message.assistant').filter({ hasText: text }).first().waitFor();
  const terminals = [];
  function pty(cwd) {
    const proc = spawn('python3', [driver, 'joint', out], {
      cwd, env: { ...env, TERM: 'xterm-256color', COLORTERM: 'truecolor' }, stdio: ['pipe', 'pipe', 'inherit'],
    });
    terminals.push(proc);
    const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
    return async (keys, expect, frame) => {
      proc.stdin.write(JSON.stringify({ keys, expect, frame }) + '\n');
      assert.equal((await lines.next()).value, 'ok', frame || expect);
    };
  }
  const ready = path.join(dir, 'test-host.json');
  const daemon = spawn(binary, ['--repo', workspace, 'serve', '--ready-json', ready], { cwd: workspace, env, stdio: 'ignore' });
  try {
    await until(() => existsSync(ready), 'Isolated Host did not start');
    await f.project();
    await locate('#bot-add').click();
    await page.getByRole('menuitem', { name: '新建 Bot', exact: true }).click();
    await locate('[data-bot-field=newName]').fill('InterOp');
    await action('create-bot').click();
    await locate('.bot-welcome').waitFor();
    assert.equal((await page.evaluate(() => window.desktop.runtimeInfo())).pid, daemon.pid);
    const a = pty(workspace);
    await a(['/bot InterOp', enter], 'Bot InterOp · ~/workspace', 'desktop-created');
    const initial = await cli('show', 'InterOp');
    const show = () => cli('show', initial.id);
    assert.equal(initial.sessions.length, 1);
    assert.equal(initial.sessions[0].workspace, workspace);
    evidence.origin = initial.sessions[0].session_id;
    record('X01 Desktop created the Bot. PTY opened its only session. CLI verified the project.');
    await a([bots], 'InterOp');
    await a(['e'], '编辑 Bot');
    await a([tab, tab, tab, ' '], 'alternate', 'models');
    await a([esc + '[B', enter], 'fixture/alternate', 'model-selected');
    await a([enter], '已更新 Bot', 'model-saved');
    await locate('#bot-edit').click();
    await action('bot-model').filter({ hasText: 'alternate' }).waitFor();
    assert.equal((await show()).config.model.model, 'alternate');
    await screenshot('model');
    record('X02 PTY selected the alternate model. Desktop and CLI observed the saved configuration.');
    await cli('update', initial.id, '--project', projectB);
    await action('choose-bot-folder').filter({ hasText: 'project-b' }).waitFor();
    await action('close-bots').click();
    await locate('#workspace-picker').filter({ hasText: 'workspace' }).waitFor();
    const updated = await show();
    assert.equal(updated.config.default_workspace, projectB);
    assert.deepEqual(updated.sessions.map(s => [s.session_id, s.workspace]), [[evidence.origin, workspace]]);
    record('X03 CLI changed the default. The original project and session ID did not change.');
    const b = pty(projectB);
    await b(['/bot InterOp', enter], 'Bot InterOp · ~/project-b', 'second-project');
    await Promise.all([send('PARALLEL_A'), b(['PARALLEL_B', enter], 'REPLY_B', 'parallel-b')]);
    await reply('REPLY_A');
    assert.equal(await locate('.message').filter({ hasText: 'REPLY_B' }).count(), 0);
    assert.equal((await show()).sessions.length, 2);
    await screenshot('parallel-a');
    record('X04 Independent A and B client requests met at a barrier and returned distinct replies.');
    await locate('#bot-edit').click();
    await cli('pause', initial.id);
    await action('resume-bot').waitFor();
    await a([], '已暂停', 'paused');
    record('X05 CLI pause propagated to an open Desktop editor and PTY directory.');
    await a(['p'], '已启用', 'resumed');
    await action('pause-bot').waitFor();
    assert.equal((await show()).lifecycle, 'active');
    await action('close-bots').click();
    await a([esc], 'Bot InterOp');
    record('X06 PTY resumed the same Bot and Desktop restored the pause action.');
    const prompt = locate('.approval-card');
    const allow = prompt.getByText('允许一次', { exact: true });
    const decisions = () => cli('pending', initial.id);
    const approval = async () => {
      await prompt.waitFor();
      await a([], '仅允许本次', phase + '-approval');
      const waiting = (await decisions()).filter(row => row.state === 'pending');
      assert.equal(waiting.length, 1);
      assert.equal(waiting[0].session_id, evidence.origin);
      return waiting[0].interaction_id;
    };
    const settled = async id => {
      await prompt.waitFor({ state: 'hidden' });
      await reply('SETTLED_' + phase);
      const rows = (await decisions()).filter(row => row.interaction_id === id);
      assert.deepEqual(rows.map(row => row.state), ['approved']);
      (evidence.decisions ||= []).push({ phase, id, state: rows[0].state });
    };
    phase = 'desktop';
    await send('First request');
    const first = await approval();
    await a([enter], 'SETTLED_desktop', 'first-approved');
    await settled(first);
    record('X07 Desktop requested permission. PTY approved the original interaction.');
    phase = 'tui';
    await a(['Second request', enter], '仅允许本次');
    const second = await approval();
    await allow.click();
    await settled(second);
    await a([], 'SETTLED_tui', 'second-approved');
    record('X08 PTY requested permission. Desktop approved it and PTY displayed the response.');
    phase = 'race';
    await send('Race approval');
    const third = await approval();
    await allow.hover();
    const point = await allow.boundingBox();
    await Promise.all([
      a([enter], 'SETTLED_race', 'approval-race'),
      page.mouse.click(point.x + point.width / 2, point.y + point.height / 2),
    ]);
    await settled(third);
    assert.equal(new Set(evidence.decisions.map(row => row.id)).size, 3);
    record('X09 Desktop and PTY concurrently chose Allow once. CLI observed one settlement.');
    phase = 'clarify';
    await send('Answer a question');
    await locate('.interaction-question input[value="Alpha"]').check();
    await screenshot('clarification');
    await locate('.interaction-actions').getByText('提交回答', { exact: true }).click();
    await reply('SETTLED_clarify');
    assert.ok((await decisions()).some(row => row.state === 'answered'));
    const task = await cli('task', 'create', initial.id, '--title', 'Old title', '--project', workspace);
    await locate('#bot-tasks').click();
    await locate('.bot-task-row').filter({ hasText: 'Old title' }).click();
    await cli('task', 'update', initial.id, task.id, '--expected-version', String(task.version), '--title', 'Revised');
    await locate('.bot-task-detail[data-id="' + task.id + '"]').filter({ hasText: 'Revised' }).waitFor();
    await screenshot('updated-task');
    record('X10 A CLI update appeared in the open Desktop task detail.');
    const member = await cli('create', 'Peer', '--no-project');
    await locate('#bot-shortcuts').getByText('Peer', { exact: true }).waitFor();
    await locate('#bot-add').click();
    await page.getByRole('menuitem', { name: '创建群组', exact: true }).click();
    const dialog = locate('#bot-group-create');
    await dialog.locator('input[type=text]').first().fill('JointTeam');
    for (const check of await dialog.locator('input[type=checkbox]').all()) await check.check();
    await dialog.getByRole('button', { name: '创建', exact: true }).click();
    await locate('#group-recipient').waitFor();
    for (const [term, folder] of [[a, 'workspace'], [b, 'project-b']]) {
      await term([bots], 'JointTeam');
      await term(['/', 'JointTeam'], '/ JointTeam');
      await term([enter, enter], 'Bot JointTeam / ', 'group-' + folder);
      await term([], '~/' + folder);
    }
    const [group] = (await query({ type: 'group_list' })).groups;
    assert.deepEqual(group.conversations.map(row => row.workspace).sort(), [workspace, projectB].sort());
    assert.ok(group.members.includes(member.id));
    record('X11 Desktop created a group. Two PTYs opened conversations in distinct project contexts.');
    phase = 'automation';
    const rule = await cli('automation', 'create', initial.id, '--name', 'Digest', '--prompt', 'Summarize',
      '--every-secs', '3600', '--grant-unattended', '--allow-external-side-effects', '--no-task', '--project', workspace);
    const quick = locate('#bot-shortcuts [data-entry-id="' + initial.id + '"] .bot-quick');
    await quick.click({ button: 'right' });
    await page.getByRole('menuitem', { name: '自动化', exact: true }).click();
    await action('edit-rule').waitFor();
    const run = await cli('automation', 'trigger', initial.id, rule.id, '--wait');
    assert.equal(run.state, 'completed');
    await locate('[data-bot-act=open-run][data-id="' + run.id + '"]').filter({ hasText: '已完成' }).waitFor();
    await screenshot('automation-run');
    record('X12 CLI triggered a fixed-project automation. Desktop observed its completed run ID.');
    await action('close-bots').click();
    phase = 'worker';
    const worker = await cli('worker', 'create', initial.id, '--task', task.id, '--title', 'Cancel me', '--brief', 'Wait for a question.');
    await until(async () => (await decisions()).some(row => row.session_id === worker.session_id && row.state === 'pending'), 'Worker did not request input');
    await a(['/bot-workers InterOp', enter], 'Cancel me', 'worker');
    await a(['c'], '取消该 Worker？');
    await a(['y'], '已取消', 'worker-cancelled');
    const after = await cli('worker', 'show', initial.id, worker.id);
    assert.equal((after.worker || after).state, 'cancelled');
    record('X13 A PTY cancelled a live Worker. CLI confirmed terminal cancellation.');
    await assert.rejects(cli('update', initial.id, '--expected-version', String(initial.config_version), '--name', 'Stale'), e => JSON.parse(e.stderr).code === 'conflict');
    await assert.rejects(cli('automation', 'grant', initial.id, rule.id, '--allow-external-side-effects',
      '--expected-bot-version', String(initial.config_version)), e => JSON.parse(e.stderr).code === 'conflict');
    assert.equal((await show()).name, 'InterOp');
    record('X14 Stale configuration and automation grant commands were refused.');
    await a([esc], 'CodeLeveler');
    await quick.click();
    await locate('#bot-edit').waitFor();
    const review = await cli('task', 'create', initial.id, '--title', 'Restore only once', '--project', workspace);
    await cli('task', 'start', initial.id, review.id);
    await cli('task', 'set-state', initial.id, review.id, '--state', 'needs-user', '--reason', 'Review requested');
    await locate('#nav-needs').click();
    const entry = locate('.bot-need-row').filter({hasText:'Restore only once'});
    await entry.waitFor();
    await a([bots], 'InterOp');
    await page.evaluate(() => {
      const badge = document.getElementById('nav-needs');
      window.linkCounts = [];
      new MutationObserver(() => window.linkCounts.push([badge.dataset.count, badge.disabled]))
        .observe(badge, { attributes: true, attributeFilter: ['data-count', 'disabled'] });
    });
    const before = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.equal(before.pid, daemon.pid);
    const stopped = once(daemon, 'exit');
    daemon.kill('SIGKILL');
    await stopped;
    await page.waitForFunction(() => window.linkCounts.some(([count, disabled]) => count === 'unknown' && disabled));
    await screenshot('offline');
    const retry = locate('#connection-banner button');
    if (await retry.isVisible()) await retry.click();
    await entry.locator('button:enabled').first().waitFor();
    assert.equal(await entry.count(), 1);
    const recovered = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.ok(recovered.pid > 0 && recovered.pid !== before.pid);
    evidence.reconnect = { before: before.pid, after: recovered.pid, counts: await page.evaluate(() => window.linkCounts) };
    await screenshot('reconnected');
    await cli('update', initial.id, '--name', 'Reattached');
    await a(['r'], 'Reattached', 'reconnected');
    await cli('task', 'cancel', initial.id, review.id);
    await entry.waitFor({ state: 'hidden' });
    record('X15 The isolated Host was killed. Desktop disabled actions, reconnected and restored one task. The same PTY read a new revision.');
  } finally {
    for (const proc of terminals) proc.stdin.end();
    for (const proc of terminals) if (proc.exitCode === null && !proc.signalCode) await once(proc, 'exit');
    if (daemon.exitCode === null && !daemon.signalCode) daemon.kill('SIGTERM');
  }
});
