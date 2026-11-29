// R6-B installed-product dogfood on real Windows.
//
// Launches the INSTALLED Desktop executable (not the source tree), uses the
// real configured provider from an isolated home, and drives one multi-file
// development task through the real GUI: read, edit, a failing test, a steer
// while running, a successful rerun, the diff pane, and history after restart.
//
// Inputs (all explicit, no defaults that could touch the real profile):
//   LEVELER_DESKTOP_EXE   installed CodeLeveler.exe
//   LEVELER_HOME          isolated home whose config.toml has a real provider
//   LEVELER_DOGFOOD_WORKSPACE  temp business project (tests start red)
//   LEVELER_ACCEPTANCE_OUTPUT  evidence directory
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdir, readFile } from 'node:fs/promises';
import path from 'node:path';

const exe = process.env.LEVELER_DESKTOP_EXE;
const home = process.env.LEVELER_HOME;
const workspace = process.env.LEVELER_DOGFOOD_WORKSPACE;
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (!exe || !home || !workspace || !output) {
  throw new Error('LEVELER_DESKTOP_EXE, LEVELER_HOME, LEVELER_DOGFOOD_WORKSPACE and LEVELER_ACCEPTANCE_OUTPUT are required');
}
await mkdir(output, { recursive: true });
const profile = path.join(output, 'profile');
const evidence = {
  scope: 'installed Desktop + installed Runtime + real provider + real GUI + real workspace files',
  executable: exe,
  workspace,
  steps: {},
  screenshots: [],
  approvals: [],
  clarifications: [],
};
const runTests = () => {
  const result = spawnSync('python', ['-m', 'unittest', 'discover', '-s', 'tests', '-t', '.'], {
    cwd: workspace, encoding: 'utf8', timeout: 120000,
  });
  return { status: result.status, stdout: result.stdout, stderr: result.stderr };
};
const ps = script => execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8' }).trim();
const initial = runTests();
assert.equal(initial.status, 1, `the dogfood workspace must start with a failing test: ${initial.stderr}`);
evidence.steps.initial_tests = { status: initial.status, tail: initial.stderr.split('\n').slice(-6).join('\n') };

