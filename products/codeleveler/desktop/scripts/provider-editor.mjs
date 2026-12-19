// Real Electron and Runtime with an isolated configuration and loopback provider.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, readFile, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT ?? path.join(root, '../../../test-output/desktop/provider-editor');
const temp = await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : os.tmpdir(), 'leveler-provider-editor-'));
const home = path.join(temp, 'home');
await mkdir(home);
await mkdir(output, { recursive: true });

const testKey = 'local-fixture-credential';
let failedDiscoveries = 0;
let successfulDiscoveries = 0;
const connectionChecks = [];
const server = createServer(async (request, response) => {
  response.setHeader('content-type', 'application/json');
  if (request.method === 'GET' && request.url === '/v1/models') {
    if (request.headers.authorization !== `Bearer ${testKey}`) {
      failedDiscoveries++;
      response.writeHead(401).end('{}');
      return;
    }
    successfulDiscoveries++;
    response.end(JSON.stringify({ object: 'list', data: [{ id: 'fixture-alpha' }, { id: 'fixture-beta' }] }));
    return;
  }
  if (request.method === 'POST' && request.url === '/v1/chat/completions') {
    const authorized = request.headers.authorization === `Bearer ${testKey}`;
    let requestBody = '';
    for await (const chunk of request) requestBody += chunk;
    const { model, stream = false } = JSON.parse(requestBody);
    connectionChecks.push({ authorized, model, stream });
    if (!authorized) {
      response.writeHead(401).end('{}');
      return;
    }
    if (!stream) {
      response.end(JSON.stringify({ id: 'fixture-probe', choices: [{ index: 0, message: { role: 'assistant', content: 'OK' }, finish_reason: 'stop' }] }));
      return;
    }
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    const frame = (delta, finish) => `data: ${JSON.stringify({ id: 'fixture-probe', object: 'chat.completion.chunk', created: 1, model, choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
    response.write(frame({ content: 'OK' }, null));
    response.write(frame({}, 'stop'));
    response.end('data: [DONE]\n\n');
    return;
  }
  request.resume();
  response.writeHead(404).end('{}');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;
const evidence = {};
const pageErrors = [];
let app;
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temp, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined,
      LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler') },
  });
  const page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => pageErrors.push(error.message));
  await app.evaluate(({ BrowserWindow, nativeTheme }) => {
    nativeTheme.themeSource = 'light';
    BrowserWindow.getAllWindows()[0].setContentSize(1120, 800);
  });
  await page.locator('#provider-setup').getByRole('button', { name: '配置 Provider' }).click();
  const dialog = page.locator('dialog.provider-editor');
  const preset = dialog.getByLabel('Provider 预设', { exact: true });
  const key = dialog.getByLabel('API Key', { exact: true });
  const model = dialog.getByLabel('模型 ID', { exact: true });
  const context = dialog.getByLabel('上下文窗口', { exact: true });
  const endpoint = dialog.getByLabel('Base URL', { exact: true });
  const protocol = dialog.getByLabel('接口协议', { exact: true });
  const providerId = dialog.getByLabel('Provider ID', { exact: true });
  const advanced = dialog.locator('details.provider-editor-advanced');
  const discovery = dialog.locator('.provider-discover-status');
  const discover = dialog.getByRole('button', { name: '获取模型' });

  if (await preset.inputValue() !== 'bigmodel') await preset.selectOption('bigmodel');
  assert.ok(await key.isVisible());
  assert.ok(await model.inputValue());
  for (const field of [providerId, protocol, endpoint, context]) assert.equal(await field.isVisible(), false);
  const compact = await dialog.locator('form').boundingBox();
  await dialog.screenshot({ path: path.join(output, '01-preset.png') });
  await advanced.locator('summary').click();
  for (const field of [providerId, protocol, endpoint, context]) assert.equal(await field.isVisible(), true);
  assert.equal(await providerId.inputValue(), 'bigmodel');
  assert.equal(await protocol.inputValue(), 'openai_chat');
  assert.ok((await endpoint.inputValue()).startsWith('https://'));
  assert.equal(await context.inputValue(), '');
  const expanded = await dialog.locator('form').boundingBox();
  assert.ok(expanded.height > compact.height);
  evidence.form_height = { compact: compact.height, expanded: expanded.height };
  await dialog.screenshot({ path: path.join(output, '02-advanced.png') });
  evidence.preset_defaults = true;

  await key.fill('preset-only-draft-key');
  await preset.selectOption('custom');
  assert.equal(await key.inputValue(), '');
  for (const field of [providerId, protocol, endpoint]) assert.equal(await field.isVisible(), true);
  await providerId.fill('local-fixture');
  await endpoint.fill(baseUrl);
  await model.fill('fixture-alpha');
  await key.fill('fixture-bad-key');
  await preset.selectOption('bigmodel');
  assert.equal(await key.inputValue(), '');
  await preset.selectOption('custom');
  assert.equal(await providerId.inputValue(), 'local-fixture');
  assert.equal(await endpoint.inputValue(), baseUrl);
  assert.equal(await model.inputValue(), 'fixture-alpha');
  await key.fill('fixture-bad-key');
  await discover.click();
  await discovery.filter({ hasText: 'HTTP 401' }).waitFor();
  assert.equal((await discovery.innerText()).match(/认证失败/g)?.length, 1);
  assert.equal(await model.inputValue(), 'fixture-alpha');
  assert.equal(failedDiscoveries, 1);
  await key.fill(testKey);
  await discover.click();
  await discovery.filter({ hasText: '已读取 2 个模型' }).waitFor();
  assert.equal(successfulDiscoveries, 1);
  assert.equal(await model.inputValue(), 'fixture-alpha');
  await dialog.getByRole('button', { name: '保存', exact: true }).click();
  await dialog.waitFor({ state: 'hidden' });
  evidence.custom_discovery_and_save = true;

  await page.locator('#account-menu').click();
  await page.getByRole('menuitem', { name: '设置' }).click();
  await page.locator('#settings-nav-list').getByRole('button', { name: '模型与 Provider' }).click();
  const card = page.locator('.provider-card').filter({ hasText: 'local-fixture' });
  const defaultCard = page.locator('.provider-default-card');
  await defaultCard.getByRole('heading', { name: '新会话默认模型' }).waitFor();
  assert.ok((await defaultCard.boundingBox()).y < (await card.boundingBox()).y);
  assert.match(await defaultCard.innerText(), /fixture-alpha/);
  const summary = card.locator('summary');
  assert.equal(await card.getByRole('button', { name: '添加模型', exact: true }).isVisible(), false);
  assert.equal(await card.locator('.provider-endpoint').isVisible(), false);
  assert.match(await summary.innerText(), /已保存密钥/);
  assert.doesNotMatch(await summary.innerText(), /连接正常/);
  await page.locator('#settings-dialog').screenshot({ path: path.join(output, '04-model-settings.png') });
  await summary.focus();
  await summary.press('Enter');
  assert.equal(await card.locator('.provider-endpoint').innerText(), `Base URL：${baseUrl}`);
  await summary.press('Space');
  assert.equal(await card.locator('.provider-endpoint').isVisible(), false);
  await summary.click();
  await card.getByRole('button', { name: '添加模型', exact: true }).click();
  await dialog.waitFor();
  assert.equal(await context.isVisible(), false);
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(520, 560));
  await page.waitForFunction(() => innerWidth === 520 && innerHeight === 560);
  const narrow = await dialog.evaluate(node => {
    const {left, right, bottom} = node.getBoundingClientRect();
    return {left, right, bottom, scrollWidth:node.scrollWidth, clientWidth:node.clientWidth};
  });
  evidence.narrow = narrow;
  assert.ok(narrow.left >= -1 && narrow.right <= 521 && narrow.bottom <= 561 &&
    narrow.scrollWidth <= narrow.clientWidth + 1, JSON.stringify(narrow));
  await dialog.screenshot({ path: path.join(output, '03-add-model.png') });
  await discover.click();
  await discovery.filter({ hasText: '已读取 2 个模型' }).waitFor();
  await dialog.getByLabel('模型列表', { exact: true }).selectOption('fixture-beta');
  assert.equal(await model.inputValue(), 'fixture-beta');
  await advanced.locator('summary').click();
  await context.fill('16');
  await advanced.locator('summary').click();
  await dialog.getByRole('button', { name: '添加', exact: true }).click();
  await dialog.locator('.provider-editor-error').filter({ hasText: '上下文窗口' }).waitFor();
  assert.equal(await context.isVisible(), true);
  await context.fill('65536');
  await dialog.getByRole('button', { name: '添加', exact: true }).click();
  await dialog.waitFor({ state: 'hidden' });
  await card.locator('.provider-model-row').filter({ hasText: 'fixture-beta' }).waitFor();
  assert.match(await card.locator('.provider-model-row').filter({ hasText: 'fixture-beta' }).innerText(), /64K/);
  assert.equal(await card.locator('.provider-model-row').filter({ hasText: 'fixture-alpha' }).count(), 1);
  evidence.existing_provider_add_model = true;

  await defaultCard.getByRole('button', { name: '更换', exact: true }).click();
  const options = page.getByRole('menu');
  assert.equal(await options.getByRole('menuitemradio', { name: /fixture-alpha/ }).getAttribute('aria-checked'), 'true');
  await options.getByRole('menuitemradio', { name: /fixture-beta/ }).click();
  await defaultCard.getByText('fixture-beta', { exact: true }).waitFor();
  assert.equal(await summary.evaluate(node => node.parentElement.open), true);
  const previousSummary = await summary.elementHandle();
  await page.getByRole('button', { name: '刷新', exact: true }).click();
  await page.waitForFunction(node => !node.isConnected, previousSummary);
  await card.getByRole('button', { name: '测试连接', exact: true }).click();
  const tested = card.locator('.provider-test').filter({ hasNotText: '正在测试连接' });
  await tested.waitFor();
  assert.match(await tested.innerText(), /连接正常/);
  await summary.getByText('连接正常', { exact: true }).waitFor();
  assert.deepEqual(connectionChecks, [
    { authorized: true, model: 'fixture-beta', stream: false },
    { authorized: true, model: 'fixture-beta', stream: true },
  ]);
  evidence.default_model_and_provider_disclosure = true;

  await card.getByRole('button', { name: '编辑', exact: true }).click();
  await dialog.waitFor();
  assert.equal(await key.inputValue(), '');
  await dialog.getByRole('button', { name: '保存', exact: true }).click();
  await dialog.waitFor({ state: 'hidden' });
  assert.match(await card.locator('.provider-credential').innerText(), /已保存密钥/);
  assert.equal(await card.locator('.provider-model-row').count(), 2);
  evidence.edit_retains_credentials_and_models = true;

  await page.locator('#settings-nav-list').getByRole('button', { name: '通用设置' }).click();
  const configPath = path.join(home, 'config.toml');
  const config = await readFile(configPath, 'utf8');
  assert.match(config, /^default_model = "local-fixture\/fixture-beta"/m);
  await writeFile(configPath, config.replace(/^default_model = "local-fixture\/fixture-beta"/m, 'default_model = "local-fixture/fixture-alpha"'));
  const modelsTab = page.locator('#settings-nav-list').getByRole('button', { name: '模型与 Provider' });
  await modelsTab.click();
  await defaultCard.getByText('fixture-alpha', { exact: true }).waitFor();
  assert.equal(await modelsTab.evaluate(node => node === document.activeElement), true);
  evidence.models_nav_refreshes_external_config = true;
  assert.deepEqual(pageErrors, []);
  evidence.passed = true;
} catch (error) {
  evidence.error = error.message;
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  server.closeAllConnections();
  await new Promise(resolve => server.close(resolve));
  await writeFile(path.join(output, 'evidence.json'), JSON.stringify({ ...evidence, pageErrors }, null, 2) + '\n');
}
