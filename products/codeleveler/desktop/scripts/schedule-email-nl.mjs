// Real-model natural-language acceptance for a scheduled email.
//
// The model, the runtime, the schedule store, the mail preflight and the
// Electron UI are real. Nothing in this script parses the prompt or builds a
// schedule request: the user turn is an ordinary chat message, so a pass
// proves the model reached the same management API every client uses.
//
// Modes:
//   default        isolated LEVELER_HOME; the task is removed before it is due
//   --real-home    the real ~/.leveler store; the OS dispatcher sends at the
//                  due time and this script waits for the terminal run
//
// The real send is only allowed by the operator's explicit authorization for
// the exact sender, recipient, subject, body and count used here.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { mkdtemp, mkdir, writeFile, readFile, copyFile, chmod } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const exec = promisify(execFile);
const root = fileURLToPath(new URL('..', import.meta.url));
const arg = (name, fallback) => {
  const index = process.argv.indexOf(name);
  return index >= 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
};
const flag = name => process.argv.includes(name);

const binary = arg('--binary', process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/release/leveler'));
const output = arg('--output', path.resolve(root, '../../../target/schedule-email-nl'));
const dueMinutes = Number(arg('--due-minutes', '30'));
const name = arg('--name', `DF-EMAIL-${flag('--real-home') ? 'REAL' : 'DRY'}-${Date.now()}`);
const realHome = flag('--real-home');
const waitRun = flag('--wait-run');
const cleanup = flag('--cleanup');
const sender = arg('--from', 'my@dengmengmian.com');
const recipient = arg('--to', 'my@dengmengmian.com');
const subject = arg('--subject', 'CodeLeveler 自动化验收 2026-11-29');
const body = arg('--body', '你好');

const localStamp = date => new Intl.DateTimeFormat('sv-SE', {
  timeZone: 'Asia/Shanghai', year: 'numeric', month: '2-digit', day: '2-digit',
  hour: '2-digit', minute: '2-digit', hour12: false,
}).format(date).replace(' ', ' ');
const utcStamp = date => date.toISOString().replace(/\.\d{3}Z$/, 'Z');

const due = new Date(Date.now() + dueMinutes * 60_000);
const dueLocal = localStamp(due);
const dueUtc = utcStamp(due);

await mkdir(output, { recursive: true });
const temporary = await mkdtemp('/tmp/leveler-email-nl-');
const home = realHome ? path.join(process.env.HOME, '.leveler') : path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(path.join(workspace, '.leveler'), { recursive: true });
await writeFile(path.join(workspace, '.leveler', 'config.yaml'), '{}\n');
await exec('git', ['init', '-q'], { cwd: workspace }).catch(() => {});
await exec('git', ['-c', 'user.email=a@b', '-c', 'user.name=t', 'commit', '-q', '--allow-empty', '-m', 'seed'], { cwd: workspace }).catch(() => {});

if (!realHome) {
  const source = path.join(process.env.HOME, '.leveler', 'config.toml');
  if (!existsSync(source)) throw new Error(`real provider config missing: ${source}`);
  const config = await readFile(source, 'utf8');
  const withLang = /^lang\s*=/m.test(config) ? config : `lang = "zh"\n${config}`;
  await writeFile(path.join(home, 'config.toml'), withLang, { mode: 0o600 });
  await chmod(path.join(home, 'config.toml'), 0o600);
}

const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120', LEVELER_LOG: 'warn' };
delete env.LEVELER_CONFIG_DIR;
delete env.ELECTRON_RUN_AS_NODE;

const evidence = {
  scope: 'real model -> schedule_manage -> typed email -> Desktop preflight/authorization',
  isolated_home: !realHome,
  leveler_home: home,
  leveler_binary: binary,
  workspace,
  prompt_due_local: dueLocal,
  prompt_due_utc: dueUtc,
  subject,
  sender,
  recipient,
};
const errors = [];

const cli = async args => {
  const { stdout } = await exec(binary, args, { env, maxBuffer: 8 * 1024 * 1024 });
  return stdout;
};
const cliJson = async args => JSON.parse(await cli(args));
const list = () => cliJson(['schedule', 'list', '--json']);
const runs = id => cliJson(['schedule', 'runs', '--definition', id, '--limit', '20', '--json']);
// Dry runs must not leave a granted email behind: a runtime that outlives the
// app can still dispatch it, and the mail side effect is real.
const removeDefinition = id => exec(binary, ['schedule', 'remove', id], { env }).catch(() => {});

let app;
let page;
let createdDefinition = null;
let launchIndex = 0;
const launch = async () => {
  launchIndex += 1;
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, `profile-${launchIndex}`)}`],
    env,
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30_000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && !document.querySelector('#new-session').disabled);
  // The schedules page is scoped to a session; a fresh app profile has none.
  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && !document.querySelector('#permission-picker').disabled);
};

// A window close is intercepted while the renderer reports a running task.
// Wait for the turn to settle first; if some unrelated task still keeps the
// quit guard up, exit the process explicitly and record that fact.
const closeApp = async () => {
  if (!app) return;
  const closing = app;
  app = null;
  const closed = await Promise.race([
    closing.close().then(() => true).catch(() => true),
    new Promise(resolve => setTimeout(() => resolve(false), 12_000)),
  ]);
  if (!closed) {
    evidence.forced_exit = true;
    await closing.evaluate(({ app }) => app.exit(0)).catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 1000));
  }
};

const approvePending = async () => {
  const allow = page.locator('.approval-card .button', { hasText: '允许一次' });
  if (await allow.count()) {
    const first = allow.first();
    if (await first.isVisible().catch(() => false)) {
      await first.click().catch(() => {});
      return true;
    }
  }
  return false;
};

const waitForDefinition = async timeout => {
  const end = Date.now() + timeout;
  let seen = null;
  while (Date.now() < end) {
    await approvePending();
    try {
      const rows = await list();
      seen = rows.find(row => row.name === name) ?? null;
      if (seen) return seen;
    } catch (error) {
      errors.push(`schedule list: ${error.message}`);
    }
    await new Promise(resolve => setTimeout(resolve, 2000));
  }
  return seen;
};

const openAutomation = async () => {
  await page.locator('#nav-automation').click();
  await page.waitForSelector('#entry-page:not([hidden]) .schedule-row', { timeout: 30_000 });
};

// The page repaints on its own poll, so a locator can be detached between
// Playwright's stability check and the click. Dispatch the click in-page from
// the element itself; this is still the renderer's real event handler.
const clickInPage = async (selector, text) => {
  const clicked = await page.evaluate(({ selector, text }) => {
    const node = [...document.querySelectorAll(selector)]
      .find(candidate => candidate.textContent.trim().includes(text));
    if (!node) return false;
    node.click();
    return true;
  }, { selector, text });
  assert.ok(clicked, `missing ${selector} containing ${text}`);
};

const selectTask = async () => {
  await page.waitForFunction(value => [...document.querySelectorAll('.schedule-row')].some(row => row.innerText.includes(value)), name, { timeout: 30_000 });
  await page.evaluate(value => {
    const row = [...document.querySelectorAll('.schedule-row')].find(candidate => candidate.innerText.includes(value));
    row?.click();
  }, name);
  await page.waitForFunction(value => document.querySelector('.schedule-detail h2')?.textContent === value, name);
};

try {
  await launch();
  evidence.session_id = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');

  const prompt = [
    '请使用 schedule_manage 工具直接创建一个定时邮件任务，不要只给步骤，不要调用 shell。',
    `名称：${name}`,
    `执行一次：本地时间 ${dueLocal}（Asia/Shanghai），对应 UTC ${dueUtc}。`,
    `收件人：${recipient}`,
    '发件账号先留空，我会在自动化页面选择。',
    `主题：${subject}`,
    `正文严格为：${body}（不要添加标点或其它字符）。`,
    '不要授权无人值守，不要立即运行，不要启用系统唤醒。',
    '创建后请报告名称、UTC 触发时间和是否需要选择发件账号。',
  ].join('\n');
  await page.locator('#message').fill(prompt);
  await page.locator('#message').press('Enter');

  const created = await waitForDefinition(180_000);
  createdDefinition = created;
  // The definition exists as soon as the tool returns; the model is usually
  // still writing its summary. A close during that turn raises the product's
  // "task running" prompt, which is not the user exit this acceptance means.
  await page.waitForFunction(() => {
    const status = document.querySelector('#conversation-status');
    return status && status.dataset.tone !== 'active';
  }, null, { timeout: 120_000 }).catch(() => {});
  await page.waitForTimeout(800);
  evidence.model_created = !!created;
  assert.ok(created, 'the model must create the definition through schedule_manage');
  evidence.task_id = created.id;
  evidence.stored_trigger = created.trigger;
  evidence.stored_action = created.action;
  evidence.grant_after_create = created.unattended_grant;
  assert.equal(created.action.kind, 'email');
  assert.equal(created.action.to, recipient);
  assert.equal(created.action.subject, subject);
  assert.equal(created.action.body, body);
  assert.equal(created.trigger.kind, 'once');
  assert.equal(created.unattended_grant, null, 'creation must not grant unattended execution');
  await page.screenshot({ path: path.join(output, 'model-created.png'), fullPage: true });

  await openAutomation();
  await selectTask();
  evidence.detail_text = await page.locator('.schedule-detail').innerText();
  assert.match(evidence.detail_text, /定时邮件/);
  assert.match(evidence.detail_text, new RegExp(recipient.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));
  await page.screenshot({ path: path.join(output, 'email-detail-before-grant.png'), fullPage: true });

  const chooser = page.locator('.schedule-email-account');
  if (await chooser.count()) {
    await clickInPage('.schedule-email-account .button', '读取发件账号');
    const select = chooser.locator('select');
    // The placeholder option has an empty value; wait for a real account.
    await page.waitForFunction(
      () => [...document.querySelectorAll('.schedule-email-account select option')].some(option => option.value),
      null,
      { timeout: 30_000 },
    );
    const options = await select.locator('option').evaluateAll(nodes => nodes.map(node => node.value));
    evidence.accounts = options;
    assert.ok(options.includes(sender), `sender ${sender} must be offered: ${options.join(', ')}`);
    await select.selectOption(sender);
    await clickInPage('.schedule-email-account .button', '保存并授权');
  } else {
    await clickInPage('.schedule-grant .button', '授权无人值守');
    await page.locator('.confirm-modal').waitFor();
    await clickInPage('.confirm-modal .button.primary', '授权');
  }
  await page.waitForFunction(() => document.querySelector('.schedule-grant')?.innerText.includes('已授权无人值守'), null, { timeout: 30_000 });

  const authorized = (await list()).find(row => row.id === created.id);
  assert.ok(authorized?.unattended_grant, 'the exact message must be grant-bound');
  assert.equal(authorized.action.from, sender);
  evidence.task_action_after_grant = authorized.action;
  evidence.grant_after_authorization = authorized.unattended_grant;
  evidence.authorized = true;
  await page.screenshot({ path: path.join(output, 'email-authorized.png'), fullPage: true });

  await closeApp();
  evidence.desktop_closed_before_due = Date.now() < due.getTime();

  if (waitRun) {
    const deadline = due.getTime() + 6 * 60_000;
    let settled = null;
    while (Date.now() < deadline) {
      const history = await runs(created.id).catch(() => []);
      settled = history[0] ?? null;
      if (settled && ['succeeded', 'submitted', 'failed', 'unknown', 'blocked', 'cancelled'].includes(settled.state)) break;
      await new Promise(resolve => setTimeout(resolve, 5000));
    }
    evidence.run = settled;
    evidence.run_state = settled?.state ?? null;
    evidence.run_sent_state = settled?.native_sent_state ?? null;

    await launch();
    await openAutomation();
    await selectTask();
    evidence.reopened_history = await page.locator('.schedule-runs').innerText();
    await page.screenshot({ path: path.join(output, 'email-history-after-run.png'), fullPage: true });
    await closeApp();
  }

  if (cleanup) {
    await launch();
    await openAutomation();
    await page.evaluate(value => {
      const wrap = [...document.querySelectorAll('.schedule-row-wrap')].find(candidate => candidate.innerText.includes(value));
      wrap?.querySelector('.schedule-row-more')?.click();
    }, name);
    await page.locator('.menu .menu-item', { hasText: '删除' }).waitFor();
    await clickInPage('.menu .menu-item', '删除');
    await page.locator('.confirm-modal').waitFor();
    await clickInPage('.confirm-modal .button.danger', '删除');
    await page.waitForFunction(value => ![...document.querySelectorAll('.schedule-row')].some(row => row.innerText.includes(value)), name, { timeout: 30_000 });
    evidence.removed_by_ui = true;
    const remaining = await list();
    assert.ok(!remaining.some(item => item.id === created.id));
    await closeApp();
  }

  evidence.page_errors = errors;
  assert.deepEqual(errors, [], 'the renderer must not raise uncaught errors');
  evidence.passed = true;
  await writeFile(path.join(output, 'evidence.json'), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify({ passed: true, output, due_utc: dueUtc, ...evidence }, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  evidence.page_errors = errors;
  await writeFile(path.join(output, 'evidence.json'), JSON.stringify(evidence, null, 2)).catch(() => {});
  if (page) await page.screenshot({ path: path.join(output, 'failure.png'), fullPage: true }).catch(() => {});
  console.error(JSON.stringify(evidence, null, 2));
  throw error;
} finally {
  if (app) await closeApp();
  if (!realHome && createdDefinition) await removeDefinition(createdDefinition.id);
}