let app;
let page;
const pageErrors = [];
const shots = new Set();
async function capture(name) {
  if (shots.has(name)) return;
  shots.add(name);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const file = path.join(output, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(file);
}
async function launch() {
  const startedAt = Date.now();
  app = await electron.launch({
    executablePath: path.resolve(exe),
    args: [`--user-data-dir=${profile}`],
    env: {
      ...process.env,
      LEVELER_HOME: home,
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '45',
    },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(90000);
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 90000 });
  return Date.now() - startedAt;
}
const status = () => page.locator('#conversation-status').innerText().catch(() => '');
const idleNow = async () => {
  const text = await status();
  return text !== '连接 Runtime…' && !['运行中', '等待你处理'].includes(text);
};
async function settle(beforeReceipts, sentAt, timeout = 900000) {
  const deadline = Date.now() + timeout;
  const timings = {};
  let steeredWhileRunning = false;
  while (Date.now() < deadline) {
    if (!timings.first_text_ms && await page.locator('.message.assistant .markdown').count()) timings.first_text_ms = Date.now() - sentAt;
    if (!timings.first_tool_ms && await page.locator('.tool-row').count()) timings.first_tool_ms = Date.now() - sentAt;
    const approval = page.locator('.approval-card').first();
    if (await approval.count()) {
      const text = (await approval.innerText()).slice(0, 300);
      if (!evidence.approvals.includes(text)) {
        evidence.approvals.push(text);
        await capture('approval-card');
        await approval.getByRole('button', { name: /允许一次|允许/ }).first().click().catch(() => {});
      }
    }
    const clarification = page.locator('.interaction-card').filter({ has: page.locator('.interaction-question') }).first();
    if (await clarification.count()) {
      const text = (await clarification.innerText()).slice(0, 300);
      if (!evidence.clarifications.includes(text)) {
        evidence.clarifications.push(text);
        const other = clarification.locator('.interaction-other').first();
        if (await other.count()) await other.fill('请按原要求继续，不要提问。');
        await clarification.getByRole('button', { name: '提交回答' }).click().catch(() => {});
      }
    }
    if (!steeredWhileRunning && ['运行中', '等待你处理'].includes(await status())) {
      if (await page.locator('.tool-row').count()) {
        await capture('tool-running');
        await page.locator('#message').fill('补充要求：再为 subtract 增加一个负数用例，并确保全部测试通过。这是普通 Chat 对话，不要调用 update_goal、declare_scope 或任何 Goal/计划工具。完成后最后一行只输出 DOGFOOD_R6B_DONE。');
        await page.locator('#message').press(process.platform === 'win32' ? 'Control+Enter' : 'Meta+Enter');
        steeredWhileRunning = true;
        await capture('steer-sent');
      } else if (await page.locator('.thought-row.thought-live').count()) {
        await capture('thinking');
      }
    }
    if (await page.locator('.thought-row.thought-live').count()) await capture('thinking');
    if (await page.locator('.tool-row .tool-status').filter({ hasText: /运行|执行/ }).count()) await capture('tool-running');
    if (await page.locator('.message.assistant .markdown').count()) await capture('streaming');
    const receipts = await page.locator('.turn-receipt').count();
    if (receipts > beforeReceipts && await idleNow()) {
      await idleNow();
      return { steeredWhileRunning, timings };
    }
    await page.waitForTimeout(500);
  }
  throw new Error('the real turn did not settle before the deadline');
}

try {
  const launchMs = await launch();
  evidence.steps.launch = {
    brand: (await page.locator('#brand-version').innerText()).trim(),
    app_version: await app.evaluate(({ app: electronApp }) => electronApp.getVersion()),
    model_picker: (await page.locator('#model-picker').innerText().catch(() => '')).trim().slice(0, 200),
    ui_connected_ms: launchMs,
  };
  // The workspace picker and session creation are two steps: adding a
  // workspace does not itself select a session, and a new blank session is
  // deselected when the workspace changes. Send the task with the workspace
  // pending, which creates the session in that workspace.
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  const knownSessions = await page.locator('.session-row').evaluateAll(rows => rows.map(row => row.dataset.sessionId));
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));

  const task = [
    '这是一个真实的 Windows 桌面验收任务。工作区里是一个小型 Python 项目，当前测试失败。',
    '请按顺序执行：',
    '1. 先用 run_command 运行 `python -m unittest discover -s tests -t .`，确认当前测试失败；然后阅读 README.md、src/calculator.py、tests/test_calculator.py；',
    '2. 修正 add 的实现，使现有测试通过；',
    '3. 新增 multiply 函数，并在测试中补充覆盖（至少包含一个负数用例）；',
    '4. 用 run_command 运行 `python -m unittest discover -s tests -t .`，直到全部通过；',
    '5. 最后一行只输出 DOGFOOD_R6B_DONE。',
    '这是普通 Chat 对话，不要调用 update_goal、declare_scope 或任何 Goal/计划工具。',
    '不要执行 git commit，也不要修改工作区之外的文件。请使用工具实际修改和运行，不要只给建议。',
  ].join('\n');
  await page.locator('#message').fill(task);
  const sentAt = Date.now();
  await page.locator('#send').click();
  const newSession = await page.waitForFunction(known => {
    const row = [...document.querySelectorAll('.session-row')]
      .find(node => node.getAttribute('aria-selected') === 'true' && !known.includes(node.dataset.sessionId));
    return row?.dataset.sessionId ?? false;
  }, knownSessions, { timeout: 120000 });
  const selectedId = await newSession.jsonValue();
  evidence.steps.launch.runtime = await page.evaluate(() => window.desktop.runtimeInfo());
  evidence.steps.session = { id: selectedId };
  const settled = await settle(0, sentAt);
  evidence.steps.turn = { steered_while_running: settled.steeredWhileRunning, ...settled.timings, settle_ms: Date.now() - sentAt };
  const desktopStats = ps(`$p=Get-Process -Id ${app.process().pid} -ErrorAction SilentlyContinue; if($p){[ordered]@{working_set=$p.WorkingSet64;cpu=$p.CPU}|ConvertTo-Json -Compress}`);
  evidence.steps.resources = desktopStats ? JSON.parse(desktopStats) : null;
  await page.waitForFunction(() => ['已回答', '已完成'].includes(document.querySelector('#conversation-status').textContent), null, { timeout: 60000 }).catch(() => {});
  await capture('final');

  const after = runTests();
  evidence.steps.final_tests = { status: after.status, tail: (after.stderr || after.stdout).split('\n').slice(-8).join('\n') };
  assert.equal(after.status, 0, 'the agent turn did not leave a passing test suite');
  const source = await readFile(path.join(workspace, 'src/calculator.py'), 'utf8');
  evidence.steps.source = source;
  assert.match(source, /def multiply/, 'the agent did not add multiply');
  assert.equal(await page.locator('.message.assistant .markdown').count() > 0, true);
  const finalText = await page.locator('.message.assistant .markdown').last().innerText();
  assert.match(finalText, /DOGFOOD_R6B_DONE/, 'the final assistant answer is missing the acceptance marker');
  const userMessages = await page.locator('.message.user').count();
  const toolIds = await page.locator('.tool-row[data-tool-id]').evaluateAll(rows => rows.map(row => row.dataset.toolId));
  evidence.steps.transcript = {
    user_messages: userMessages,
    assistant_messages: await page.locator('.message.assistant .markdown').count(),
    receipts: await page.locator('.turn-receipt').count(),
    tool_rows: await page.locator('.tool-row').count(),
    tool_ids_unique: new Set(toolIds).size === toolIds.length,
    running_rows_after_settle: await page.locator('.running-row').count(),
    stop_visible_after_settle: await page.locator('#stop').isVisible().catch(() => false),
  };

  // The diff pane is a real UI read of the workspace, opened by the product's
  // own /diff command, not a second filesystem check.
  await page.locator('#message').fill('/diff');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.review-body, .review-status', { timeout: 60000 });
  await page.waitForFunction(() => {
    const body = document.querySelector('.review-body')?.innerText ?? '';
    return body.length > 0 && !body.includes('正在读取') && !body.includes('读取中');
  }, null, { timeout: 60000 });
  await page.waitForTimeout(500);
  await capture('diff');
  evidence.steps.diff = {
    body: (await page.locator('.review-body').innerText().catch(() => '')).slice(0, 800),
    counts: (await page.locator('.review-counts').innerText().catch(() => '')).trim(),
    path: (await page.locator('.review-path').innerText().catch(() => '')).trim(),
  };
  assert.doesNotMatch(evidence.steps.diff.body, /not a git work tree/, 'the dogfood workspace must be a git work tree with changes');
  assert.ok(evidence.steps.diff.body.length > 0, 'the diff pane is empty');

  const runtimeBefore = await page.evaluate(() => window.desktop.runtimeInfo());
  const exited = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('installed Desktop did not exit')), 30000);
    app.process().once('exit', () => { clearTimeout(timer); resolve(); });
  });
  await page.evaluate(() => window.close());
  await exited;
  app = null;
  const restartMs = await launch();
  await page.waitForSelector(`.session-row[data-session-id="${selectedId}"]`);
  await page.locator(`.session-row[data-session-id="${selectedId}"]`).click();
  await page.waitForFunction(marker => Array.from(document.querySelectorAll('.message.assistant .markdown')).some(node => node.textContent.includes(marker)), 'DOGFOOD_R6B_DONE', { timeout: 120000 });
  await capture('restarted-history');
  const runtimeAfter = await page.evaluate(() => window.desktop.runtimeInfo());
  evidence.steps.restart = {
    ui_connected_ms: restartMs,
    same_runtime_id: runtimeAfter.runtime_id === runtimeBefore.runtime_id,
    same_pid: runtimeAfter.pid === runtimeBefore.pid,
    restored_user_messages: await page.locator('.message.user').count(),
    restored_assistant_messages: await page.locator('.message.assistant .markdown').count(),
    restored_receipts: await page.locator('.turn-receipt').count(),
    running_rows_after_restart: await page.locator('.running-row').count(),
    runtime_before: runtimeBefore,
    runtime_after: runtimeAfter,
  };
  assert.equal(evidence.steps.restart.same_runtime_id, true, 'restart adopted a different Runtime identity');
  assert.equal(evidence.steps.restart.running_rows_after_restart, 0, 'restart left a phantom running row');
  assert.equal(evidence.steps.transcript.tool_ids_unique, true, 'a tool card was duplicated');
  assert.equal(evidence.steps.transcript.stop_visible_after_settle, false, 'a loading control survived the settled turn');
  assert.deepEqual(pageErrors, []);
  evidence.page_errors = pageErrors;
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await capture('failure').catch(() => {});
  throw error;
} finally {
  const { writeFileSync, mkdirSync } = await import('node:fs');
  mkdirSync(output, { recursive: true });
  writeFileSync(path.join(output, 'dogfood-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
}
