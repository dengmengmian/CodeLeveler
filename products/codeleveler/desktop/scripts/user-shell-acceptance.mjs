// Real Desktop acceptance for composer `!command`.
//
// One real Electron window, an isolated LEVELER_HOME and workspace. The
// test-only provider proves the zero-model claim: every expected provider
// request is counted. Model replies are synthetic; the user shell processes
// are real host processes.
import { useTerminalDom } from './terminal-renderer.mjs';
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';
import { createHash } from 'node:crypto';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-user-shell-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home);
await mkdir(workspace);
await mkdir(output, { recursive: true });

const requests = [];
const server = createServer(async (req, res) => {
  try {
    if (req.method === 'GET') { res.writeHead(200, { 'content-type': 'text/html' }); res.end('<!doctype html><title>user shell</title>'); return; }
    let raw = '';
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    requests.push(body);
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.write('data: ' + JSON.stringify({ id: 'user-shell', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: { content: 'MODEL_REPLY' }, finish_reason: null }] }) + '\n\n');
    res.write('data: ' + JSON.stringify({ id: 'user-shell', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }) + '\n\n');
    res.end('data: [DONE]\n\n');
  } catch (error) {
    res.destroy(error);
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model = "fixture/first"
[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"
[models.first]
provider = "fixture"
model_id = "first-model"
context_window = 131072
`, { mode: 0o600 });
await writeFile(path.join(workspace, 'README.md'), '# User Shell Acceptance\n\nhello from the workspace\n');
const git = (args) => new Promise((resolve, reject) => {
  import('node:child_process').then(({ execFile }) => execFile('git', args, { cwd: workspace }, error => error ? reject(error) : resolve()));
});
await git(['init', '-q']);
await git(['add', '.']);
await git(['-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-qm', 'initial']);

let app;
let page;
const pageErrors = [];
const evidence = { scope: 'real Electron + real Runtime + real PTY; isolated HOME/workspace; synthetic provider', commands: [], provider_requests: 0 };

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function waitFor(predicate, message, timeout = 30000) {
  const started = Date.now();
  while (Date.now() - started < timeout) {
    const value = await predicate();
    if (value) return value;
    await sleep(100);
  }
  throw new Error(message);
}
async function rows() {
  return page.evaluate(() => [...document.querySelectorAll('.user-shell-row')].map(node => ({
    key: node.dataset.key,
    status: node.dataset.status,
    label: node.querySelector('.user-shell-label')?.textContent ?? '',
    command: node.querySelector('.user-shell-command')?.textContent ?? '',
    state: node.querySelector('.user-shell-status')?.textContent ?? '',
    exit: node.querySelector('.user-shell-exit')?.textContent ?? '',
    output: node.querySelector('.user-shell-output pre')?.textContent ?? '',
    truncated: !!node.querySelector('.user-shell-truncated'),
  })));
}
async function run(command, { timeout = 30000 } = {}) {
  const before = (await rows()).length;
  await page.locator('#message').fill(`!${command}`);
  await page.locator('#message').press('Enter');
  const row = await waitFor(async () => {
    const all = await rows();
    return all.length > before ? all.at(-1) : null;
  }, `no user shell row for ${command}`, timeout);
  return row;
}
async function waitForFinish(command, timeout = 60000) {
  return waitFor(async () => {
    const all = await rows();
    const row = [...all].reverse().find(item => item.command === command);
    return row && ['running', 'background'].includes(row.status) ? null : row;
  }, `command did not finish: ${command}`, timeout);
}
async function terminalRows() {
  return page.evaluate(() => document.querySelector('.terminal-view.user-shell-view .xterm-rows')?.textContent ?? '');
}
async function waitForTerminalText(text, timeout = 30000) {
  return waitFor(async () => (await terminalRows()).includes(text) || null, `terminal never showed ${text}`, timeout);
}
async function focusTerminal() {
  await page.locator('.terminal-view.user-shell-view .xterm-screen').click();
  await page.waitForTimeout(150);
}
async function scanHome(needle) {
  const found = [];
  async function walk(dir) {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const target = path.join(dir, entry.name);
      if (entry.isDirectory()) await walk(target);
      else {
        try {
          const info = await stat(target);
          if (info.size <= 8 * 1024 * 1024) {
            const text = await readFile(target, 'latin1');
            if (text.includes(needle)) found.push(target);
          }
        } catch { /* unreadable entries are not evidence */ }
      }
    }
  }
  await walk(home);
  return found;
}

try {
  app = await electron.launch({
    args: [root, '--user-data-dir=' + path.join(temporary, 'profile')],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await app.firstWindow();
  await useTerminalDom(page);
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));

  // Choose a real workspace through the native-picker seam, then create the
  // session without a model turn.
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(base => document.querySelector('#workspace-picker')?.textContent.includes(base), path.basename(workspace));
  // A session is the owner of a user shell. Create it through the ordinary
  // composer with the synthetic provider, then hold the provider count fixed:
  // every `!command` below must leave it unchanged.
  await page.locator('#message').fill('create the session');
  await page.locator('#message').press('Enter');
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  await waitFor(async () => requests.length === 1 || null, 'the session-creation turn never reached the provider', 45000);
  await page.waitForFunction(() => !document.querySelector('#stop') || document.querySelector('#stop').hidden);
  const baselineRequests = requests.length;
  const sessionId = await page.evaluate(() => document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId);
  assert.ok(sessionId, 'a real session row is selected');

  // Plain command: real output, exit status, zero model requests.
  let row = await run('pwd');
  row = await waitForFinish('pwd');
  assert.equal(row.label, '已运行（用户）');
  assert.equal(row.command, 'pwd');
  assert.equal(row.status, 'success');
  assert.equal(row.exit, 'exit 0');
  assert.ok(row.output.includes(workspace), `pwd output must be the workspace: ${row.output}`);
  assert.equal(requests.length, baselineRequests, 'a user shell must make zero provider requests');
  evidence.commands.push({ command: 'pwd', status: row.status, exit: row.exit });
  assert.equal(await page.locator('#message').inputValue(), '', 'the accepted command leaves the composer');

  await run('git status');
  row = await waitForFinish('git status');
  assert.equal(row.status, 'success');
  assert.match(row.output, /working tree clean|nothing to commit|干净/);
  assert.equal(requests.length, baselineRequests);
  evidence.commands.push({ command: 'git status', status: row.status, exit: row.exit });

  await run('sh -c \'printf "héllo 世界\\n"; exit 7\'');
  row = await waitForFinish('sh -c \'printf "héllo 世界\\n"; exit 7\'');
  assert.equal(row.status, 'failed');
  assert.equal(row.exit, 'exit 7');
  assert.match(row.output, /héllo 世界/);
  assert.equal(requests.length, baselineRequests);
  evidence.commands.push({ command: 'unicode + exit 7', status: row.status, exit: row.exit });

  // ANSI is presentation data: the plain row shows text, never escape bytes.
  await run("printf '\\033[31mRED\\033[0m\\n'");
  row = await waitForFinish("printf '\\033[31mRED\\033[0m\\n'");
  assert.match(row.output, /RED/);
  assert.equal(row.output.includes('\u001b'), false);
  evidence.plain_ansi_sanitized = true;

  // A plain command still has a real cancel path: the row's stop button maps
  // to CancelUserShell for exactly that execution id.
  row = await run('sleep 30');
  await page.waitForFunction(command => [...document.querySelectorAll('.user-shell-row')].some(node => node.querySelector('.user-shell-command')?.textContent === command && node.dataset.status === 'running'), 'sleep 30');
  const sleepRow = page.locator('.user-shell-row').filter({ has: page.locator('.user-shell-command', { hasText: 'sleep 30' }) }).last();
  await sleepRow.locator('.user-shell-action').click();
  row = await waitFor(async () => {
    const all = await rows();
    const found = [...all].reverse().find(item => item.command === 'sleep 30');
    return found && !['running', 'background'].includes(found.status) ? found : null;
  }, 'the plain user shell did not stop');
  assert.equal(row.status, 'cancelled');
  evidence.plain_cancel = row.status;

  // Long output stays bounded and does not break the next command.
  await run('seq 1 2000');
  row = await waitForFinish('seq 1 2000');
  assert.equal(row.status, 'success');
  assert.match(row.output, /2000/);
  evidence.commands.push({ command: 'seq 1 2000', output_length: row.output.length });

  await run('echo second-command');
  row = await waitForFinish('echo second-command');
  assert.match(row.output, /second-command/);
  evidence.consecutive = true;

  // The composer still reaches the model after user execution (one request).
  await page.locator('#message').fill('ordinary message after shell');
  await page.locator('#message').press('Enter');
  await waitFor(async () => requests.length > baselineRequests || null, 'the ordinary message never reached the provider', 45000);
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  evidence.chat_after_shell = true;
  assert.equal(requests.length, baselineRequests + 1);

  // Interactive: Python input() over the Runtime PTY.
  await page.locator('#message').fill('!python3 -c \'name=input("Name: "); print("HELLO", name)\'');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await waitForTerminalText('Name:');
  await focusTerminal();
  await page.keyboard.type('CodeLeveler');
  await page.keyboard.press('Enter');
  await waitForTerminalText('HELLO CodeLeveler');
  let shell = await waitForFinish('python3 -c \'name=input("Name: "); print("HELLO", name)\'');
  assert.equal(shell.status, 'success');
  assert.equal(requests.length, baselineRequests + 1, 'the interactive terminal made no model request');
  evidence.interactive_python_input = true;

  // Interactive: getpass reads input without echo; the synthetic secret must
  // not appear anywhere in the isolated state directory.
  const secret = 'S3cret-User-Shell-Input';
  const secretHash = createHash('sha256').update(secret).digest('hex');
  await page.locator('#message').fill(`!python3 -c 'import getpass,hashlib; p=getpass.getpass("Password: "); print("LEN", len(p), "H8", hashlib.sha256(p.encode()).hexdigest()[:8]); print("PASSWORD-OK" if hashlib.sha256(p.encode()).hexdigest()=="${secretHash}" else "PASSWORD-BAD")'`);
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await waitForTerminalText('Password:');
  await focusTerminal();
  await page.waitForTimeout(400);
  await page.keyboard.type(secret, { delay: 40 });
  await page.keyboard.press('Enter');
  await waitForTerminalText('PASSWORD-OK');
  shell = await waitForFinish(`python3 -c 'import getpass,hashlib; p=getpass.getpass("Password: "); print("LEN", len(p), "H8", hashlib.sha256(p.encode()).hexdigest()[:8]); print("PASSWORD-OK" if hashlib.sha256(p.encode()).hexdigest()=="${secretHash}" else "PASSWORD-BAD")'`);
  assert.equal(shell.status, 'success');
  const leaked = await scanHome(secret);
  assert.deepEqual(leaked, [], `the terminal input must not be persisted: ${leaked.join(', ')}`);
  evidence.sensitive_input_absent_from_state = true;

  // Interactive: full-screen editor and pager exit back to the composer.
  await page.locator('#message').fill('!vim README.md');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await waitForTerminalText('README.md');
  await focusTerminal();
  await page.keyboard.type(':q!');
  await page.keyboard.press('Enter');
  shell = await waitForFinish('vim README.md');
  assert.equal(shell.status, 'success');
  await waitFor(async () => (await page.evaluate(() => document.activeElement?.id)) === 'message' || null, 'focus did not return to the composer after vim', 10000);
  evidence.vim_exit_restores_composer = true;

  await page.locator('#message').fill('!less README.md');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await waitForTerminalText('User Shell Acceptance');
  await focusTerminal();
  await page.keyboard.press('q');
  shell = await waitForFinish('less README.md');
  assert.equal(shell.status, 'success');
  evidence.less_exit = true;

  // A full-screen monitor starts, paints, and exits on its own key.
  await page.locator('#message').fill('!top');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await page.waitForFunction(() => document.querySelector('.terminal-view.user-shell-view')?.dataset.status === 'running');
  await waitForTerminalText('PID', 15000);
  await focusTerminal();
  await page.keyboard.press('q');
  shell = await waitForFinish('top', 20000);
  assert.equal(shell.status, 'success');
  evidence.top_exit = true;

  // Ctrl+C is a terminal byte for the foreground process group. A real
  // POSIX shell proves the interrupt lands without killing the terminal.
  await page.locator('#message').fill('!bash');
  await page.locator('#message').press('Enter');
  await page.waitForSelector('.terminal-view.user-shell-view .xterm-screen');
  await page.waitForFunction(() => document.querySelector('.terminal-view.user-shell-view')?.dataset.status === 'running');
  await focusTerminal();
  await page.keyboard.type('echo READY');
  await page.keyboard.press('Enter');
  await waitForTerminalText('READY');
  await page.keyboard.type('sleep 30');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(600);
  await page.keyboard.press('Control+c');
  await waitForTerminalText('^C', 10000);
  await page.keyboard.type('echo AFTER-INTERRUPT');
  await page.keyboard.press('Enter');
  await waitForTerminalText('AFTER-INTERRUPT', 10000);
  await page.keyboard.type("printf '\\033[31mANSI-RED\\033[0m\\n'");
  await page.keyboard.press('Enter');
  await waitForTerminalText('ANSI-RED', 10000);
  const ansi = await page.evaluate(() => {
    const rows = document.querySelector('.terminal-view.user-shell-view .xterm-rows');
    const spans = [...rows.querySelectorAll('span')].filter(span => span.textContent.includes('ANSI-RED'));
    return { text: rows.textContent, html: spans.map(span => span.outerHTML) };
  });
  assert.match(ansi.text, /ANSI-RED/);
  assert.equal(ansi.text.includes('\u001b[31m'), false);
  evidence.interactive_ansi = ansi;
  await page.keyboard.type('exit');
  await page.keyboard.press('Enter');
  shell = await waitForFinish('bash', 20000);
  assert.equal(shell.status, 'success');
  evidence.ctrl_c = 'interrupts foreground process, shell survives';

  // No row may still claim to be running for an execution the Runtime ended.
  const finalRows = await rows();
  assert.equal(finalRows.filter(item => ['running', 'background'].includes(item.status)).length, 0);
  assert.deepEqual(pageErrors, []);
  Object.assign(evidence, { passed: true, provider_requests: requests.length, rows: finalRows.length });
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: pageErrors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'user-shell-failure.png') }).catch(() => {});
  throw error;
} finally {
  await writeFile(path.join(output, 'user-shell-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence, null, 2));
  if (app) {
    await Promise.race([app.close(), sleep(6000).then(() => app.evaluate(({ app: host }) => host.exit(0)).catch(() => {}))]);
    try { app.process()?.kill('SIGKILL'); } catch { /* already gone */ }
  }
  await new Promise(resolve => server.close(resolve));
}
