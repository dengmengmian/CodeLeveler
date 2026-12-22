// Isolated real Obsidian validation against a disposable MindSpace Vault.
// Uses its own --user-data-dir and HOME; never touches the user's vault or
// running Obsidian profile.
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, writeFile, readFile, access, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const { chromium } = await import(pathToFileURL(path.join(repo, 'products/codeleveler/desktop/node_modules/playwright/index.mjs')).href);
const binary = path.join(repo, 'target/debug/leveler');
const outDir = path.join(repo, 'docs/dev/mindspace-r3/evidence/obsidian');
await mkdir(outDir, { recursive: true });
const temp = await mkdtemp(path.join(os.homedir(), '.leveler-r3-obsidian-'));
const home = path.join(temp, 'home');
const userdata = path.join(temp, 'userdata');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
await mkdir(userdata, { recursive: true });
const evidence = { scope: 'real isolated Obsidian process; own --user-data-dir and HOME; disposable MindSpace Vault', passed: false };
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'Obsidian Validation', '--json'], { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000 });
if (init.status !== 0) throw new Error(`mindspace init failed: ${init.stderr}`);
const space = JSON.parse(init.stdout);
await mkdir(path.join(vault, '.obsidian'), { recursive: true });
const id = 'abcdef0123456789';
const config = JSON.stringify({ vaults: { [id]: { path: vault, ts: Date.now(), open: true } }, frame: 'hidden', cli: false });
await writeFile(path.join(userdata, 'obsidian.json'), config);
await mkdir(path.join(home, 'Library', 'Application Support', 'obsidian'), { recursive: true });
await writeFile(path.join(home, 'Library', 'Application Support', 'obsidian', 'obsidian.json'), config);
let child;
let browser;
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function waitFor(fn, label, timeout = 30000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    try { const value = await fn(); if (value) return value; } catch { /* keep waiting */ }
    await sleep(300);
  }
  throw new Error(`timeout waiting for ${label}`);
}
try {
  child = spawn('/Applications/Obsidian.app/Contents/MacOS/Obsidian', [`--user-data-dir=${userdata}`, '--remote-debugging-port=0'], {
    env: { ...process.env, HOME: home },
    detached: true,
    stdio: 'ignore',
  });
  child.unref();
  const portFile = path.join(userdata, 'DevToolsActivePort');
  const port = await waitFor(async () => {
    if (!existsSync(portFile)) return null;
    const text = await readFile(portFile, 'utf8').catch(() => '');
    return Number(text.split('\n')[0]) || null;
  }, 'Obsidian DevToolsActivePort', 60000);
  browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  console.log('obsidian CDP connected on', port);
  let page = null;
  const deadline = Date.now() + 90000;
  while (Date.now() < deadline) {
    for (const context of browser.contexts()) {
      for (const candidate of context.pages()) {
        const hasApp = await candidate.evaluate(() => typeof globalThis.app !== 'undefined' && !!globalThis.app?.vault).catch(() => false);
        if (hasApp) { page = candidate; break; }
      }
      if (page) break;
    }
    if (page) break;
    await sleep(500);
  }
  if (!page) throw new Error('no Obsidian vault window became ready');
  const base = await page.evaluate(() => globalThis.app.vault.adapter.basePath);
  if (path.resolve(base) !== path.resolve(vault)) throw new Error(`Obsidian opened unexpected vault ${base}`);
  evidence.vault_opened_by_obsidian = true;
  evidence.obsidian_version = await page.evaluate(() => globalThis.app.apiVersion ?? null);
  await page.waitForTimeout(1200);
  await page.screenshot({ path: path.join(outDir, 'obsidian-opened.png') });

  // 1. Create note in Obsidian and type into the real editor.
  const createdPath = await page.evaluate(async () => {
    const file = await globalThis.app.vault.create('00-Inbox/obsidian-gui-note.md', '# Obsidian GUI 验收\n\n初始 OBSIDIAN_ONE\n');
    await globalThis.app.workspace.getLeaf(false).openFile(file);
    return file.path;
  });
  await waitFor(async () => (await page.locator('.cm-content').count()) > 0, 'Obsidian editor');
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.type('\n\nObsidian 键盘编辑 OBSIDIAN_TWO');
  const guiFile = path.join(vault, createdPath);
  await waitFor(async () => (await readFile(guiFile, 'utf8')).includes('OBSIDIAN_TWO'), 'Obsidian editor auto-save');
  evidence.create_edit_save = { path: createdPath, contains_typed: true };
  await page.screenshot({ path: path.join(outDir, 'obsidian-edited.png') });

  // 2. Wikilink + frontmatter parsing by Obsidian's metadata cache.
  await page.evaluate(async () => {
    await globalThis.app.vault.create('00-Inbox/obsidian-target.md', '# 目标\n\nOBSIDIAN_TARGET\n');
    await globalThis.app.vault.create('00-Inbox/obsidian-source.md', '---\nobsidian_prop: value\n---\n\n链接 [[obsidian-target]]\n');
  });
  const metadata = await waitFor(async () => {
    const result = await page.evaluate(() => {
      const app = globalThis.app;
      const source = app.vault.getAbstractFileByPath('00-Inbox/obsidian-source.md');
      if (!source) return null;
      const cache = app.metadataCache.getFileCache(source);
      const link = app.metadataCache.getFirstLinkpathDest('obsidian-target', source.path);
      return { prop: cache?.frontmatter?.obsidian_prop ?? null, linkPath: link?.path ?? null };
    });
    return result?.prop === 'value' && result?.linkPath ? result : null;
  }, 'frontmatter and wikilink metadata');
  evidence.frontmatter_wikilink = metadata;

  // 3. Rename and move the target inside Obsidian; links follow.
  await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-target.md');
    await globalThis.app.fileManager.renameFile(file, '01-Projects/obsidian-target.md');
  });
  await waitFor(async () => {
    try { await access(path.join(vault, '01-Projects', 'obsidian-target.md')); return true; } catch { return false; }
  }, 'Obsidian move');
  const movedLink = await waitFor(async () => page.evaluate(() => {
    const source = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-source.md');
    return globalThis.app.metadataCache.getFirstLinkpathDest('obsidian-target', source.path)?.path ?? null;
  }), 'renamed wikilink target');
  evidence.rename_move = { moved_to: '01-Projects/obsidian-target.md', link_target: movedLink };

  // 4. External edit is observed by Obsidian's own file watcher/cache.
  const externalFile = path.join(vault, '00-Inbox', 'obsidian-external.md');
  await page.evaluate(async () => {
    await globalThis.app.vault.create('00-Inbox/obsidian-external.md', '# External watch\n\nORIGINAL\n');
  });
  await writeFile(externalFile, '# External watch\n\nEXTERNAL_CHANGE\n');
  const observed = await waitFor(async () => page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-external.md');
    if (!file) return false;
    const text = await globalThis.app.vault.read(file);
    return text.includes('EXTERNAL_CHANGE') ? text : false;
  }), 'Obsidian observed external edit');
  evidence.external_edit_observed = observed.includes('EXTERNAL_CHANGE');

  // 5. MindSpace reconcile/index sees Obsidian-authored Vault content.
  const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 60000 });
  evidence.reconcile = { status: reconcile.status, output: (reconcile.stdout || reconcile.stderr).slice(0, 1200) };
  const nodes = spawnSync(binary, ['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json'], { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000 });
  evidence.nodes = { status: nodes.status, output: (nodes.stdout || nodes.stderr).slice(0, 1600) };
  const nodesText = nodes.stdout || '';
  if (!nodesText.includes('obsidian-gui-note') || !nodesText.includes('obsidian-target')) throw new Error('MindSpace nodes did not index Obsidian notes');
  evidence.passed = true;
  await writeFile(path.join(outDir, 'obsidian-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.error = error.message;
  await writeFile(path.join(outDir, 'obsidian-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.error('OBSIDIAN_VALIDATION_FAILED:', error.message);
  process.exitCode = 1;
} finally {
  if (browser) await browser.close().catch(() => {});
  if (child?.pid) {
    try { process.kill(-child.pid, 'SIGTERM'); } catch {}
    await sleep(2000);
    try { process.kill(-child.pid, 'SIGKILL'); } catch {}
  }
  if (!process.env.LEVELER_KEEP_R3_OBSIDIAN) await rm(temp, { recursive: true, force: true }).catch(() => {});
}
