// Isolated Electron + workspace runtime. Optional --work uses a loopback-only scripted provider.
import { _electron as electron } from 'playwright';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { createWorkProbe, saveRuleAndCapture } from './bots-work.mjs';
import { shortcut } from './shortcut.mjs';
import { randomUUID } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, realpath, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import os from 'node:os';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), 'desktop-bots-')));
const home = path.join(dir, 'leveler');
const workspace = path.join(dir, 'workspace');
const out = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../docs/dev/bot-system-r4-abc/r4-b');
for (const folder of [home, workspace, out]) await mkdir(folder, { recursive: true });
const evidence = { binary, workspace, modelRequests: 0, checks: [], pageErrors: [] };
const unboundTest = process.argv.includes('--unbound');
const scripted = unboundTest ? 'unbound' : process.argv.includes('--git') ? 'git' : process.argv.includes('--work') ? 'work' : process.argv.includes('--runs') ? 'runs' : null;
const probe = scripted ? createWorkProbe(evidence, scripted) : null;
const groupTest = process.argv.includes('--groups');
const groupCalls = [];
let nonStreamingCalls = 0;
let delegation;
const groupStreams = [];
const reviewBrief = 'Check the assignment as an independent read-only reviewer.';
// The Worker attempt envelope identifies the specialist request independently
// of its tool list; the brief pins the delegated assignment under review.
const isReviewWorkerRequest = request => (request.messages ?? []).some(message => {
  const content = JSON.stringify(message.content ?? '');
  const identity = /\[worker-attempt:bworker_[0-9a-f-]+-a\d+\]|Worker assignment \(attempt \d+\)/.test(content);
  return identity && content.includes(reviewBrief);
});

