// Settings acceptance against Electron and a real isolated Runtime.
// Only the release check is stubbed, so no external service is contacted.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, readFile, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { shortcut } from './shortcut.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : os.tmpdir(), 'leveler-settings-'));
const home = path.join(temporary, 'home');
const wrapper = path.join(temporary, 'runtime');
const pidFile = path.join(temporary, 'bridge.pid');
const runtime = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT ?? path.join(root, '../../../test-output/desktop/settings-layout');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const model = `fixture-${'long-model-id-'.repeat(7)}`;
await mkdir(home);
await mkdir(output, { recursive: true });
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/${model}"
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:1/v1"
[models."${model}"]
provider="fixture"
model_id="${model}"
context_window=65536
`);
await writeFile(wrapper, `#!/bin/sh
if [ "$1" = update ]; then
  printf 'current: v1.0.29-testfixture\\nlatest: v1.0.29-testfixture\\n'
  exit 0
fi
if [ "$1" = desktop-bridge ]; then
  printf '%s\\n' "$$" > ${quote(pidFile)}
fi
exec ${quote(runtime)} "$@"
`, { mode: 0o700 });

const sections = [['general', '通用设置'], ['models', '模型与 Provider'], ['search', '搜索'],
  ['budget', '资源预算'], ['mcp', 'MCP 服务'], ['presets', 'Agent 与技能']];
const evidence = { widths: {} };
const pageErrors = [];
let app;
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined, LEVELER_BINARY: wrapper,
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5' },
  });
  const page = await app.firstWindow();
  page.setDefaultTimeout(12000);
  page.on('pageerror', error => pageErrors.push(error.message));
  await app.evaluate(({ nativeTheme }) => { nativeTheme.themeSource = 'light'; });
  const resize = async (width, height) => {
    await app.evaluate(({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0].setContentSize(...size), [width, height]);
    await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h, [width, height]);
  };
  const dialog = page.locator('#settings-dialog');
  const footer = dialog.locator('.settings-footer');
  const content = dialog.locator('#settings-content');
  const open = async () => {
    await page.keyboard.press(shortcut(','));
    await dialog.waitFor();
  };
  const select = async (id, label) => {
    const tab = dialog.locator('#settings-nav-list').getByRole('button', { name: label, exact: true });
    await tab.click();
    await page.waitForFunction(section => document.querySelector('#settings-content').dataset.section === section, id);
    assert.equal(await tab.getAttribute('aria-current'), 'page');
    return tab;
  };

  await resize(720, 600);
  await page.waitForFunction(async () => window.desktop && (await window.desktop.connectionStatus()).state === 'connected');
  await open();
  await dialog.locator('.desktop-update-indicator').filter({ hasText: '已是最新' }).waitFor();
  await footer.scrollIntoViewIfNeeded();
  assert.match(await footer.innerText(), /打开会话后连接/);
  evidence.idle = await footer.innerText();

  for (const [width, height] of [[1100, 820], [720, 600], [520, 520]]) {
    await resize(width, height);
    evidence.widths[width] = {};
    for (const [id, label] of sections) {
      const tab = await select(id, label);
      if (id === 'models') {
        await content.locator('.provider-default-card').getByText(model, { exact: true }).waitFor();
        assert.equal(await content.locator('.provider-card[open]').count(), 0);
        const runtime = content.locator('.provider-config-details .provider-runtime');
        assert.match(await runtime.textContent(), /打开会话后加载 Runtime 配置/);
      }
      if (id === 'search' || id === 'budget') await content.locator('.setting-row').first().waitFor();
      const bounds = await content.evaluate(node => ({ width: node.clientWidth, scrollWidth: node.scrollWidth }));
      assert.ok(bounds.scrollWidth <= bounds.width + 1, `${id} at ${width}: ${JSON.stringify(bounds)}`);
      assert.equal(await tab.evaluate(node => node === document.activeElement), true, `focus remains on ${id}`);
      evidence.widths[width][id] = bounds;
      if (width === 520) await dialog.screenshot({ path: path.join(output, `narrow-${id}.png`) });
    }
  }
  await select(...sections[0]);
  const theme = dialog.getByRole('radiogroup', { name: '外观' });
  await theme.getByRole('radio', { name: '浅色' }).click();
  await theme.getByRole('radio', { name: '浅色' }).press('ArrowRight');
  const dark = theme.getByRole('radio', { name: '深色' });
  assert.equal(await dark.getAttribute('aria-checked'), 'true');
  assert.equal(await dark.evaluate(node => document.activeElement === node), true);
  await theme.getByRole('radio', { name: '浅色' }).click();
  const size = dialog.locator('.font-stepper-value').first();
  const before = Number(await size.innerText());
  const larger = dialog.getByRole('button', { name: '增大字号' }).first();
  await larger.press('Enter');
  assert.equal(Number(await size.innerText()), before + 1);
  assert.equal(await larger.evaluate(node => document.activeElement === node), true);
  evidence.keyboardThemeAndFont = true;
  const performance = dialog.getByRole('button', { name: '性能与用量', exact: true });
  await performance.click();
  const compact = dialog.getByRole('menuitemradio', { name: '简洁' });
  await compact.click();
  assert.match(await performance.innerText(), /简洁/);
  const recheck = dialog.getByRole('button', { name: '重新检查', exact: true });
  await recheck.focus();
  await recheck.press('Enter');
  await recheck.waitFor();
  assert.equal(await recheck.evaluate(node => node === document.activeElement), true);
  await footer.scrollIntoViewIfNeeded();
  await dialog.screenshot({ path: path.join(output, '01-narrow-general.png') });
  await dialog.locator('#settings-close').click();
  await dialog.waitFor({ state: 'hidden' });

  await page.keyboard.press(shortcut('N'));
  await page.locator('.session-row[aria-selected="true"]').waitFor({ state: 'attached' });
  await open();
  const online = footer.locator('[data-state="connected"]');
  await online.waitFor();
  evidence.connected = await online.innerText();

  const pid = Number((await readFile(pidFile, 'utf8')).trim());
  assert.ok(Number.isInteger(pid) && pid > 1);
  process.kill(pid);
  await footer.locator('[data-state="reconnecting"], [data-state="disconnected"]').first().waitFor();
  await online.waitFor();
  assert.notEqual(Number((await readFile(pidFile, 'utf8')).trim()), pid);
  evidence.reconnect = await online.innerText();
  await footer.scrollIntoViewIfNeeded();
  await dialog.screenshot({ path: path.join(output, '02-runtime-connected.png') });
  assert.deepEqual(pageErrors, []);
  evidence.passed = true;
} catch (error) {
  evidence.error = error.message;
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await writeFile(path.join(output, 'settings-layout-evidence.json'), JSON.stringify({ ...evidence, pageErrors }, null, 2) + '\n');
}
