import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { access, mkdir, mkdtemp, readFile, realpath, rm, utimes, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { shortcut } from './shortcut.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-storage-'));
const home = path.join(temporary, 'home');
const sentinelCache = path.join(home, 'cache', 'tools', 'expired-sentinel');
const sentinelFile = path.join(sentinelCache, 'expired');
const oldCache = path.join(home, 'cache', 'tools', 'old');
const freshCache = path.join(home, 'cache', 'tools', 'fresh');
const profile = path.join(temporary, 'profile');
const outputs = path.join(temporary, 'chosen workspace');
const project = path.join(temporary, 'storage test project');
const output = path.join(outputs, 'deliverable.txt');
const cacheBytes = 2 * 1024;
const autoCleanupTimeoutMs = 20_000;
const errors = [];
let app;

async function waitForRemoval(target, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      await access(target);
    } catch (error) {
      if (error.code === 'ENOENT') return;
      throw error;
    }
    if (Date.now() >= deadline) {
      throw new Error(`Timed out after ${timeoutMs} ms waiting for automatic cleanup to remove ${target}`);
    }
    await new Promise(resolve => setTimeout(resolve, 50));
  }
}

try {
  await Promise.all([sentinelCache, freshCache, outputs, profile, project].map(directory => mkdir(directory, { recursive: true })));
  await writeFile(path.join(home, 'config.toml'), '[storage]\ntool_cache_max_bytes = 1024\n', { mode: 0o600 });
  await writeFile(sentinelFile, Buffer.alloc(cacheBytes));
  await writeFile(path.join(freshCache, 'recent'), 'still in use');
  await writeFile(output, 'keep user files');
  await writeFile(path.join(profile, 'managed-workspace.json'), '{');
  const old = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000);
  const sentinelOld = new Date(Date.now() - 30 * 24 * 60 * 60 * 1000);
  await utimes(sentinelCache, sentinelOld, sentinelOld);
  await utimes(sentinelFile, sentinelOld, sentinelOld);

  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: {
      ...process.env,
      LEVELER_HOME: home,
      LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, `../../../target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`),
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5',
      TMPDIR: temporary,
      TEMP: temporary,
      TMP: temporary,
    },
  });
  const page = await app.firstWindow();
  page.setDefaultTimeout(8000);
  page.on('pageerror', error => errors.push(error.message));
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(560, 560));
  await page.waitForFunction(() => innerWidth === 560);
  await page.waitForFunction(async () => window.desktop && (await window.desktop.connectionStatus()).state === 'connected');
  // The daemon cleans expired tool cache asynchronously after startup. Wait on
  // the synthetic sentinel so the 2 KiB fixture is only seeded afterwards.
  await waitForRemoval(sentinelFile, autoCleanupTimeoutMs);
  assert.equal(await readFile(path.join(freshCache, 'recent'), 'utf8'), 'still in use');
  assert.equal(await readFile(output, 'utf8'), 'keep user files');
  await mkdir(oldCache, { recursive: true });
  await writeFile(path.join(oldCache, 'unused'), Buffer.alloc(cacheBytes));
  await utimes(oldCache, old, old);
  await utimes(path.join(oldCache, 'unused'), old, old);
  await page.keyboard.press(shortcut(','));
  const dialog = page.locator('#settings-dialog');
  await dialog.getByRole('button', { name: '存储管理', exact: true }).click();
  const storage = dialog.locator('#settings-content');
  await storage.getByText('应用占用', { exact: true }).waitFor();
  assert.match(await storage.getByText('可安全释放').innerText(), /可安全释放/);
  assert.match(await storage.innerText(), /2 KiB/);
  await access(oldCache);
  await storage.getByText('无法读取或保存工作目录位置，请重试。').waitFor();
  await storage.getByRole('button', { name: '恢复默认' }).click();
  await storage.getByRole('button', { name: '恢复默认' }).waitFor({ state: 'detached' });
  assert.equal((await page.evaluate(() => window.desktop.getManagedWorkspaceBase())).custom, false);

  await app.evaluate(({ dialog }, value) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [value] });
  }, outputs);
  await storage.getByRole('button', { name: '更改位置' }).click();
  const selected = await realpath(outputs);
  await page.waitForFunction(value => document.querySelector('#settings-content').innerText.includes(value), selected);
  await app.evaluate(({ shell }) => {
    shell.openPath = async value => { globalThis.__openedStoragePath = value; return ''; };
  });
  await storage.getByRole('button', { name: '打开存放位置', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('[data-storage-control="open-workspace"]').disabled);
  assert.equal(await app.evaluate(() => globalThis.__openedStoragePath), selected);

  await storage.getByRole('button', { name: '安全清理' }).click();
  await storage.getByText(/已释放 2 KiB/).waitFor();
  await assert.rejects(access(path.join(oldCache, 'unused')), { code: 'ENOENT' });
  assert.equal(await readFile(path.join(freshCache, 'recent'), 'utf8'), 'still in use');
  assert.equal(await readFile(output, 'utf8'), 'keep user files');
  await storage.getByText('当前没有可安全清理的项目。').waitFor();
  assert.equal(await storage.getByRole('button', { name: '安全清理' }).isDisabled(), true);

  await app.evaluate(({ dialog }, value) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [value] });
  }, project);
  const sessions = await page.evaluate(async () => {
    const first = await window.desktop.createTask(null, crypto.randomUUID());
    const second = await window.desktop.createTask(null, crypto.randomUUID());
    const folder = await window.desktop.chooseFolder();
    const inProject = await window.desktop.createTask(folder.id, crypto.randomUUID());
    return { first, second, inProject, index: await window.desktop.listTasks() };
  });
  const { first, second, inProject, index } = sessions;
  const firstTask = index.tasks.find(task => task.id === first.session.id);
  const secondTask = index.tasks.find(task => task.id === second.session.id);
  const projectTask = index.tasks.find(task => task.id === inProject.session.id);
  assert.ok(firstTask && secondTask && projectTask);
  const sql = new DatabaseSync(firstTask.source_id);
  let freePagesBefore;
  try {
    const insert = sql.prepare('INSERT INTO session_messages (session_id, ordinal, payload, created_at) VALUES (?, 0, ?, ?)');
    const message = text => JSON.stringify({ role: 'user', origin: { kind: 'user_input' }, content: [{ type: 'text', text }] });
    const now = new Date().toISOString();
    const moreRecent = new Date(Date.now() + 60_000).toISOString();
    insert.run(firstTask.id, message(`Large stored conversation\n${'archive '.repeat(256)}`), now);
    insert.run(secondTask.id, message('Small stored conversation'), moreRecent);
    sql.prepare('UPDATE sessions SET title = ?, updated_at = ? WHERE id = ?').run('Large stored conversation', '2020-01-01T00:00:00Z', firstTask.id);
    sql.prepare('UPDATE sessions SET title = ?, updated_at = ? WHERE id = ?').run('Small stored conversation', moreRecent, secondTask.id);
    const insertFixture = sql.prepare(`INSERT INTO sessions
      (id, repository, goal, status, model, state, created_at, updated_at, title, archived_at)
      SELECT ?, repository, goal, status, model, state, created_at, ?, ?, ? FROM sessions WHERE id = ?`);
    for (let number = 1; number <= 26; number++) {
      const title = `Storage fixture ${String(number).padStart(2, '0')}`;
      const time = new Date(Date.UTC(2024, 0, number)).toISOString();
      insertFixture.run(crypto.randomUUID(), time, title, number === 24 ? now : null, firstTask.id);
    }
    const projectDb = projectTask.source_id === firstTask.source_id ? sql : new DatabaseSync(projectTask.source_id);
    try {
      projectDb.prepare('UPDATE sessions SET title = ?, updated_at = ? WHERE id = ?').run('Project storage fixture', '2023-01-01T00:00:00Z', projectTask.id);
    } finally {
      if (projectDb !== sql) projectDb.close();
    }
    assert.equal(sql.prepare('PRAGMA auto_vacuum').get().auto_vacuum, 2);
    sql.exec(`CREATE TABLE storage_compaction_fixture(payload BLOB);
      INSERT INTO storage_compaction_fixture VALUES(zeroblob(524288));
      DROP TABLE storage_compaction_fixture;`);
    freePagesBefore = sql.prepare('PRAGMA freelist_count').get().freelist_count;
    assert.ok(freePagesBefore > 0);
  } finally { sql.close(); }
  await storage.getByRole('button', { name: '刷新占用' }).click();
  await storage.getByText(/包含 1 个数据库的可回收空间/).waitFor();
  await storage.getByRole('button', { name: '安全清理' }).click();
  await storage.getByText(/整理 1 个数据库/).waitFor();
  const compacted = new DatabaseSync(firstTask.source_id, { readOnly: true });
  try {
    assert.ok(compacted.prepare('PRAGMA freelist_count').get().freelist_count < freePagesBefore);
    assert.equal(compacted.prepare('SELECT count(*) AS count FROM sessions').get().count, projectTask.source_id === firstTask.source_id ? 29 : 28);
  } finally { compacted.close(); }
  const rows = storage.locator('.storage-session-row');
  await rows.filter({ hasText: 'Large stored conversation' }).waitFor();
  assert.equal(await storage.evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);
  assert.match(await rows.first().innerText(), /Large stored conversation/);
  assert.equal(await rows.count(), 5);
  assert.equal(await storage.getByRole('textbox', { name: '搜索会话' }).count(), 0);
  const manage = storage.getByRole('button', { name: '管理全部会话' });
  await manage.click();
  const search = storage.getByRole('textbox', { name: '搜索会话' });
  const previous = storage.getByRole('button', { name: '上一页' });
  const next = storage.getByRole('button', { name: '下一页' });
  await storage.getByText('第 1–20 条，共 29 条').waitFor();
  assert.equal(await rows.count(), 20);
  assert.equal(await previous.isDisabled(), true);
  await next.click();
  await storage.getByText('第 21–29 条，共 29 条').waitFor();
  assert.equal(await rows.count(), 9);
  assert.equal(await next.isDisabled(), true);
  assert.equal(await previous.evaluate(node => node === document.activeElement), true);
  const lastPageItem = rows.getByRole('checkbox').first();
  await lastPageItem.check();
  await previous.click();
  await storage.getByText('第 1–20 条，共 29 条').waitFor();
  assert.equal(await next.evaluate(node => node === document.activeElement), true);
  await rows.getByRole('checkbox').first().check();
  const batchDelete = storage.getByRole('button', { name: '删除选中会话 (2)' });
  await batchDelete.waitFor();
  await app.evaluate(({ ipcMain }) => {
    const channel = 'desktop:storage-sessions';
    globalThis.__storageSessionsHandler = ipcMain._invokeHandlers.get(channel);
    ipcMain.removeHandler(channel);
    ipcMain.handle(channel, () => { throw new Error('Test-only storage page rejected'); });
  });
  try {
    await next.click();
    await storage.getByText('无法读取会话占用。').waitFor();
    assert.equal(await batchDelete.isDisabled(), true);
  } finally {
    await app.evaluate(({ ipcMain }) => {
      const channel = 'desktop:storage-sessions';
      ipcMain.removeHandler(channel);
      ipcMain.handle(channel, globalThis.__storageSessionsHandler);
      delete globalThis.__storageSessionsHandler;
    });
  }
  await storage.getByRole('button', { name: '重新读取会话' }).click();
  await storage.getByText('第 21–29 条，共 29 条').waitFor();
  assert.equal(await batchDelete.isEnabled(), true);

  await search.fill('fIXture 21');
  await search.fill('fIXture 24');
  await storage.getByText('第 1–1 条，共 1 条').waitFor();
  assert.match(await rows.first().innerText(), /Storage fixture 24/);
  assert.equal(await search.evaluate(node => document.activeElement === node), true);
  assert.equal(await storage.getByRole('button', { name: '删除选中会话', exact: true }).isDisabled(), true);
  await storage.getByRole('button', { name: '归档状态' }).click();
  await page.getByRole('menuitemradio', { name: '未归档' }).click();
  await storage.getByText('没有符合条件的会话。').waitFor();
  await storage.getByRole('button', { name: '归档状态' }).click();
  await page.getByRole('menuitemradio', { name: '已归档' }).click();
  await rows.filter({ hasText: 'Storage fixture 24' }).waitFor();
  await storage.getByRole('button', { name: '归档状态' }).click();
  await page.getByRole('menuitemradio', { name: '全部状态' }).click();
  await search.fill('');
  await storage.getByRole('button', { name: '项目筛选' }).click();
  await page.getByRole('menuitemradio', { name: /storage test project/ }).click();
  await rows.filter({ hasText: 'Project storage fixture' }).waitFor();
  assert.equal(await rows.count(), 1);
  await storage.getByRole('button', { name: '项目筛选' }).click();
  await page.getByRole('menuitemradio', { name: '无项目' }).click();
  await storage.getByText('第 1–20 条，共 28 条').waitFor();
  await storage.getByRole('button', { name: '返回存储管理' }).click();
  await rows.filter({ hasText: 'Large stored conversation' }).waitFor();
  assert.equal(await rows.count(), 5);
  assert.equal(await manage.evaluate(node => node === document.activeElement), true);
  await manage.click();
  await search.fill('stored conversation');
  await storage.getByText('第 1–2 条，共 2 条').waitFor();
  await storage.getByRole('button', { name: '会话排序' }).click();
  await page.getByRole('menuitemradio', { name: '最近使用优先' }).click();
  await rows.first().filter({ hasText: 'Small stored conversation' }).waitFor();
  assert.equal(await storage.evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);

  const exportPath = path.join(temporary, 'exported conversation.md');
  await app.evaluate(({ dialog }, outputPath) => {
    dialog.showSaveDialog = async () => ({ canceled: false, filePath: outputPath });
  }, exportPath);
  await rows.filter({ hasText: 'Large stored conversation' }).getByRole('button', { name: '导出当前文本' }).click();
  await storage.getByText('对话文本已导出。').waitFor();
  assert.match(await readFile(exportPath, 'utf8'), /## 用户\n\nLarge stored conversation/);

  for (const title of ['Large stored conversation', 'Small stored conversation']) {
    await storage.getByRole('checkbox', { name: `选中会话：${title}` }).check();
  }
  const remove = storage.getByRole('button', { name: '删除选中会话 (2)' });
  await remove.click();
  const confirm = page.getByRole('dialog', { name: '删除选中的会话？' });
  assert.match(await confirm.locator('.confirm-body').innerText(), /已压缩内容可能只有摘要/);
  await confirm.getByRole('button', { name: '取消' }).click();
  assert.equal(await rows.count(), 2);
  await remove.click();
  await confirm.getByRole('button', { name: '删除会话' }).click();
  await storage.getByText('已删除 2 个会话。').waitFor();
  await page.waitForFunction(() => document.querySelectorAll('.storage-session-row').length === 0);
  await storage.getByText('没有符合条件的会话。').waitFor();
  const remaining = await page.evaluate(() => window.desktop.listTasks());
  assert.equal(remaining.tasks.some(task => [firstTask.id, secondTask.id].includes(task.id)), false);
  assert.equal(await readFile(output, 'utf8'), 'keep user files');
  assert.match(await readFile(exportPath, 'utf8'), /Large stored conversation/);
  await storage.getByRole('button', { name: '返回存储管理' }).click();
  await storage.getByRole('button', { name: '恢复默认' }).click();
  await storage.getByRole('button', { name: '恢复默认' }).waitFor({ state: 'detached' });
  assert.deepEqual(errors, []);
  console.log('Desktop storage management passed.');
} finally {
  if (app) await app.close();
  await rm(temporary, { recursive: true, force: true, maxRetries: 5 });
}