const guard = createServer(async (req, res) => {
  if (groupTest) {
    let body = '';
    for await (const chunk of req) body += chunk;
    const request = JSON.parse(body);
    if (!request.stream) {
      nonStreamingCalls++;
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
    }
    groupCalls.push(request);
    let tool;
    if (delegation) {
      const workerRequest = isReviewWorkerRequest(request);
      const parent = !workerRequest;
      groupStreams.push({ parent, result: request.messages.filter(m => m.role === 'tool').at(-1)?.content?.slice(0, 130) });
      if (!parent && !delegation.reviewed) {
        delegation.reviewed = true;
        tool = { index: 0, id: 'review-group', type: 'function', function: {
          name: 'update_goal', arguments: JSON.stringify({ status: 'complete', summary: 'Reviewed the assignment.',
            verification: { status: 'not_applicable', detail: 'Read-only review of a group assignment.' } }),
        } };
      } else if (parent && !delegation.checked) {
        delegation.checked = true;
        tool = { index: 0, id: 'inspect-group', type: 'function', function: {
          name: 'task_inspect', arguments: JSON.stringify({ action: 'list' }),
        } };
      } else if (parent && !delegation.direct) {
        delegation.direct = true;
        tool = { index: 0, id: 'inspect-foreign', type: 'function', function: {
          name: 'task_inspect', arguments: JSON.stringify({ action: 'get', task_id: delegation.privateId }),
        } };
      } else if (parent && delegation.queue.length) {
        const member = delegation.queue.shift();
        tool = { index: 0, id: 'group-' + groupCalls.length, type: 'function', function: {
          name: 'worker_create', arguments: JSON.stringify({ task_id: delegation.task_id, title: 'Acceptance', brief: reviewBrief, group_member_id: member, read_only: true }),
        } };
      }
    }
    const delta = tool ? { tool_calls: [tool] } : { content: 'Group response ' + groupCalls.length };
    const frame = {
      choices: [{ index: 0, delta, finish_reason: tool ? 'tool_calls' : 'stop' }],
      usage: { prompt_tokens: 100, completion_tokens: 30, total_tokens: 130, prompt_tokens_details: { cached_tokens: 20 } },
    };
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    return res.end('data: ' + JSON.stringify(frame) + '\n\ndata: [DONE]\n\n');
  }
  if (probe) return probe.respond(req, res);
  evidence.modelRequests++;
  res.writeHead(403).end();
});
await new Promise(resolve => guard.listen(0, '127.0.0.1', resolve));
let app;
let page;
let fixtureServer;
const reconnect = process.argv.includes('--reconnect');
const screenshot = name => page.screenshot({ scale: 'css', path: path.join(out, (scripted ? scripted + '-' : '') + name + '.png') });
const record = name => { evidence.checks.push(name); console.log(name); };
async function exercise() {
  const env = {
    HOME: dir, PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: process.env.LANG || 'en_US.UTF-8',
    LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
  };
  // Rule creation verifies the MindSpace access policy. Rule scenarios
  // configure a real isolated vault/state with the initialized Space id. The
  // unbound negative also enables MindSpace against that initialized state,
  // but with a mismatched space_id and no workspace binding, so the explicit
  // binding cannot be verified and the Host rejects rule creation. Non-rule
  // scenarios keep MindSpace unconfigured.
  const usesRules = !groupTest && !reconnect && (scripted === 'runs' || (scripted === null && !unboundTest));
  const configuresMindSpace = usesRules || (unboundTest && !groupTest && !reconnect);
  let mindspace = '';
  if (configuresMindSpace) {
    const vault = path.join(home, 'mindspace/vault'), state = path.join(home, 'mindspace/state');
    const init = await promisify(execFile)(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'Local', '--json'], { env, cwd: dir, timeout: 30000 });
    const configured = JSON.parse(init.stdout).space_id;
    // The CLI initializes an independent Space; the unbound run requests a
    // different id so neither the workspace binding nor auto-initialization
    // can resolve the configured binding.
    const spaceId = unboundTest ? configured + '-missing' : configured;
    mindspace = `
[mindspace]
enabled=true
vault_path="mindspace/vault"
state_path="mindspace/state"
space_id="${spaceId}"
auto_capture=false
auto_dream=false
`;
  }
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"
[retry]
max_retries=0
[assist]
prompt_suggestions=false
away_summary=false
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${guard.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
` + mindspace, { mode: 0o600 });
  async function launch() {
    app = await electron.launch({
      args: [root, '--user-data-dir=' + path.join(dir, 'profile')],
      env,
    });
    page = await app.firstWindow();
    page.setDefaultTimeout(9000);
    page.on('pageerror', error => evidence.pageErrors.push(error.message));
    await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  }
  if (scripted === 'git') {
    // Use a disposable local clone. No test Worker may touch the source checkout.
    const fixture = await realpath(process.env.LEVELER_BOT_GIT_FIXTURE || path.resolve(root, '../../..'));
    await promisify(execFile)('git', ['clone', '--local', '--shared', '--single-branch', '--no-tags', '--', fixture, workspace], { env, cwd: dir });
  }
  if (reconnect) {
    const ready = path.join(dir, randomUUID() + '.json');
    fixtureServer = spawn(binary, ['--repo', workspace, 'serve', '--ready-json', ready], { env, cwd: workspace, stdio: 'ignore' });
    const deadline = Date.now() + 15000;
    while (!existsSync(ready)) {
      assert.ok(Date.now() < deadline && fixtureServer.exitCode == null, 'test daemon did not start');
      await delay(50);
    }
  }
  await launch();
  async function openProject() {
    await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
    const session = await page.evaluate(async request => {
      const folder = await window.desktop.chooseFolder();
      return window.desktop.createTask(folder.id, request);
    }, randomUUID());
    assert.equal(session.session.repository, workspace);
  }
  await openProject();
  const action = name => page.locator(`[data-bot-act="${name}"]:visible`).first();
  const field = name => page.locator(`[data-bot-field="${name}"]:visible`);
  const managerTab = tab => page.locator(`dialog.bot-manager-dialog [data-bot-act="manager-tab"][data-tab="${tab}"]`);
  const closeManager = () => page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
  const view = async name => {
    if (await page.locator('#entry-page').isVisible()) await action('close-bots').click();
    if (await page.locator('dialog.bot-manager-dialog').isVisible()) await closeManager();
    if (name === 'automations') {
      await page.locator('#bot-shortcuts .bot-quick').filter({hasText: bot.name}).click({button: 'right'});
      await page.getByRole('menuitem', {name: '自动化', exact: true}).click();
    } else await page.locator(name === 'settings' ? '#bot-edit' : '#bot-tasks').click();
    await page.locator('dialog.bot-manager-dialog').waitFor({ state: 'visible' });
  };
  const query = request => page.evaluate(request => window.desktop.bots({ request, query_id: crypto.randomUUID() }), request);
  // Seed explicit grants for the scripted exercises only. The separate
  // creation journeys exercise the minimal form and safe defaults.
  const { bot } = await query({type: 'create', request_id: randomUUID(), create: {
    name: 'Release review', workspace, permission_mode: probe || groupTest ? 'assisted' : 'request_approval',
    soul: 'Review requests only.', model: { provider:'fixture', model:'m' },
  }});
  assert.ok(bot.accessible_here);
  assert.equal(bot.soul.trim(), 'Review requests only.');
  assert.equal(bot.config.model.provider, 'fixture');
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1440, 900));
  await page.locator('#bot-shortcuts').getByText(bot.name,{exact:true}).click();
  await page.locator('#bot-tasks').waitFor();
  await page.locator('#bot-shortcuts .bot-quick').filter({ hasText: bot.name }).first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: /^(?:任务|Tasks)$/ }).waitFor();
  await page.keyboard.press('Escape');
  if (groupTest) {
    const groups = await query({ type: "group_list" });
    assert.deepEqual(groups.groups, []);
    const quick = page.locator('.bot-sections');
    const second = (await query({ type: 'create', request_id: randomUUID(), create: { name: '测试助手', workspace } })).bot;
    await quick.getByText(second.name).waitFor();
    await page.locator('#bot-add').click();
    await page.getByRole('menuitem', { name: /^(?:创建群组|Create group)$/ }).click();
    const dialog = page.locator('#bot-group-create');
    await dialog.locator('input[type=text]').fill('研发组');
    await dialog.getByText(bot.name).click();
    await dialog.getByText(second.name).click();
    await dialog.getByRole('button', { name: '创建', exact: true }).click();
    await quick.getByText('研发组').waitFor();
    const recipient = page.locator('#group-recipient');
    await recipient.waitFor();
    const initialRecipient = await recipient.innerText();
    await page.locator('#message').fill('Held for an explicit recipient.');
    await page.locator('#message').press('Enter');
    await page.getByRole('menuitem', { name: second.name }).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('#message').inputValue(), 'Held for an explicit recipient.');
    await page.locator('#message').fill('');
    await page.locator('#group-recipient').click();
    await page.getByRole('menuitem', { name: second.name }).click();
    await page.locator('#group-recipient').filter({ hasText: second.name }).waitFor();
    assert.equal(groupCalls.length, 0);
    const send = async (text, n) => {
      await page.locator('#message').fill(text);
      await page.locator('#send').click();
      await page.locator('.message.assistant').filter({ hasText: 'Group response ' + n }).first().waitFor();
      assert.equal(groupCalls.length, n);
    };
    await send('Review GROUP_DELIVERY.', 1);
    await screenshot('group-chat');
    const group = (await query({ type: 'group_list' })).groups[0];
    assert.ok(group.sessions[second.id]);
    // Watch intermediate DOM states too. A final snapshot misses a sidebar
    // that collapses for one frame while the bridge reattaches.
    await quick.evaluate(list => {
      const rows = [...list.querySelectorAll('.bot-quick-row')];
      const below = document.querySelector('.sidebar-workspaces');
      const top = below.getBoundingClientRect().top;
      const changes = new Set();
      const observer = new MutationObserver(() => {
        if (below.getBoundingClientRect().top !== top) changes.add('layout shift');
        if (rows.some(row => !row.isConnected)) changes.add('detached shortcut');
        if (rows.some((row, i) => row !== list.querySelectorAll('.bot-quick-row')[i])) changes.add('reordered shortcuts');
        if (list.querySelectorAll('[aria-current="true"]').length !== 1) changes.add('missing selection');
        if (document.querySelector('#workspace-list').textContent.includes('GROUP_DELIVERY')) changes.add('group in session list');
      });
      observer.observe(list, { childList: true, subtree: true, attributeFilter: ['aria-current'] });
      observer.observe(document.querySelector('#workspace-list'), { childList: true, subtree: true });
      window.finishShortcutCheck = () => { observer.disconnect(); return [...changes]; };
    });
    await quick.getByText(second.name).click();
    await page.locator('#group-recipient').waitFor({ state: 'hidden' });
    const personal = (await query({ type: 'open_chat', bot_ref: second.id })).session_id;
    assert.notEqual(personal, group.sessions[second.id]);
    await send('Review PRIVATE_INPUT.', 2);
    assert.ok(!JSON.stringify(groupCalls[1].messages).includes('GROUP_DELIVERY'));
    await quick.getByText('研发组').click();
    await page.locator('#group-recipient').waitFor();
    assert.deepEqual(await page.evaluate(() => window.finishShortcutCheck()), []);
    await quick.locator('[aria-current="true"] .bot-quick-name').filter({ hasText: '研发组' }).waitFor();
    record('Switching from a group to a Bot and back keeps the mixed sidebar and sessions in place.');
    const sendGlyph = await page.locator('#send svg').elementHandle();
    await page.locator('#message').fill('@');
    await page.getByRole('menuitem', { name: bot.name }).click();
    await page.locator('#group-recipient').filter({ hasText: bot.name }).waitFor();
    await page.locator('.group-text').filter({ hasText: 'GROUP_DELIVERY' }).first().waitFor();
    await send('Review context.', 3);
    assert.ok(await sendGlyph.evaluate(node => node.isConnected), 'A metadata refresh can lose a click by replacing the send target.');
    const messages = JSON.stringify(groupCalls[2].messages);
    assert.ok(messages.includes('GROUP_DELIVERY'));
    assert.ok(!messages.includes('PRIVATE_INPUT'));
    record('Recipient sessions share recent text. Private Home is isolated. Exactly one stream per explicit send.');
    await screenshot('mixed');
    assert.ok(messages.includes(second.id), 'member directory missing');
    const schema = groupCalls[2].tools.find(t => t.function.name === 'worker_create')?.function.parameters;
    assert.ok(!schema?.properties?.group_member_id, 'manual mode cannot delegate');
    await page.locator('#message').fill('Unsent draft');
    await page.locator('#group-recipient').click();
    await page.getByRole('menuitem', { name: second.name }).click();
    await page.locator('#group-recipient').filter({ hasText: second.name }).waitFor();
    assert.equal(await page.locator('#message').inputValue(), '');
    await page.locator('#group-recipient').click();
    await page.getByRole('menuitem', { name: bot.name }).click();
    await page.locator('#group-recipient').filter({ hasText: bot.name }).waitFor();
    assert.equal(await page.locator('#message').inputValue(), 'Unsent draft');
    assert.equal(groupCalls.length, 3);
    record('Draft survives recipient switching and remains bound to its original session.');
    const other = (await query({ type: 'create', create: { name: 'Elsewhere', workspace } })).bot;
    await query({ type: 'group_create', request_id: randomUUID(), name: 'Elsewhere group', members: [bot.id, other.id] });
    const renamed = await query({ type: 'update', bot_ref: second.id, expected_version: second.config_version,
      update: { name: 'Sky', description: second.description, config: { ...second.config, permission_mode: 'assisted' } } });
    assert.equal(renamed.type, 'bot');
    await quick.getByText('Sky', { exact: true }).waitFor();
    await page.locator('.bot-return').click();
    await dialog.getByRole('textbox', { name: /Sky/ }).fill('CHECK_RELEASE');
    await dialog.getByRole('combobox', { name: '协作模式' }).selectOption('leader');
    const leaderPending = await dialog.getByRole('button', { name: '保存' }).isDisabled();
    await dialog.getByRole('combobox', { name: '负责人' }).selectOption(bot.id);
    const budgetRequests = dialog.getByRole('spinbutton', { name: '请求阈值' });
    await dialog.locator('.group-budget summary').click();
    assert.equal(await budgetRequests.inputValue(), '', 'new groups have no implicit budget limits');
    await budgetRequests.fill('401');
    assert.equal(await dialog.getByRole('button', { name: '保存' }).isDisabled(), true);
    await budgetRequests.fill('22');
    await dialog.getByRole('spinbutton', { name: 'Token 阈值' }).fill('500000');
    await dialog.getByRole('spinbutton', { name: '时长（秒）' }).fill('450');
    await screenshot('settings');
    await dialog.getByRole('button', { name: '保存' }).click();
    await dialog.waitFor({ state: 'hidden' });
    const update = await query({ type: 'group_get', group_id: group.id });
    assert.equal(update.group.leader, bot.id);
    assert.equal(update.group.roles[second.id], 'CHECK_RELEASE');
    assert.equal(update.type, 'group');
    assert.deepEqual(update.group.budget, { max_model_requests: 22, max_model_tokens: 500000, max_duration_secs: 450 });
    const task = await query({ type: 'task_create', bot_ref: bot.id, request_id: randomUUID(),
      create: { title: 'Delegate QA in this group', session_id: update.group.sessions[bot.id] } });
    assert.ok(update.group.sessions[bot.id]);
    assert.equal(task.task?.execution_session_id, update.group.sessions[bot.id]);
    assert.equal(task.type, 'task', JSON.stringify(task));
    const privateTask = await query({ type: 'task_create', bot_ref: bot.id, request_id: randomUUID(), create: { title: 'PRIVATE_TASK' } });
    assert.equal(privateTask.type, 'task');
    delegation = { privateId: privateTask.task.id, queue: [other.id, second.id], task_id: task.task.id };
    await page.locator('#message').fill('Assign a QA check to the group specialist.');
    await page.locator('#send').click();
    await page.locator('.message.assistant').filter({ hasText: /Group response ([4-9]|[1-9][0-9]+)/ }).first().waitFor();
    assert.ok(JSON.stringify(groupCalls[4].messages).includes(task.task.id));
    assert.ok(!JSON.stringify(groupCalls[4].messages).includes('PRIVATE_TASK'), 'another session leaked into task_inspect');
    assert.ok(!JSON.stringify(groupCalls[5].messages).includes('PRIVATE_TASK'), 'foreign task ID granted access');
    assert.ok(JSON.stringify(groupCalls[3].messages).includes('Sky'));
    assert.ok(JSON.stringify(groupCalls[3].messages).includes('CHECK_RELEASE'), 'group responsibility missing');
    assert.ok(groupCalls[3].tools.find(t => t.function.name === 'worker_create')?.function.parameters.properties.group_member_id);
    const until = Date.now() + 12000;
    let current;
    do {
      current = (await query({ type: 'group_get', group_id: group.id })).group;
      if (current?.handoffs?.[0]?.state === 'completed') break;
      await delay(100);
    } while (Date.now() < until);
    assert.equal(current.handoffs?.length, 1, JSON.stringify(groupStreams));
    assert.equal(current.handoffs[0].state, 'completed', JSON.stringify(groupStreams));
    assert.equal(current.handoffs[0].recipient, second.id);
    assert.equal(current.handoffs[0].sender, bot.id);
    assert.equal(current.handoffs[0].task_id, task.task.id);
    assert.equal(current.handoffs[0].group_version, update.group.version);
    assert.ok(current.handoffs[0].request_id);
    const aggregate = current.task_usage.find(t => t.task_id === task.task.id);
    assert.deepEqual(aggregate.budget, update.group.budget);
    assert.equal(aggregate.workers, 1);
    assert.equal(aggregate.handoffs, 1);
    assert.ok(aggregate.usage.requests > 0);
    assert.ok(groupStreams.some(s => !s.parent), 'specialist did not run');
    const workerRequests = groupCalls.slice(3).filter(isReviewWorkerRequest);
    assert.ok(workerRequests.length > 0, 'read-only specialist Worker request missing');
    for (const call of workerRequests) {
      assert.ok(!(call.tools ?? []).some(t => ['write', 'command', 'worker_create'].includes(t.function.name)),
        'read-only review Worker must not receive write, command or worker_create');
      assert.ok(!JSON.stringify(call.messages).includes('PRIVATE_INPUT'), 'another session leaked into the Worker');
    }
    const worker = workerRequests[0];
    assert.ok(JSON.stringify(worker.messages).includes('CHECK_RELEASE'));
    await page.locator('.group-handoff').filter({ hasText: '已执行' }).waitFor();
    await page.locator('.group-handoff small').filter({ hasText: '/22 次请求' }).waitFor();
    record('Leader scoped dispatch denied another group and executed one specialist via the Worker runtime.');
    await page.locator('#stop').waitFor({ state: 'hidden' });
    await screenshot('delegation');
    await page.locator('.group-handoff').click();
    const detail = page.locator('.bot-worker-detail');
    await detail.waitFor();
    assert.equal(await detail.getAttribute('data-id'), current.handoffs[0].worker_id);
    await screenshot('handoff-result');
    const resultDetails = await detail.innerText();
    assert.ok(resultDetails.includes('Sky'), 'missing handoff recipient');
    assert.ok(resultDetails.includes(task.task.title), 'missing root task');
    await action('back-task').click();
    assert.equal(await page.locator('.bot-task-detail').getAttribute('data-id'), task.task.id);
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    await recipient.waitFor();
    const internalMessages = () => page.locator('.message.user').filter({ hasText: '[BOT INTERNAL EVENT]' }).count();
    const observed = { initialRecipient, leaderPending, liveNotices: await internalMessages() };
    const countBeforeReads = groupCalls.length + nonStreamingCalls;
    await quick.getByText('Sky', { exact: true }).click();
    await recipient.waitFor({ state: 'hidden' });
    await quick.getByText('研发组', { exact: true }).click();
    await recipient.filter({ hasText: bot.name }).waitFor();
    await page.locator('.group-handoff').filter({ hasText: '已执行' }).waitFor();
    observed.reopenedNotices = await internalMessages();
    record('Opening the handoff selected its original task and Worker. Reopening the group restored the handoff.');
    await quick.getByText('研发组', { exact: true }).click({ button: 'right' });
    await page.getByRole('menuitem', { name: '置顶', exact: true }).click();
    for (const name of ['Docs', 'Infra', 'Research']) {
      assert.equal((await query({ type: 'create', create: { name, workspace } })).type, 'bot');
    }
    await page.locator('#nav-bots').filter({ hasText: '8' }).waitFor();
    const navBots = page.locator('#nav-bots');
    await navBots.click();
    const directory = page.locator('#bot-directory');
    const directorySearch = directory.locator('input[type=search]');
    await directorySearch.fill('CHECK_RELEASE');
    assert.deepEqual(await directory.locator('.bot-quick-name').allTextContents(), ['研发组']);
    assert.ok(await directorySearch.evaluate(node => node === document.activeElement), 'directory search keeps focus after filtering');
    // An open inner menu owns the first Escape; the non-empty search and its
    // directory must survive that key press.
    await directory.getByRole('button', { name: /^(?:新建|New)$/ }).click();
    await page.getByRole('menu').waitFor();
    await page.keyboard.press('Escape');
    await page.getByRole('menu').waitFor({ state: 'hidden' });
    await directory.waitFor({ state: 'visible' });
    assert.equal(await directorySearch.inputValue(), 'CHECK_RELEASE');
    await directorySearch.click();
    assert.ok(await directorySearch.evaluate(node => node === document.activeElement), 'search refocuses before the close check');
    await page.keyboard.press('Escape');
    await directory.waitFor({ state: 'hidden' });
    assert.equal(await page.locator('dialog[open]').count(), 0, 'one Escape with a non-empty search closes the directory');
    assert.ok(await navBots.evaluate(node => node === document.activeElement), 'closing the directory restores focus to its trigger');
    assert.equal(await quick.locator('.bot-quick-row').count(), 6);
    // Reopening starts empty, shows every entry and focuses search; Escape on
    // the empty field closes through the same dialog session and restores focus.
    await navBots.click();
    await directory.waitFor({ state: 'visible' });
    assert.equal(await directorySearch.inputValue(), '');
    assert.equal(await directory.locator('.bot-quick-row').count(), 8);
    assert.ok(await directorySearch.evaluate(node => node === document.activeElement), 'reopened directory focuses its search field');
    await page.keyboard.press('Escape');
    await directory.waitFor({ state: 'hidden' });
    assert.ok(await navBots.evaluate(node => node === document.activeElement), 'reopen Escape also restores trigger focus');
    record('Directory Escape with a non-empty search closes once, restores focus, and reopens empty with all eight entries.');
    assert.equal(await page.locator('#bot-shortcuts .bot-quick-name').first().innerText(), '研发组');
    await page.locator('#bot-fold').click();
    await page.locator('#bot-shortcuts').waitFor({ state: 'hidden' });
    assert.equal(await page.locator('#group-shortcuts').count(), 0);
    await page.locator('#bot-fold').click();
    await page.locator('#bot-shortcuts').waitFor();
    record('Mixed shortcuts fold, pin and search eight real entries by role.');
    const sameName = (await query({ type: 'create', request_id: randomUUID(), create: { name: 'Sky', workspace } })).bot;
    assert.ok(sameName && sameName.id !== second.id);
    await page.locator('#nav-bots').filter({ hasText: '9' }).waitFor();
    await page.locator('.bot-return').click();
    const duplicate = dialog.getByRole('checkbox', { name: new RegExp(sameName.id.slice(-6)) });
    await duplicate.check();
    const role = 'QA'.repeat(125);
    await dialog.getByRole('textbox', { name: new RegExp(sameName.id.slice(-6)) }).fill(role);
    await dialog.getByRole('combobox', { name: '协作模式' }).selectOption('collaborative');
    await dialog.getByRole('button', { name: '保存' }).click();
    await dialog.waitFor({ state: 'hidden' });
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(860, 680));
    await page.waitForFunction(() => window.innerWidth === 860);
    await recipient.click();
    const longRole = page.getByRole('menuitem', { name: new RegExp(sameName.id.slice(-6)) });
    await longRole.waitFor();
    const menu = page.getByRole('menu');
    observed.menuFits = await menu.evaluate(node => node.getBoundingClientRect().right <= window.innerWidth && node.scrollWidth <= node.clientWidth + 1);
    await screenshot('long-role');
    await page.keyboard.press('Escape');
    await page.locator('.bot-return').click();
    await duplicate.uncheck();
    await dialog.getByRole('combobox', { name: '协作模式' }).selectOption('manual');
    await dialog.getByText(/停止新协作/).waitFor();
    assert.match(await dialog.innerText(), /请求取消.*已接管/);
    await dialog.locator('.group-budget summary').click();
    assert.equal(await budgetRequests.inputValue(), '22');
    await budgetRequests.fill('28');
    await dialog.getByRole('button', { name: '保存' }).click();
    await dialog.waitFor({ state: 'hidden' });
    const stopped = (await query({ type: 'group_get', group_id: group.id })).group;
    assert.equal(stopped.mode, 'manual');
    assert.deepEqual(stopped.members, group.members);
    assert.equal(stopped.handoffs[0].worker_id, current.handoffs[0].worker_id);
    assert.equal(stopped.roles[second.id], 'CHECK_RELEASE');
    assert.equal(stopped.budget.max_model_requests, 28);
    assert.deepEqual(stopped.task_usage.find(t => t.task_id === task.task.id).budget, update.group.budget);
    assert.ok((await page.locator('.group-handoff small').innerText()).includes('/22 次请求'));
    record('Task usage stayed on the original budget after a group edit. Browsing caused no new model requests.');
    assert.equal((await query({ type: 'get', bot_ref: sameName.id })).bot.id, sameName.id);
    await recipient.filter({ hasText: '选择回复成员' }).waitFor();
    const groupCli = async (command, ...args) => {
      const { stdout } = await promisify(execFile)(binary,
        ['--repo', workspace, 'bot', 'group', command, group.id, ...args, '--json'],
        { cwd: workspace, env, timeout: 9000 });
      return JSON.parse(stdout);
    };
    const cli = await groupCli('show');
    assert.equal(cli.version, stopped.version);
    assert.deepEqual(cli.handoffs, stopped.handoffs);
    const usage = cli.task_usage.find(t => t.task_id === task.task.id).usage;
    assert.deepEqual(usage, stopped.task_usage.find(t => t.task_id === task.task.id).usage);
    assert.equal(usage.requests, groupStreams.length);
    assert.equal(usage.input_tokens, 100 * groupStreams.length);
    assert.equal(usage.cached_input_tokens, 20 * groupStreams.length);
    assert.equal(usage.output_tokens, 30 * groupStreams.length);
    await page.locator('.group-handoff small').filter({ hasText: (130 * groupStreams.length) + '/500000 tokens' }).waitFor();
    evidence.groupUsage = usage;
    await page.locator('.bot-return').click();
    const draft = dialog.getByRole('textbox', { name: '群组名称' });
    await draft.fill('Local draft');
    const external = await groupCli('update', '--expected-version', String(cli.version), '--name', 'External group');
    assert.deepEqual(external.budget, stopped.budget);
    await dialog.getByRole('button', { name: '保存' }).click();
    await dialog.locator('.bot-error:visible').waitFor();
    assert.equal(await draft.inputValue(), 'Local draft');
    await page.keyboard.press('Escape');
    await page.locator('.bot-return').filter({ hasText: 'External group' }).waitFor();
    assert.equal((await groupCli('show')).name, 'External group');
    record('CLI and Desktop saw identical handoffs and usage. A stale edit preserved its draft and could not overwrite a CLI rename.');
    assert.equal(groupCalls.length + nonStreamingCalls, countBeforeReads);
    console.log('Group interaction checks', observed);
    assert.deepEqual(observed, { initialRecipient: '@选择回复成员', leaderPending: true, liveNotices: 0, reopenedNotices: 0, menuFits: true });
    record('Manual selection and leader choice are explicit. Same-name roles fit 860px. Internal events stay out of user messages.');
    return;
  }
  if (probe) return probe.exercise({
    page, action, field, view, query, bot, screenshot, record, workspace,
    async finishInBackground(runId, respond) {
      await closeFixture();
      assert.ok(page.isClosed());
      respond();
      const args = ['--repo', workspace, 'bot', 'automation', 'runs', bot.id, '--json'];
      const expiry = Date.now() + 9000;
      let run;
      do {
        const { stdout } = await promisify(execFile)(binary, args, { env, cwd: workspace, timeout: 5000 });
        run = JSON.parse(stdout).find(item => item.id === runId);
        if (run?.state !== 'running') break;
        await delay(150);
      } while (Date.now() < expiry);
      evidence.background = { stateWhileClosed: run?.state, outcome: run?.outcome };
      assert.equal(run?.state, 'completed');
      await launch();
      const otherWorkspace = path.join(dir, 'other');
      await mkdir(otherWorkspace);
      assert.notEqual(otherWorkspace, workspace);
      await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, otherWorkspace);
      await page.evaluate(async () => window.desktop.connectBotProject((await window.desktop.chooseFolder()).id));
      // Bots are global identities: the directory and management stay available
      // from another connected project, while rule and run targets stay fixed.
      await page.locator('#nav-bots').click();
      const directory = page.locator('#bot-directory');
      await directory.getByText(bot.name, { exact: true }).waitFor();
      await directory.locator('.bot-quick').filter({ hasText: bot.name }).first().click();
      await page.locator('#bot-edit').waitFor();
      await page.locator('#bot-edit').click();
      const manager = page.locator('dialog.bot-manager-dialog');
      await manager.waitFor();
      await manager.locator('[data-bot-act="manager-tab"][data-tab="automations"]').click();
      await page.locator('.bot-rule-main').filter({ hasText: 'Manual cancellation' }).waitFor();
      assert.ok(await action('new-rule').isVisible(), 'global Bot management keeps creating automations available');
      const managedRule = (await query({ type: 'automation_list', bot_ref: bot.id })).automations.find(item => item.name === 'Manual cancellation');
      assert.ok(managedRule, 'the rule remains manageable from another project');
      assert.equal(managedRule.target.kind, 'project');
      assert.equal(managedRule.target.path, workspace);
      const listedRuns = (await query({ type: 'automation_runs', bot_ref: bot.id, limit: 10 })).runs;
      const backgroundRun = listedRuns.find(item => item.id === runId);
      assert.ok(backgroundRun, 'the completed run remains visible from another project');
      assert.equal(backgroundRun.target.kind, 'project');
      assert.equal(backgroundRun.target.path, workspace);
      assert.equal(backgroundRun.state, 'completed');
      await page.locator('.bot-rule-main').filter({ hasText: 'Manual cancellation' }).click();
      const scope = await manager.locator('.bot-scope').innerText();
      assert.ok(scope.includes('执行目标') && scope.includes(workspace), 'the fixed execution target stays on the original project');
      await screenshot('global-management');
      record('D07 a globally managed Bot kept its rule and fixed run target while another project was connected');
      await page.keyboard.press('Escape');
      await openProject();
      await view('automations');
      await page.locator('.bot-rule-main').filter({ hasText: 'Manual cancellation' }).click();
      const history = page.locator(`[data-bot-act="open-run"][data-id="${runId}"]`);
      await history.filter({ hasText: '已完成' }).waitFor();
      await history.click();
      await screenshot('restored');
      await action('open-session').click();
      await page.locator('.message.assistant').filter({ hasText: 'Background report ready.' }).waitFor();
      await screenshot('restored-chat');
      evidence.background.restored = true;
    },
    dispatch: () => promisify(execFile)(binary, ['--repo', workspace, 'schedule', 'dispatch', '--max', '1', '--json'], { env, cwd: workspace, timeout: 12000 }),
  });
  async function resize(width, height) {
    await app.evaluate(({ BrowserWindow }, bounds) => {
      BrowserWindow.getAllWindows()[0].setSize(...bounds);
    }, [width, height]);
    await page.waitForFunction(width => window.innerWidth === width, width);
    assert.equal(await page.locator('.bot-page:visible,.bot-task-panel:visible').first().evaluate(el => el.scrollWidth <= el.clientWidth + 1), true);
  }
  await view('settings');
  await resize(1440, 900);
  if (!reconnect) {
    const before = Date.now();
    for (let i = 0; i < 6; i++) {
      await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
      await view('settings');
      await page.locator('#bot-manager-heading').waitFor();
    }
    evidence.reopenMs = Date.now() - before;
    record('D08 reopened Bot management six times within one Desktop session');
  }
  record('D01 created in the isolated workspace with explicit SOUL and model');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  if (!reconnect) await screenshot('editing');
  await page.evaluate(() => {
    window.botEvents = [];
    window.desktop.onEvent(frame => { if (frame.event === 'bots_changed') window.botEvents.push(frame.data.reason); });
  });
  const external = action => promisify(execFile)(binary, ['--repo', workspace, 'bot', action, bot.id, '--json'], { env, cwd: workspace, timeout: 10000 });
  if (reconnect) {
    const taskCli = async (op, ...args) => JSON.parse((await promisify(execFile)(binary,
      ['--repo', workspace, 'bot', 'task', op, bot.id, ...args, '--json'], { env, cwd: workspace, timeout: 10000 })).stdout);
    const review = await taskCli('create', '--title', 'Review after reconnect');
    await taskCli('start', review.id);
    await taskCli('set-state', review.id, '--state', 'needs-user', '--reason', 'Review requested');
    await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
    await page.locator('#nav-needs[data-count="1"]').click();
    const entry = page.locator('.bot-need-row').filter({hasText:'Review after reconnect'}).locator('button');
    await entry.waitFor();
    await page.evaluate(() => {
      window.linkCounts = [];
      const badge = document.getElementById('nav-needs');
      new MutationObserver(() => window.linkCounts.push([badge.dataset.count, badge.disabled])).observe(badge, {attributes:true, attributeFilter:['data-count','disabled']});
      window.botConnectionEvents = [];
      window.desktop.onEvent(frame => {
        if (['bots_changed', 'connection'].includes(frame.event)) window.botConnectionEvents.push([Date.now(), frame.event, frame.data?.reason, frame.state, frame.runtime?.state]);
      });
    });
    const before = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.equal(before.pid, fixtureServer.pid);
    const stopped = once(fixtureServer, 'exit');
    fixtureServer.kill('SIGKILL');
    await stopped;
    await page.waitForFunction(() => window.botEvents.some(reason => ['disconnected', 'reconnected'].includes(reason)));
    await screenshot('link-change');
    await page.locator('#nav-needs[data-count="1"]').waitFor();
    await page.locator('.bot-need-row button:enabled').waitFor();
    assert.equal(await entry.count(),1);
    assert.equal(await entry.getAttribute('data-id'),review.id);
    const [restored] = (await query({type:'list'})).bots;
    assert.deepEqual(restored.attention.map(item=>item.task_id),[review.id]);
    await screenshot('restored-count');
    evidence.linkCounts = await page.evaluate(() => window.linkCounts);
    assert.ok(evidence.linkCounts.some(([count, disabled]) => count === 'unknown' && disabled));
    assert.ok(!evidence.linkCounts.some(([count]) => count === '0'));
    await taskCli('cancel', review.id);
    await entry.waitFor({state:'hidden'});
    await view('settings');
    evidence.pause = JSON.parse((await external('pause')).stdout).lifecycle;
    assert.equal(evidence.pause, 'paused');
    const paused = Date.now();
    await action('resume-bot').waitFor();
    evidence.resyncMs = Date.now() - paused;
    const after = await page.evaluate(() => window.desktop.runtimeInfo());
    assert.notEqual(after.pid, before.pid);
    assert.ok(after.pid > 0);
    evidence.processReplaced = true;
    await page.locator('#nav-needs[data-count="0"]').waitFor({state:'attached'});
    assert.equal(await page.locator('#nav-needs').isVisible(),false);
    record('N20 N21 Host loss produced an unavailable count with actions disabled. Reconnected directory and open inbox recovered the same task exactly once. Only cancellation cleared the badge.');
    await external('resume');
    await action('pause-bot').waitFor();
    evidence.events = await page.evaluate(() => window.botEvents);
    assert.ok(evidence.events.some(reason => ['reconnected', 'resync'].includes(reason)));
    record('D07 restored the subscription and reconciled the Bot after an isolated daemon crash');
    return;
  }
  const start = Date.now();
  await external('pause');
  await action('resume-bot').waitFor();
  await external('resume');
  await action('pause-bot').waitFor();
  evidence.cliSyncMs = Date.now() - start;
  evidence.cliEvents = await page.evaluate(() => window.botEvents.slice());
  assert.ok(evidence.cliEvents.filter(reason => reason === 'changed').length >= 2);
  record('B08 external CLI pause and resume reflected through the event stream without a refresh');
  await view('settings');
  await managerTab('identity').click();
  await field('soul').fill('Updated from Desktop.');
  await action('save-soul').click();
  await page.locator('.toast[data-tone="success"]').waitFor();
  await field('soul').fill('Keep this draft.');
  const latest = (await query({ type: 'list' })).bots[0];
  assert.equal(latest.soul.trim(), 'Updated from Desktop.');
  const change = await query({ type: 'set_soul', bot_ref: bot.id, expected_version: latest.config_version, expected_soul_sha256: latest.soul_sha256, soul: 'External edit.' });
  assert.ok(change.bot, change.message);
  await action('reload-settings').waitFor();
  assert.equal(await field('soul').inputValue(), 'Keep this draft.');
  await action('save-soul').click();
  await page.locator('.toast[data-tone="error"]').waitFor();
  assert.equal(await field('soul').inputValue(), 'Keep this draft.');
  assert.equal((await query({ type: 'list' })).bots[0].soul.trim(), 'External edit.');
  record('D07 stale SOUL save rejected, draft preserved');
  await view('tasks');
  await page.locator('#bot-manager-heading').filter({ hasText: /^(?:任务|Tasks)$/ }).waitFor();
  await page.locator('.bot-page [data-bot-tasks-board] .bot-task-list').waitFor();
  assert.equal(await page.locator('#rightbar .bot-task-row').count(), 0);
  await action('new-task').click();
  await field('taskTitle').fill('Review docs');
  await field('taskDescription').fill('Check release notes.');
  await field('taskAcceptance').fill('Reviewed by the user');
  await action('create-task').click();
  await action('task-start').click();
  await page.locator('details[data-item="more"] > summary').click();
  await action('task-accept').click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  await action('task-reopen').waitFor();
  const tasks = (await query({ type: 'task_list', bot_ref: bot.id, include_closed: true })).tasks;
  assert.equal(tasks[0].state, 'done');
  assert.equal(tasks[0].completion.user_acceptance, true);
  record('D05 task started and explicitly accepted by the user');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await resize(1024, 768);
  await screenshot('tasks');
  await view('automations');
  await action('new-rule').click();
  await page.locator('.bot-modal summary').click();
  assert.match(await page.locator('.bot-modal').innerText(), /在途请求/);
  await field('ruleName').fill('Release reminder');
  await field('rulePrompt').fill('Prepare a reminder.');
  await field('ruleKind').selectOption('once');
  await field('ruleValue').fill('2032-03-20T09:15');
  await field('ruleRequests').fill('3');
  await field('ruleTokens').fill('32000');
  assert.equal(await field('ruleGrant').isChecked(), false);
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  const current = (await query({ type: 'get', bot_ref: bot.id })).bot;
  const expanded = await query({
    type: 'update', bot_ref: bot.id, expected_version: current.config_version,
    update: { name: current.name, description: current.description, config: { ...current.config, permission_mode: 'assisted' } },
  });
  assert.ok(expanded.bot, expanded.message);
  await page.locator('.bot-modal').filter({ hasText: '替我审批' }).waitFor();
  assert.equal(await field('ruleGrant').isChecked(), false, 'A prior grant cannot cover expanded Bot permissions');
  assert.equal(await field('ruleExternal').isChecked(), false);
  assert.match(await page.locator('.bot-modal [role=alert]').innerText(), /原授权已清除/);
  assert.equal(await field('ruleName').inputValue(), 'Release reminder');
  assert.equal(await field('rulePrompt').inputValue(), 'Prepare a reminder.');
  assert.equal(await field('ruleTokens').inputValue(), '32000');
  await field('ruleGrant').check();
  await field('ruleExternal').check();
  record('D04 a concurrent permission change cleared both grants and kept the schedule draft');
  await saveRuleAndCapture(page, action, 'Release reminder');
  await action('edit-rule').waitFor();
  const rule = (await query({ type: 'automation_list', bot_ref: bot.id })).automations[0];
  assert.equal(rule.grant_valid, true);
  assert.equal(rule.budget.max_model_tokens, 32000);
  record('D04 explicit scheduled grant and token limit persisted');
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await screenshot('automations');
  await action('rule-toggle').click();
  await page.locator('.bot-toggle:not(.on)').waitFor();
  await action('rule-grant').click();
  await page.locator('dialog.confirm-modal .button.primary').click();
  await page.locator('.toast[data-tone="success"]').waitFor();
  const regranted = (await query({ type: 'automation_list', bot_ref: bot.id })).automations[0];
  assert.equal(regranted.enabled, false);
  assert.ok(regranted.version > rule.version + 1);
  record('D04 explicitly reissued grant at the selected rule version without enabling the schedule');
  await closeManager();
  await page.locator('#nav-bots').click();
  await page.locator('#bot-directory .bot-attention-history').click();
  await page.locator('.bot-pane').waitFor();
  await screenshot('needs');
  await action('close-bots').click();
  await page.locator('#bot-history').click();
  await action('open-session').click();
  await page.locator('.bot-return').waitFor();
  assert.equal((await query({ type: 'list' })).bots[0].sessions.length, 1);
  record('D01 opened and revisited the same real Bot chat without submitting a message');
  await page.locator('#nav-automation').click();
  const linked = page.locator('.schedule-row').filter({ hasText: 'Release reminder' });
  await linked.click();
  const schedule = page.locator('.schedule-detail');
  assert.equal(await schedule.locator('.schedule-actions button').count(), 1);
  await schedule.getByRole('button', { name: '在 Bots 中管理' }).click();
  await page.locator('.bot-detail-head').filter({ hasText: 'Release reminder' }).waitFor();
  record('D04 linked schedule is read-only and opens its original automation');
  await closeManager();
  await page.locator('#nav-automation').click();
  await page.keyboard.press(process.platform === 'win32' ? 'Control+,' : shortcut(','));
  await page.locator('.theme-card').filter({ hasText: '深色' }).click();
  await page.locator('#settings-close').click();
  await page.locator('html[data-theme="dark"]').waitFor();
  await view('settings');
  await resize(860, 680);
  await action('language').click();
  await field('name').waitFor();
  await page.locator('.toast').waitFor({ state: 'hidden' });
  await screenshot('settings-dark-narrow');
  record('D08 editor at 1440x900, tasks at 1024x768 and settings at 860x680 fit the viewport');
  evidence.eventCount = await page.evaluate(() => window.botEvents.length);
  assert.ok(evidence.eventCount < 25, 'Snapshot reads must not cause a feedback loop.');
  await view('tasks');
  for (let index = 1; index <= 24; index++) {
    const created = await query({
      type: 'task_create', bot_ref: bot.id, request_id: randomUUID(),
      create: { title: 'Documentation review ' + index + ' ' + 'long-text-'.repeat(9), description: 'review '.repeat(40), acceptance: [], workspace: null },
    });
    assert.ok(created.task, created.message);
  }
  await page.waitForFunction(() => document.querySelectorAll('.bot-task-row').length === 25);
  const rows = page.locator('.bot-task-row');
  await rows.last().scrollIntoViewIfNeeded();
  await rows.last().click();
  await page.locator('.bot-task-detail').filter({ hasText: 'Review docs' }).waitFor();
  assert.equal(await page.locator('.bot-page:visible,.bot-task-panel:visible').first().evaluate(el => el.scrollWidth <= el.clientWidth + 1), true);
  await screenshot('long-list');
  await action('task-list').click();
  await field('search').fill('Documentation review 21 ');
  await page.waitForFunction(() => document.querySelectorAll('.bot-task-row').length === 1);
  assert.ok((await rows.first().textContent()).includes('Documentation review 21'));
  record('D08 scrolled and filtered 25 real tasks with long titles in a narrow window');
  await page.locator("dialog.bot-manager-dialog .bot-manager-close").click();
  await page.locator('.bot-welcome h2').filter({ hasText: bot.name }).waitFor();
  const draft = page.locator('#message');
  await draft.fill('Keep this draft');
  const before = (await query({ type: 'get', bot_ref: bot.id })).bot;
  const updated = await query({ type: 'update', bot_ref: bot.id, expected_version: before.config_version,
    update: { name: 'Updated reviewer', description: 'Check release files', config: before.config } });
  assert.equal(updated.type, 'bot', updated.message);
  await page.locator('.bot-welcome h2').filter({ hasText: updated.bot.name }).waitFor();
  await page.locator('.bot-welcome p').filter({ hasText: updated.bot.description }).waitFor();
  assert.equal(await draft.inputValue(), 'Keep this draft');
  assert.ok(await draft.evaluate(node => document.activeElement === node));
  record('The open welcome updates its name and description without disrupting the composer');
}

try {
  await exercise();
  assert.equal(evidence.modelRequests, 0);
  assert.deepEqual(evidence.pageErrors, []);
} catch (error) {
  evidence.failure = error.message.split('\n')[0];
  if (page && !page.isClosed()) {
    if (reconnect) evidence.events = await page.evaluate(() => window.botConnectionEvents);
    await screenshot('failure');
    console.error(await page.locator('.bot-error,.toast,.bot-modal-head,#error-banner').allTextContents());
  }
  throw error;
} finally {
  if (groupTest) evidence.scriptedGroup = { requests: groupCalls.length, nonStreamingCalls, groupStreams };
  await closeFixture();
  if (fixtureServer && !fixtureServer.killed && fixtureServer.exitCode == null) fixtureServer.kill();
  guard.closeAllConnections();
  guard.close();
  if (scripted === 'git') {
    // Only remove the large, disposable checkout and its sibling test worktrees.
    await rm(workspace + '-leveler-workers', { recursive: true, force: true });
    await rm(workspace, { recursive: true, force: true });
  }
  await writeFile(path.join(out, (scripted || (reconnect ? 'reconnect' : 'electron')) + '.json'), JSON.stringify(evidence, null, 2));
}

async function closeFixture() {
  if (app) {
    // An assertion can leave the temporary test Worker waiting for input.
    await app.evaluate(({ dialog }) => {
      const original = dialog.showMessageBox.bind(dialog);
      dialog.showMessageBox = (owner, options) => options?.message === '退出 CodeLeveler？'
        ? Promise.resolve({ response: 0 }) : original(owner, options);
    });
    await app.close();
    app = null;
  }
}
