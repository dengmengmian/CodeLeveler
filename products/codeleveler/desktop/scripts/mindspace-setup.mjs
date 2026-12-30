// Isolated Electron acceptance, no chat session or provider traffic required.
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, readFile, realpath, rm, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { desktopLaunchOptions } from './desktop-launch.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-setup-')));
const home = path.join(temporary, 'home');
const userHome = path.join(temporary, 'user');
const profile = path.join(temporary, 'profile');
const vault = path.join(temporary, '笔记 A');
const state = path.join(temporary, 'state A');
const env = {
  ...process.env, HOME: userHome, USERPROFILE: userHome, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
  LEVELER_BINARY: process.env.LEVELER_BINARY || path.resolve(root, '../../..', 'target/debug', process.platform === 'win32' ? 'leveler.exe' : 'leveler'),
};
const errors = [];
let app;
try {
  await mkdir(home);
  await mkdir(path.join(userHome, 'Documents'), { recursive: true });
  await writeFile(path.join(home, 'config.toml'), 'lang = "zh"\n# preserve this comment\n', { mode: 0o600 });
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  const main = await app.firstWindow();
  main.on('pageerror', error => errors.push(error.message));
  const openWindow = async button => {
    const opened = app.waitForEvent('window');
    await button.click();
    const page = await opened;
    page.on('pageerror', error => errors.push(error.message));
    page.setDefaultTimeout(10000);
    await page.waitForSelector('.ms-shell');
    return page;
  };
  const nav = main.locator('#nav-knowledge');
  const mainSettings = async () => {
    await main.bringToFront();
    await main.keyboard.press(process.platform === 'darwin' ? 'Meta+,' : 'Control+,');
    await main.locator('button[data-section="storage"]').click();
    return main.getByRole('button', { name: '配置存储路径' });
  };
  let page = await openWindow(nav);
  const shot = async name => {
    if (process.env.LEVELER_SETUP_OUTPUT) await page.screenshot({ path: path.join(process.env.LEVELER_SETUP_OUTPUT, name + '.png'), scale: 'css' });
  };
  await page.waitForFunction(() => document.querySelector('.ms-setup, .ms-state button, .ms-backend-card'));
  await shot('welcome');
  assert.equal(await page.locator('.ms-crumb').innerText(), '知识空间');
  assert.equal(await page.getByText('创建知识空间', { exact: true }).count(), 1, await page.locator('.ms-content').innerText());
  assert.equal(await page.getByText('打开已有知识空间', { exact: true }).count(), 1);
  const create = async (name, vaultPath, statePath) => {
    await page.getByRole('button', { name: '创建知识空间', exact: true }).click();
    const form = page.locator('dialog[open]');
    await form.getByLabel('空间名称').fill(name);
    const database = form.getByLabel('状态目录', { exact: true });
    assert.equal(await database.isVisible(), false, 'the advanced state directory starts collapsed');
    await form.locator('summary').filter({ hasText: '高级存储设置' }).click();
    assert.equal(await form.getByLabel('笔记与资料目录', { exact: true }).inputValue(), path.join(userHome, 'Documents', 'leveler-mindspace'));
    assert.equal(await database.inputValue(), path.join(home, 'mindspace'));
    await form.getByLabel('笔记与资料目录', { exact: true }).fill(vaultPath);
    await database.fill(statePath);
    if (vaultPath === vault) await shot('create');
    await form.getByRole('button', { name: '创建并启用' }).click();
    await page.locator('.ms-space-name').filter({ hasText: name }).waitFor();
  };
  await create('个人知识库', vault, state);
  assert.ok((await stat(path.join(vault, '00-Inbox'))).isDirectory());
  assert.ok((await stat(path.join(state, 'state.sqlite'))).isFile());
  const config = await readFile(path.join(home, 'config.toml'), 'utf8');
  assert.ok(config.includes('# preserve this comment') && config.includes(vault));
  // Reopen a configured Space without a chat or an in-memory setup form.
  await page.close();
  page = await openWindow(nav);
  await page.locator('.ms-space-name').filter({ hasText: '个人知识库' }).waitFor();
  assert.equal(await main.locator('.session-row').count(), 0);
  await page.locator('.ms-explorer-action').filter({ hasText: '新建笔记' }).click();
  assert.equal(await page.getByText('请先打开一个会话。', { exact: true }).count(), 0);
  assert.equal(await page.locator('dialog.ms-note-dialog').count(), 0);
  const checkNote = () => page.locator('.ms-note-view .ms-inline-title, .ms-note-view .ms-doc-title').filter({ hasText: '未命名笔记' }).waitFor();
  await checkNote();
  assert.match(await readFile(path.join(vault, '00-Inbox', '未命名笔记.md'), 'utf8'), /# 未命名笔记/);
  await page.close();
  page = await openWindow(nav);
  await page.locator('.ms-space-name').filter({ hasText: '个人知识库' }).waitFor();
  await checkNote();
  await page.getByRole('button', { name: '设置与维护' }).click();
  const paths = () => page.getByRole('tab', { name: '存储路径' });
  const backups = page.getByRole('tab', { name: '备份与切换' });
  const replace = page.getByRole('checkbox', { name: /替换.*现有/ });
  const createBackup = page.getByRole('button', { name: '创建备份', exact: true });
  const previewBackup = async () => {
    await page.getByRole('button', { name: '恢复预检', exact: true }).click();
    await page.getByText('目标 Vault', { exact: true }).waitFor();
    assert.equal(await replace.isChecked(), false);
  };
  await backups.click();
  await page.getByText('尚未创建任何备份。', { exact: true }).waitFor();
  // Submit in the same task as the backup click, before a fast IPC result can arrive.
  const blocked = await createBackup.evaluate(button => {
    button.click();
    document.querySelector('.ms-maintenance-tabs button').click();
    document.querySelector('.ms-space-actions .primary').click();
    const dialog = document.querySelector('dialog[open]');
    dialog.querySelector('form').requestSubmit();
    const warning = dialog.querySelector('[role="alert"]').textContent;
    dialog.close();
    return warning;
  });
  assert.match(blocked, /先完成当前操作/);
  await backups.click();
  await previewBackup();
  await replace.check();
  await page.getByText('可恢复', { exact: true }).waitFor();
  await page.getByRole('button', { name: '校验', exact: true }).click();
  await page.getByText('完整有效', { exact: true }).waitFor();
  await paths().click();
  await page.getByText(vault, { exact: true }).waitFor();
  await shot('storage');
  await create('项目知识库', path.join(temporary, '项目 B'), path.join(temporary, 'state B'));
  assert.equal(await page.locator('.ms-tab').filter({ hasText: '未命名笔记' }).count(), 0);
  await page.getByRole('button', { name: '设置与维护' }).click();
  await backups.click();
  await page.getByText('尚未创建任何备份。', { exact: true }).waitFor();
  await page.getByRole('button', { name: '回滚到 Legacy Memory', exact: true }).waitFor();
  assert.doesNotMatch(await page.locator('.ms-maintenance-host').innerText(), /备份校验：|恢复预检：|恢复备份并重建索引/);
  await createBackup.click();
  await previewBackup();
  await page.close();
  page = await openWindow(await mainSettings());
  await page.getByText(path.join(temporary, '项目 B'), { exact: true }).waitFor();
  await page.getByRole('button', { name: '打开已有知识空间' }).click();
  const dialog = page.locator('dialog[open]');
  await dialog.getByLabel('笔记与资料目录', { exact: true }).fill(vault);
  await dialog.getByLabel('状态目录', { exact: true }).fill(vault);
  await dialog.getByRole('button', { name: '打开并启用' }).click();
  assert.match(await dialog.getByRole('alert').innerText(), /不能相同/);
  await dialog.getByLabel('状态目录', { exact: true }).fill(path.join(temporary, 'wrong'));
  await dialog.getByRole('button', { name: '打开并启用' }).click();
  await dialog.getByRole('alert').waitFor();
  assert.match(await dialog.getByRole('alert').innerText(), /目录/);
  assert.ok((await readFile(path.join(home, 'config.toml'), 'utf8')).includes('项目 B'));
  await assert.rejects(stat(path.join(temporary, 'wrong')), { code: 'ENOENT' });
  await dialog.getByLabel('状态目录', { exact: true }).fill(state);
  await dialog.getByRole('button', { name: '打开并启用' }).click();
  await page.locator('.ms-space-name').filter({ hasText: '个人知识库' }).waitFor();
  await main.getByRole('button', { name: '配置存储路径' }).click();
  await page.getByText(vault, { exact: true }).waitFor();
  assert.equal(await main.locator('.session-row').count(), 0);
  // A second Runtime home can see the same Documents folder but have no
  // corresponding state. A completed Vault must not be diagnosed as a failed
  // creation or silently rebound to the new state directory.
  const defaultVault = path.join(userHome, 'Documents', 'leveler-mindspace');
  const defaultState = path.join(home, 'mindspace');
  await create('默认目录知识库', defaultVault, defaultState);
  const original = await readFile(path.join(defaultVault, 'Home.md'));
  assert.ok((await stat(path.join(defaultState, 'state.sqlite'))).isFile());
  const openWithEmptyHome = async runtimeHome => {
    await app.evaluate(({ app: desktop }) => desktop.exit(0));
    app = null;
    await mkdir(runtimeHome);
    app = await electron.launch(desktopLaunchOptions({
      root, profile: runtimeHome + '-profile', env: { ...env, LEVELER_HOME: runtimeHome },
    }));
    const window = await app.firstWindow();
    window.on('pageerror', error => errors.push(error.message));
    page = await openWindow(window.locator('#nav-knowledge'));
    const recovery = page.locator('.ms-setup-recovery');
    await recovery.waitFor();
    return { window, recovery, setup: page.locator('dialog.ms-setup-dialog[open]') };
  };
  const otherHome = path.join(temporary, 'other-home');
  const { window: second, recovery, setup } = await openWithEmptyHome(otherHome);
  await shot('existing-default-vault');
  const copy = await recovery.innerText();
  assert.ok(copy.includes(defaultVault) && copy.includes(path.join(otherHome, 'mindspace')), copy);
  assert.doesNotMatch(copy, /上次创建未完成/);
  assert.match(copy, /原状态目录/);
  await recovery.getByRole('button', { name: '恢复初始化' }).click();
  assert.equal(await setup.getByLabel('笔记与资料目录', { exact: true }).inputValue(), defaultVault);
  assert.equal(await setup.getByLabel('状态目录', { exact: true }).inputValue(), path.join(otherHome, 'mindspace'));
  await setup.getByRole('button', { name: '取消' }).click();
  await recovery.getByRole('button', { name: '换目录创建' }).click();
  assert.equal(await setup.getByLabel('笔记与资料目录', { exact: true }).inputValue(), '');
  assert.equal(await setup.getByLabel('状态目录', { exact: true }).inputValue(), '');
  await setup.getByRole('button', { name: '取消' }).click();
  await assert.rejects(stat(path.join(otherHome, 'mindspace', 'state.sqlite')), { code: 'ENOENT' });
  await recovery.getByRole('button', { name: '打开已有知识空间' }).click();
  assert.equal(await setup.getByLabel('笔记与资料目录', { exact: true }).inputValue(), defaultVault);
  await setup.getByLabel('状态目录', { exact: true }).fill(defaultState);
  await setup.getByRole('button', { name: '打开并启用' }).click();
  await page.locator('.ms-space-name').filter({ hasText: '默认目录知识库' }).waitFor();
  assert.deepEqual(await readFile(path.join(defaultVault, 'Home.md')), original);
  await assert.rejects(stat(path.join(otherHome, 'mindspace', 'state.sqlite')), { code: 'ENOENT' });
  assert.equal(await second.locator('.session-row').count(), 0);
  const freshHome = path.join(temporary, 'fresh-home');
  const fresh = await openWithEmptyHome(freshHome);
  const freshVault = path.join(temporary, '新知识库');
  const freshState = path.join(temporary, '新状态目录');
  await fresh.recovery.getByRole('button', { name: '换目录创建' }).click();
  await fresh.setup.getByLabel('空间名称').fill('另建知识库');
  await fresh.setup.getByLabel('笔记与资料目录', { exact: true }).fill(freshVault);
  await fresh.setup.getByLabel('状态目录', { exact: true }).fill(freshState);
  await shot('create-in-new-folders');
  await fresh.setup.getByRole('button', { name: '创建并启用' }).click();
  await page.locator('.ms-space-name').filter({ hasText: '另建知识库' }).waitFor();
  assert.ok((await stat(path.join(freshVault, 'Home.md'))).isFile());
  assert.ok((await stat(path.join(freshState, 'state.sqlite'))).isFile());
  assert.deepEqual(await readFile(path.join(defaultVault, 'Home.md')), original);
  await assert.rejects(stat(path.join(freshHome, 'mindspace', 'state.sqlite')), { code: 'ENOENT' });
  assert.equal(await fresh.window.locator('.session-row').count(), 0);
  assert.deepEqual(errors, []);
  console.log('PASS: first run, create, reopen, settings, switch, open an existing default Vault and create in new folders from empty Runtime homes without chat');
} catch (error) {
  for (const page of app?.windows() ?? []) {
    if (!page.isClosed() && page.url().includes('mindspace.html')) console.error(await page.locator('body').innerText());
  }
  throw error;
} finally {
  if (app) await app.evaluate(({ app: desktop }) => desktop.exit(0));
  await rm(temporary, { recursive: true, force: true, maxRetries: 4 });
}
