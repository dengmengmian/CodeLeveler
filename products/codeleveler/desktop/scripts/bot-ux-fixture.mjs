// Shared environment for Desktop Bot journeys. A temporary HOME and explicit
// loopback-only model keep this independent of installed profiles or credentials.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { mkdtemp, mkdir, realpath, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { shortcut } from './shortcut.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
const out = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../test-output/desktop/bot-ux');

export async function botJourney(name, script, run) {
  const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), 'desktop-journeys-')));
  const workspace = path.join(dir, 'workspace');
  const home = path.join(dir, 'leveler');
  const evidence = { name, workspace, checks: [], screenshots: [], errors: [], loopback: 0, streams: 0, tools: [] };
  const sha = createHash('sha256');
  for await (const chunk of createReadStream(binary)) sha.update(chunk);
  evidence.runtimeSha256 = sha.digest('hex');
  const env = {
    HOME: dir, PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: process.env.LANG || 'en_US.UTF-8',
    LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20',
  };
  const execute = (executable, args, cwd = workspace) => promisify(execFile)(executable, args, { cwd, env, timeout: 15000 });
  const git = (...args) => execute('git', args);
  const capture = path.join(out, name);
  for (const folder of [home, workspace, capture]) await mkdir(folder, { recursive: true });
  await git('init', '-q');
  await git('config', 'user.name', 'Fixture');
  await git('config', 'user.email', 'fixture@example.org');
  const server = createServer(async (req, res) => {
    try {
      assert.ok(++evidence.loopback <= 48, 'Loopback request cap exceeded');
      if (req.method === 'GET') {
        (evidence.discovery ||= []).push({ afterCheck: evidence.checks.at(-1), afterScreenshot: evidence.screenshots.at(-1)?.file });
        assert.match(req.url, /\/models$/);
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ object: 'list', data: [{ id: 'default' }, { id: 'alternate' }] }));
        return;
      }
      let body = '';
      for await (const chunk of req) body += chunk;
      const request = JSON.parse(body);
      if (!request.stream) {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
        return;
      }
      const id = 'desktop-' + ++evidence.streams;
      const reply = await script(request, evidence);
      const tool = reply?.tool;
      if (tool) evidence.tools.push(tool);
      const delta = tool
        ? { tool_calls: [{ index: 0, id, type: 'function', function: { name: tool, arguments: JSON.stringify(reply.args) } }] }
        : { content: reply };
      const frame = { choices: [{ index: 0, delta, finish_reason: tool ? 'tool_calls' : 'stop' }] };
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.end('data: ' + JSON.stringify(frame) + '\n\ndata: [DONE]\n\n');
    } catch (error) {
      console.error(error);
      evidence.errors.push(error.message);
      res.writeHead(500).end();
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/default"
[retry]
max_retries=0
[assist]
prompt_suggestions=false
away_summary=false
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${server.address().port}"
api_key="test-only"
[models.default]
provider="fixture"
model_id="default"
context_window=131072
[models.alternate]
provider="fixture"
model_id="alternate"
context_window=131072
`, { mode: 0o600 });
  let app;
  let page;
  const record = check => { evidence.checks.push(check); console.log(check); };
  async function resize(width, height) {
    await app.evaluate(({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0].setSize(...size), [width, height]);
    await page.waitForFunction(([w, h]) => window.innerWidth === w && window.innerHeight === h, [width, height]);
  }
  async function launch() {
    app = await electron.launch({ args: [root, '--user-data-dir=' + path.join(dir, 'profile')], env });
    const child = app.process();
    child.once('exit', (code, signal) => {
      (evidence.electronExits ||= []).push({ pid: child.pid, code, signal });
    });
    page = await app.firstWindow();
    page.setDefaultTimeout(12000);
    page.on('pageerror', error => evidence.errors.push(error.message));
    await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
    await resize(1440, 900);
    return page;
  }
  async function close() {
    if (!app) return;
    await app.evaluate(({ dialog }) => {
      const original = dialog.showMessageBox.bind(dialog);
      dialog.showMessageBox = (owner, options) => options?.message === '退出 CodeLeveler？'
        ? Promise.resolve({ response: 0 }) : original(owner, options);
    });
    await app.close();
    app = null;
  }
  async function choose(folder = workspace) {
    await app.evaluate(({ dialog }, selected) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [selected] }); }, folder);
  }
  async function project(folder = workspace) {
    await choose(folder);
    await page.getByRole('button', { name: '在 默认分区 添加项目' }).click();
    await page.waitForFunction(name => document.querySelector('#workspace-picker')?.textContent.includes(name), path.basename(folder));
  }
  async function screenshot(id) {
    await page.mouse.move(0, 0);
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    const bounds = await page.evaluate(() => {
      const overflow = [...document.querySelectorAll('body, .sidebar-panels, .sidebar-workspaces, #composer-seat, .bot-editor, .bot-task-panel, .bot-group-form, #bot-transfer-dialog, .bot-sheet-list, .bot-modal, .bot-page, .bot-task-card, .bot-worker-detail, .bot-task-detail, .bot-quick-row, .bot-directory')]
        .filter(node => node.clientWidth && node.scrollWidth > node.clientWidth + 1)
        .map(node => [node.className || node.id || node.tagName, node.clientWidth, node.scrollWidth]);
      return { width: window.innerWidth, height: window.innerHeight, dpr: window.devicePixelRatio, theme: document.documentElement.dataset.theme, overflow };
    });
    const file = id + '-' + bounds.width + 'x' + bounds.height + '-' + bounds.theme + '.png';
    await page.screenshot({ scale: id.includes('hidpi') ? 'device' : 'css', path: path.join(capture, file) });
    evidence.screenshots.push({ file, ...bounds });
  }
  async function theme(mode) {
    await page.keyboard.press(shortcut(','));
    await page.locator('#settings-dialog[open] .theme-card').filter({ hasText: mode === 'dark' ? '深色' : '浅色' }).click();
    await page.locator('html[data-theme="' + mode + '"]').waitFor();
    await page.locator('#settings-close').click();
  }
  const query = request => page.evaluate(request => window.desktop.bots({ request, query_id: crypto.randomUUID() }), request);
  try {
    await launch();
    await run({ get page() { return page; }, get app() { return app; }, root, env, home, binary, evidence, workspace, dir, git, execute, query, record, close, launch, choose, project, screenshot, resize, theme });
    assert.deepEqual(evidence.errors, []);
    assert.deepEqual(evidence.screenshots.filter(item => item.overflow.length), []);
    evidence.passed = true;
  } catch (error) {
    evidence.failure = error.message.split('\n')[0];
    if (page && !page.isClosed()) {
      evidence.focus = await page.evaluate(() => ({
        tag: document.activeElement?.tagName, id: document.activeElement?.id, focused: document.hasFocus(),
      }));
      await screenshot('failure');
      console.error((await page.locator('body').innerText()).slice(-1350));
    }
    throw error;
  } finally {
    server.closeAllConnections();
    server.close();
    // If Electron exited during observation, preserve the original assertion
    // and the process exit instead of replacing them with a teardown error.
    try {
      if (app && app.process().exitCode == null && app.process().signalCode == null) await close();
    } finally {
      await writeFile(path.join(out, name + '.json'), JSON.stringify(evidence, null, 2) + '\n');
    }
  }
}
