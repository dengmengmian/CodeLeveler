// DUX v1.1 real-Electron acceptance harness (F3/F4/F5/F6/F7/F8).
// Modes:
//   --observe-baseline : OBSERVE_BASELINE (measures BASE without failing on expected historic gaps)
//   --final / --assert-candidate : ASSERT_CANDIDATE (enforces mandatory assertions, exits non-zero on any failure)
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { performance } from 'node:perf_hooks';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { projectSnapshot } from '../src/state.mjs';
import { verifyAcceptanceReport } from './dux-verify-evidence.mjs';
import { expandTurnProcess } from './tool-inspector.mjs';

const isFinal = process.argv.includes('--final') || process.argv.includes('--assert-candidate');
const runMode = isFinal ? 'ASSERT_CANDIDATE' : 'OBSERVE_BASELINE';
const folderName = isFinal ? 'final' : 'baseline';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '..', '..', '..');
const outDir = path.join(repoRoot, 'docs', 'dev', 'desktop-dux-v1-1', 'evidence', folderName);
await mkdir(outDir, { recursive: true });

function sha256File(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

function resolveCandidateIdentity(runtimeBinary) {
  const git = args => {
    try { return execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8' }).trim(); } catch { return 'unknown'; }
  };
  let runtimeVersion = 'unknown';
  try { runtimeVersion = execFileSync(runtimeBinary, ['--version'], { encoding: 'utf8' }).trim(); } catch { /* ignore */ }
  const runtimeSha256 = existsSync(runtimeBinary) ? sha256File(runtimeBinary) : 'missing';
  return {
    commit: git(['rev-parse', 'HEAD']),
    tree: git(['rev-parse', 'HEAD^{tree}']),
    branch: git(['rev-parse', '--abbrev-ref', 'HEAD']),
    runtimeBinary,
    runtimeVersion,
    runtimeSha256,
  };
}

// 1. Scale & High-Density Replay Benchmarks (S / M / L / XL / XL-T / DENSE / SINGLE-TURN)
function benchProjection(turns, toolsPerTurn, totalToolCap = null) {
  const entries = [];
  let toolIdx = 0;
  for (let i = 0; i < turns; i += 1) {
    entries.push({ turn_start: true, event: { type: 'user_message_added', message: { id: `u${i}`, role: 'user', text: `第 ${i + 1} 轮请求：检查模块并输出摘要。` } }, at: '2027-01-01T00:00:00Z' });
    for (let k = 0; k < toolsPerTurn; k += 1) {
      if (totalToolCap !== null && toolIdx >= totalToolCap) break;
      const cid = `t${toolIdx}`;
      entries.push({ event: { type: 'tool_call_started', id: cid, name: toolIdx % 5 === 0 ? 'shell' : 'read_file', arguments: { path: `src/mod${toolIdx}.mjs` } } });
      entries.push({ event: { type: 'tool_call_completed', id: cid, name: toolIdx % 5 === 0 ? 'shell' : 'read_file', success: toolIdx % 9 !== 0, ok: toolIdx % 9 !== 0, preview: `output ${toolIdx}`, exit_code: toolIdx % 9 === 0 ? 1 : 0, duration_ms: 4 } });
      toolIdx += 1;
    }
    entries.push({ event: { type: 'assistant_message_started', message_id: `a${i}` } });
    entries.push({ event: { type: 'assistant_text_delta', message_id: `a${i}`, delta: `第 ${i + 1} 轮回答：已完成检查。` } });
    entries.push({ event: { type: 'assistant_message_completed', message_id: `a${i}`, text: `第 ${i + 1} 轮回答：已完成检查。` } });
    entries.push({ event: { type: 'turn_answered', elapsed_ms: 8 } });
  }
  const snap = { id: `bench-${turns}-${toolIdx}`, title: `bench`, status: 'idle', last_sequence: turns };
  if (turns >= 500) projectSnapshot({ id: 'warm', status: 'idle' }, entries.slice(0, 60));
  const t0 = performance.now();
  const state = projectSnapshot(snap, entries);
  const elapsedMs = performance.now() - t0;
  return { turns, messages: state.messages.length, tools: state.tools.length, entries: entries.length, elapsedMs: Number(elapsedMs.toFixed(1)) };
}

const scaleBench = {
  S_100msg_50tools: benchProjection(50, 1, 50),
  M_1000msg_500tools: benchProjection(500, 1, 500),
  L_5000msg_1000tools: benchProjection(2500, 1, 1000),
  XL_10000msg_2000tools: benchProjection(5000, 1, 2000),
  XLT_10000msg_10000tools: benchProjection(5000, 2, 10000),
  DENSE_1000msg_10000tools: benchProjection(500, 20, 10000),
  SINGLE_TURN_2000tools: benchProjection(1, 2000, 2000),
};

const runtimeBinary = process.env.LEVELER_BINARY || path.resolve(repoRoot, 'target', 'release', 'leveler');
const candidate = resolveCandidateIdentity(runtimeBinary);

// 2. Real Electron + Matched Release Runtime + Real PTY + Local Loopback SSE Provider
const temp = await mkdtemp(path.join(os.tmpdir(), `leveler-dux-v11-${folderName}-`));
const home = path.join(temp, 'home');
const workspace = path.join(temp, 'workspace');
const workspaceOther = path.join(temp, 'workspace-other');
const profile = path.join(temp, 'profile');
await mkdir(home); await mkdir(workspace); await mkdir(workspaceOther); await mkdir(profile);
await writeFile(path.join(workspace, 'README.md'), '# DUX v1.1 Test Workspace\nline 2\n');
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

await writeFile(path.join(home, 'config.toml'), [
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
].join('\n'), { mode: 0o600 });

const env = {
  ...process.env,
  LEVELER_HOME: home,
  LEVELER_BINARY: runtimeBinary,
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
};

const checks = [];
const evidenceFiles = [];
const errors = [];
const electronMetrics = {};
const addCheck = (id, name, required, pass, expected, actual, durationMs, evidence = [], error = null) => {
  checks.push({
    id,
    name,
    required,
    status: pass ? 'PASS' : 'FAIL',
    expected,
    actual,
    evidence,
    duration_ms: Number(durationMs.toFixed(1)),
    candidate: { commit: candidate.commit, runtimeSha256: candidate.runtimeSha256 },
    error: pass ? null : (error ?? `Assertion failed for ${id}`),
  });
};

async function snapPng(page, filename) {
  const full = path.join(outDir, filename);
  await page.screenshot({ path: full });
  evidenceFiles.push({ path: filename, sha256: sha256File(full) });
  return filename;
}

const launchStart = performance.now();
let app;
let completed = false;
try {
  app = await electron.launch({ args: [root, `--user-data-dir=${profile}`], env });
  const page = await app.firstWindow();
  await page.setViewportSize({ width: 1280, height: 800 });
  page.on('pageerror', e => errors.push(`pageerror: ${e.message}`));
  page.on('console', m => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
  await app.evaluate(({ dialog }) => { dialog.showMessageBox = async () => ({ response: 0 }); });
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), { timeout: 25000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, { timeout: 25000 });
  electronMetrics.coldInteractiveMs = Number((performance.now() - launchStart).toFixed(1));
  await snapPng(page, '01-home-light.png');

  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => document.querySelector('#workspace-picker')?.innerText.includes(name), path.basename(workspace));

  await page.locator('#message').fill('请检查当前项目并验证工具展示');
  const sendStart = performance.now();
  await page.locator('#send').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.assistant .markdown')].some(node => node.textContent.includes('已完成读取检查')), { timeout: 30000 });
  electronMetrics.firstTurnMs = Number((performance.now() - sendStart).toFixed(1));
  await page.waitForTimeout(300);
  const chatPng = await snapPng(page, '02-chat-tools-light.png');

  // Check DUX-F7-TOOLS-001: collapsed failure visibility & exact count
  const tTools0 = performance.now();
  if (isFinal || await page.locator('.turn-process-toggle').count()) await expandTurnProcess(page);
  const sessionId = await page.evaluate(() => document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null);
  const toolFacts = await page.evaluate(() => {
    const groups = [...document.querySelectorAll('.execution-group')].map(g => ({
      status: g.dataset.status,
      tone: g.dataset.tone,
      label: g.querySelector('.execution-label')?.textContent ?? '',
      statusText: g.querySelector('.execution-status')?.textContent ?? '',
      open: g.open,
    }));
    const failedGroup = groups.find(g => g.status === 'failed' || g.statusText.includes('失败')) ?? null;
    const match = /(\d+)\s*[项条]失败/.exec(failedGroup?.statusText ?? '');
    return { groups, failedGroup, displayedFailureCount: match ? Number(match[1]) : 0 };
  });
  // Open group briefly to count real failed rows from DOM truth, then close it back
  let expectedFailureCount = 0;
  if (toolFacts.failedGroup) {
    await page.locator('.execution-group summary').first().click();
    await page.waitForTimeout(150);
    expectedFailureCount = await page.locator('.execution-group .tool-row[data-status="failed"]').count();
    await page.locator('.execution-group summary').first().click();
    await page.waitForTimeout(100);
  }
  const toolsPass = Boolean(
    toolFacts.failedGroup
    && toolFacts.failedGroup.open === false
    && expectedFailureCount >= 1
    && toolFacts.displayedFailureCount === expectedFailureCount,
  );
  addCheck(
    'DUX-F7-TOOLS-001',
    'Collapsed tool execution group visibly shows exact failure count',
    true,
    toolsPass,
    { open: false, failureVisibleInCollapsedGroup: true, displayedFailureCount: expectedFailureCount },
    {
      open: toolFacts.failedGroup?.open ?? null,
      statusText: toolFacts.failedGroup?.statusText ?? '',
      failureVisibleInCollapsedGroup: Boolean(toolFacts.failedGroup?.statusText.includes('失败')),
      displayedFailureCount: toolFacts.displayedFailureCount,
      expectedFailureCount,
    },
    performance.now() - tTools0,
    [chatPng],
  );

  // Check DUX-F4-SIDECHAT-001: direct ready-lifecycle focus + real keyboard typing + main draft preserved
  const tSide0 = performance.now();
  await page.locator('#message').fill('MAIN-DRAFT-PRESERVED');
  if (await page.locator('#rightbar').isHidden()) await page.locator('#header-right-toggle').click();
  await page.locator('#right-panes .start-card').filter({ hasText: '侧边聊天' }).click();
  await page.waitForFunction(() => {
    const frames = [...document.querySelectorAll('iframe.side-chat-frame')];
    return frames.some(f => {
      try {
        const doc = f.contentDocument;
        const msg = doc?.getElementById('message');
        return !!msg && document.activeElement === f && doc.activeElement === msg;
      } catch { return false; }
    });
  }, { timeout: 10000 }).catch(() => {});
  // Type real characters via Playwright keyboard (proves focus truly routes keystrokes to side composer, NOT main!)
  await page.keyboard.type('SIDE_REAL_INPUT');
  await page.waitForTimeout(150);
  const sideFacts = await page.evaluate(() => {
    const mainDraft = document.getElementById('message')?.value ?? '';
    const frames = [...document.querySelectorAll('iframe.side-chat-frame')];
    for (const f of frames) {
      try {
        const doc = f.contentDocument;
        const msg = doc?.getElementById('message');
        if (msg) {
          return {
            frameCount: frames.length,
            mainDraft,
            mainDraftPreserved: mainDraft === 'MAIN-DRAFT-PRESERVED',
            sideValue: msg.value,
            typedIntoSideNotMain: msg.value === 'SIDE_REAL_INPUT' && mainDraft === 'MAIN-DRAFT-PRESERVED',
            iframeFocused: document.activeElement === f && doc.activeElement === msg,
            docActiveIsMsg: doc.activeElement === msg,
            parentActiveTag: document.activeElement?.tagName ?? '',
          };
        }
      } catch { /* ignore */ }
    }
    return { frameCount: frames.length, mainDraft, mainDraftPreserved: mainDraft === 'MAIN-DRAFT-PRESERVED', sideValue: '', typedIntoSideNotMain: false, iframeFocused: false, docActiveIsMsg: false, parentActiveTag: document.activeElement?.tagName ?? '' };
  });
  const sidePng = await snapPng(page, '03-side-question-light.png');
  addCheck(
    'DUX-F4-SIDECHAT-001',
    'Side Question ready-lifecycle opens, focuses, routes keyboard input, and preserves main draft',
    true,
    Boolean(sideFacts.iframeFocused && sideFacts.docActiveIsMsg && sideFacts.typedIntoSideNotMain && sideFacts.mainDraftPreserved),
    { iframeFocused: true, docActiveIsMsg: true, typedIntoSideNotMain: true, mainDraftPreserved: true },
    sideFacts,
    performance.now() - tSide0,
    [sidePng],
  );

  // Check DUX-F4-SIDECHAT-002: user focus override to main composer must NOT be stolen back
  const tSide2 = performance.now();
  await page.locator('#message').click();
  await page.waitForTimeout(350);
  const overrideFacts = await page.evaluate(() => ({
    activeId: document.activeElement?.id ?? '',
    focusStolenAfterOverride: document.activeElement?.id !== 'message',
  }));
  addCheck(
    'DUX-F4-SIDECHAT-002',
    'Focus stays on main composer after user clicks away from Side Question',
    true,
    overrideFacts.focusStolenAfterOverride === false,
    { focusStolenAfterOverride: false, activeId: 'message' },
    overrideFacts,
    performance.now() - tSide2,
    [sidePng],
  );

  // Check DUX-F5-TERMINAL-001: Right workspace card -> real PTY -> real PID -> real shell command -> independent FS side effect
  const tTerm0 = performance.now();
  await page.locator('#right-panes .add-tab').first().click();
  const terminalCard = page.locator('#right-panes .start-card').filter({ hasText: '新建终端' });
  const buttonExists = await terminalCard.isVisible();
  let termActual = {
    buttonExists,
    clickOpenedTab: false,
    ptyRunning: false,
    pid: null,
    terminalId: null,
    cwdMatchesWorkspace: false,
    fileSideEffectVerified: false,
    homeClean: true,
    otherWorkspaceClean: true,
  };
  let termPng = null;
  if (buttonExists) {
    await terminalCard.click();
    await page.waitForFunction(() => document.querySelector('.terminal-view')?.dataset.status === 'running', { timeout: 15000 }).catch(() => {});
    await page.waitForTimeout(400);
    const terminalId = await page.locator('.terminal-view').first().getAttribute('data-terminal-id').catch(() => null);
    const observed = terminalId && sessionId
      ? await page.evaluate(params => window.desktop.observeTerminal({ ...params, cursor: 0, max_bytes: 4096 }), { session_id: sessionId, terminal_id: terminalId }).catch(() => null)
      : null;
    const ptyRunning = observed?.status === 'running' && Number.isInteger(observed?.pid) && observed.pid > 0;
    // Type real command directly into the focused terminal (proving focus + PTY + shell + workspace cwd + real FS effect!)
    const targetFile = path.join(workspace, 'dux-terminal-test.txt');
    if (ptyRunning) {
      await page.keyboard.type("printf '%s\\n' 'DUX_TERMINAL_FILE_OK' > dux-terminal-test.txt && pwd > dux-terminal-pwd.txt", { delay: 10 });
      await page.keyboard.press('Enter');
      for (let i = 0; i < 40; i += 1) {
        if (existsSync(targetFile) && existsSync(path.join(workspace, 'dux-terminal-pwd.txt'))) break;
        await page.waitForTimeout(100);
      }
    }
    const fileText = existsSync(targetFile) ? await readFile(targetFile, 'utf8') : '';
    const pwdText = existsSync(path.join(workspace, 'dux-terminal-pwd.txt')) ? (await readFile(path.join(workspace, 'dux-terminal-pwd.txt'), 'utf8')).trim() : '';
    const realWorkspace = existsSync(workspace) ? execFileSync('pwd', ['-P'], { cwd: workspace, encoding: 'utf8' }).trim() : workspace;
    termActual = {
      buttonExists: true,
      clickOpenedTab: Boolean(terminalId),
      ptyRunning,
      pid: observed?.pid ?? null,
      terminalId,
      shell: observed?.shell ?? null,
      cwdObserved: pwdText,
      cwdExpected: realWorkspace,
      cwdMatchesWorkspace: pwdText === realWorkspace,
      fileSideEffectVerified: fileText === 'DUX_TERMINAL_FILE_OK\n',
      homeClean: !existsSync(path.join(home, 'dux-terminal-test.txt')),
      otherWorkspaceClean: !existsSync(path.join(workspaceOther, 'dux-terminal-test.txt')),
    };
    termPng = await snapPng(page, '04-terminal-light.png');
  }
  addCheck(
    'DUX-F5-TERMINAL-001',
    'Right workspace terminal opens real interactive PTY in workspace and executes real shell file side-effect',
    true,
    Boolean(termActual.buttonExists && termActual.clickOpenedTab && termActual.ptyRunning && termActual.pid && termActual.cwdMatchesWorkspace && termActual.fileSideEffectVerified && termActual.homeClean && termActual.otherWorkspaceClean),
    { buttonExists: true, ptyRunning: true, cwdMatchesWorkspace: true, fileSideEffectVerified: true },
    termActual,
    performance.now() - tTerm0,
    termPng ? [termPng] : [],
  );

  // Check DUX-F5-TERMINAL-002: the terminal shortcut reuses live PTY (same ID & PID, no duplicate tab)
  const tTerm2 = performance.now();
  const selectedTab = page.locator('#right-panes .pane-tab[aria-selected="true"]');
  const terminalTab = await selectedTab.getAttribute('data-tab-id');
  const focusTerminal = async () => {
    await page.locator('#message').click();
    await page.waitForFunction(() => document.activeElement === document.querySelector('#message'));
    await page.keyboard.press('Control+Backquote');
    await page.waitForFunction(id => document.querySelector('#right-panes .pane-tab[aria-selected="true"]')?.dataset.tabId === id, terminalTab);
  };
  await page.locator('#right-panes .pane-tab[aria-selected="false"]').first().click();
  await page.locator('iframe.side-chat-frame:visible').waitFor();
  const tabsBefore = await page.locator('#right-panes .pane-tab').count();
  await focusTerminal();
  const tabsAfter = await page.locator('#right-panes .pane-tab').count();
  const terminalIdAfter = await page.locator('.terminal-view').first().getAttribute('data-terminal-id').catch(() => null);
  const observedAfter = terminalIdAfter && sessionId
    ? await page.evaluate(params => window.desktop.observeTerminal({ ...params, cursor: 0, max_bytes: 1024 }), { session_id: sessionId, terminal_id: terminalIdAfter }).catch(() => null)
    : null;
  const reuseOk = Boolean(termActual.terminalId && terminalIdAfter === termActual.terminalId && observedAfter?.pid === termActual.pid && tabsAfter === tabsBefore);
  addCheck(
    'DUX-F5-TERMINAL-002',
    'Terminal shortcut reuses live PTY without duplicating tabs',
    true,
    reuseOk,
    { sameTerminalId: true, samePid: true, tabsUnchanged: true },
    { tabsBefore, tabsAfter, terminalIdBefore: termActual.terminalId, terminalIdAfter, pidBefore: termActual.pid, pidAfter: observedAfter?.pid ?? null, must_keep_pid: reuseOk },
    performance.now() - tTerm2,
    termPng ? [termPng] : [],
  );

  // Dark theme screenshot
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.waitForTimeout(250);
  await snapPng(page, '05-dark-theme.png');

  // Check DUX-F8-RIGHTBAR-900: 900x650 narrow viewport with multi-tab rightbar (DUX-ISS-07 closure!)
  const tNarrow0 = performance.now();
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  // Open a 3rd tab (blank / start) so we test 3 tabs in narrow 900x650 rightbar!
  await page.locator('.right-pane .add-tab').first().click();
  await terminalCard.waitFor();
  // Switch back to the terminal tab so active tab legibility is verified.
  await focusTerminal();
  await page.setViewportSize({ width: 900, height: 650 });
  await page.waitForTimeout(300);
  const narrowFacts = await page.evaluate(() => {
    const strip = document.querySelector('#right-panes .tab-items');
    const active = document.querySelector('#right-panes .pane-tab[aria-selected="true"]');
    const addBtn = document.querySelector('#right-panes .add-tab');
    const closeBtn = active?.querySelector('.tab-close');
    const sr = strip?.getBoundingClientRect();
    const ar = active?.getBoundingClientRect();
    const br = addBtn?.getBoundingClientRect();
    const cr = closeBtn?.getBoundingClientRect();
    const closeOverlapsAdd = Boolean(cr && br && cr.right > br.left + 1);
    const activeFullyInStrip = Boolean(ar && sr && ar.left >= sr.left - 1 && ar.right <= sr.right + 1);
    return {
      requestedWidth: 900,
      actualWidth: window.innerWidth,
      actualHeight: window.innerHeight,
      narrowOverflow900: document.documentElement.scrollWidth > window.innerWidth + 2,
      tabCount: document.querySelectorAll('#right-panes .pane-tab').length,
      activeTabWidth: ar ? Math.round(ar.width) : 0,
      activeFullyInStrip,
      closeOverlapsAdd,
      rightbarOccluded: !activeFullyInStrip || closeOverlapsAdd || (ar ? ar.width < 70 : true),
    };
  });
  const narrowPng = await snapPng(page, '06-narrow-900x650.png');
  addCheck(
    'DUX-F8-RIGHTBAR-900',
    '900x650 narrow viewport multi-tab rightbar has zero overflow, legible active tab, and non-overlapping controls (DUX-ISS-07)',
    true,
    Boolean(!narrowFacts.narrowOverflow900 && !narrowFacts.rightbarOccluded && narrowFacts.activeTabWidth >= 70 && narrowFacts.tabCount >= 3),
    { narrowOverflow900: false, rightbarOccluded: false, activeTabWidthMin: 70 },
    narrowFacts,
    performance.now() - tNarrow0,
    [narrowPng],
  );

  // Check DUX-F6-REPLAY-PERF: S/M/L/XL/XL-T/DENSE/SINGLE-TURN budgets
  const perfPass = scaleBench.L_5000msg_1000tools.elapsedMs < 300
    && scaleBench.XL_10000msg_2000tools.elapsedMs < 600
    && scaleBench.XLT_10000msg_10000tools.elapsedMs < 1500
    && scaleBench.DENSE_1000msg_10000tools.elapsedMs < 1500;
  addCheck(
    'DUX-F6-REPLAY-PERF',
    'Transcript replay maintains O(turn) performance across S/M/L/XL/XL-T/DENSE/SINGLE-TURN scales',
    true,
    perfPass,
    { L_ms_lt: 300, XL_ms_lt: 600, XLT_ms_lt: 1500, DENSE_ms_lt: 1500 },
    scaleBench,
    0,
    [],
  );

  electronMetrics.domNodes = await page.evaluate(() => document.querySelectorAll('*').length);
  electronMetrics.providerHits = providerHits;
  completed = true;
} finally {
  if (app) await app.close().catch(() => {});
  server.close();
  await rm(temp, { recursive: true, force: true });
}

const report = {
  mode: runMode,
  completed,
  candidate,
  scaleBench,
  electron: electronMetrics,
  checks,
  evidenceFiles,
  errors,
};

const reportPath = path.join(outDir, 'metrics.json');
await writeFile(reportPath, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));

if (runMode === 'ASSERT_CANDIDATE') {
  const verification = verifyAcceptanceReport(report, {
    expectedCommit: candidate.commit,
    expectedRuntimeSha256: candidate.runtimeSha256,
    baseDir: outDir,
  });
  if (!verification.ok) {
    console.error('ACCEPTANCE VERIFICATION FAILED:', JSON.stringify(verification.errors, null, 2));
    process.exit(1);
  }
}
