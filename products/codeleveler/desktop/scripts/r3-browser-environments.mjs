// R3 real Electron/Runtime/DesktopBridge acceptance for browser environments:
// create/edit/default, headed open/close, headless open/close, data delete vs
// config remove, legacy enable, bilingual labels, keyboard/overflow, and
// sanitized screenshots. Uses an isolated LEVELER_HOME; no real user profile.
import { _electron as electron } from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readFile, rm, stat } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-r3-browser-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'output');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });

// Synthetic legacy project profile data (original path, never copied by UI).
const legacyProject = '-r3-legacy-demo';
const legacyDir = path.join(home, 'state', 'projects', legacyProject, 'browser', 'profile');
await mkdir(legacyDir, { recursive: true });
await writeFile(path.join(home, 'state', 'projects', legacyProject, '.repository-root'), '/work/r3-legacy-demo');
await writeFile(path.join(legacyDir, 'LegacyFixture'), 'legacy-bytes');

const server = createServer(async (request, response) => {
  for await (const _ of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'fixture', choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
  response.write(frame({ content: 'OK' }, null));
  response.write(frame({}, 'stop'));
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const configPath = path.join(home, 'config.toml');
const baseConfig = `default_model="fixture/m"
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:${server.address().port}"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
vision=true
reasoning=true
reasoning_style="openai_effort"
supported_efforts=["minimal","low","medium","high"]
reasoning_effort="medium"
`;
await writeFile(configPath, baseConfig, { mode: 0o600 });

const leveler = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const profilesPath = path.join(home, 'browser', 'profiles.toml');
const evidence = { scope: 'real Electron/Runtime/DesktopBridge browser environments R3; isolated test home; test-only SSE provider' };
let step = 'init';
const errors = [];
let app;
let page;

const processOutput = () => {
  try { return execFileSync('ps', ['-Ao', 'pid=,args='], { encoding: 'utf8' }); }
  catch { return ''; }
};
const browserProcessesFor = dir => processOutput().split('\n').filter(line => line.includes(dir) && !line.includes('--type='));

const launch = async () => {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: leveler, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '600', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(45000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } }, null, { timeout: 60000 });
};
const openBrowserSettings = async () => {
  if (!(await page.locator('#settings-dialog').getAttribute('open'))) {
    await page.keyboard.press(shortcut(','));
    await page.waitForSelector('#settings-dialog[open]');
  }
  await page.locator('#settings-nav-list button').filter({ hasText: /Agent 与技能|Agent & skills/ }).click();
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    return content && [...content.querySelectorAll('h3')].some(node => /Agent 浏览器|Agent browser/.test(node.textContent));
  }, null, { timeout: 30000 });
  await waitProfilesLoaded();
};
const waitProfilesLoaded = async () => {
  await page.waitForFunction(() => {
    const content = document.querySelector('#settings-content');
    if (!content) return false;
    if (content.innerText.includes('正在读取浏览器环境') || content.innerText.includes('Reading browser environments')) return false;
    return content.querySelector('#browser-profiles-section') && !content.innerText.includes('正在读取浏览器环境');
  }, null, { timeout: 45000 });
};
const profileRow = name => page.locator('.browser-profile-item').filter({ has: page.locator('.browser-discovery-name', { hasText: name }) }).first();
const profileState = async name => (await profileRow(name).locator('.browser-discovery-badges').innerText()).trim();
const waitRowState = async (name, pattern, timeout = 45000) => {
  await page.waitForFunction(({ name, pattern }) => {
    const row = [...document.querySelectorAll('.browser-profile-item')].find(item =>
      item.querySelector('.browser-discovery-name')?.textContent.includes(name));
    if (!row) return false;
    return new RegExp(pattern).test(row.querySelector('.browser-discovery-badges')?.textContent ?? '');
  }, { name, pattern }, { timeout });
};
const waitNoProfileName = async name => {
  await page.waitForFunction(name => ![...document.querySelectorAll('.browser-profile-item .browser-discovery-name')].some(node => node.textContent.includes(name)), name, { timeout: 45000 });
};
const waitProfileFeedback = async pattern => {
  await page.waitForFunction(pattern => [...document.querySelectorAll('#settings-content .search-save-note.ok')].some(note => note.textContent.includes(pattern)), pattern, { timeout: 30000 });
};
const waitProfilesFile = async (pattern, timeout = 20000) => {
  const deadline = Date.now() + timeout;
  for (;;) {
    const text = await readFile(profilesPath, 'utf8').catch(() => '');
    if (new RegExp(pattern).test(text)) return text;
    if (Date.now() >= deadline) throw new Error(`profiles.toml never matched ${pattern}: ${text}`);
    await page.waitForTimeout(100);
  }
};
const reopenSettings = async () => {
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
  await openBrowserSettings();
};
const chooseMenu = async ({ label, item }) => {
  await page.locator(`.browser-profile-editor .select-button[aria-label="${label}"]`).click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: item }).first().click();
};

