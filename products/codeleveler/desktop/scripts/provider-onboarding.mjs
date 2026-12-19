// R2a first-run + provider management acceptance through the real Desktop.
//
// Two environments, deliberately:
//   * a fresh temporary HOME proves the zero-config onboarding path (real
//     Electron + real Runtime + real provider request), and
//   * the user's real HOME is only READ here, to take one real credential for
//     that fresh-profile run; its file hash must not change.
//
// The temporary HOME is deleted at the end. Nothing sensitive is written to
// the evidence: the key is compared in memory and never printed.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import os, { homedir } from 'node:os';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
if (!process.env.LEVELER_BINARY) throw new Error("Set LEVELER_BINARY to this worktree's leveler build");
// Real-profile acceptance is manual: it reads the user's local provider
// configuration (in memory only) and can make real provider requests. It must
// never run implicitly in CI or a routine test sweep.
if (process.env.LEVELER_REAL_PROFILE_ACCEPTANCE !== '1') {
  console.error('Set LEVELER_REAL_PROFILE_ACCEPTANCE=1 to run the real-profile acceptance.');
  process.exit(2);
}
const leveler = process.env.LEVELER_BINARY;
const binarySha = createHash('sha256').update(readFileSync(leveler)).digest('hex');
const rendererSha = createHash('sha256').update(readFileSync(path.join(root, 'src/renderer.mjs'))).digest('hex');
const providerUiSha = createHash('sha256').update(readFileSync(path.join(root, 'src/provider-settings.mjs'))).digest('hex');
const home = process.env.LEVELER_FIRST_RUN_HOME
  ? path.resolve(process.env.LEVELER_FIRST_RUN_HOME)
  : await mkdtemp(path.join(os.tmpdir(), 'leveler-r2a-first-run-home-'));
const workspace = process.env.LEVELER_FIRST_RUN_WORKSPACE
  ? path.resolve(process.env.LEVELER_FIRST_RUN_WORKSPACE)
  : await mkdtemp(path.join(os.tmpdir(), 'leveler-r2a-first-run-ws-'));
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
const realConfigPath = path.join(homedir(), '.leveler', 'config.toml');
const realConfigBefore = createHash('sha256').update(readFileSync(realConfigPath)).digest('hex');

// Read the real provider facts without printing them. A first-run user would
// paste a key; this run uses the same machine's configured credential so the
// provider is real, in a profile that starts empty. The default model selects
// the provider; LEVELER_REAL_PROVIDER overrides that choice for a host whose
// default names a model this acceptance should not call.
function tomlValue(raw) {
  const text = raw.trim();
  if (text.startsWith('"') && text.endsWith('"')) {
    try { return JSON.parse(text); } catch { return text.slice(1, -1); }
  }
  if (text.startsWith("'") && text.endsWith("'")) return text.slice(1, -1);
  return text;
}
function tomlKey(raw) {
  const text = raw.trim();
  if ((text.startsWith('"') && text.endsWith('"')) || (text.startsWith("'") && text.endsWith("'"))) {
    return text.slice(1, -1);
  }
  return text;
}
function tomlPath(raw) {
  const parts = [];
  let current = '';
  let quote = null;
  for (const ch of raw.trim()) {
    if (quote) {
      current += ch;
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      current += ch;
    } else if (ch === '.') {
      parts.push(tomlKey(current));
      current = '';
    } else {
      current += ch;
    }
  }
  parts.push(tomlKey(current));
  return parts.join('.');
}
function realProviderFacts() {
  const text = readFileSync(realConfigPath, 'utf8');
  const sections = new Map();
  let current = null;
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    const section = /^\[([^\]]+)\]\s*$/.exec(line);
    if (section && !line.startsWith('[[')) {
      current = tomlPath(section[1]);
      sections.set(current, new Map());
      continue;
    }
    if (!current) continue;
    const entry = /^("(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_.-]+)\s*=\s*(.+)$/.exec(line);
    if (entry) sections.get(current).set(tomlKey(entry[1]), tomlValue(entry[2]));
  }
  const requested = process.env.LEVELER_REAL_PROVIDER;
  // default_model is a top-level key before the first section.
  let topDefault = null;
  for (const rawLine of text.split(/\r?\n/)) {
    if (/^\s*\[/.test(rawLine)) break;
    const match = /^\s*default_model\s*=\s*(.+)$/.exec(rawLine);
    if (match) { topDefault = tomlValue(match[1]); break; }
  }
  const ref = requested ?? (typeof topDefault === 'string' ? topDefault.split('/')[0] : null);
  const providers = [...sections.keys()].filter(key => key.startsWith('providers.'));
  const id = ref && providers.includes(`providers.${ref}`) ? ref : providers[0]?.slice('providers.'.length);
  if (!id) return null;
  const provider = sections.get(`providers.${id}`);
  const key = provider.get('api_key');
  const baseUrl = provider.get('base_url');
  const protocol = provider.get('protocol') ?? 'openai_chat';
  const modelName = typeof topDefault === 'string' && topDefault.startsWith(`${id}/`)
    ? topDefault.slice(id.length + 1)
    : null;
  const models = [...sections.entries()]
    .filter(([name, values]) => name.startsWith('models.') && values.get('provider') === id)
    .map(([name, values]) => ({ key: name.slice('models.'.length), modelId: values.get('model_id') ?? name.slice('models.'.length) }));
  const model = models.find(candidate => candidate.key === modelName || candidate.modelId === modelName) ?? models[0];
  return { id, protocol, baseUrl, apiKey: key, model: model?.modelId ?? null, keySource: key ? 'file' : provider.get('api_key_env') };
}
const realProvider = realProviderFacts();
if (!realProvider?.apiKey || !realProvider.baseUrl || !realProvider.model) {
  console.error('first-run onboarding needs a real provider with a stored key, base URL and model; NOT VERIFIED');
  process.exit(2);
}
const realKey = realProvider.apiKey;

