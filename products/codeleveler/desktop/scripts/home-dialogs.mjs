// Home permission selection and modal keyboard behavior on the real shell.
// Use an isolated Runtime. No model invocation or external feedback submission.
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, realpath, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { shortcut } from './shortcut.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const temp = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-dialogs-')));
const home = path.join(temp, 'home');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
const evidence = {};
const errors = [];
let app;
try {
  await mkdir(home);
  if (output) await mkdir(output, { recursive: true });
  await writeFile(path.join(home, 'config.toml'), [
    'default_model="fixture/m"', '[providers.fixture]', 'protocol="openai_chat"',
    'base_url="http://127.0.0.1:1"', 'api_key="test-only"', '[models.m]',
    'provider="fixture"', 'model_id="m"', 'context_window=131072',
  ].join('\n'), { mode: 0o600 });
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temp, 'profile'), env: {
    ...process.env, HOME: temp, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined,
    LEVELER_BINARY: process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug', process.platform === 'win32' ? 'leveler.exe' : 'leveler'),
    LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10', ELECTRON_RUN_AS_NODE: undefined,
  } }));
  const page = await app.firstWindow();
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(10000);
  // Exercise the visible failed-update state without checking a remote service.
  await app.evaluate(({ ipcMain }) => {
    ipcMain.removeHandler('desktop:update-check');
    ipcMain.handle('desktop:update-check', () => { throw new Error('Test-only offline update check'); });
  });
  const capture = async file => {
    if (output) await page.screenshot({ path: path.join(output, file + '.png'), scale: 'css' });
  };
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v') && document.querySelector('#permission-picker:enabled'));
  const cdp = await page.context().newCDPSession(page);
  const { result: doc } = await cdp.send('Runtime.evaluate', { expression: 'document' });
  const keyListeners = async () => (await cdp.send('DOMDebugger.getEventListeners', { objectId: doc.objectId }))
    .listeners.filter(item => item.type === 'keydown').length;
  const feedback = page.locator('.feedback-modal');
  const focus = () => page.evaluate(() => document.activeElement.id || document.activeElement.className);
  evidence.listenersBefore = await keyListeners();
  evidence.feedback = [];
  for (const method of ['button', 'backdrop', 'escape']) {
    await page.locator('#account-menu').click();
    await page.getByRole('menuitem', { name: '意见反馈' }).click();
    await feedback.waitFor();
    const sample = await feedback.evaluate(node => ({
      modal: node.matches('dialog:modal'), detailFocused: document.activeElement.matches('.feedback-detail'),
    }));
    if (method === 'button') {
      await page.getByRole('button', { name: '安全隐私与权限' }).click();
      await page.locator('.feedback-detail').fill('仅本地验收，无提交');
      await capture('feedback');
      sample.focusTrapped = true;
      for (const key of ['Tab', 'Shift+Tab']) {
        for (let i = 0; i < 12; i++) {
          await page.keyboard.press(key);
          if (!await feedback.evaluate(node => node.contains(document.activeElement))) sample.focusTrapped = false;
        }
      }
      await page.getByRole('button', { name: '关闭反馈' }).click();
    } else if (method === 'escape') await page.keyboard.press('Escape');
    else await page.mouse.click(5, 5);
    await feedback.waitFor({ state: 'detached' });
    evidence.feedback.push({ method, ...sample, returnFocus: await focus(), listeners: await keyListeners() });
  }

  const shortcuts = page.locator('.shortcuts-dialog, .menu').filter({ hasText: '快捷键列表' });
  const geometry = async () => shortcuts.evaluate(node => {
    const rect = node.getBoundingClientRect();
    return {
      centered: Math.abs(rect.left + rect.width / 2 - innerWidth / 2) < 2
        && Math.abs(rect.top + rect.height / 2 - innerHeight / 2) < 2,
      visible: rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight,
      keys: node.querySelectorAll('kbd').length,
    };
  });
  await page.locator('#message').focus();
  await page.keyboard.press(shortcut('/'));
  evidence.shortcuts = await geometry();
  await capture('shortcuts');
  await page.keyboard.press('Escape');
  await shortcuts.waitFor({ state: 'detached' });
  evidence.shortcutFocus = await focus();

  await page.keyboard.press(shortcut(','));
  await page.locator('#settings-dialog .desktop-update-dot').waitFor();
  await page.getByRole('button', { name: '查看快捷键' }).click();
  evidence.settingsShortcuts = await geometry();
  await page.keyboard.press('Escape');
  await shortcuts.waitFor({ state: 'detached' });
  evidence.settingsFocus = await focus();
  await page.locator('#settings-dialog[open]').waitFor();
  evidence.colors = {};
  for (const theme of ['浅色', '深色']) {
    await page.getByRole('radio', { name: theme }).click();
    evidence.colors[theme] = await page.evaluate(() => {
      const target = document.createElement('span');
      document.body.append(target);
      target.style.color = 'var(--error)';
      const expected = getComputedStyle(target).color;
      target.style.removeProperty('color');
      const colors = { 'desktop-update-dot': getComputedStyle(document.querySelector('.desktop-update-dot')).backgroundColor };
      for (const [name, property] of [
        ['secret-review-error', 'color'], ['workflow-state-dot', 'backgroundColor'],
        ['diagnostic-row', 'borderTopColor'], ['memory-scope-error', 'color'], ['memory-error', 'color'],
      ]) {
        target.className = name;
        target.dataset.status = name === 'diagnostic-row' ? 'fail' : 'failed';
        colors[name] = getComputedStyle(target)[property];
      }
      target.remove();
      return { expected, colors };
    });
  }
  await page.locator('.setting-row').filter({ hasText: '新会话的默认权限模式' }).locator('button').click();
  await page.getByRole('menuitemradio', { name: '请求批准' }).click();
  await page.locator('#settings-close').click();
  const [width, height] = await app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows()[0];
    const bounds = win.getSize();
    win.setSize(520, 520);
    return bounds;
  });
  await page.waitForFunction(() => innerWidth === 520);
  await page.locator('#message').fill('/feedback');
  await page.keyboard.press('Enter');
  await feedback.waitFor();
  await page.locator('.feedback-detail').fill('长文本 '.repeat(240));
  await capture('feedback-narrow');
  evidence.narrowFeedback = await feedback.evaluate(node => {
    const rect = node.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight
      && node.scrollWidth <= node.clientWidth;
  });
  await page.keyboard.press('Escape');
  await feedback.waitFor({ state: 'detached' });
  await page.locator('#message').focus();
  await page.keyboard.press(shortcut('/'));
  evidence.narrowShortcuts = await geometry();
  await capture('shortcuts-narrow');
  await page.keyboard.press('Escape');
  await shortcuts.waitFor({ state: 'detached' });
  await app.evaluate(({ BrowserWindow }, [w, h]) => BrowserWindow.getAllWindows()[0].setSize(w, h), [width, height]);
  await page.waitForFunction(w => innerWidth === w, width);
  const picker = page.locator('#permission-picker');
  const tasks = () => page.evaluate(async () => (await window.desktop.listTasks()).tasks);
  assert.equal((await tasks()).length, 0);
  await page.locator('#message').fill('保留首页草稿');
  evidence.homeLabel = await picker.getAttribute('aria-label');
  await picker.click();
  evidence.checked = await page.locator('.menu-item[aria-checked=true]').innerText();
  await capture('permission');
  await page.keyboard.press('Escape');
  evidence.permissionFocus = await focus();
  evidence.afterCancel = (await tasks()).length;
  await picker.click();
  await page.getByRole('menuitemradio', { name: '替我审批' }).click();
  await page.locator('.session-row[aria-selected=true]').waitFor();
  await page.locator('#permission-picker:enabled').waitFor();
  const [task] = await tasks();
  const readMode = () => page.evaluate(async id => (await window.desktop.snapshot(id)).mode, task.id);
  evidence.selected = await readMode();
  await picker.click();
  await page.getByRole('menuitemradio', { name: '请求批准' }).click();
  await page.locator('#permission-picker:enabled').waitFor();
  evidence.switched = await readMode();
  evidence.afterSwitch = (await tasks()).length;
  evidence.draft = await page.locator('#message').inputValue();
  // A transport ACK alone does not prove the requested profile took effect.
  // Intercept the attempted message too, so even a regression cannot send it.
  evidence.permissionChecks = [];
  for (const outcome of ['rejected', 'ack-only', 'confirmed']) {
    await page.locator('#workspace-picker').click();
    await page.getByRole('menuitemradio', { name: '使用会话工作目录' }).click();
    await page.locator('.session-row[aria-selected=true]').waitFor({ state: 'detached' });
    await app.evaluate(({ ipcMain }, outcome) => {
      const deliver = ipcMain._invokeHandlers.get('desktop:deliver');
      globalThis.permissionProbe = { deliver, calls: [] };
      ipcMain.removeHandler('desktop:deliver');
      ipcMain.handle('desktop:deliver', (event, envelope) => {
        const { type, mode } = envelope.command;
        if (type === 'set_permission_profile') {
          globalThis.permissionProbe.calls.push(mode);
          if (outcome === 'confirmed') return deliver(event, envelope);
          return outcome === 'ack-only' ? { ok: true }
            : { ok: false, error: { kind: 'rejected', message: 'Test-only permission refusal' } };
        }
        if (type === 'submit_message') {
          globalThis.permissionProbe.calls.push(type);
          return { ok: false, error: { kind: 'rejected', message: 'Test-only blocked message' } };
        }
        return deliver(event, envelope);
      });
    }, outcome);
    const draft = '等待权限确认 ' + outcome;
    await page.locator('#message').fill(draft);
    await page.locator('#send').click();
    const row = page.locator('.session-row[aria-selected=true]');
    await row.waitFor();
    await page.locator('#composer-error:visible').waitFor();
    await page.locator('#permission-picker:enabled').waitFor();
    const calls = await app.evaluate(({ ipcMain }) => {
      const { calls, deliver } = globalThis.permissionProbe;
      ipcMain.removeHandler('desktop:deliver');
      ipcMain.handle('desktop:deliver', deliver);
      delete globalThis.permissionProbe;
      return calls;
    });
    evidence.permissionChecks.push({
      outcome, calls, error: await page.locator('#composer-error').innerText(),
      retained: await page.locator('#message').inputValue() === draft,
      actual: await picker.getAttribute('aria-label'),
    });
  }
  evidence.errors = errors;
  console.log(JSON.stringify(evidence, null, 2));
  assert.equal(evidence.afterCancel, 0, 'browsing the menu must not create a session');
  assert.match(evidence.homeLabel, /请求批准/);
  assert.match(evidence.checked, /请求批准/);
  assert.equal(evidence.permissionFocus, 'permission-picker');
  for (const sample of evidence.permissionChecks) {
    assert.equal(sample.retained, true);
    if (sample.outcome === 'confirmed') {
      assert.deepEqual(sample.calls, ['request_approval', 'submit_message']);
      assert.match(sample.actual, /请求批准/);
    } else {
      assert.deepEqual(sample.calls, ['request_approval'], JSON.stringify(sample));
      assert.match(sample.error, sample.outcome === 'rejected' ? /Test-only permission refusal/ : /尚未确认权限模式/);
      assert.match(sample.actual, /替我审批/);
    }
  }
  assert.equal(evidence.selected, 'assisted');
  assert.equal(evidence.switched, 'request_approval');
  assert.equal(evidence.afterSwitch, 1);
  assert.equal(evidence.draft, '保留首页草稿');
  for (const sample of evidence.feedback) {
    assert.ok(sample.modal && sample.detailFocused && sample.focusTrapped !== false, JSON.stringify(sample));
    assert.equal(sample.returnFocus, 'account-menu');
    assert.equal(sample.listeners, evidence.listenersBefore);
  }
  assert.equal(evidence.narrowFeedback, true);
  for (const sample of [evidence.shortcuts, evidence.settingsShortcuts, evidence.narrowShortcuts]) {
    assert.ok(sample.centered && sample.visible && sample.keys >= 8, JSON.stringify(sample));
  }
  assert.equal(evidence.shortcutFocus, 'message');
  assert.equal(evidence.settingsFocus, 'settings-shortcut-button');
  for (const { expected, colors } of Object.values(evidence.colors)) {
    for (const [name, color] of Object.entries(colors)) assert.equal(color, expected, name);
  }
  assert.notEqual(evidence.colors['浅色'].expected, evidence.colors['深色'].expected);
  assert.deepEqual(errors, []);
} finally {
  await app?.close();
  await rm(temp, { recursive: true, force: true });
}