try {
  step = 'launch';
  await launch();
  step = 'open-browser-settings';
  await openBrowserSettings();
  const content = page.locator('#settings-content');
  await page.waitForFunction(() => document.querySelector('#browser-profiles-section')?.innerText.includes('浏览器环境'), null, { timeout: 30000 });
  const section = page.locator('#browser-profiles-section');
  let sectionText = await section.innerText();
  assert.match(sectionText, /浏览器环境/);
  assert.match(sectionText, /临时隔离环境/);
  assert.match(sectionText, /还没有命名浏览器环境/);
  assert.match(sectionText, /不是右侧手动浏览器/);
  evidence.empty_and_default = 'default ephemeral visible; empty state rendered';

  step = 'create-personal';
  await section.locator('button', { hasText: '新建环境' }).click();
  const nameInput = page.locator('.browser-profile-editor input[aria-label="环境名称"]');
  await nameInput.fill('Personal');
  await chooseMenu({ label: '环境默认运行模式', item: '有界面运行' });
  await page.locator('.browser-profile-editor button', { hasText: '保存环境' }).click();
  await waitProfileFeedback('浏览器环境已保存');
  await waitRowState('Personal', '未打开');
  const personalRow = profileRow('Personal');
  const personalText = await personalRow.innerText();
  assert.match(personalText, /prof_[a-z0-9]{12}/);
  assert.match(personalText, /持久化/);
  assert.match(personalText, /有界面/);
  assert.match(personalText, /chrome/i);
  const personalId = personalText.match(/prof_[a-z0-9]{12}/)[0];
  assert.match(await readFile(profilesPath, 'utf8'), new RegExp(personalId));
  evidence.created = { id: personalId, mode: 'headed', kind: 'persistent' };

  step = 'set-default';
  await personalRow.locator('button', { hasText: '设为默认' }).click();
  await waitProfileFeedback('浏览器环境设置已保存');
  await page.waitForFunction(() => document.querySelector('#browser-profiles-section')?.innerText.includes('默认'), null, { timeout: 30000 });
  assert.match(await readFile(profilesPath, 'utf8'), new RegExp(`default_environment = "${personalId}"`));
  await reopenSettings();
  await waitRowState('Personal', '未打开');
  assert.match(await profileRow('Personal').innerText(), /默认/);
  evidence.default_persisted = personalId;

  step = 'edit-name-stable-id';
  await profileRow('Personal').locator('button', { hasText: '编辑' }).click();
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').fill('Personal QA');
  await page.locator('.browser-profile-editor button', { hasText: '保存环境' }).click();
  await waitProfileFeedback('浏览器环境已保存');
  await waitRowState('Personal QA', '未打开');
  const renamed = await profileRow('Personal QA').innerText();
  assert.ok(renamed.includes(personalId), `stable id must not change: ${renamed}`);
  await waitNoProfileName('Personal [');
  evidence.rename_keeps_id = true;

  step = 'open-headed-and-close';
  const personalProfileDir = path.join(home, 'browser', 'profiles', personalId, 'data');
  await profileRow('Personal QA').locator('button', { hasText: '打开浏览器' }).click();
  await waitRowState('Personal QA', '使用中');
  const rowDuringOpen = await profileRow('Personal QA').innerText();
  assert.match(rowDuringOpen, /使用中/);
  assert.match(rowDuringOpen, /desktop/);
  await page.waitForFunction(dir => {
    const rows = [...document.querySelectorAll('.browser-profile-item')];
    return rows.some(row => row.textContent.includes('Personal QA') && /使用中/.test(row.textContent));
  }, personalProfileDir, { timeout: 45000 });
  let headed = browserProcessesFor(personalProfileDir);
  assert.equal(headed.length, 1, `one real headed browser: ${JSON.stringify(headed)}`);
  assert.ok(!headed[0].includes('--headless=new'), `must be headed: ${headed[0]}`);
  await section.scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(output, 'r3-browser-environments-zh-open.png') });
  await profileRow('Personal QA').locator('button', { hasText: '关闭浏览器' }).click();
  await waitRowState('Personal QA', '未打开');
  await page.waitForFunction(dir => !document.querySelector('#browser-profiles-section')?.innerText.includes('使用中'), personalProfileDir, { timeout: 45000 });
  headed = browserProcessesFor(personalProfileDir);
  assert.equal(headed.length, 0, 'close button must reap the headed browser');
  assert.ok(existsSync(path.join(home, 'browser', 'profiles', personalId, 'owner.json')));
  evidence.headed_open_close = 'real headed window opened; closed gracefully; marker/data retained';

  step = 'temporary-mode-setting';
  await page.locator('.select-button[aria-label="临时环境运行模式"]').click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: '有界面运行' }).first().click();
  await waitProfilesFile('ephemeral_mode = "headed"');
  await page.locator('.select-button[aria-label="临时环境运行模式"]').click();
  await page.waitForSelector('.menu');
  await page.locator('.menu .menu-item').filter({ hasText: '无界面运行' }).first().click();
  await waitProfilesFile('ephemeral_mode = "headless"');
  evidence.temporary_mode_roundtrip = true;

  step = 'create-business-headless-data';
  await page.locator('#browser-profiles-section > .search-save-row button', { hasText: '新建环境' }).click();
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').fill('Business');
  await page.locator('.browser-profile-editor button', { hasText: '保存环境' }).click();
  await waitProfileFeedback('浏览器环境已保存');
  await waitRowState('Business', '未打开');
  const businessId = (await profileRow('Business').innerText()).match(/prof_[a-z0-9]{12}/)[0];
  const businessDir = path.join(home, 'browser', 'profiles', businessId, 'data');
  await profileRow('Business').locator('button', { hasText: '打开（无界面）' }).click();
  await waitRowState('Business', '使用中');
  const headless = browserProcessesFor(businessDir);
  assert.equal(headless.length, 1, `one real headless browser: ${JSON.stringify(headless)}`);
  assert.ok(headless[0].includes('--headless=new'), `must be headless: ${headless[0]}`);
  await profileRow('Business').locator('button', { hasText: '关闭浏览器' }).click();
  await waitRowState('Business', '未打开');
  await page.waitForFunction(() => {
    const row = [...document.querySelectorAll('.browser-profile-item')].find(item => item.textContent.includes('Business'));
    return row && row.textContent.includes('数据在磁盘');
  }, null, { timeout: 30000 });
  assert.ok(existsSync(businessDir), 'data directory remains after open/close');

  step = 'delete-data-cancel-and-confirm';
  await profileRow('Business').locator('button', { hasText: '删除数据…' }).click();
  await page.waitForSelector('.browser-profile-confirm');
  assert.match(await page.locator('.browser-profile-confirm').innerText(), /永久删除/);
  await page.waitForFunction(() => document.activeElement?.dataset?.action === 'cancel-confirm', null, { timeout: 5000 });
  await page.screenshot({ path: path.join(output, 'r3-browser-environments-delete-confirm.png') });
  await page.locator('.browser-profile-confirm button', { hasText: '取消' }).click();
  await page.waitForFunction(() => !document.querySelector('.browser-profile-confirm'));
  assert.ok(existsSync(businessDir), 'cancel must leave data untouched');
  await profileRow('Business').locator('button', { hasText: '删除数据…' }).click();
  await page.waitForSelector('.browser-profile-confirm');
  await page.locator('.browser-profile-confirm button', { hasText: '确认删除数据' }).click();
  await waitProfileFeedback('浏览器数据已删除');
  await page.waitForFunction(id => {
    const row = [...document.querySelectorAll('.browser-profile-item')].find(item => item.textContent.includes(id));
    return row && !row.textContent.includes('数据在磁盘');
  }, businessId, { timeout: 30000 });
  assert.ok(!existsSync(businessDir), 'confirmed delete removes browser data');
  assert.ok(existsSync(path.join(home, 'browser', 'profiles', businessId, 'owner.json')));
  assert.ok((await profileRow('Business').innerText()).includes(businessId), 'config stays after data delete');
  evidence.delete_data = 'second confirmation; data removed; config and marker retained';

  step = 'remove-config-preserves-data';
  // Create fresh data in the same environment, then remove only its config.
  await profileRow('Business').locator('button', { hasText: '打开（无界面）' }).click();
  await waitRowState('Business', '使用中');
  await profileRow('Business').locator('button', { hasText: '关闭浏览器' }).click();
  await waitRowState('Business', '未打开');
  await page.waitForFunction(() => {
    const row = [...document.querySelectorAll('.browser-profile-item')].find(item => item.textContent.includes('Business'));
    return row && row.textContent.includes('数据在磁盘');
  }, null, { timeout: 30000 });
  assert.ok(existsSync(businessDir));
  await profileRow('Business').locator('button', { hasText: '移除配置' }).click();
  await page.waitForSelector('.browser-profile-confirm');
  await page.locator('.browser-profile-confirm button', { hasText: '确认移除配置' }).click();
  await waitProfileFeedback('已移除浏览器环境');
  await waitNoProfileName('Business');
  const afterRemoveConfig = await readFile(profilesPath, 'utf8');
  assert.ok(!afterRemoveConfig.includes(businessId), 'config entry removed');
  assert.ok(afterRemoveConfig.includes(`default_environment = "${personalId}"`), 'unrelated default preserved');
  assert.ok(afterRemoveConfig.includes('Personal QA'));
  assert.ok(existsSync(businessDir), 'remove config must preserve browser data');
  evidence.remove_config = 'config removed; default reset; browser data kept';

  step = 'legacy-enable';
  const legacySectionText = await section.innerText();
  assert.match(legacySectionText, /旧版项目数据/);
  assert.match(legacySectionText, /r3-legacy-demo/);
  const legacyRow = page.locator('.browser-profile-item').filter({ has: page.locator('.browser-discovery-name', { hasText: 'r3-legacy-demo' }) }).first();
  await legacyRow.locator('button', { hasText: '启用为环境' }).click();
  await page.waitForSelector('.browser-profile-editor');
  assert.match(await page.locator('.browser-profile-editor').innerText(), /旧版目录保持原位/);
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').fill('Legacy Demo');
  await chooseMenu({ label: '环境默认运行模式', item: '无界面运行' });
  await page.locator('.browser-profile-editor button', { hasText: '启用为环境' }).click();
  await waitProfileFeedback('浏览器环境已保存');
  await waitRowState('Legacy Demo', '未打开');
  const legacyRowText = await profileRow('Legacy Demo').innerText();
  assert.match(legacyRowText, /旧版兼容/);
  assert.match(legacyRowText, /原位引用原始旧版目录/);
  assert.equal(await readFile(path.join(legacyDir, 'LegacyFixture'), 'utf8'), 'legacy-bytes');
  await profileRow('Legacy Demo').locator('button', { hasText: '移除配置' }).click();
  await page.locator('.browser-profile-confirm button', { hasText: '确认移除配置' }).click();
  await waitProfileFeedback('已移除浏览器环境');
  await waitNoProfileName('Legacy Demo');
  assert.ok(existsSync(path.join(legacyDir, 'LegacyFixture')), 'legacy data untouched after remove');
  evidence.legacy = 'detected in place; explicitly enabled by reference; original files untouched';

  step = 'long-name-overflow-keyboard';
  const longName = '这是一个很长的浏览器环境名称用于验证换行和溢出处理不会破坏设置页面布局'.repeat(2);
  await page.locator('#browser-profiles-section > .search-save-row button', { hasText: '新建环境' }).click();
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').fill(longName);
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').press('Escape');
  await page.waitForFunction(() => !document.querySelector('.browser-profile-editor'));
  await page.locator('#browser-profiles-section > .search-save-row button', { hasText: '新建环境' }).click();
  await page.locator('.browser-profile-editor input[aria-label="环境名称"]').fill(longName);
  await page.locator('.browser-profile-editor button', { hasText: '保存环境' }).click();
  await waitProfileFeedback('浏览器环境已保存');
  await waitRowState('这是一个很长', '未打开');
  await page.setViewportSize({ width: 640, height: 720 });
  await page.waitForFunction(() => !document.querySelector('#settings-dialog')?.hasAttribute('hidden'));
  const overflow = await page.evaluate(() => {
    const content = document.querySelector('#settings-content');
    const dialog = document.querySelector('#settings-dialog');
    return {
      doc: document.documentElement.scrollWidth - window.innerWidth,
      content: content ? content.scrollWidth - content.clientWidth : 0,
      dialog: dialog ? dialog.scrollWidth - dialog.clientWidth : 0,
    };
  });
  assert.ok(overflow.doc <= 1 && overflow.content <= 1 && overflow.dialog <= 1, `layout overflow: ${JSON.stringify(overflow)}`);
  evidence.overflow = overflow;
  await page.setViewportSize({ width: 1080, height: 820 });
  const refresh = page.locator('#browser-profiles-section .browser-profiles-title button');
  await refresh.focus();
  assert.match(await page.evaluate(() => document.activeElement?.textContent ?? ''), /刷新/);
  await refresh.press('Enter');
  await waitProfilesLoaded();
  await section.scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(output, 'r3-browser-environments-zh-full.png') });
  // Long-name row can be removed to keep the persisted evidence tidy.
  const longRow = page.locator('.browser-profile-item').filter({ has: page.locator('.browser-discovery-name', { hasText: '这是一个很长' }) }).first();
  await longRow.locator('button', { hasText: '移除配置' }).click();
  await page.locator('.browser-profile-confirm button', { hasText: '确认移除配置' }).click();
  await waitProfileFeedback('已移除浏览器环境');

  step = 'bilingual-en';
  await writeFile(configPath, `lang="en"\n${baseConfig}`, { mode: 0o600 });
  await page.locator('button[aria-label="重新扫描浏览器"]').click();
  await page.waitForFunction(() => document.querySelector('#settings-content')?.innerText.includes('Browser environments'), null, { timeout: 30000 });
  const enText = await section.innerText();
  assert.match(enText, /Default environment/);
  assert.match(enText, /Temporary launch mode/);
  assert.match(enText, /New environment/);
  await page.locator('.select-button[aria-label="Default browser environment"]').click();
  await page.waitForSelector('.menu');
  assert.match(await page.locator('.menu').innerText(), /Temporary isolated environment/);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu'));
  await section.scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(output, 'r3-browser-environments-en.png') });
  evidence.bilingual = 'zh + en environment management labels rendered';
  await writeFile(configPath, baseConfig, { mode: 0o600 });

  step = 'reopen-persist';
  await reopenSettings();
  await waitRowState('Personal QA', '未打开|Closed');
  assert.match(await profileRow('Personal QA').innerText(), /默认|Default/);
  assert.equal(browserProcessesFor(personalProfileDir).length, 0, 'no leftover browser process');
  assert.deepEqual(errors, []);
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r3-browser-environments-failure.png') }).catch(() => {});
  const debug = page && !page.isClosed() ? await page.evaluate(() => ({
    section: document.querySelector('#browser-profiles-section')?.innerText ?? '',
    note: document.querySelector('#browser-profiles-section .search-save-note')?.textContent ?? '',
  })).catch(() => ({})) : {};
  console.error(JSON.stringify({ ...evidence, passed: false, step, error: error.message, errors, debug }, null, 2));
  process.exitCode = 1;
} finally {
  try {
    await Promise.race([
      app?.evaluate(({ app }) => app.exit(0)),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
  } catch { /* the test owns the app */ }
  await new Promise(resolve => server.close(resolve));
  await rm(temporary, { recursive: true, force: true }).catch(() => {});
}