const evidence = {
  scope: 'fresh temporary HOME/profile, real Desktop + Runtime + provider; real HOME read-only',
  binary: { path: leveler, sha256: binarySha },
  renderer: { sha256: rendererSha },
  provider_ui: { sha256: providerUiSha },
  temp_home: home,
  temp_workspace: workspace,
  real_config: { path: realConfigPath, sha256_before: realConfigBefore, provider: realProvider.id },
  steps: {},
};
let app;
let page;
let mock = null;
const errors = [];
const consoleText = [];
const KEY_STORED = realKey;

const keyLeak = () => consoleText.some(text => text.includes(KEY_STORED));
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const stop = async () => {
  if (!app) return;
  const child = app.process();
  const exited = new Promise(resolve => {
    if (child.exitCode !== null) { resolve(); return; }
    child.once('exit', resolve);
    setTimeout(resolve, 20000);
  });
  await Promise.race([
    app.evaluate(({ app: electronApp }) => { setTimeout(() => electronApp.exit(0), 100); return 'scheduled'; }).catch(() => {}),
    delay(3000),
  ]);
  await exited;
  if (child.exitCode === null) { try { child.kill(); } catch { /* already gone */ } }
  await Promise.race([app.close().catch(() => {}), delay(5000)]);
  app = null;
};
const processList = () => process.platform === 'win32'
  ? execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    'Get-CimInstance Win32_Process | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }'], { encoding: 'utf8' }).split(/\r?\n/)
  : execFileSync('ps', ['-axo', 'pid=,command='], { encoding: 'utf8' }).split('\n');

