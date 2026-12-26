// Real Desktop and Runtime. No existing profile, user vault or provider is used.
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { fixtureCli } from './mindspace-graph-ux-v2-1-fixtures.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = path.resolve(process.env.LEVELER_BINARY || path.join(root, '../../../target/debug/leveler'));
const temp = await realpath(await mkdtemp(path.join(os.tmpdir(), 'ms-question-')));
const profile = path.join(temp, 'profile');
const home = path.join(temp, '.leveler');
const vault = path.join(home, 'vault');
const state = path.join(home, 'state');
const env = {
  PATH: process.env.PATH, HOME: temp, USERPROFILE: temp, TMPDIR: temp, XDG_CACHE_HOME: path.join(temp, 'cache'),
  LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '6',
};
const cli = (...args) => fixtureCli(binary, { env }, ['mindspace', ...args, '--vault', vault, '--state', state, '--json']);
const query = 'handoffprobe';
const noteCount = 33;
const assetCount = 32;
const errors = [];
let app;

async function prepare() {
  await mkdir(home);
  await mkdir(profile);
  const { space_id: spaceId } = JSON.parse(cli('init', '--name', '问答验证'));
  assert.ok(spaceId);
  const dir = path.join(vault, '00-Inbox');
  await mkdir(dir, { recursive: true });
  for (let i = 0; i < noteCount; i++) {
    const content = '# 测试记录 ' + i + '\n\n' + '前文段落。\n\n'.repeat(72) + '目标段落 ' + query + ' 第 ' + i + ' 篇。\n';
    await writeFile(path.join(dir, 'record-' + i + '.md'), content);
  }
  await writeFile(path.join(dir, 'long.md'), '# 长篇记录\n\nexcerptfirst ' + '填充内容。'.repeat(3200) + ' excerptlast');
  cli('reconcile');
  for (let i = 0; i < assetCount; i++) {
    const file = path.join(temp, 'asset-' + i + '.txt');
    await writeFile(file, query + ' attachment ' + i);
    cli('assets', 'import', file);
  }
  await writeFile(path.join(home, 'config.toml'), [
    'lang = "zh"', '[mindspace]', 'enabled = true', 'vault_path = ' + JSON.stringify(vault),
    'state_path = ' + JSON.stringify(state), 'space_id = ' + JSON.stringify(spaceId),
    'auto_capture = false', 'auto_dream = false', '',
  ].join('\n'), { mode: 0o600 });
  return spaceId;
}

async function more(page, kind, attr, total) {
  const selector = '.ms-search-row[' + attr + ']';
  const button = page.locator('.ms-search-more[data-kind="' + kind + '"]');
  await button.waitFor();
  assert.equal(await page.locator(selector).count(), 30);
  await button.click();
  await page.waitForFunction(({ selector, total }) => document.querySelectorAll(selector).length === total, { selector, total });
  assert.equal(await button.count(), 0);
  const ids = await page.locator(selector).evaluateAll((rows, attr) => rows.map(row => row.getAttribute(attr)), attr);
  assert.equal(new Set(ids).size, total);
}

async function ask(page, label) {
  await page.locator('.ms-ask-ai-btn').click();
  await page.getByRole('menuitem', { name: label }).click();
}

try {
  const spaceId = await prepare();
  app = await electron.launch(desktopLaunchOptions({ root, profile, env }));
  app.on('window', win => win.on('pageerror', error => errors.push(error.message)));
  const chat = await app.firstWindow();
  await chat.locator('#message').fill('保留我的草稿');
  const [page] = await Promise.all([app.waitForEvent('window'), chat.locator('#nav-knowledge').click()]);
  const win = await app.browserWindow(page);
  await win.evaluate(w => w.setSize(1280, 800));
  await page.locator('.ms-tree-row.ms-dir-row').first().waitFor();
  await page.locator('.ms-explorer-search').fill(query);
  await more(page, 'notes', 'data-node-id', noteCount);
  await more(page, 'assets', 'data-asset-id', assetCount);
  console.log('PASS independent search pages, 33 notes and 32 assets');
  const note = page.locator('.ms-search-row[data-node-id]').last();
  await note.scrollIntoViewIfNeeded();
  const id = await note.getAttribute('data-node-id');
  const scroll = page.locator('.ms-explorer-scroll');
  const before = await scroll.evaluate(element => element.scrollTop);
  assert.ok(before > 0);
  await note.click();
  await page.waitForFunction(word => {
    const range = CSS.highlights.get('ms-find-current')?.values().next().value;
    if (!range || range.toString() !== word) return false;
    const bounds = range.getBoundingClientRect();
    return bounds.top >= 0 && bounds.bottom <= innerHeight;
  }, query);
  assert.equal(await page.locator('.ms-note-view').getAttribute('data-node-id'), id);
  assert.ok(Math.abs(await scroll.evaluate(element => element.scrollTop) - before) <= 2);
  assert.equal(await page.locator('.ms-search-row[data-node-id]').count(), noteCount);
  console.log('PASS opening a later result reveals the match and retains the search position');
  await ask(page, '让 AI 总结这篇笔记');
  await chat.waitForFunction(word => document.querySelector('#message').value.includes(word), query);
  const draft = await chat.locator('#message').inputValue();
  assert.ok(draft.startsWith('保留我的草稿\n\n'));
  for (const text of ['总结', '问答验证', spaceId, id, '00-Inbox/record-', '版本', '目标段落']) assert.ok(draft.includes(text), text);
  assert.ok(!draft.includes('mkp_node:'));
  assert.equal(await chat.locator('.message.user').count(), 0);
  console.log('PASS editable AI request with source, revision and content preserves composer draft');
  const original = await app.browserWindow(chat);
  await Promise.all([chat.waitForEvent('close'), original.evaluate(w => w.close())]);
  const [reopened] = await Promise.all([app.waitForEvent('window'), ask(page, '提炼关键要点与待办')]);
  await reopened.waitForFunction(() => document.querySelector('#message')?.value.includes('可执行待办'));
  assert.ok((await reopened.locator('#message').inputValue()).includes(id));
  assert.equal(await reopened.locator('.message.user').count(), 0);
  console.log('PASS reopened chat receives the note after startup without automatic submission');
  await reopened.locator('#message').fill('/remember ');
  await ask(page, '分析与空间内其他笔记的关联');
  await reopened.getByText('请先处理主窗口中的命令草稿。', { exact: true }).waitFor({ state: 'attached' });
  assert.equal(await reopened.locator('#message').inputValue(), '/remember ');
  await reopened.locator('#message').fill('');
  console.log('PASS no quotation is ever appended to a command draft');

  await page.locator('.ms-explorer-search').fill('excerptfirst');
  await page.locator('.ms-search-row[data-node-id]').filter({ hasText: '长篇记录' }).click();
  await page.locator('.ms-note-view .ms-doc-title').filter({ hasText: '长篇记录' }).waitFor();
  await ask(page, '带引用去主窗口自由提问');
  await reopened.waitForFunction(() => document.querySelector('#message')?.value.includes('excerptfirst'));
  const excerpt = await reopened.locator('#message').inputValue();
  assert.match(excerpt, /正文节选/);
  assert.doesNotMatch(excerpt, /excerptlast/);
  assert.deepEqual(errors, []);
  console.log('PASS large note shows a bounded, explicitly labelled excerpt');
} finally {
  if (app) await app.close();
  await rm(temp, { recursive: true, force: true });
}
