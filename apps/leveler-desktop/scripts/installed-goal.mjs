// Installed Desktop + real provider Goal acceptance on Windows.
//
// One real Goal window writes a file and completes through update_goal. The
// assertion reads the file and the Runtime's collaboration truth; model prose
// is never treated as completion.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { mkdtemp, mkdir } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const exe = process.env.LEVELER_DESKTOP_EXE;
const home = process.env.LEVELER_HOME;
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (!exe || !home || !output) throw new Error('LEVELER_DESKTOP_EXE, LEVELER_HOME and LEVELER_ACCEPTANCE_OUTPUT are required');
mkdirSync(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-installed-goal-'));
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
await mkdir(workspace, { recursive: true });
const evidence = { scope: 'installed Desktop + real provider + real Goal + real file', workspace };
let app;
let page;
try {
  app = await electron.launch({ executablePath: path.resolve(exe), args: [`--user-data-dir=${profile}`], env: { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '45' } });
  page = await app.firstWindow();
  page.setDefaultTimeout(90000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected');
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));
  await page.locator('#mode-picker').click();
  await page.locator('.menu .menu-item').filter({ hasText: /^目标$/ }).first().click();
  await page.waitForFunction(() => document.querySelector('#mode-picker .trigger-label')?.textContent === '目标');
  const known = await page.locator('.session-row').evaluateAll(rows => rows.map(row => row.dataset.sessionId));
  await page.locator('#message').fill('这是一个真实的目标任务：请在当前工作区创建文件 goal-proof.txt，内容为一行 GOAL_REAL_OK；调用 update_goal 把目标标记为 complete，summary 为 GOAL_REAL_OK，deliver_answer=true。完成前不要停止。');
  await page.locator('#send').click();
  const started = Date.now();
  await page.waitForFunction(known => {
    const row = [...document.querySelectorAll('.session-row')].find(node => node.getAttribute('aria-selected') === 'true' && !known.includes(node.dataset.sessionId));
    return !!row;
  }, known, { timeout: 120000 });
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const deadline = Date.now() + 600000;
  let snapshot = null;
  while (Date.now() < deadline) {
    const approval = page.locator('.approval-card').first();
    if (await approval.count()) await approval.getByRole('button', { name: /允许一次|允许/ }).first().click().catch(() => {});
    const clarification = page.locator('.interaction-card').filter({ has: page.locator('.interaction-question') }).first();
    if (await clarification.count()) {
      const other = clarification.locator('.interaction-other').first();
      if (await other.count()) await other.fill('请按目标继续，不要提问。');
      await clarification.getByRole('button', { name: '提交回答' }).click().catch(() => {});
    }
    snapshot = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
    if (snapshot.collaboration === 'chat' && (await page.locator('.turn-receipt').count()) > 0) break;
    await page.waitForTimeout(500);
  }
  await page.waitForFunction(() => !['运行中', '等待你处理'].includes(document.querySelector('#conversation-status')?.textContent ?? ''), null, { timeout: 120000 });
  await page.screenshot({ path: path.join(output, 'goal-complete.png') });
  const proof = path.join(workspace, 'goal-proof.txt');
  evidence.elapsed_ms = Date.now() - started;
  evidence.session_id = sessionId;
  evidence.collaboration = snapshot?.collaboration;
  evidence.file = existsSync(proof) ? readFileSync(proof, 'utf8').trim() : null;
  evidence.transcript = (await page.locator('#conversation').innerText()).slice(-800);
  assert.equal(evidence.file, 'GOAL_REAL_OK', 'the real Goal did not create its proof file');
  assert.equal(evidence.collaboration, 'chat', 'the completed Goal must return to chat');
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'goal-failure.png') }).catch(() => {});
  throw error;
} finally {
  writeFileSync(path.join(output, 'goal-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
}