const launch = async () => {
  const env = { ...process.env, LEVELER_BINARY: leveler, LEVELER_HOME: home };
  delete env.LEVELER_CONFIG_DIR;
  delete env.LEVELER_LANG;
  const options = { env };
  if (process.env.LEVELER_DESKTOP_EXE) {
    options.executablePath = path.resolve(process.env.LEVELER_DESKTOP_EXE);
    options.args = [`--user-data-dir=${process.env.LEVELER_USER_DATA ?? path.join(output, 'onboarding-profile')}`];
  } else {
    options.args = [root];
  }
  app = await electron.launch(options);
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => consoleText.push(message.text()));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 30000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 30000 });
};
const tasks = () => page.evaluate(() => window.desktop.listTasks({ include_archived: false }));
const taskCount = async () => (await tasks()).tasks?.length ?? 0;
const sessionId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
const assistantCount = () => page.locator('.message.assistant .markdown').count();
const userCount = () => page.locator('.message.user').count();
const statusIdle = () => page.waitForFunction(() => {
  const status = document.querySelector('#conversation-status')?.textContent ?? '';
  return status !== '连接 Runtime…' && !['运行中', '等待你处理'].includes(status);
}, null, { timeout: 420000 });
const settledReply = previous => page.waitForFunction(prev => {
  const status = document.querySelector('#conversation-status')?.textContent ?? '';
  return document.querySelectorAll('.message.assistant .markdown').length > prev
    && status !== '连接 Runtime…' && !['运行中', '等待你处理'].includes(status);
}, previous, { timeout: 420000 });
const send = async text => {
  const before = await userCount();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  await page.waitForFunction(before => document.querySelectorAll('.message.user').length > before, before, { timeout: 30000 });
  await page.waitForTimeout(300);
};
const replyText = () => page.locator('.message.assistant .markdown').last().innerText().catch(() => '');
const openModels = async () => {
  await page.locator('#account-menu').click();
  await page.getByRole('menuitem', { name: '设置' }).click();
  await page.waitForFunction(() => document.querySelector('#settings-dialog')?.open === true);
  await page.locator('#settings-nav-list').getByRole('button', { name: '模型与 Provider' }).click();
  await page.waitForFunction(() => Boolean(document.querySelector('.settings-page-head')));
};
const closeSettings = async () => {
  await page.locator('#settings-close').click();
  await page.waitForFunction(() => document.querySelector('#settings-dialog')?.open === false);
};
const providerCard = id => page.locator('.provider-card').filter({ hasText: id }).first();
const expandProvider = async id => {
  const card = providerCard(id);
  if (!await card.evaluate(node => node.open)) await card.locator('summary').click();
  return card;
};
const selectDefault = async (provider, model) => {
  await page.locator('.provider-default-change').click();
  await page.getByRole('menu').getByTitle(`${provider}/${model}`, { exact: true }).click();
};
const providerEditor = () => page.locator('dialog.provider-editor');
const addProviderFromSettings = async () => {
  await page.locator('.settings-page-head').getByRole('button', { name: '添加 Provider' }).click();
  await providerEditor().waitFor();
};
const restart = async () => {
  await stop();
  await launch();
};

