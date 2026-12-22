import { _electron as electron } from '/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3/products/codeleveler/desktop/node_modules/playwright/index.mjs';
import { mkdtemp, mkdir, writeFile, readFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';

const temp = await mkdtemp(path.join(os.homedir(), '.leveler-r3-obsidian-'));
const home = path.join(temp, 'home');
const userdata = path.join(temp, 'userdata');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
await mkdir(userdata, { recursive: true });
await mkdir(path.join(home, 'Library', 'Application Support', 'obsidian'), { recursive: true });
const binary = '/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3/target/debug/leveler';
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'Obsidian Probe', '--json'], { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8' });
console.log('init', init.status, init.stderr.slice(0,200));
await mkdir(path.join(vault, '.obsidian'), { recursive: true });
const id = 'abcdef0123456789';
const config = JSON.stringify({ vaults: { [id]: { path: vault, ts: Date.now(), open: true } }, frame: 'hidden', cli: false });
await writeFile(path.join(userdata, 'obsidian.json'), config);
await writeFile(path.join(home, 'Library', 'Application Support', 'obsidian', 'obsidian.json'), config);
let app;
try {
  app = await electron.launch({
    executablePath: '/Applications/Obsidian.app/Contents/MacOS/Obsidian',
    args: [`--user-data-dir=${userdata}`],
    env: { ...process.env, HOME: home, ELECTRON_ENABLE_LOGGING: '1' },
    timeout: 45000,
  });
  const page = await app.firstWindow({ timeout: 30000 });
  console.log('window title:', await page.title());
  await page.waitForTimeout(4000);
  console.log('url:', page.url());
  console.log('body:', (await page.locator('body').innerText().catch(() => '')).slice(0, 800));
  console.log('has app:', await page.evaluate(() => typeof globalThis.app).catch(e => 'err:' + e.message));
  const info = await page.evaluate(() => {
    try { return { base: globalThis.app?.vault?.adapter?.basePath, name: globalThis.app?.vault?.getName?.(), files: globalThis.app?.vault?.getFiles?.().map(f => f.path) }; }
    catch (e) { return { error: String(e) }; }
  }).catch(e => ({ err: e.message }));
  console.log('info:', JSON.stringify(info));
  await page.screenshot({ path: '/Users/mengmian/Develop/app/CodeLeveler-mindspace-r3/docs/dev/mindspace-r3/evidence/obsidian-probe.png' }).catch(e => console.log('shot err', e.message));
  console.log('process args:', await app.evaluate(({ app }) => { try { return process.argv.join(' '); } catch { return 'n/a'; } }).catch(() => 'n/a'));
} catch (error) {
  console.error('probe error:', error.message?.slice(0, 600));
} finally {
  if (app) await app.close().catch(() => {});
  console.log('temp:', temp);
}
