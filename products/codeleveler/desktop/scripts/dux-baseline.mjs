// DUX-04 / DUX-16 reusable real-Electron baseline & final measurement harness.
// Runs strictly isolated (temp LEVELER_HOME, temp workspace, temp userData,
// local loopback scripted SSE provider — zero external model calls, zero user data touched).
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { performance } from 'node:perf_hooks';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { projectSnapshot } from '../src/state.mjs';

const mode = process.argv.includes('--final') ? 'final' : 'baseline';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '..', '..', '..');
const outDir = path.join(repoRoot, 'docs', 'dev', 'desktop-architecture-ux-v1', 'evidence', mode);
await mkdir(outDir, { recursive: true });

// 1. Scale benchmark (S / M / L / XL synthetic replay projection using real state.mjs)
function benchProjection(turns, toolCount) {
  const entries = [];
  for (let i = 0; i < turns; i += 1) {
    entries.push({ event: { type: 'turn_start' } });
    entries.push({
      event: { type: 'user_message_added', message: { id: `u${i}`, role: 'user', text: `第 ${i + 1} 轮请求：检查模块并输出摘要。` } },
      at: '2027-01-01T00:00:00Z',
    });
    if (i < toolCount) {
      entries.push({ event: { type: 'tool_call_started', id: `t${i}`, name: i % 5 === 0 ? 'shell' : 'read_file', arguments: { path: `src/mod${i}.mjs` } } });
      entries.push({ event: { type: 'tool_call_completed', id: `t${i}`, name: i % 5 === 0 ? 'shell' : 'read_file', success: i % 9 !== 0, preview: `output ${i}` } });
    }
    entries.push({ event: { type: 'assistant_message_started', message_id: `a${i}` } });
    entries.push({ event: { type: 'assistant_text_delta', message_id: `a${i}`, delta: `第 ${i + 1} 轮回答：已完成检查。` } });
    entries.push({ event: { type: 'assistant_message_completed', message_id: `a${i}` } });
    entries.push({ event: { type: 'turn_answered' } });
  }
  const snap = { id: `bench-${turns}`, title: `bench-${turns}`, status: 'idle', last_sequence: turns };
  if (turns >= 500) projectSnapshot({ id: 'warm', status: 'idle' }, entries.slice(0, 60));
  const t0 = performance.now();
  const state = projectSnapshot(snap, entries);
  const elapsedMs = performance.now() - t0;
  return { turns, messages: state.messages.length, tools: state.tools.length, entries: entries.length, elapsedMs: Number(elapsedMs.toFixed(1)) };
}

const scaleBench = {
  S_100msg: benchProjection(50, 50),
  M_1000msg: benchProjection(500, 500),
  L_5000msg_1000tools: benchProjection(2500, 1000),
  XL_10000msg_2000tools: benchProjection(5000, 2000),
};

// 2. Real Electron + Real Runtime + Local Loopback SSE Provider
const temp = await mkdtemp(path.join(os.tmpdir(), `leveler-dux-${mode}-`));
const home = path.join(temp, 'home');
const workspace = path.join(temp, 'workspace');
const profile = path.join(temp, 'profile');
await mkdir(home); await mkdir(workspace); await mkdir(profile);
await writeFile(path.join(workspace, 'README.md'), '# DUX Test Workspace\nline 2\n');
await writeFile(path.join(workspace, 'app.mjs'), 'export const answer = 42;\n');
execFileSync('git', ['init', '-q'], { cwd: workspace });
execFileSync('git', ['add', '-A'], { cwd: workspace });
execFileSync('git', ['-c', 'user.email=dux@test', '-c', 'user.name=DUX', 'commit', '-qm', 'init'], { cwd: workspace });

let providerHits = 0;
let turnStep = 0;
const server = createServer(async (req, res) => {
  let raw = '';
  for await (const chunk of req) raw += chunk;
  providerHits += 1;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* ignore */ }
  const messages = body.messages ?? [];
  const hasToolResult = messages.some(m => m.role === 'tool');
  const writeSse = chunks => {
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
    for (const c of chunks) res.write(`data: ${JSON.stringify(c)}\n\n`);
    res.write('data: [DONE]\n\n');
    res.end();
  };
  if (!hasToolResult && turnStep === 0) {
    turnStep = 1;
    writeSse([
      { id: 'c1', object: 'chat.completion.chunk', choices: [{ index: 0, delta: { role: 'assistant', content: '我先读取项目文件并验证不存在文件的失败展示。' } }] },
      {
        id: 'c1', object: 'chat.completion.chunk',
        choices: [{
          index: 0,
          delta: {
            tool_calls: [
              { index: 0, id: 'call_read_1', type: 'function', function: { name: 'read_file', arguments: JSON.stringify({ path: 'README.md' }) } },
              { index: 1, id: 'call_read_2', type: 'function', function: { name: 'read_file', arguments: JSON.stringify({ path: 'app.mjs' }) } },
              { index: 2, id: 'call_fail_1', type: 'function', function: { name: 'read_file', arguments: JSON.stringify({ path: 'does-not-exist-dux.txt' }) } },
            ],
          },
        }],
      },
      { id: 'c1', object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }], usage: { prompt_tokens: 100, completion_tokens: 30, total_tokens: 130 } },
    ]);
    return;
  }
  writeSse([
    {
      id: 'c2', object: 'chat.completion.chunk',
      choices: [{
        index: 0,
        delta: {
          role: 'assistant',
          content: '已完成读取检查：\n\n- `README.md` 与 `app.mjs` 读取成功\n- `does-not-exist-dux.txt` 不存在（用于验证失败工具状态展示）\n\n```js\nexport const answer = 42;\n```',
        },
      }],
    },
    { id: 'c2', object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 140, completion_tokens: 45, total_tokens: 185 } },
  ]);
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const port = server.address().port;

