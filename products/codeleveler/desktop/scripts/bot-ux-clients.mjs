// Same isolated workspace, Runtime and Bot identities across three real clients.
import assert from 'node:assert/strict';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { execFile } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { readFile, writeFile } from 'node:fs/promises';
import { botJourney } from './bot-ux-fixture.mjs';

const driver = fileURLToPath(new URL('./bot-ux-pty.py', import.meta.url));
const out = path.resolve(process.env.LEVELER_ACCEPTANCE_OUTPUT || fileURLToPath(new URL('../../../../test-output/desktop/bot-ux', import.meta.url)));
const role = 'Review docs';
let permissionRequested = false;
await botJourney('clients', (request, evidence) => {
  if (evidence.streams > 1) {
    const tools = request.tools?.map(t => t.function.name) || [];
    if (tools.includes('update_goal') && !tools.includes('worker_create')) {
      if (permissionRequested) return { tool: 'update_goal', args: { status: 'complete', summary: 'No network used.' } };
      permissionRequested = true;
      return { tool: 'request_permissions', args: { network: true, action: 'Verify approval without using the network' } };
    }
    return 'No further action.';
  }
  assert.ok(JSON.stringify(request.messages).includes(role));
  assert.ok(JSON.stringify(request.messages).includes('Check typography'));
  assert.equal(request.model, 'default');
  assert.equal(evidence.streams, 1);
  return 'Typography checked';
}, async fixture => {
  const { workspace, home, env, binary, execute, page, project, query, record, screenshot, evidence } = fixture;
  const cli = async (...args) => JSON.parse((await execute(binary, ['--repo', workspace, 'bot', ...args, '--json'])).stdout);
  const config = path.join(home, 'config.toml');
  const base = await readFile(config, 'utf8');
  const pty = async (phase, lang = 'zh') => {
    await writeFile(config, 'lang="' + lang + '"\n' + base);
    const { stdout } = await promisify(execFile)('python3', [driver, phase, path.join(out, 'clients')], {
      env: { ...env, TERM: 'xterm-256color', COLORTERM: 'truecolor' }, cwd: workspace, timeout: 90000,
    });
    console.log(stdout);
  };
  await fixture.git('commit', '--allow-empty', '-qm', 'Initial workspace');
  await project();
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem', { name: /^(?:新建 Bot|New Bot)$/ }).click();
  await page.locator('[data-bot-field="newDescription"]').fill('Desktop reader');
  await page.locator('[data-bot-act="create-bot"]').click();
  await page.locator('.bot-welcome').filter({ hasText: 'Desktop reader' }).waitFor();
  const [desktop] = await cli('list');
  assert.equal(desktop.name, 'Desktop reader');
  const createArgs = ['create', 'CLI reader', '--description', role, '--project', workspace, '--request-id', randomUUID()];
  const fromCLI = await cli(...createArgs);
  assert.equal((await cli(...createArgs)).id, fromCLI.id);
  assert.deepEqual(fromCLI.config, desktop.config);
  await page.locator('#bot-shortcuts').getByText('CLI reader', { exact: true }).waitFor();
  record('Desktop and CLI create with the same effective Host defaults. CLI creation appears live.');

  await pty('create');
  const bots = await cli('list');
  const byName = name => bots.find(b => b.name === name);
  const fromTUI = byName(role);
  assert.equal(bots.length, 4);
  // Zero-input creation is global: no default project and the same safe
  // permission ceiling, independent of the invoking client.
  for (const bot of [fromTUI, byName('通用助手')]) {
    assert.ok(bot);
    assert.equal(bot.config.default_workspace ?? null, null);
    assert.equal(bot.config.permission_mode, desktop.config.permission_mode);
    assert.deepEqual(bot.config.model ?? null, desktop.config.model ?? null);
    assert.equal(bot.sessions.length, 1);
    assert.equal(bot.pending.length, 0);
  }
  assert.equal(fromTUI.description, role);
  assert.ok(fromTUI.soul.includes(role));
  assert.equal(evidence.loopback, 0);
  evidence.identities = bots.map(b => ({ name: b.name, id: b.id, sessions: b.sessions.map(s => s.session_id) }));
  evidence.defaults = desktop.config;
  record('Zero-input and one-sentence PTY creation opened one chat each with identical defaults, no model request.');

  const select = id => page.locator('#bot-shortcuts [data-entry-id="' + id + '"] .bot-quick').click();
  await select(fromTUI.id);
  await page.locator('.bot-welcome').filter({ hasText: role }).waitFor();
  await page.locator('#message').fill('Check typography');
  await page.locator('#send').click();
  await page.locator('.message.assistant').filter({ hasText: 'Typography checked' }).waitFor();
  await page.locator('#stop').waitFor({ state: 'hidden' });
  await screenshot('tui-session');
  await pty('resume');
  // Under BWD the same Bot keeps one session per execution context: the TUI
  // created its chat in the launch project and Desktop opened the projectless
  // default. The PTY resumed the projectless session with the Desktop message.
  const tuiSessions = (await cli('show', fromTUI.id)).sessions.map(s => s.session_id);
  assert.equal(tuiSessions.length, 2, JSON.stringify(tuiSessions));
  assert.ok(tuiSessions.includes(fromTUI.sessions[0].session_id));
  assert.equal(evidence.streams, 1);
  record('Desktop sent exactly once in the TUI Bot projectless chat. A fresh PTY resumed that same session and identity.');

  await cli('update', fromCLI.id, '--name', 'CLI guide');
  await page.locator('#bot-shortcuts').getByText('CLI guide', { exact: true }).waitFor();
  const task = await cli('task', 'create', fromCLI.id, '--title', 'Check links');
  const schedule = ['automation', 'create', fromCLI.id, '--name', 'Future review',
    '--prompt', 'Review tomorrow', '--once', new Date(Date.now() + 86400000).toISOString()];
  await assert.rejects(cli(...schedule), err => JSON.parse(err.stderr).code === 'invalid');
  assert.equal((await query({ type: 'automation_list', bot_ref: fromCLI.id })).automations.length, 0);
  const rule = await cli(...schedule, '--grant-unattended', '--allow-external-side-effects');
  assert.equal(rule.grant_valid, true);
  const edit = ['automation', 'update', fromCLI.id, rule.id, '--prompt', 'Changed schedule'];
  await assert.rejects(cli(...edit), err => JSON.parse(err.stderr).code === 'blocked');
  const stale = await cli(...edit, '--disable', '--revoke-grant');
  assert.equal(stale.grant_valid, false);
  await pty('manage');
  const edited = await cli('show', fromCLI.id);
  assert.equal(edited.name, 'Updated guide');
  assert.deepEqual(edited.config, fromCLI.config);
  assert.equal(edited.soul, fromCLI.soul);
  await page.locator('#bot-shortcuts').getByText('Updated guide', { exact: true }).waitFor();
  const observed = (await query({ type: 'get', bot_ref: fromCLI.id })).bot;
  assert.equal(observed.config_version, edited.config_version);
  assert.ok((await query({ type: 'task_list', bot_ref: fromCLI.id, include_closed: true })).tasks.some(t => t.id === task.id));
  const rules = (await query({ type: 'automation_list', bot_ref: fromCLI.id })).automations;
  assert.equal(rules.length, 1);
  assert.equal(rules[0].id, rule.id);
  assert.equal(rules[0].grant_valid, false);
  assert.equal(rules[0].schedule_id, rule.schedule_id);
  assert.deepEqual(rules[0].budget, rule.budget);
  record('Host refused an ungranted schedule. PTY cancellation left the updated rule ungranted and the linked schedule unique.');
  await screenshot('renamed');
  record('PTY edits a CLI Bot. Desktop and CLI converge by ID and version without rewriting SOUL.');

  await pty('english', 'en');
  assert.equal(evidence.streams, 1);
  assert.equal(evidence.loopback, 1);
  record('English and Chinese PTYs opened tasks, Workers and automations using existing slash commands.');

  assert.deepEqual((await cli('list')).find(b => b.id === fromCLI.id).attention, []);
  await pty('regrant');
  await page.locator('#nav-needs[data-count="0"]').waitFor({state: 'attached'});
  assert.equal(await page.locator('#nav-needs').isVisible(), false);
  const authorized = (await query({ type: 'automation_list', bot_ref: fromCLI.id })).automations;
  assert.equal(authorized.length, 1);
  assert.equal(authorized[0].grant_valid, true);
  assert.equal(authorized[0].enabled, false);
  assert.equal(authorized[0].schedule_id, rule.schedule_id);
  assert.ok(authorized[0].version > stale.version);
  assert.deepEqual((await query({ type: 'automation_runs', bot_ref: fromCLI.id, limit: 1 })).runs, []);
  record('Explicit PTY grant authorized the updated revision without enabling or running the schedule.');

  const bot_ref = fromCLI.id;
  const resumed = await query({type: 'automation_set_enabled', bot_ref, automation_id: rule.id, expected_version: authorized[0].version, enabled: true});
  assert.ok(resumed.automation?.enabled, resumed.message);
  const changed = await query({type: 'update', bot_ref, expected_version: edited.config_version,
    update: {name: edited.name, description: edited.description, config: {...edited.config, model: {provider:'fixture', model:'alternate'}}}});
  assert.ok(changed.bot, changed.message);
  await page.locator('#nav-needs[data-count="1"]').waitFor();
  assert.equal((await cli('list')).find(b => b.id === bot_ref).attention[0].kind, 'grant');
  const expected = ['--expected-bot-version', String(edited.config_version)];
  const confirm = ['--grant-unattended', '--allow-external-side-effects'];
  const [before] = (await query({type:'automation_list', bot_ref})).automations;
  assert.ok(before.enabled && !before.grant_valid);
  const staleCommands = [
    [...schedule, ...confirm],
    [...edit, ...confirm],
    ['automation', 'grant', bot_ref, rule.id, '--allow-external-side-effects'],
  ];
  for (const command of staleCommands) {
    await assert.rejects(cli(...command, ...expected), err => JSON.parse(err.stderr).code === 'conflict');
  }
  const unchanged = (await query({type:'automation_list', bot_ref})).automations;
  assert.equal(unchanged.length, 1);
  assert.deepEqual(unchanged[0], before);
  assert.equal((await cli('list')).find(b => b.id === bot_ref).attention[0].kind, 'grant');
  record('Host refused stale CLI create, update and grant. Rule, linked schedule and authorization stayed unchanged.');
  await pty('regrant-inbox');
  await page.locator('#nav-needs[data-count="0"]').waitFor({state:'attached'});
  const [renewed] = (await query({type:'automation_list',bot_ref})).automations;
  assert.ok(renewed.enabled && renewed.grant_valid);
  assert.equal(renewed.schedule_id,rule.schedule_id);
  assert.deepEqual((await query({type:'automation_runs',bot_ref,limit:1})).runs, []);
  record('N19 Disabled rules stayed out of the count. A model change invalidated an active grant. PTY renewal cleared it in Desktop.');

  await pty('group');
  const { groups } = await query({ type: 'group_list' });
  assert.equal(groups.length, 1);
  assert.equal(groups[0].name, 'Readers');
  assert.equal(groups[0].members.length, 2);
  assert.equal(groups[0].mode, 'leader');
  assert.ok(groups[0].members.includes(groups[0].leader));
  assert.ok(!groups[0].budget);
  await page.locator('#bot-shortcuts [data-entry-type=group] .bot-quick').filter({ hasText: 'Readers' }).waitFor();
  assert.equal(evidence.loopback, 1);
  record('A two-member group created in the PTY appears in the Desktop sidebar without an implicit budget.');

  const worker = await cli('worker', 'create', fromCLI.id, '--task', task.id, '--title', 'Inspect links',
    '--brief', 'Request permission without making a network connection.');
  const badge = page.locator('#nav-needs');
  await page.locator('#nav-needs[data-count="1"]').waitFor();
  const pending = async () => cli('pending', fromCLI.id);
  const item = (await pending()).find(i => i.state === 'pending');
  assert.equal(item.kind, 'approval');
  assert.equal(item.session_id, worker.session_id);
  await page.locator('#nav-needs').click();
  await page.locator('.bot-need-row [data-bot-act=open-session]').click();
  await page.locator('.approval-card').waitFor();
  await pty('worker');
  await page.locator('.approval-card').waitFor({state:'hidden'});
  const remaining = (await cli('list')).flatMap(b => b.attention);
  assert.ok(remaining.every(i => i.kind !== 'approval'));
  await page.waitForFunction(count => document.querySelector('#nav-needs').dataset.count === String(count), remaining.length);
  assert.equal(await badge.isVisible(), remaining.length !== 0);
  assert.ok((await pending()).some(i => i.interaction_id === item.interaction_id && i.state === 'denied'));
  record('CLI-dispatched Worker inspected from the PTY task. Original approval denied there, Desktop and CLI reconciled.');
});
