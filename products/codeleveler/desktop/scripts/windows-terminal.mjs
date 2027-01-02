// Real Electron + Runtime ConPTY terminal acceptance for Windows.
//
// One real Desktop window, isolated LEVELER_HOME/workspace/profile. Uses
// Windows PowerShell commands (not POSIX shell tools) so the integrated
// terminal path is verified on its native console substrate.
import { useTerminalDom } from './terminal-renderer.mjs';
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, realpath } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (output) await mkdir(output, { recursive: true });
const home = process.env.LEVELER_HOME;
const binary = process.env.LEVELER_BINARY;
assert.ok(home, 'LEVELER_HOME must point to an isolated home');
assert.ok(binary, 'LEVELER_BINARY must point to the candidate runtime');
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-win-terminal-'));
const workspace = path.join(temporary, '工作 空间');
await mkdir(workspace, { recursive: true });
const evidence = { scope: 'real Electron renderer + Runtime + Execution Host ConPTY terminal on Windows', platform: process.platform };
const errors = [];
let app;
let page = null;
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_BINARY: binary, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '25' },
  });
  page = await app.firstWindow();
  await useTerminalDom(page);
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.includes('v'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  const id = await page.evaluate(async () => { const folder = await window.desktop.chooseFolder(); return (await window.desktop.createTask(folder.id, crypto.randomUUID())).session.id; });
  await page.reload();
  await page.locator(`.session-row[data-session-id="${id}"]`).click();
  const openBlankStart = async () => {
    if (await page.locator('#rightbar').evaluate(node => node.hidden)) {
      await page.locator('#header-right-toggle:visible, #floating-right-toggle:visible').first().click();
      await page.waitForFunction(() => !document.querySelector('#rightbar').hidden);
    }
    await page.waitForSelector('.right-pane');
    const selected = await page.locator('.pane-tab[aria-selected="true"] .tab-title').textContent().catch(() => '');
    if (selected?.trim() === '开始' || selected?.trim() === '新标签页') return;
    const pane = page.locator('.right-pane').first();
    const before = await pane.locator('.pane-tab').count();
    await pane.locator('.add-tab').click();
    await page.waitForFunction(count => document.querySelectorAll('.right-pane .pane-tab').length === count + 1, before);
    await page.waitForFunction(() => document.querySelector('.right-pane .pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页');
  };
  await openBlankStart();
  await page.getByRole('button', { name: '新建终端' }).click();
  await page.locator('.xterm-helper-textarea').waitFor({ state: 'attached', timeout: 10000 });
  await page.waitForFunction(() => document.querySelector('.terminal-view')?.dataset.status === 'running', null, { timeout: 15000 });
  const terminalId = await page.locator('.terminal-view').getAttribute('data-terminal-id');
  evidence.terminal_id = terminalId;
  const input = page.locator('.xterm-helper-textarea');
  const rows = () => page.locator('.xterm-rows').innerText();
  const waitPrompt = async (timeout = 15000) => {
    await page.waitForFunction(() => />\s*$/.test(document.querySelector('.xterm-rows')?.textContent ?? ''), null, { timeout });
    await new Promise(resolve => setTimeout(resolve, 150));
  };
  const line = async text => { await input.focus(); await page.keyboard.type(text); await page.keyboard.press('Enter'); };
  await waitPrompt();
  await line('Write-Output TERMINAL_REAL_OK; Write-Output ("CWD_" + (Get-Location).Path); Write-Output ("SIZE_" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)');
  await page.waitForFunction(() => document.querySelector('.xterm-rows')?.textContent.includes('TERMINAL_REAL_OK'));
  await page.waitForFunction(() => /SIZE_\d+x\d+/.test(document.querySelector('.xterm-rows')?.textContent ?? ''));
  const screen = await rows();
  evidence.screen_initial_tail = screen.slice(-1600);
  evidence.initial_size_reported = screen.match(/SIZE_(\d+x\d+)/)?.[1] ?? null;
  const cwdReal = await realpath(workspace);
  evidence.cwd_expected = cwdReal;
  const compact = value => value.replace(/\s+/g, '').toLowerCase();
  evidence.cwd_marker = compact(screen).includes(compact('CWD_' + cwdReal));
  const observedInitial = await page.evaluate(p => window.desktop.observeTerminal({ ...p, cursor: 0, max_bytes: 65536 }), { session_id: id, terminal_id: terminalId });
  evidence.shell_pid = observedInitial.pid;
  evidence.shell = observedInitial.shell;
  evidence.initial_size_runtime = `${observedInitial.cols}x${observedInitial.rows}`;
  evidence.initial_size_matches = evidence.initial_size_reported === evidence.initial_size_runtime;
  assert.equal(observedInitial.status, 'running');
  await waitPrompt();
  await app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    const bounds = win.getBounds();
    win.setSize(bounds.width + 700, bounds.height);
  });
  let resized = observedInitial;
  for (let attempt = 0; attempt < 40; attempt++) {
    await new Promise(resolve => setTimeout(resolve, 200));
    resized = await page.evaluate(p => window.desktop.observeTerminal({ ...p, cursor: 0, max_bytes: 65536 }), { session_id: id, terminal_id: terminalId });
    if (resized.cols !== observedInitial.cols || resized.rows !== observedInitial.rows) break;
  }
  evidence.resize_runtime = `${resized.cols}x${resized.rows}`;
  evidence.resize_changed = resized.cols !== observedInitial.cols || resized.rows !== observedInitial.rows;
  await waitPrompt();
  await line('Write-Output ("RESIZE_" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)');
  await page.waitForFunction(dim => document.querySelector('.xterm-rows')?.textContent.includes('RESIZE_' + dim), evidence.resize_runtime, { timeout: 10000 });
  evidence.resize = evidence.resize_runtime;
  await waitPrompt();
  await input.focus();
  await page.keyboard.type('partial-line');
  await page.keyboard.press('Control+c');
  await new Promise(resolve => setTimeout(resolve, 500));
  await waitPrompt();
  await line("Write-Output 'CTRL_PROMPT_OK'");
  await page.waitForFunction(() => document.querySelector('.xterm-rows')?.textContent.includes('CTRL_PROMPT_OK'), null, { timeout: 12000 });
  const afterInterrupt = await rows();
  evidence.ctrl_c_prompt_cancel = afterInterrupt.includes('^C') && afterInterrupt.includes('CTRL_PROMPT_OK');
  await waitPrompt();
  await line("$p = Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 30' -PassThru; Write-Output ('CHILD_' + $p.Id)");
  await page.waitForFunction(() => /CHILD_\d+/.test(document.querySelector('.xterm-rows')?.textContent ?? ''), null, { timeout: 15000 });
  const childPid = Number((await rows()).match(/CHILD_(\d+)/)[1]);
  evidence.child_pid = childPid;
  await page.locator('.pane-tab[aria-selected="true"] .tab-close').click();
  await page.locator('.terminal-view').waitFor({ state: 'hidden', timeout: 10000 });
  const observed = await page.evaluate(p => window.desktop.observeTerminal({ ...p, cursor: 0, max_bytes: 65536 }), { session_id: id, terminal_id: terminalId });
  evidence.close_status = observed.status;
  evidence.close_exit_code = observed.exit_code;
  await new Promise(resolve => setTimeout(resolve, 900));
  const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
  evidence.shell_gone = !alive(observedInitial.pid);
  evidence.child_gone = !alive(childPid);
  evidence.page_errors = errors;
  evidence.passed = Boolean(
    evidence.cwd_marker && evidence.initial_size_matches && evidence.resize_changed && evidence.resize === evidence.resize_runtime && evidence.ctrl_c_prompt_cancel
      && ['killed', 'exited'].includes(observed.status)
      && evidence.shell_gone && evidence.child_gone && errors.length === 0
  );
  await app.close();
  if (output) await writeFile(path.join(output, 'terminal-evidence.json'), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify(evidence, null, 2));
  if (!evidence.passed) process.exitCode = 1;
} catch (error) {
  evidence.error = String(error?.stack ?? error);
  evidence.page_errors = errors;
  try {
    if (page) {
      evidence.terminal_status = await page.locator('.terminal-status').innerText({ timeout: 1000 }).catch(() => null);
      evidence.terminal_error = await page.locator('.terminal-error-text').textContent({ timeout: 1000 }).catch(() => null);
      evidence.terminal_view_status = await page.locator('.terminal-view').getAttribute('data-status', { timeout: 1000 }).catch(() => null);
      evidence.terminal_rows = await page.locator('.terminal-view .xterm-rows').innerText({ timeout: 1000 }).catch(() => null);
      if (output) await page.screenshot({ path: path.join(output, 'terminal-failure.png') }).catch(() => {});
    }
  } catch {}
  if (output) await writeFile(path.join(output, 'terminal-evidence.json'), JSON.stringify(evidence, null, 2));
  console.error(String(error?.stack ?? error));
  try { await app?.close(); } catch {}
  process.exitCode = 1;
}
