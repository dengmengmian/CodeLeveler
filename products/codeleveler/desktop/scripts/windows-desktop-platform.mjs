// Windows desktop platform probes for the qualification matrix.
// Real Electron process + renderer against an isolated LEVELER_HOME/profile.
// Native OS dialogs and external app launches are stubbed at the Electron
// boundary; everything else (window, menu, shortcuts, IPC, DPI) is real.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const check = process.argv.find(arg => arg.startsWith('--check='))?.slice(8) ?? 'window';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
if (output) await mkdir(output, { recursive: true });
const home = process.env.LEVELER_HOME;
const binary = process.env.LEVELER_BINARY;
assert.ok(home && binary, 'LEVELER_HOME and LEVELER_BINARY are required');
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-win-platform-'));
const workspace = path.join(temporary, '工作 空间');
await mkdir(workspace, { recursive: true });
const sample = path.join(workspace, 'sample 文件.txt');
await writeFile(sample, 'platform probe\n', 'utf8');
const evidence = { scope: `Windows desktop platform probe: ${check}`, platform: process.platform, check };
const errors = [];
let app;
try {
  const extraArgs = check === 'dpi' ? ['--force-device-scale-factor=2'] : [];
  const packaged = process.env.LEVELER_DESKTOP_EXECUTABLE;
  const userDataArg = `--user-data-dir=${path.join(temporary, 'profile')}`;
  const launch = {
    args: packaged ? [userDataArg, ...extraArgs] : [root, userDataArg, ...extraArgs],
    env: { ...process.env, LEVELER_BINARY: binary, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '20' },
  };
  if (packaged) launch.executablePath = packaged;
  app = await electron.launch(launch);
  const page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.includes('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 20000 });
  if (check === 'window') {
    const info = await app.evaluate(({ BrowserWindow }) => {
      const windows = BrowserWindow.getAllWindows();
      const win = windows[0];
      return windows.length === 0 ? null : {
        count: windows.length,
        visible: win.isVisible(),
        title: win.getTitle(),
        bounds: win.getBounds(),
        minimum: win.getMinimumSize(),
        resizable: win.isResizable(),
        platform: process.platform,
      };
    });
    evidence.window = info;
    evidence.passed = Boolean(info && info.count >= 1 && info.visible && info.title.includes('CodeLeveler') && info.resizable && info.bounds.width >= 800 && info.bounds.height >= 500);
  } else if (check === 'menu') {
    const before = await app.evaluate(({ Menu }) => {
      const menu = Menu.getApplicationMenu();
      if (!menu) return null;
      const flatten = items => items.map(item => ({
        label: item.label,
        role: item.role ?? null,
        accelerator: item.accelerator ?? null,
        submenu: item.submenu ? flatten(item.submenu.items) : [],
      }));
      return flatten(menu.items);
    });
    evidence.menu = before;
    const hasSettings = JSON.stringify(before ?? []).includes('设置…');
    const hasAccelerator = JSON.stringify(before ?? []).includes('CommandOrControl+,');
    const hasMindspace = JSON.stringify(before ?? []).includes('MindSpace');
    // Invoke the native 设置… menu item; it must open the settings dialog.
    const clicked = await app.evaluate(({ Menu }) => {
      const find = items => {
        for (const item of items) {
          if (item.label === '设置…' && typeof item.click === 'function') { item.click(); return true; }
          if (item.submenu && find(item.submenu.items)) return true;
        }
        return false;
      };
      const menu = Menu.getApplicationMenu();
      return menu ? find(menu.items) : false;
    });
    if (clicked) await page.waitForSelector('#settings-dialog[open]', { timeout: 8000 });
    evidence.menu_settings_clicked = clicked;
    evidence.menu_settings_opened = await page.locator('#settings-dialog[open]').count() > 0;
    evidence.passed = Boolean(before && hasSettings && hasAccelerator && hasMindspace && evidence.menu_settings_opened);
  } else if (check === 'shortcut') {
    await page.keyboard.press('Control+,');
    await page.waitForSelector('#settings-dialog[open]', { timeout: 8000 });
    evidence.ctrl_comma_opened_settings = true;
    await page.locator('#settings-close').click();
    await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
    await page.keyboard.press('Control+/');
    await page.waitForSelector('dialog.shortcuts-dialog[open]', { timeout: 8000 });
    evidence.ctrl_slash_opened_shortcuts = true;
    evidence.passed = true;
  } else if (check === 'choose-folder') {
    await app.evaluate(({ dialog }, folder) => {
      globalThis.__dialogCalls = [];
      dialog.showOpenDialog = async (...args) => {
        globalThis.__dialogCalls.push(args.map(arg => (arg && typeof arg === 'object' ? Object.keys(arg).sort() : typeof arg)));
        return { canceled: false, filePaths: [folder] };
      };
    }, workspace);
    const folder = await page.evaluate(() => window.desktop.chooseFolder());
    const calls = await app.evaluate(() => globalThis.__dialogCalls ?? []);
    evidence.dialog_calls = calls;
    evidence.chosen = folder;
    evidence.native_dialog_stub = true;
    evidence.passed = Boolean(folder && folder.id && calls.length >= 1);
  } else if (check === 'open-in-app') {
    await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
    const sessionId = await page.evaluate(async () => {
      const folder = await window.desktop.chooseFolder();
      return (await window.desktop.createTask(folder.id, crypto.randomUUID())).session.id;
    });
    const apps = await page.evaluate(() => window.desktop.openInAppApps());
    evidence.apps = Array.isArray(apps) ? apps.map(item => ({ id: item.id, label: item.label, path: item.path, kind: item.kind })) : apps;
    const explorer = (apps ?? []).find(item => item.id === 'explorer');
    evidence.explorer_catalog_present = Boolean(explorer && explorer.path && /explorer\.exe$/i.test(explorer.path));
    await app.evaluate(({ shell }) => {
      globalThis.__openCalls = [];
      shell.showItemInFolder = target => { globalThis.__openCalls.push(['showItemInFolder', target]); };
      shell.openPath = async target => { globalThis.__openCalls.push(['openPath', target]); return ''; };
    });
    const reveal = await page.evaluate(({ path: target, sessionId }) => window.desktop.openInApp({ path: target, appId: 'explorer', action: 'reveal', sessionId }), { path: sample, sessionId });
    const directoryOpen = await page.evaluate(({ path: target, sessionId }) => window.desktop.openInApp({ path: target, appId: 'explorer', action: 'open', sessionId }), { path: workspace, sessionId });
    const defaultOpen = await page.evaluate(({ path: target, sessionId }) => window.desktop.openInApp({ path: target, action: 'default', sessionId }), { path: sample, sessionId });
    const calls = await app.evaluate(() => globalThis.__openCalls ?? []);
    evidence.ipc_results = { reveal, directoryOpen, defaultOpen };
    evidence.shell_calls = calls;
    evidence.native_shell_stub = true;
    const revealOk = calls.some(([name, target]) => name === 'showItemInFolder' && target.toLowerCase() === sample.toLowerCase());
    const directoryOk = calls.some(([name, target]) => name === 'openPath' && target.toLowerCase() === workspace.toLowerCase());
    const defaultOk = calls.some(([name, target]) => name === 'openPath' && target.toLowerCase() === sample.toLowerCase());
    evidence.reveal_ok = revealOk;
    evidence.directory_open_ok = directoryOk;
    evidence.default_open_ok = defaultOk;
    evidence.passed = Boolean(evidence.explorer_catalog_present && reveal && reveal.ok && directoryOpen && directoryOpen.ok && defaultOpen && defaultOpen.ok && revealOk && directoryOk && defaultOk);
  } else if (check === 'dpi') {
    const dpi = await page.evaluate(() => ({
      devicePixelRatio: window.devicePixelRatio,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
      theme: document.documentElement.dataset.theme,
    }));
    evidence.dpi = dpi;
    evidence.passed = Boolean(dpi.devicePixelRatio >= 1.9 && dpi.scrollWidth <= dpi.clientWidth + 1 && dpi.innerWidth >= 800 && errors.length === 0);
  } else {
    throw new Error(`unknown check ${check}`);
  }
  evidence.page_errors = errors;
  if (errors.length) evidence.passed = false;
  await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  if (output) await writeFile(path.join(output, `platform-${check}.json`), JSON.stringify(evidence, null, 2));
  console.log(JSON.stringify(evidence, null, 2));
  if (!evidence.passed) process.exitCode = 1;
} catch (error) {
  evidence.error = String(error?.stack ?? error);
  evidence.page_errors = errors;
  if (output) await writeFile(path.join(output, `platform-${check}.json`), JSON.stringify(evidence, null, 2));
  console.error(String(error?.stack ?? error));
  try { await app?.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {}); } catch {}
  process.exitCode = 1;
}
