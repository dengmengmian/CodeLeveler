// Real Electron, isolated workspace and no model requests.
import assert from 'node:assert/strict';
import { appendFile, chmod, mkdir, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { _electron as electron } from 'playwright';
import { botJourney } from './bot-ux-fixture.mjs';

await botJourney('editor', () => assert.fail('Bot settings must never trigger a model'), async fixture => {
  const { home, workspace, binary, record, screenshot, query, execute, close, launch, choose } = fixture;
  await close();
  const vault = path.join(home, 'mindspace/vault'), state = path.join(home, 'mindspace/state');
  const skill = path.join(workspace, '.leveler/skills/local-review');
  await mkdir(skill, { recursive: true });
  await writeFile(path.join(skill, 'SKILL.md'), '---\nname: local-review\ndescription: Editor test\n---\n\nReview changes.\n');
  const init = await execute(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'Local', '--json']);
  await mkdir(path.join(vault, 'One, Two'), { recursive: true });
  await writeFile(path.join(vault, 'One, Two/Review.md'), '# Review\n');
  await appendFile(path.join(home, 'config.toml'), `
[[mcp_servers]]
name="local-only"
command="unused"
enabled=false
[memory]
rollout="active"
[mindspace]
enabled=true
vault_path="mindspace/vault"
state_path="mindspace/state"
space_id="${JSON.parse(init.stdout).space_id}"
auto_capture=false
auto_dream=false
`);

  let page = await launch();
  await choose();
  const act = name => page.locator(`[data-bot-act="${name}"]`).first();
  const field = name => page.locator(`[data-bot-field="${name}"]`);
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem', { name: /^(?:新建 Bot|New Bot)$/ }).click();
  await act('choose-bot-folder').waitFor();
  assert.equal(await act('create-bot').isDisabled(), true);
  await act('choose-bot-folder').click();
  await field('newDescription').focus();
  await page.keyboard.press('Shift+Tab');
  assert.ok(await act('create-bot').evaluate(node => document.activeElement === node), 'Tab wraps in the create dialog');
  await page.keyboard.press('Tab');
  assert.ok(await field('newDescription').evaluate(node => document.activeElement === node));
  await field('newDescription').fill('帮我审查代码，重点关注测试遗漏和可能的回归。');
  const generated = await field('newName').inputValue();
  assert.ok(generated.includes('审查代码') && generated.length < 16, 'responsibility generates a concise name');
  assert.equal(await field('newSoul').count(), 0);
  await field('newName').fill('My review');
  await field('newDescription').fill('Review document changes');
  assert.equal(await field('newName').inputValue(), 'My review');
  record('Minimal create preserves manually edited name');
  await screenshot('create');
  // Deny the first bind of an empty project's database in the isolated HOME.
  // The Bot store is independent, and retry must reuse the committed identity.
  let committedId;
  if (process.platform !== 'win32' && process.getuid() !== 0) {
    const projects = path.join(home, 'state/projects');
    await mkdir(projects, { recursive: true });
    const previous = (await stat(projects)).mode & 0o777;
    try {
      await chmod(projects, 0o500);
      await act('create-bot').click();
      await page.getByRole('button', { name: '重新打开对话' }).waitFor();
      assert.ok((await page.locator('.bot-create .bot-error[role=alert]').innerText()).length);
      const result = await query({ type: 'list' });
      assert.equal(result.bots.length, 1);
      assert.equal(result.bots[0].sessions.length, 0);
      committedId = result.bots[0].id;
      await screenshot('open-failure');
      record('The first project attachment failed after committing a single Bot');
    } finally {
      await chmod(projects, previous);
    }
  }
  await act('create-bot').click();
  await page.locator('.bot-welcome').waitFor();
  const list = await query({ type: 'list' });
  assert.equal(list.bots.length, 1);
  const [bot] = list.bots;
  if (committedId) assert.equal(bot.id, committedId);
  await page.waitForFunction(() => document.activeElement?.id === 'message');
  await screenshot('welcome');
  const sessions = await page.evaluate(async () => (await window.desktop.listTasks()).tasks);
  assert.equal(sessions.length, 1);
  assert.equal(sessions[0].identity_kind, 'bot');
  assert.deepEqual(sessions.map(row => row.id), bot.sessions.map(item => item.session_id), 'Binding an empty project creates only the Bot home chat');
  await page.locator('#workspace-list .session-row').waitFor({ state: 'detached' });
  assert.equal(bot.config.workspace, workspace);
  assert.equal(bot.config.permission_mode, 'request_approval');
  assert.ok(bot.config.allowed_tools.includes('read') && bot.config.allowed_tools.includes('worker_create'));
  assert.ok(!bot.config.model);
  for (const key of ['allowed_skills', 'allowed_mcp', 'knowledge_read', 'knowledge_write']) assert.deepEqual(bot.config[key], []);
  assert.ok(bot.soul.includes('Review document changes'));
  record('Home chat opens with selected workspace, safe defaults and real responsibility');
  const shortcut = target => target.locator(`.bot-quick-row[data-entry-id="${bot.id}"] .bot-quick`);
  const openEditor = async (target = page) => {
    await shortcut(target).click({ button: 'right' });
    await target.getByRole('menuitem', { name: '编辑 Bot' }).click();
    await target.locator('.bot-editor [data-choice=tools]').waitFor();
  };
  await openEditor();
  await screenshot('settings');
  await page.getByRole('button', { name: 'EN', exact: true }).click();
  await page.getByLabel('Responsibility').waitFor();
  await fixture.resize(1024, 768);
  await screenshot('english');
  await fixture.resize(1440, 900);
  await page.getByRole('button', { name: '中文', exact: true }).click();
  await field('name').fill('Throwaway draft');
  await act('refresh').click();
  assert.equal(await field('name').inputValue(), 'Throwaway draft');
  await act('discard-settings').click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  await page.waitForFunction(() => document.querySelector('[data-bot-field=name]')?.value === 'My review');
  record('Refreshing preserves input. Explicit discard restores saved values');
  await field('name').fill('Release assistant');
  await field('description').fill('New description');
  await act('bot-model').click();
  await page.getByRole('menuitemradio', { name: /alternate/ }).click();
  await act('bot-permission').click();
  await page.getByRole('menuitemradio', { name: '完全访问' }).click();
  await act('save-config').click();
  await page.locator('dialog.confirm-modal .button.secondary').click();
  assert.equal((await query({ type: 'get', bot_ref: bot.id })).bot.config.permission_mode, 'request_approval');
  record('Declining the Full access confirmation leaves permissions unchanged');
  await act('bot-permission').click();
  await page.getByRole('menuitemradio', { name: '替我审批' }).click();
  const grant = async (key, value) => {
    const row = page.locator(`[data-choice="${key}"]`);
    await row.locator('summary').click();
    if (key === 'tools') await row.locator('input[type=search]').fill(value);
    await row.locator(`input[value="${value}"]`).check();
  };
  await grant('tools', 'web_fetch');
  await grant('skills', 'local-review');
  await grant('mcp', 'local-only');
  await grant('read', 'One, Two/');
  await grant('write', 'One, Two/');
  await field('soul').fill('Updated instructions');
  await screenshot('capabilities');
  await act('close-bots').click();
  await openEditor();
  assert.equal(await field('name').inputValue(), 'Release assistant');
  assert.equal(await field('soul').inputValue(), 'Updated instructions');
  record('Config, grants and SOUL survive navigation');
  await act('save-config').click();
  await page.locator('.toast[data-tone="success"]').filter({ hasText: '配置已保存' }).waitFor();
  const saved = (await query({ type: 'get', bot_ref: bot.id })).bot;
  assert.equal(saved.soul, bot.soul);
  assert.equal(saved.name, 'Release assistant');
  assert.equal(saved.description, 'New description');
  assert.equal(saved.config.permission_mode, 'assisted');
  assert.equal(saved.config.model.model, 'alternate');
  assert.ok(saved.config.allowed_tools.includes('web_fetch'));
  assert.deepEqual(saved.config.allowed_skills, ['local-review']);
  assert.deepEqual(saved.config.allowed_mcp, ['local-only']);
  assert.deepEqual(saved.config.knowledge_read, ['One, Two/']);
  assert.deepEqual(saved.config.knowledge_write, ['One, Two/']);
  record('Model, permission, tool, Skill, MCP and directory grants persisted without implicit SOUL rewrite');
  await act('save-soul').click();
  await page.locator('.toast[data-tone="success"]').filter({ hasText:'SOUL' }).waitFor();
  await field('name').fill('Local draft');
  const fresh = (await query({ type: 'get', bot_ref: bot.id })).bot;
  assert.equal(fresh.soul.trim(), 'Updated instructions');
  const second = await electron.launch({
    args: [fixture.root, '--user-data-dir=' + path.join(fixture.dir, 'second-profile')], env: fixture.env,
  });
  try {
    const other = await second.firstWindow();
    other.on('pageerror', error => fixture.evidence.errors.push(error.message));
    other.setDefaultTimeout(12000);
    await second.evaluate(({ dialog }, selected) => {
      dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [selected] });
    }, workspace);
    await other.getByRole('button', { name: '在 默认分区 添加项目' }).click();
    await other.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
    await other.locator('#workspace-list .session-row').waitFor({ state: 'detached' });
    await other.locator('#nav-bots').click();
    await other.locator('dialog .bot-quick').filter({ hasText: 'Release assistant' }).click();
    await other.locator('.bot-welcome').waitFor();
    await openEditor(other);
    await other.locator('[data-bot-field=name]').fill('Remote update');
    await other.locator('[data-bot-act=save-config]').click();
    await other.locator('.toast[data-tone="success"]').filter({ hasText: '配置已保存' }).waitFor();
  } finally {
    await second.evaluate(({ dialog }) => {
      const original = dialog.showMessageBox.bind(dialog);
      dialog.showMessageBox = (owner, options) => options?.message === '退出 CodeLeveler？'
        ? Promise.resolve({ response: 0 }) : original(owner, options);
    });
    await second.close();
  }
  await act('reload-settings').waitFor();
  assert.equal(await field('name').inputValue(), 'Local draft');
  await act('save-config').click();
  await page.locator('.toast[data-tone="error"]').waitFor();
  assert.equal(await field('name').inputValue(), 'Local draft');
  await screenshot('conflict');
  await act('reload-settings').click();
  await page.locator('dialog.confirm-modal .button.danger').click();
  await page.waitForFunction(() => document.querySelector('[data-bot-field=name]')?.value === 'Remote update');
  record('A second Electron window updates the same Bot. The first rejects stale save, protects input and requires explicit reload');
  await close();
  page = await launch();
  await openEditor();
  assert.equal(await field('name').inputValue(), 'Remote update');
  assert.equal((await field('soul').inputValue()).trim(), 'Updated instructions');
  assert.deepEqual((await query({ type: 'get', bot_ref: bot.id })).bot.config, saved.config);
  record('Restart restored saved instructions, configuration and grants');

  assert.equal(fixture.evidence.loopback, 0);
});