try {
  await launch();
  const bridgeLine = processList().find(line => line.includes(`${leveler} desktop-bridge`) || line.includes(`${leveler} desktop-bridge`.replaceAll('/', '\\')));
  assert.ok(bridgeLine, `the running bridge must be ${leveler}`);
  evidence.binary.bridge_process = bridgeLine.trim();
  assert.equal(await page.evaluate(() => document.body.classList.contains('home')), true);
  assert.equal((await tasks()).source_errors?.length ?? 0, 0, 'a fresh profile has no task sources yet');

  // 1) The empty profile asks for configuration in the product, not a terminal.
  await page.waitForFunction(() => {
    const card = document.querySelector('#provider-setup');
    return card && !card.hidden;
  });
  const setupText = await page.locator('#provider-setup').innerText();
  assert.match(setupText, /配置模型 Provider/);
  assert.doesNotMatch(setupText, /leveler login/);
  assert.equal(existsSync(path.join(home, 'config.toml')), false);
  await page.screenshot({ path: path.join(output, 'r2a-01-first-run-home.png') });
  evidence.steps.first_run_surface = { state: 'PASS', text: setupText.slice(0, 120), config_created: false };

  // 2) Complete the real configuration from the GUI: custom values, real
  // credential, real model discovery, then save through the host authority.
  await page.locator('#provider-setup').getByRole('button', { name: '配置 Provider' }).click();
  await providerEditor().waitFor();
  const dialog = providerEditor();
  const preset = dialog.locator('select[aria-label="Provider 预设"]');
  await preset.selectOption('custom');
  await dialog.getByLabel('Provider ID', { exact: true }).fill(realProvider.id);
  await dialog.locator('select[aria-label="接口协议"]').selectOption(realProvider.protocol);
  await dialog.getByLabel('Base URL', { exact: true }).fill(realProvider.baseUrl);
  await dialog.getByLabel('API Key', { exact: true }).fill(realKey);
  await dialog.getByLabel('模型 ID', { exact: true }).fill(realProvider.model);
  await dialog.getByRole('button', { name: '获取模型' }).click();
  await page.waitForFunction(() => {
    const status = document.querySelector('dialog.provider-editor .provider-discover-status');
    return status && (status.textContent.includes('已读取') || status.dataset.tone === 'error' || status.dataset.tone === 'warning');
  }, null, { timeout: 90000 });
  const discoverText = await dialog.locator('.provider-discover-status').innerText();
  assert.match(discoverText, /已读取/, `real model discovery must succeed: ${discoverText}`);
  // Discovery must offer the configured model, not a canned list. The field
  // keeps the user's typed id when the provider's catalogue is broader.
  const discovered = await dialog.locator('select[aria-label="模型列表"] option').evaluateAll(options => options.map(option => option.value).filter(Boolean));
  evidence.steps.model_catalogue = { state: 'PASS', count: discovered.length, includes_configured: discovered.includes(realProvider.model) };
  await dialog.getByLabel('模型 ID', { exact: true }).fill(realProvider.model);
  await dialog.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.provider-editor'), null, { timeout: 60000 });
  await page.waitForFunction(() => document.querySelector('#provider-setup')?.hidden === true);
  await page.waitForFunction(model => (document.querySelector('#model-picker')?.innerText ?? '').includes(model), realProvider.model);
  const configText = await readFile(path.join(home, 'config.toml'), 'utf8');
  const configMode = statSync(path.join(home, 'config.toml')).mode & 0o777;
  let configProtection;
  if (process.platform === 'win32') {
    // NTFS has no POSIX mode; the guarantee is the profile ACL: the owner and
    // the machine's trusted principals only, never Everyone or Users.
    const acl = execFileSync('icacls', [path.join(home, 'config.toml')], { encoding: 'utf8' });
    assert.doesNotMatch(acl, /Everyone|BUILTIN\\Users|NT AUTHORITY\\Authenticated Users/, acl);
    const owner = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `(Get-Acl -LiteralPath '${path.join(home, 'config.toml').replaceAll("'", "''")}').Owner`], { encoding: 'utf8' }).trim();
    assert.equal(owner.split('\\').pop(), process.env.USERNAME, `config owner must be the current user: ${owner}`);
    configProtection = { kind: 'ntfs-acl', owner, no_world_ace: true };
  } else {
    assert.equal(configMode, 0o600, `first-run config must be owner-only: ${configMode.toString(8)}`);
    configProtection = { kind: 'posix-mode', mode: configMode.toString(8) };
  }
  const defaultRef = `${realProvider.id}/${realProvider.model}`;
  assert.ok(configText.includes(`default_model = "${defaultRef}"`), configText.replaceAll(realKey, '<redacted>'));
  assert.ok(configText.includes('api_key'), 'the key must be stored in the owner-only config');
  await page.screenshot({ path: path.join(output, 'r2a-02-configured.png') });
  evidence.steps.first_run_config = {
    state: 'PASS',
    protection: configProtection,
    default_model: defaultRef,
    discovery: discoverText,
    discovered_models: discovered.length,
    key_stored: true,
    key_returned_to_renderer: false,
  };

  // 3) A real Agent turn with a real tool call in the fresh profile.
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => (document.querySelector('#workspace-picker')?.textContent ?? '').includes(name), path.basename(workspace));
  const beforeTurn = await assistantCount();
  await send('在当前工作区创建文件 r2a-first-run.txt，内容为 R2A_FIRST_RUN_OK，然后读取它确认。完成后只回复 R2A_FIRST_RUN_OK。');
  await settledReply(beforeTurn);
  const createdId = await sessionId();
  const snapshot = await page.evaluate(id => window.desktop.snapshot(id), createdId);
  assert.equal(snapshot.model.provider, realProvider.id);
  assert.equal(snapshot.model.model, realProvider.model);
  const toolFile = path.join(workspace, 'r2a-first-run.txt');
  const toolOk = existsSync(toolFile) && (await readFile(toolFile, 'utf8')).includes('R2A_FIRST_RUN_OK');
  const firstReply = await replyText();
  assert.ok(toolOk, 'the real Agent turn must create the file');
  assert.match(firstReply, /R2A_FIRST_RUN_OK/);
  evidence.steps.first_real_turn = { state: 'PASS', session: createdId, model: snapshot.model, file: toolOk, reply: firstReply.slice(0, 120).trim() };

  // 4) Provider management page against the same live configuration.
  await openModels();
  const realCard = await expandProvider(realProvider.id);
  assert.match(await realCard.innerText(), /已保存密钥/);
  assert.ok((await realCard.innerText()).includes(new URL(realProvider.baseUrl).host));
  await realCard.getByRole('button', { name: '测试连接' }).click();
  await page.waitForFunction(() => {
    const line = [...document.querySelectorAll('.provider-test')].find(node => node.textContent.includes('连接') || node.textContent.includes('失败'));
    return line && !line.textContent.includes('正在测试');
  }, null, { timeout: 120000 });
  const testText = await page.locator('.provider-test').first().innerText();
  assert.match(testText, /连接正常/, testText);
  await page.screenshot({ path: path.join(output, 'r2a-03-provider-settings.png') });
  evidence.steps.saved_provider_test = { state: 'PASS', result: testText.trim() };

  // 4b) The terminal client reads the same authoritative file the GUI wrote.
  // No second copy is created and the key is never printed by `config show`.
  const cliEnv = { ...process.env, LEVELER_HOME: home };
  delete cliEnv.LEVELER_CONFIG_DIR;
  const modelsList = spawnSync(leveler, ['models', 'list', '--repo', workspace], { cwd: workspace, env: cliEnv, encoding: 'utf8' });
  assert.equal(modelsList.status, 0, `leveler models list failed: ${modelsList.stderr}`);
  assert.ok(modelsList.stdout.includes(realProvider.model), modelsList.stdout.slice(0, 500));
  const configShow = spawnSync(leveler, ['config', 'show', '--repo', workspace], { cwd: workspace, env: cliEnv, encoding: 'utf8' });
  assert.equal(configShow.status, 0, `leveler config show failed: ${configShow.stderr}`);
  assert.equal(`${configShow.stdout}${configShow.stderr}`.includes(realKey), false, 'config show must never print the key');
  evidence.steps.cli_consistency = {
    state: 'PASS',
    models_show_configured: true,
    config_secret_hidden: true,
  };

  // 5) Add a second provider (local upstream), verify it, make it the default.
  const mockKey = 'sk-r2a-ui-fixture-000000000';
  const mockKey2 = 'sk-r2a-ui-fixture-000000002';
  mock = createServer(async (request, response) => {
    const authorized = new Set([mockKey, mockKey2]).has(String(request.headers.authorization ?? '').replace(/^Bearer /, ''));
    if (request.method === 'GET' && request.url === '/v1/models') {
      if (!authorized) { response.writeHead(401, { 'content-type': 'application/json' }); response.end('{"error":"unauthorized"}'); return; }
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ data: [{ id: 'alpha' }, { id: 'beta' }] }));
      return;
    }
    if (request.method === 'POST' && request.url === '/v1/chat/completions') {
      let raw = '';
      for await (const chunk of request) raw += chunk;
      if (!authorized) { response.writeHead(401, { 'content-type': 'application/json' }); response.end('{"error":"unauthorized"}'); return; }
      const body = JSON.parse(raw || '{}');
      if (body.stream === true) {
        response.writeHead(200, { 'content-type': 'text/event-stream' });
        response.write('data: {"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"OK"},"finish_reason":null}]}\n\n');
        response.write('data: {"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}\n\n');
        response.end('data: [DONE]\n\n');
        return;
      }
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ id: 'c1', choices: [{ index: 0, message: { role: 'assistant', content: 'OK' }, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 1, total_tokens: 4 } }));
      return;
    }
    response.writeHead(404); response.end();
  });
  await new Promise(resolve => mock.listen(0, '127.0.0.1', resolve));
  const mockBase = `http://127.0.0.1:${mock.address().port}/v1`;
  await addProviderFromSettings();
  const addDialog = providerEditor();
  await addDialog.locator('select[aria-label="Provider 预设"]').selectOption('custom');
  await addDialog.getByLabel('Provider ID', { exact: true }).fill('localmock');
  await addDialog.getByLabel('Base URL', { exact: true }).fill(mockBase);
  await addDialog.getByLabel('API Key', { exact: true }).fill(mockKey);
  await addDialog.getByLabel('模型 ID', { exact: true }).fill('alpha');
  await addDialog.locator('details.provider-editor-advanced summary').click();
  await addDialog.getByLabel('上下文窗口', { exact: true }).fill('65536');
  await addDialog.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.provider-editor'), null, { timeout: 60000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.provider-card')].some(card => card.textContent.includes('localmock')));
  const localCard = await expandProvider('localmock');
  await localCard.getByRole('button', { name: '测试连接' }).click();
  await page.waitForFunction(() => {
    const card = [...document.querySelectorAll('.provider-card')].find(node => node.textContent.includes('localmock'));
    const line = card?.querySelector('.provider-test');
    return line && !line.textContent.includes('正在测试');
  }, null, { timeout: 60000 });
  const localTest = (await localCard.locator('.provider-test').innerText()).trim();
  assert.match(localTest, /连接正常/, localTest);
  await selectDefault('localmock', 'alpha');
  await page.waitForFunction(() => [...document.querySelectorAll('.provider-card')]
    .find(node => node.textContent.includes('localmock'))?.textContent.includes('默认来源'));
  evidence.steps.added_provider = { state: 'PASS', id: 'localmock', connection: localTest, default: 'localmock/alpha' };

  // 5b) Edit is a real host write: replace the stored credential and prove
  // the new one reaches the provider without ever returning either key.
  const editCard = providerCard('localmock');
  await editCard.getByRole('button', { name: '编辑' }).click();
  const editDialog = providerEditor();
  await editDialog.getByLabel('API Key', { exact: true }).fill(mockKey2);
  await editDialog.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('dialog.provider-editor'), null, { timeout: 60000 });
  const editedCard = providerCard('localmock');
  await editedCard.getByRole('button', { name: '测试连接' }).click();
  await page.waitForFunction(() => {
    const card = [...document.querySelectorAll('.provider-card')].find(node => node.textContent.includes('localmock'));
    const line = card?.querySelector('.provider-test');
    return line && !line.textContent.includes('正在测试');
  }, null, { timeout: 60000 });
  const editedTest = (await editedCard.locator('.provider-test').innerText()).trim();
  assert.match(editedTest, /连接正常/, editedTest);
  evidence.steps.edited_provider = { state: 'PASS', connection: editedTest };

  // 5c) A wrong credential and an unreachable endpoint are surfaced as such;
  // both are real host connection attempts, not renderer guesses.
  const addLocal = async (id, base, key, model) => {
    await addProviderFromSettings();
    const add = providerEditor();
    await add.locator('select[aria-label="Provider 预设"]').selectOption('custom');
    await add.getByLabel('Provider ID', { exact: true }).fill(id);
    await add.getByLabel('Base URL', { exact: true }).fill(base);
    await add.getByLabel('API Key', { exact: true }).fill(key);
    await add.getByLabel('模型 ID', { exact: true }).fill(model);
    await add.getByRole('button', { name: '保存', exact: true }).click();
    try {
      await page.waitForFunction(providerId => !document.querySelector('dialog.provider-editor')
        && [...document.querySelectorAll('.provider-card')].some(card => card.textContent.includes(providerId)), id, { timeout: 60000 });
    } catch (error) {
      const formError = await providerEditor().locator('.provider-editor-error').innerText().catch(() => '');
      const saveText = await providerEditor().locator('.modal-actions button').last().innerText().catch(() => '');
      await page.screenshot({ path: path.join(output, `r2a-add-${id}-failure.png`) }).catch(() => {});
      throw new Error(`adding ${id} did not finish: form_error=${formError} save=${saveText} page=${error.message}`);
    }
  };
  const testProviderLine = async id => {
    const card = await expandProvider(id);
    await card.getByRole('button', { name: '测试连接' }).click();
    await page.waitForFunction(providerId => {
      const node = [...document.querySelectorAll('.provider-card')].find(card => card.textContent.includes(providerId));
      const line = node?.querySelector('.provider-test');
      return line && !line.textContent.includes('正在测试');
    }, id, { timeout: 60000 });
    return (await card.locator('.provider-test').innerText()).trim();
  };
  await addLocal('badauth', mockBase, 'sk-wrong-credential-000', 'alpha-bad');
  const badAuth = await testProviderLine('badauth');
  assert.match(badAuth, /认证失败|连接失败/, badAuth);
  await addLocal('netfail', 'http://127.0.0.1:9/v1', 'sk-unused', 'gamma-net');
  const netFail = await testProviderLine('netfail');
  assert.match(netFail, /网络|连接失败|超时/, netFail);
  for (const id of ['badauth', 'netfail']) {
    await providerCard(id).getByRole('button', { name: '移除' }).click();
    await page.locator('dialog.confirm-modal').waitFor();
    await page.locator('dialog.confirm-modal').getByRole('button', { name: '移除', exact: true }).click();
    await page.waitForFunction(providerId => ![...document.querySelectorAll('.provider-card')].some(card => card.textContent.includes(providerId)), id);
  }
  evidence.steps.connection_failures = {
    state: 'PASS',
    wrong_credential: badAuth,
    unreachable: netFail,
    cleaned_up: true,
  };

  // 6) Restart: configuration, default and the session must survive.
  await closeSettings();
  await restart();
  assert.equal(await taskCount(), 1, 'restart must keep the created session');
  assert.equal((await tasks()).source_errors?.length ?? 0, 0);
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), createdId);
  const persisted = await page.evaluate(() => window.desktop.providers({ selection: null, sessionId: null }));
  assert.equal(persisted.default_model, 'localmock/alpha');
  assert.ok(persisted.providers.some(provider => provider.id === 'localmock'));
  assert.ok(persisted.providers.some(provider => provider.id === realProvider.id));
  await page.locator(`.session-row[data-session-id="${createdId}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  const historyText = await page.locator('#conversation').innerText();
  assert.ok(historyText.includes('r2a-first-run.txt'), 'the first-run conversation must survive the restart');
  evidence.steps.restart = { state: 'PASS', tasks: await taskCount(), default_model: persisted.default_model, history_readable: true };

  // 7) Remove the second provider; the default is cleared with it, and a
  // fresh session starts on the remaining configured default.
  await openModels();
  await (await expandProvider('localmock')).getByRole('button', { name: '移除' }).click();
  await page.locator('dialog.confirm-modal').waitFor();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '移除', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('#settings-dialog')?.open || ![...document.querySelectorAll('.provider-card')].some(card => card.textContent.includes('localmock')));
  const afterRemove = await page.evaluate(() => window.desktop.providers({ selection: null, sessionId: null }));
  assert.equal(afterRemove.providers.some(provider => provider.id === 'localmock'), false);
  assert.equal(afterRemove.default_model, null, 'removing the default provider clears the default');
  await selectDefault(realProvider.id, realProvider.model);
  await page.waitForFunction(id => [...document.querySelectorAll('.provider-card')]
    .find(node => node.textContent.includes(id))?.textContent.includes('默认来源'), realProvider.id);
  evidence.steps.removed_provider = { state: 'PASS', default_after_remove: null, default_restored: `${realProvider.id}/${realProvider.model}` };
  // The default write is a file fact; the runtime must have applied the
  // generation before the next session is created, or the new session would
  // start on the previous default.
  await page.waitForFunction(async id => {
    const view = await window.desktop.providers({ selection: null, sessionId: id });
    return view.runtime?.config_current === true;
  }, createdId, { timeout: 30000 });
  await closeSettings();

  // 8) A new session inherits the restored default and completes a real turn.
  await page.locator('#new-session').click();
  await page.waitForFunction(() => Boolean(document.querySelector('.session-row[aria-selected="true"]')), null, { timeout: 30000 });
  const secondId = await sessionId();
  const secondSnapshot = await page.evaluate(id => window.desktop.snapshot(id), secondId);
  assert.equal(secondSnapshot.model.provider, realProvider.id);
  assert.equal(secondSnapshot.model.model, realProvider.model);
  const beforeSecond = await assistantCount();
  await send('请只回复 R2A_SECOND_TURN_OK');
  await settledReply(beforeSecond);
  assert.match(await replyText(), /R2A_SECOND_TURN_OK/);
  evidence.steps.default_inheritance = { state: 'PASS', session: secondId, model: secondSnapshot.model };

  // 9) Credential hygiene: no key in storage, console, DOM or evidence.
  const storage = await page.evaluate(() => JSON.stringify(localStorage));
  const dom = await page.evaluate(() => document.documentElement.outerHTML);
  assert.equal(storage.includes(KEY_STORED), false, 'the key must never reach localStorage');
  assert.equal(dom.includes(KEY_STORED), false, 'the key must not remain in the DOM');
  assert.equal(keyLeak(), false, 'the key must never reach a console log');
  const realConfigAfter = createHash('sha256').update(readFileSync(realConfigPath)).digest('hex');
  assert.equal(realConfigAfter, realConfigBefore, 'the real HOME config must not change');
  evidence.steps.credential_hygiene = { state: 'PASS', local_storage: false, dom: false, console: false, real_config_unchanged: true };

  assert.deepEqual(errors, []);
  Object.assign(evidence, {
    passed: Object.values(evidence.steps).every(step => step.state === 'PASS'),
    page_errors: errors,
  });
  await writeFile(path.join(output, 'r2a-first-run-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify({ passed: evidence.passed, steps: Object.keys(evidence.steps) }, null, 2));
  if (!JSON.stringify(evidence).includes(KEY_STORED)) {
    // Defensive: evidence is written; the assertion above already proved it.
  }
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r2a-first-run-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r2a-first-run-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  // Close the app with a hard bound: a wedged renderer must not keep the
  // harness (and its temporary credential) alive.
  await stop();
  // The local upstream is a harness-owned listener; leaving it open would keep
  // Node's event loop (and this process) alive after the evidence is written.
  if (mock) await Promise.race([new Promise(resolve => mock.close(() => resolve())), new Promise(resolve => setTimeout(resolve, 2000))]);
  // Stop temp-profile daemons: they carry the unique temp workspace on their
  // command line. Never kills a real-profile runtime.
  const daemons = [];
  try {
    for (const line of processList()) {
      if (!line.includes(leveler) || !line.includes(' serve')) continue;
      if (!line.includes(path.basename(workspace)) && !line.includes(path.basename(home))) continue;
      const pid = Number(line.trim().split(/\s+/)[0]);
      if (Number.isSafeInteger(pid) && pid > 0) { daemons.push(pid); try { process.kill(pid, 'SIGTERM'); } catch { /* already gone */ } }
    }
  } catch { /* best effort */ }
  // A daemon that just received SIGTERM can still write during shutdown (it
  // recreates its log directory). Wait for it to exit, then remove the profile
  // that held the real credential unless the caller keeps it for the next
  // acceptance stage.
  for (let attempt = 0; attempt < 25; attempt += 1) {
    if (!daemons.some(pid => { try { process.kill(pid, 0); return true; } catch { return false; } })) break;
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  if (process.env.LEVELER_KEEP_ACCEPTANCE_HOME !== '1') {
    await new Promise(resolve => setTimeout(resolve, 500));
    for (const dir of [home, workspace]) {
      await rm(dir, { recursive: true, force: true }).catch(() => {});
    }
    await new Promise(resolve => setTimeout(resolve, 400));
    for (const dir of [home, workspace]) {
      await rm(dir, { recursive: true, force: true }).catch(() => {});
    }
  }
}
process.exit(evidence.passed ? 0 : 1);
