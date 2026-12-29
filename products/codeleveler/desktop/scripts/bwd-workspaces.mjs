// Real Electron acceptance for Bot Workspace Decoupling: global zero-input
// creation, projectless chat, project switching, recent-session restore and
// managed session folders against the real desktop app and bridge.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, realpath, rm } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import os from 'node:os';
import path from 'node:path';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
const out = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../docs/dev/bot-workspace-decoupling/evidence/electron-bwd');
const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), 'desktop-bwd-')));
const home = path.join(dir, 'leveler');
const projectA = path.join(dir, 'project-a');
const sessionBase = path.join(dir, 'session-base');
for (const folder of [home, projectA, sessionBase, out]) await mkdir(folder, { recursive: true });
const evidence = { checks: [], modelRequests: 0, pageErrors: [], binary, out };
let modelReply = 'Projectless reply';

const guard = createServer(async (req, res) => {
  if (!req.url.endsWith('/chat/completions')) { res.writeHead(404).end(); return; }
  let body = '';
  for await (const chunk of req) body += chunk;
  try {
    const parsed = JSON.parse(body);
    if (!parsed.stream) {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
  } catch { /* stream */ }
  evidence.modelRequests++;
  const frame = { choices: [{ index: 0, delta: { content: modelReply }, finish_reason: 'stop' }] };
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  res.end('data: ' + JSON.stringify(frame) + '\n\ndata: [DONE]\n\n');
});
await new Promise(resolve => guard.listen(0, '127.0.0.1', resolve));

await writeFile(path.join(home, 'config.toml'), `lang="en"
default_model="fixture/m"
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
`, { mode: 0o600 });
const env = {
  HOME: dir, PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: 'en_US.UTF-8',
  LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
};
const app = await electron.launch({ args: [root, '--user-data-dir=' + path.join(dir, 'profile')], env });
const page = await app.firstWindow();
page.setDefaultTimeout(12000);
page.on('pageerror', error => evidence.pageErrors.push(error.message));
page.on('console', msg => { if (msg.type() === 'error') evidence.consoleErrors = [...(evidence.consoleErrors || []), msg.text()]; });
await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
const record = async name => { evidence.checks.push(name); console.log(name); await writeFile(path.join(out, 'electron-bwd.json'), JSON.stringify(evidence, null, 2)); };

async function mockFolder(folder) {
  await app.evaluate(({ dialog }, target) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [target] }); }, folder);
}
async function query(request) {
  return page.evaluate(request => window.desktop.bots({ request, query_id: crypto.randomUUID() }), request);
}
try {
  await mockFolder(projectA);
  const openedProject = await page.evaluate(async () => {
    const folder = await window.desktop.chooseFolder();
    const session = await window.desktop.createTask(folder.id, crypto.randomUUID());
    return session.session.repository;
  });
  assert.equal(await realpath(openedProject), await realpath(projectA));
  await page.locator('#bot-add').waitFor();
  // Seed one Bot so the global Bots directory entry appears; the zero-input
  // Bot below is created from that global directory, not from project chat.
  const seeded = await query({ type: 'create', request_id: randomUUID(), create: { name: 'Seed', default_workspace: projectA } });
  assert.equal(seeded.type, 'bot', JSON.stringify(seeded));
  await page.locator('#nav-bots').waitFor();
  await page.locator('#nav-bots').click();
  const directory = page.locator('#bot-directory');
  await directory.waitFor();
  await directory.locator('.bot-nav .button.secondary').first().click();
  await page.getByRole('menuitem', { name: /^(?:New Bot|新建 Bot)$/ }).click();
  const modal = page.locator('.bot-create');
  await modal.waitFor();
  assert.equal(await modal.locator('[data-bot-act="create-bot"]').isEnabled(), true, 'zero-field create is enabled');
  await page.screenshot({ scale: 'css', path: path.join(out, 'create-zero-input.png') });
  if (process.argv.includes('--overlap')) {
    // The create acknowledgement and the independent directory change
    // signal can both trigger refreshes. Release the first response while
    // the newer read is still pending, without altering either reply.
    await app.evaluate(({ ipcMain }) => {
      const channel = 'desktop:bots';
      const read = ipcMain._invokeHandlers.get(channel);
      ipcMain.removeHandler(channel);
      let created = false, release;
      ipcMain.f9Lists = 0;
      ipcMain.handle(channel, async (event, payload) => {
        const type = payload.request.type;
        if (type === 'create') created = true;
        const number = created && type === 'group_list' ? ++ipcMain.f9Lists : 0;
        const result = await read(event, payload);
        if (number === 1) {
          await new Promise(resolve => {
            release = () => { ipcMain.f9Overlapped = true; resolve(); };
            setTimeout(resolve, 2000);
          });
        }
        if (number === 2) {
          release?.();
          await new Promise(resolve => setTimeout(resolve, 200));
        }
        return result;
      });
    });
  }
  await modal.locator('[data-bot-act="create-bot"]').click();
  await delay(600);
  if (process.argv.includes('--overlap')) {
    evidence.overlap = await app.evaluate(({ ipcMain }) => ipcMain.f9Overlapped);
    assert.equal(evidence.overlap, true, 'Both post-create directory reads must be in flight');
  }
  const earlyToasts = await page.locator('.toast').allInnerTexts().catch(() => []);
  if (earlyToasts.length) { console.log('EARLY TOASTS', earlyToasts); evidence.earlyToasts = earlyToasts; }
  await page.locator('#message').waitFor();
  await page.waitForFunction(() => !document.querySelector('.bot-create'));
  let list = await query({ type: 'list' });
  const bot = list.bots.find(item => item.name !== 'Seed');
  assert.ok(bot, JSON.stringify(list));
  assert.equal(bot.config.default_workspace ?? null, null, 'global creation did not bind the open project');
  assert.equal(bot.sessions.length, 1);
  assert.equal(bot.sessions[0].workspace_kind, 'projectless');
  assert.equal(evidence.modelRequests, 0, 'zero-input creation made no provider request');
  const projectlessSession = bot.sessions[0].session_id;
  await record('BWD desktop zero-input global Bot creation opened a projectless chat with no model request');

  // Projectless conversation through the real provider path.
  await page.locator('#message').fill('Hello without a project');
  await page.locator('#send').click();
  await page.locator('.message.assistant').filter({ hasText: 'Projectless reply' }).first().waitFor();
  assert.equal(evidence.modelRequests, 1);
  await page.screenshot({ scale: 'css', path: path.join(out, 'projectless-chat.png') });
  await record('BWD desktop projectless chat used the no-project runtime and real model path');

  // Switch project through the composer project selector; a separate project
  // session is created while the projectless transcript stays available.
  await page.locator('#workspace-picker').click();
  const menu = page.locator('.menu');
  await menu.locator('.menu-item').filter({ hasText: 'project-a' }).click();
  await page.locator('#workspace-picker').filter({ hasText: 'project-a' }).waitFor();
  // The picker changes when the Runtime attaches, before the new session
  // binding commits. Require the actual Bot chat to finish opening.
  await page.locator('.bot-welcome').waitFor();
  list = await query({ type: 'list' });
  Object.assign(bot, list.bots.find(item => item.id === bot.id));
  assert.equal(bot.sessions.length, 2, JSON.stringify(bot.sessions));
  const projectSession = bot.sessions.find(s => s.workspace_kind === 'project');
  assert.ok(projectSession, 'project session created');
  assert.equal(await realpath(projectSession.workspace), await realpath(projectA));
  const title = page.locator('#conversation-title');
  const owner = page.locator('#header-crumbs .bot-return');
  assert.equal(await title.textContent(), 'project-a', 'header follows the actual project, not the Bot default');
  assert.ok((await owner.getAttribute('title')).endsWith(projectSession.workspace));
  await record('BWD desktop project switch created an independent project session');

  // Switch back to no project: the original projectless session is restored
  // (no duplicate session, transcript still present).
  await page.locator('#workspace-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^(?:No project|无项目)$/ }).click();
  await page.locator('#workspace-picker').filter({ hasText: /No project|无项目/ }).waitFor();
  await page.locator('.message.assistant').filter({ hasText: 'Projectless reply' }).first().waitFor();
  list = await query({ type: 'list' });
  Object.assign(bot, list.bots.find(item => item.id === bot.id));
  assert.equal(bot.sessions.length, 2, 'switching back restored the existing session');
  assert.ok(bot.sessions.some(s => s.session_id === projectlessSession));
  assert.match(await title.textContent(), /^(No project|无项目)$/);
  await record('BWD desktop returning to No project restored the original projectless session');

  // Unsent drafts stay with their own session across project switches.
  await page.locator('#message').fill('DRAFT_NONE');
  await page.locator('#workspace-picker').click();
  await menu.locator('.menu-item').filter({ hasText: 'project-a' }).click();
  await page.locator('#workspace-picker').filter({ hasText: 'project-a' }).waitFor();
  await page.locator('.bot-welcome').waitFor();
  assert.equal(await page.locator('#message').inputValue(), '', 'projectless draft must not leak into project A');
  await page.locator('.message.assistant').filter({ hasText: 'Projectless reply' }).waitFor({ state: 'hidden' });
  await page.locator('#message').fill('DRAFT_A');
  await page.locator('#workspace-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^(?:No project|无项目)$/ }).click();
  await page.locator('#workspace-picker').filter({ hasText: /No project|无项目/ }).waitFor();
  await page.locator('.message.assistant').filter({ hasText: 'Projectless reply' }).first().waitFor();
  assert.equal(await page.locator('#message').inputValue(), 'DRAFT_NONE', 'projectless draft must restore');
  await page.locator('#workspace-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: 'project-a' }).click();
  await page.locator('#workspace-picker').filter({ hasText: 'project-a' }).waitFor();
  await page.locator('.bot-welcome').waitFor();
  assert.equal(await page.locator('#message').inputValue(), 'DRAFT_A', 'project A draft must restore');
  assert.equal(evidence.modelRequests, 1, 'draft switching sends nothing');
  await record('BWD desktop kept each session draft across project switches without sending');

  // Explicit human-chosen managed session folder on the no-project runtime.
  await mockFolder(sessionBase);
  await page.locator('#workspace-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /Choose a session folder|选择会话工作目录/i }).click();
  await page.locator('#workspace-picker').filter({ hasText: /Session folder|会话工作目录/ }).waitFor();
  list = await query({ type: 'list' });
  Object.assign(bot, list.bots.find(item => item.id === bot.id));
  assert.equal(bot.sessions.length, 3, JSON.stringify(bot.sessions));
  const managed = bot.sessions.find(s => s.workspace_kind === 'managed');
  assert.ok(managed?.session_id);
  const checkManaged = async () => {
    // The picker can update before the selected session has finished rendering.
    await page.locator('#bot-controls:not([inert])').waitFor();
    await page.waitForFunction(id => document.querySelector('.bot-welcome')?.dataset.session === id, managed.session_id);
    const welcome = page.locator('.bot-welcome');
    assert.match(await title.textContent(), /^(Session folder|会话工作目录)$/);
    assert.equal(await welcome.locator('.bot-muted').innerText(), await title.textContent());
  };
  await checkManaged();
  assert.ok(existsSync(path.join(home, 'bots/bots.db')));
  await page.screenshot({ scale: 'css', path: path.join(out, 'managed-session.png') });
  await record('BWD desktop created an explicit managed session folder distinct from projects');

  // Clicking the Bot from the directory restores the client's most recent
  // valid conversation (the managed one) and never changes the Bot default.
  await page.locator('#bot-add').waitFor();
  list = await query({ type: 'list' });
  const beforeReopen = list.bots.find(item => item.id === bot.id);
  assert.equal(beforeReopen.config.default_workspace ?? null, null);
  await page.locator('.bot-sections').getByText(bot.name, { exact: true }).click();
  await page.locator('#workspace-picker').filter({ hasText: /Session folder|会话工作目录/ }).waitFor();
  list = await query({ type: 'list' });
  const finalBot = list.bots.find(item => item.id === bot.id);
  assert.equal(finalBot.config.default_workspace ?? null, null);
  await checkManaged();
  await record('BWD desktop clicking the Bot restored the client recent managed conversation');

  assert.deepEqual(evidence.pageErrors, []);
  await record('BWD desktop completed with zero page errors');
} catch (error) {
  evidence.failure = String(error?.stack || error);
  try { evidence.toasts = await page.locator('.toast').allInnerTexts(); } catch { /* optional */ }
  try { evidence.modalText = await page.locator('.bot-modal').allInnerTexts(); } catch { /* optional */ }
  try { evidence.menuText = await page.locator('.menu, [role=menu]').allInnerTexts(); } catch { /* optional */ }
  await writeFile(path.join(out, 'electron-bwd.json'), JSON.stringify(evidence, null, 2));
  try { await page.screenshot({ scale: 'css', path: path.join(out, 'failure.png') }); } catch { /* optional */ }
  console.error('BWD ELECTRON FAILED:', error);
  process.exitCode = 1;
} finally {
  await app.close().catch(() => {});
  guard.close();
  await rm(dir, { recursive: true, force: true }).catch(() => {});
}