const providerConfig = [
  'default_model = "fixture/m"',
  '[providers.fixture]',
  'protocol = "openai_chat"',
  `base_url = "http://127.0.0.1:${port}"`,
  'api_key = "test-only"',
  '[models.m]',
  'provider = "fixture"',
  'model_id = "fixture-model"',
  'context_window = 131072',
  'parallel_tool_calls = true',
  'vision = true',
  '',
].join('\n');
await writeFile(path.join(home, 'config.toml'), providerConfig, { mode: 0o600 });

const env = {
  ...process.env,
  LEVELER_HOME: home,
  LEVELER_BINARY: process.env.LEVELER_BINARY || '/Users/key/CodeLeveler/target/debug/leveler',
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
};

const launchStart = performance.now();
let app;
const results = { mode, scaleBench, electron: {}, checks: {}, errors: [] };
try {
  app = await electron.launch({ args: [root, `--user-data-dir=${profile}`], env });
  const page = await app.firstWindow();
  await page.setViewportSize({ width: 1280, height: 800 });
  page.on('pageerror', e => results.errors.push(`pageerror: ${e.message}`));
  page.on('console', m => { if (m.type() === 'error') results.errors.push(`console: ${m.text()}`); });
  await app.evaluate(({ dialog }) => { dialog.showMessageBox = async () => ({ response: 0 }); });
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), { timeout: 25000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, { timeout: 25000 });
  results.electron.coldInteractiveMs = Number((performance.now() - launchStart).toFixed(1));
  await page.screenshot({ path: path.join(outDir, '01-home-light.png') });

  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));

  await page.locator('#message').fill('请检查当前项目并验证工具展示');
  const sendStart = performance.now();
  await page.locator('#send').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('已完成读取检查')), { timeout: 30000 });
  results.electron.firstTurnMs = Number((performance.now() - sendStart).toFixed(1));
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(outDir, '02-chat-tools-light.png') });

  results.checks.hasHeaderTerminal = await page.locator('#header-terminal').count() > 0;
  results.checks.executionGroups = await page.evaluate(() => [...document.querySelectorAll('.execution-group')].map(g => ({
    status: g.dataset.status,
    tone: g.dataset.tone,
    label: g.querySelector('.execution-label')?.textContent ?? '',
    statusText: g.querySelector('.execution-status')?.textContent ?? '',
    open: g.open,
  })));
  results.checks.failureVisibleInCollapsedGroup = results.checks.executionGroups.some(g => g.statusText.includes('失败'));

  // Test clicking #header-side-question -> preserves main draft + opens & focuses side-chat input
  await page.locator('#message').fill('MAIN-DRAFT-PRESERVED');
  await page.locator('#header-side-question').click();
  await page.waitForTimeout(1400);
  const sideState = await page.evaluate(() => {
    const mainDraft = document.getElementById('message')?.value ?? '';
    const frames = [...document.querySelectorAll('iframe.side-chat-frame')];
    for (const f of frames) {
      try {
        const doc = f.contentDocument;
        const msg = doc?.getElementById('message');
        if (msg) {
          return {
            frameCount: frames.length,
            mainDraftPreserved: mainDraft === 'MAIN-DRAFT-PRESERVED',
            iframeFocused: document.activeElement === f && doc.activeElement === msg,
            docActiveIsMsg: doc.activeElement === msg,
            parentActiveTag: document.activeElement?.tagName ?? '',
          };
        }
      } catch { /* ignore */ }
    }
    return { frameCount: frames.length, mainDraftPreserved: mainDraft === 'MAIN-DRAFT-PRESERVED', iframeFocused: false, docActiveIsMsg: false, parentActiveTag: document.activeElement?.tagName ?? '' };
  });
  results.checks.sideQuestionDirectFocus = sideState;
  await page.screenshot({ path: path.join(outDir, '03-side-question-light.png') });

  // Test terminal header button if present
  if (results.checks.hasHeaderTerminal) {
    await page.locator('#header-terminal').click();
    await page.waitForTimeout(700);
    results.checks.terminalDebug = await page.evaluate(() => ({
      btnDisabled: document.getElementById('header-terminal')?.getAttribute('aria-disabled'),
      btnHidden: document.getElementById('header-terminal')?.hidden,
      toast: document.querySelector('.toast')?.textContent ?? '',
      tabs: [...document.querySelectorAll('#right-panes .pane-tab')].map(t => ({ title: t.textContent?.trim(), sel: t.getAttribute('aria-selected') })),
    }));
    results.checks.terminalOpenedViaHeader = results.checks.terminalDebug.tabs.some(t => t.sel === 'true' && /终端|zsh|bash|sh/i.test(t.title ?? ''));
    await page.screenshot({ path: path.join(outDir, '04-terminal-light.png') });
  } else {
    results.checks.terminalOpenedViaHeader = false;
  }

  // Dark theme capture
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.waitForTimeout(250);
  await page.screenshot({ path: path.join(outDir, '05-dark-theme.png') });

  // Responsive narrow (900x650) capture
  await page.setViewportSize({ width: 900, height: 650 });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await page.waitForTimeout(250);
  const narrowOverflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 2);
  results.checks.narrowOverflow900 = narrowOverflow;
  await page.screenshot({ path: path.join(outDir, '06-narrow-900x650.png') });

  results.electron.domNodes = await page.evaluate(() => document.querySelectorAll('*').length);
  results.electron.providerHits = providerHits;
} finally {
  if (app) await app.close().catch(() => {});
  server.close();
  await rm(temp, { recursive: true, force: true });
}

await writeFile(path.join(outDir, 'metrics.json'), JSON.stringify(results, null, 2) + '\n');
console.log(JSON.stringify(results, null, 2));
