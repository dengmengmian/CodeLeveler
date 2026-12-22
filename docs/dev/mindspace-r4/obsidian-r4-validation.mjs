// R4 isolated real Obsidian validation with imported attachments.
// Uses its own --user-data-dir/HOME and disposable MindSpace Vault; never
// touches the user's real Obsidian profile or vault.
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, writeFile, readFile, access, rm, rename } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(scriptDir, '../../..');
const { chromium } = await import(pathToFileURL(path.join(repo, 'products/codeleveler/desktop/node_modules/playwright/index.mjs')).href);
const binary = process.env.LEVELER_BINARY || path.join(repo, 'target/debug/leveler');
const fixtures = path.join(scriptDir, 'fixtures');
const outDir = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(scriptDir, 'evidence', 'obsidian-r4');
await mkdir(outDir, { recursive: true });
const temp = await mkdtemp(path.join(os.homedir(), '.leveler-r4-obsidian-'));
const home = path.join(temp, 'home');
const userdata = path.join(temp, 'userdata');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
await mkdir(userdata, { recursive: true });
const evidence = { scope: 'real isolated Obsidian process with R4 imported attachments; own --user-data-dir and HOME; disposable Vault', passed: false };
const run = (args, timeout = 60000) => spawnSync(binary, args, { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function waitFor(fn, label, timeout = 60000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    try { const value = await fn(); if (value) return value; } catch { /* keep waiting */ }
    await sleep(300);
  }
  throw new Error(`timeout waiting for ${label}`);
}
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
let child;
let browser;
try {
  const init = run(['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R4 Obsidian Validation', '--json']);
  if (init.status !== 0) throw new Error(`mindspace init failed: ${init.stderr}`);
  const spaceId = JSON.parse(init.stdout).space_id;
  evidence.space_id = spaceId;
  const importedPdf = run(['mindspace', 'assets', 'import', '--vault', vault, '--state', state, path.join(fixtures, 'manual-zh.pdf'), '--json']);
  if (importedPdf.status !== 0) throw new Error(`pdf import failed: ${importedPdf.stderr}`);
  const pdfAsset = JSON.parse(importedPdf.stdout).outcome.asset;
  const importedPng = run(['mindspace', 'assets', 'import', '--vault', vault, '--state', state, path.join(fixtures, 'diagram.png'), '--json']);
  if (importedPng.status !== 0) throw new Error(`image import failed: ${importedPng.stderr}`);
  const pngAsset = JSON.parse(importedPng.stdout).outcome.asset;
  assertCondition(pdfAsset.storage_path.startsWith('04-Resources/Assets/'), 'managed asset storage path is English Resources/Assets');
  assertCondition(pdfAsset.original_filename === 'manual-zh.pdf', 'original filename preserved');
  assertCondition(existsSync(path.join(vault, pdfAsset.storage_path)), 'imported PDF exists in Vault');
  evidence.imported = {
    pdf_asset_id: pdfAsset.asset_id,
    pdf_storage_path: pdfAsset.storage_path,
    pdf_content_hash: pdfAsset.content_hash,
    png_asset_id: pngAsset.asset_id,
    png_storage_path: pngAsset.storage_path,
  };
  const showBefore = JSON.parse(run(['mindspace', 'assets', 'show', '--vault', vault, '--state', state, pdfAsset.asset_id, '--json']).stdout);
  const pdfSourceIds = showBefore.sources.map(source => source.source_id).sort();
  evidence.pdf_sources_before = pdfSourceIds;
  assertCondition(pdfSourceIds.length >= 2, 'asset sources exist before Obsidian');

  const id = 'abcdef0123456789';
  const config = JSON.stringify({ vaults: { [id]: { path: vault, ts: Date.now(), open: true } }, frame: 'hidden', cli: false });
  await writeFile(path.join(userdata, 'obsidian.json'), config);
  await mkdir(path.join(home, 'Library', 'Application Support', 'obsidian'), { recursive: true });
  await writeFile(path.join(home, 'Library', 'Application Support', 'obsidian', 'obsidian.json'), config);

  console.error('mark: launching obsidian');
  child = spawn('/Applications/Obsidian.app/Contents/MacOS/Obsidian', [`--user-data-dir=${userdata}`, '--remote-debugging-port=0'], {
    env: { ...process.env, HOME: home }, detached: true, stdio: 'ignore',
  });
  child.unref();
  const portFile = path.join(userdata, 'DevToolsActivePort');
  const port = await waitFor(async () => {
    if (!existsSync(portFile)) return null;
    const text = await readFile(portFile, 'utf8').catch(() => '');
    return Number(text.split('\n')[0]) || null;
  }, 'Obsidian DevToolsActivePort', 90000);
  console.error('mark: port', port);
  browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  console.error('mark: cdp connected');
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
  console.error('mark: vault page ready');
  const base = await page.evaluate(() => globalThis.app.vault.adapter.basePath);
  assertCondition(path.resolve(base) === path.resolve(vault), 'Obsidian opened the isolated Vault');
  evidence.vault_opened_by_obsidian = true;
  await page.waitForTimeout(1000);

  // Obsidian's own file list sees both managed attachment files unchanged.
  console.error('mark: checking files');
  const obsidianFiles = await waitFor(async () => page.evaluate(() => globalThis.app.vault.getFiles().map(file => file.path).sort()), 'Obsidian file list');
  console.error('mark: files checked');
  assertCondition(obsidianFiles.includes(pdfAsset.storage_path), `Obsidian sees PDF asset ${pdfAsset.storage_path}`);
  assertCondition(obsidianFiles.includes(pngAsset.storage_path), `Obsidian sees PNG asset ${pngAsset.storage_path}`);
  evidence.obsidian_files = obsidianFiles;

  // Note with attachment wikilink parsed by Obsidian metadata cache.
  const linkTarget = pdfAsset.storage_path;
  await page.evaluate(async target => {
    await globalThis.app.vault.create('00-Inbox/obsidian-asset-link.md', `# 附件引用\n\n[[${target}]]\n[[obsidian-target]]\n`);
    await globalThis.app.vault.create('00-Inbox/obsidian-target.md', '# 目标\n\nOBSIDIAN_TARGET\n');
  }, linkTarget);
  console.error('mark: creating notes');
  const resolved = await waitFor(async () => page.evaluate(async () => {
    const app = globalThis.app;
    const source = app.vault.getAbstractFileByPath('00-Inbox/obsidian-asset-link.md');
    if (!source) return null;
    const cache = app.metadataCache.getFileCache(source);
    const pdf = app.metadataCache.getFirstLinkpathDest(cache?.links?.[0]?.link, source.path);
    const md = app.metadataCache.getFirstLinkpathDest('obsidian-target', source.path);
    return pdf && md ? { pdf: pdf.path, md: md.path } : null;
  }), 'Obsidian attachment and note links');
  console.error('mark: links resolved');
  assertCondition(resolved.pdf === pdfAsset.storage_path, `Obsidian resolved attachment link: ${JSON.stringify(resolved)}`);
  assertCondition(resolved.md === '00-Inbox/obsidian-target.md', 'Obsidian resolved wikilink target');
  evidence.attachment_link = resolved;
  await page.screenshot({ path: path.join(outDir, 'obsidian-assets.png') });

  // Reconcile adopts Obsidian note; moving it inside Obsidian keeps Node identity.
  console.error('mark: reconcile before move');
  const beforeMove = JSON.parse(run(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']).stdout);
  const nodesBefore = JSON.parse(run(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']).stdout);
  const targetNodeBefore = nodesBefore.find(node => node.path === '00-Inbox/obsidian-target.md');
  assertCondition(!!targetNodeBefore, 'Obsidian-created note was adopted');
  await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-target.md');
    await globalThis.app.fileManager.renameFile(file, '01-Projects/obsidian-target.md');
  });
  await waitFor(async () => { try { await access(path.join(vault, '01-Projects/obsidian-target.md')); return true; } catch { return false; } }, 'Obsidian note move');
  console.error('mark: reconcile after move');
  const afterMove = JSON.parse(run(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']).stdout);
  const nodesAfter = JSON.parse(run(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']).stdout);
  const targetNodeAfter = nodesAfter.find(node => node.path === '01-Projects/obsidian-target.md');
  assertCondition(targetNodeAfter && targetNodeAfter.node_id === targetNodeBefore.node_id, 'Node identity stable across Obsidian move');
  evidence.node_move_identity = { node_id: targetNodeBefore.node_id, from: '00-Inbox/obsidian-target.md', to: '01-Projects/obsidian-target.md' };

  // Move the managed PDF inside Obsidian; reconcile relocates by hash while
  // preserving Asset and Source identity.
  await page.evaluate(async target => {
    const file = globalThis.app.vault.getAbstractFileByPath(target);
    await globalThis.app.fileManager.renameFile(file, '01-Projects/manual-zh.pdf');
  }, pdfAsset.storage_path);
  await waitFor(async () => { try { await access(path.join(vault, '01-Projects/manual-zh.pdf')); return true; } catch { return false; } }, 'Obsidian asset move');
  console.error('mark: reconcile relocation');
  const relocated = JSON.parse(run(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']).stdout);
  const showAfter = JSON.parse(run(['mindspace', 'assets', 'show', '--vault', vault, '--state', state, pdfAsset.asset_id, '--json']).stdout);
  assertCondition(showAfter.asset.asset_id === pdfAsset.asset_id, 'Asset id stable after move');
  assertCondition(showAfter.asset.storage_path === '01-Projects/manual-zh.pdf', `Asset relocated: ${showAfter.asset.storage_path}`);
  assertCondition(showAfter.available === true, 'relocated original verifies');
  assertCondition(JSON.stringify(showAfter.sources.map(source => source.source_id).sort()) === JSON.stringify(pdfSourceIds), 'Source ids stable after move');
  const searchAfter = JSON.parse(run(['mindspace', 'assets', 'search', '--vault', vault, '--state', state, 'ALPHA_R4_PDF', '--json']).stdout);
  assertCondition(searchAfter.results.some(hit => hit.asset_id === pdfAsset.asset_id && hit.page_number === 1 && hit.available), 'search remains grounded after move');
  evidence.asset_move_identity = {
    asset_id: pdfAsset.asset_id,
    new_storage_path: showAfter.asset.storage_path,
    sources_preserved: true,
    page_grounding: 1,
  };

  // Obsidian is shut down before checking that MindSpace reconcile does not
  // modify `.obsidian` configuration files.
  console.error('mark: stopping obsidian');
  try { process.kill(-child.pid, 'SIGTERM'); } catch { /* already gone */ }
  await sleep(2500);
  child = null;
  const walk = async directory => {
    const found = [];
    const visit = async current => {
      let entries;
      try { entries = await readdir(current, { withFileTypes: true }); } catch { return; }
      for (const entry of entries) {
        const full = path.join(current, entry.name);
        if (entry.isDirectory()) await visit(full);
        else if (entry.isFile()) found.push(full);
      }
    };
    await visit(directory);
    return found.sort();
  };
  const { readdir } = await import('node:fs/promises');
  const obsidianFilesBefore = {};
  for (const file of await walk(path.join(vault, '.obsidian'))) {
    obsidianFilesBefore[path.relative(vault, file)] = sha(await readFile(file));
  }
  run(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const obsidianFilesAfter = {};
  for (const file of await walk(path.join(vault, '.obsidian'))) {
    obsidianFilesAfter[path.relative(vault, file)] = sha(await readFile(file));
  }
  assertCondition(JSON.stringify(obsidianFilesBefore) === JSON.stringify(obsidianFilesAfter), 'MindSpace reconcile does not modify .obsidian config');
  evidence.obsidian_config_untouched = true;

  evidence.passed = true;
  await writeFile(path.join(outDir, 'obsidian-r4-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.error = error.message;
  await writeFile(path.join(outDir, 'obsidian-r4-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.error('OBSIDIAN_R4_VALIDATION_FAILED:', error.message);
  process.exitCode = 1;
} finally {
  if (browser) await browser.close().catch(() => {});
  if (child?.pid) {
    try { process.kill(-child.pid, 'SIGKILL'); } catch { /* gone */ }
  }
  if (!process.env.LEVELER_KEEP_R4_OBSIDIAN) await rm(temp, { recursive: true, force: true }).catch(() => {});
}
function assertCondition(condition, message) {
  if (!condition) throw new Error(message);
}
