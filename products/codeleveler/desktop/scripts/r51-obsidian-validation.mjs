// R5.1 real Obsidian bidirectional compatibility on an isolated Vault.
//
// Launches the real Obsidian.app with its own --user-data-dir and HOME (never
// the user's profile or vault), and exercises: MindSpace-created notes visible
// in Obsidian, Obsidian-created/edited/moved/deleted Markdown reconciled by
// MindSpace, MindSpace edits visible in Obsidian, frontmatter preservation,
// wikilinks, Chinese/space filenames, attachments and move identity, Graph
// View, batch edits, duplicate reconcile idempotence and Obsidian restart.
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, writeFile, readFile, access, rm, rename, readdir } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(scriptDir, '../../../..');
const { chromium } = await import(pathToFileURL(path.join(repo, 'products/codeleveler/desktop/node_modules/playwright/index.mjs')).href);
const binary = process.env.LEVELER_BINARY || path.join(repo, 'target/debug/leveler');
const fixtures = path.join(repo, 'docs/dev/mindspace-r4/fixtures');
const outDir = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repo, 'docs/dev/mindspace-r5-1/evidence/obsidian');
await mkdir(outDir, { recursive: true });
const temp = await mkdtemp(path.join(os.homedir(), '.leveler-r51-obsidian-'));
const home = path.join(temp, 'home');
const userdata = path.join(temp, 'userdata');
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
await mkdir(userdata, { recursive: true });
const evidence = { scope: 'real isolated Obsidian app (--user-data-dir + HOME), disposable MindSpace Vault', passed: false, checks: [] };
const check = (name, ok, detail = '') => {
  evidence.checks.push({ name, ok: !!ok, detail: String(detail).slice(0, 400) });
  if (!ok) throw new Error(`${name}${detail ? `: ${detail}` : ''}`);
};
const run = (args, timeout = 60000) => spawnSync(binary, args, { env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout });
const runJson = args => {
  const result = run(args);
  if (result.status !== 0) throw new Error(`${args.join(' ')} failed: ${result.stderr}\n${result.stdout}`);
  return JSON.parse(result.stdout);
};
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
let child;
let browser;
let port;
const startObsidian = async () => {
  const portFile = path.join(userdata, 'DevToolsActivePort');
  await rm(portFile, { force: true }).catch(() => {});
  child = spawn('/Applications/Obsidian.app/Contents/MacOS/Obsidian', [`--user-data-dir=${userdata}`, '--remote-debugging-port=0'], {
    env: { ...process.env, HOME: home }, detached: true, stdio: 'ignore',
  });
  child.unref();
  port = await waitFor(async () => {
    if (!existsSync(portFile)) return null;
    const text = await readFile(portFile, 'utf8').catch(() => '');
    return Number(text.split('\n')[0]) || null;
  }, 'Obsidian DevToolsActivePort', 90000);
  browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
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
  return page;
};
const stopObsidian = async () => {
  if (browser) await browser.close().catch(() => {});
  browser = null;
  if (child?.pid) {
    try { process.kill(-child.pid, 'SIGTERM'); } catch { /* gone */ }
    await sleep(2500);
    try { process.kill(-child.pid, 'SIGKILL'); } catch { /* gone */ }
  }
  child = null;
  await sleep(1500);
};
try {
  const init = runJson(['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R5.1 Obsidian Validation', '--json']);
  const spaceId = init.space_id;
  evidence.space_id = spaceId;
  const importedPdf = runJson(['mindspace', 'assets', 'import', '--vault', vault, '--state', state, path.join(fixtures, 'manual-zh.pdf'), '--json']);
  const pdfAsset = importedPdf.outcome.asset;
  const importedPng = runJson(['mindspace', 'assets', 'import', '--vault', vault, '--state', state, path.join(fixtures, 'diagram.png'), '--json']);
  const pngAsset = importedPng.outcome.asset;
  check('managed asset paths are English Resources/Assets', pdfAsset.storage_path.startsWith('04-Resources/Assets/') && pngAsset.storage_path.startsWith('04-Resources/Assets/'), pdfAsset.storage_path);
  const showBefore = runJson(['mindspace', 'assets', 'show', '--vault', vault, '--state', state, pdfAsset.asset_id, '--json']);
  const pdfSourceIds = showBefore.sources.map(source => source.source_id).sort();
  check('asset sources exist before Obsidian', pdfSourceIds.length >= 2, pdfSourceIds.length);
  evidence.imported = { pdf_asset_id: pdfAsset.asset_id, pdf_storage_path: pdfAsset.storage_path, png_asset_id: pngAsset.asset_id, png_storage_path: pngAsset.storage_path };

  // MindSpace-created notes before Obsidian starts (managed write authority).
  const zhCreated = runJson(['mindspace', 'notes', 'create', '--vault', vault, '--state', state, '--directory', '03-Knowledge', '--filename', '中文 空间 笔记', '--content', '# 中文 空间 笔记\n\nMINDSPACE_ZH_NOTE 初始内容 [[obsidian-target]]\n', '--json', '中文 空间 笔记']);
  const zhPath = path.join(vault, '03-Knowledge', '中文 空间 笔记.md');
  await access(zhPath);
  evidence.precreated_note = { path: '03-Knowledge/中文 空间 笔记.md', space_id: spaceId, action: zhCreated.action };

  const id = 'abcdef0123456789';
  const config = JSON.stringify({ vaults: { [id]: { path: vault, ts: Date.now(), open: true } }, frame: 'hidden', cli: false });
  await writeFile(path.join(userdata, 'obsidian.json'), config);
  await mkdir(path.join(home, 'Library', 'Application Support', 'obsidian'), { recursive: true });
  await writeFile(path.join(home, 'Library', 'Application Support', 'obsidian', 'obsidian.json'), config);

  let page = await startObsidian();
  const base = await page.evaluate(() => globalThis.app.vault.adapter.basePath);
  check('Obsidian opened the isolated Vault', path.resolve(base) === path.resolve(vault), base);
  await page.waitForTimeout(1200);

  // 1. MindSpace-created note is visible and readable in real Obsidian.
  const seenZh = await waitFor(async () => page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('03-Knowledge/中文 空间 笔记.md');
    if (!file) return null;
    const text = await globalThis.app.vault.read(file);
    return { path: file.path, text };
  }), 'MindSpace note visible in Obsidian');
  check('MindSpace-created Chinese/space note readable in Obsidian', seenZh.text.includes('MINDSPACE_ZH_NOTE'));
  evidence.mindspace_to_obsidian = true;

  // 2. Obsidian-created notes with unknown frontmatter, wikilink and batch.
  await page.evaluate(async target => {
    for (let index = 0; index < 5; index += 1) {
      await globalThis.app.vault.create(`00-Inbox/obsidian-batch-${index}.md`, `# Batch ${index}\n\nBATCH_TOKEN_${index}\n`);
    }
    await globalThis.app.vault.create('00-Inbox/obsidian-target.md', '---\ncustom_unknown_key: keep-me-always\ntags: [ext, keep]\n---\n# 外部目标\n\nOBSIDIAN_TARGET_TOKEN\n');
    await globalThis.app.vault.create('00-Inbox/obsidian-asset-link.md', `---\ntitle: 附件引用\ncustom: kept\n---\n# 附件引用\n\n[[${target}]]\n[[obsidian-target]]\n`);
  }, pdfAsset.storage_path);
  const obsidianFiles = await waitFor(async () => page.evaluate(() => {
    const files = globalThis.app.vault.getFiles().map(file => file.path);
    return files.filter(file => file.startsWith('00-Inbox/obsidian-batch-') || file === '00-Inbox/obsidian-target.md' || file === '00-Inbox/obsidian-asset-link.md').length === 7 ? files.sort() : null;
  }), 'Obsidian file list');
  check('Obsidian sees imported attachments and created notes', obsidianFiles.includes(pdfAsset.storage_path) && obsidianFiles.includes(pngAsset.storage_path));

  const reconciledBatch = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  check('batch Obsidian notes adopted in one reconcile', reconciledBatch.adopted >= 7, JSON.stringify(reconciledBatch));
  const nodesAfterAdopt = runJson(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']);
  const targetNodeBefore = nodesAfterAdopt.find(node => node.path === '00-Inbox/obsidian-target.md');
  const linkNodeBefore = nodesAfterAdopt.find(node => node.path === '00-Inbox/obsidian-asset-link.md');
  check('Obsidian-created notes adopted with identities', !!targetNodeBefore && !!linkNodeBefore, JSON.stringify(nodesAfterAdopt.map(n => n.path)));
  const adoptedTargetText = await readFile(path.join(vault, '00-Inbox/obsidian-target.md'), 'utf8');
  check('unknown frontmatter keys and body preserved on adopt', adoptedTargetText.includes('custom_unknown_key: keep-me-always') && adoptedTargetText.includes('tags: [ext, keep]') && adoptedTargetText.includes('OBSIDIAN_TARGET_TOKEN') && adoptedTargetText.includes('mkp_version'), adoptedTargetText.slice(0, 260));

  // 3. Wikilink and attachment resolution in Obsidian metadata cache.
  const resolved = await waitFor(async () => page.evaluate(async () => {
    const app = globalThis.app;
    const source = app.vault.getAbstractFileByPath('00-Inbox/obsidian-asset-link.md');
    if (!source) return null;
    const cache = app.metadataCache.getFileCache(source);
    const pdf = app.metadataCache.getFirstLinkpathDest(cache?.links?.[0]?.link, source.path);
    const md = app.metadataCache.getFirstLinkpathDest('obsidian-target', source.path);
    return pdf && md ? { pdf: pdf.path, md: md.path } : null;
  }), 'Obsidian link resolution');
  check('Obsidian resolves attachment and wikilink targets', resolved.pdf === pdfAsset.storage_path && resolved.md === '00-Inbox/obsidian-target.md', JSON.stringify(resolved));
  evidence.obsidian_links = resolved;
  await page.screenshot({ path: path.join(outDir, 'r51-obsidian-main.png') });

  // 4. Obsidian edits a note; reconcile observes the new version, identity stable, no rewrite.
  await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-target.md');
    await globalThis.app.vault.modify(file, '---\ncustom_unknown_key: keep-me-always\ntags: [ext, keep]\n---\n# 外部目标\n\nOBSIDIAN_TARGET_TWO\n');
  });
  await waitFor(async () => (await readFile(path.join(vault, '00-Inbox/obsidian-target.md'), 'utf8')).includes('OBSIDIAN_TARGET_TWO'), 'Obsidian edit persisted');
  const editedHash = sha(await readFile(path.join(vault, '00-Inbox/obsidian-target.md')));
  const afterEdit = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const targetNodeAfterEdit = runJson(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']).find(node => node.path === '00-Inbox/obsidian-target.md');
  check('Obsidian external edit updates node content identity stably', afterEdit.external_edits >= 1 && targetNodeAfterEdit.node_id === targetNodeBefore.node_id && targetNodeAfterEdit.content_hash !== targetNodeBefore.content_hash, JSON.stringify({ report: afterEdit, before: targetNodeBefore.node_id, after: targetNodeAfterEdit.node_id }));
  check('Obsidian edit bytes not rewritten by reconcile', sha(await readFile(path.join(vault, '00-Inbox/obsidian-target.md'))) === editedHash);
  const searchAfterEdit = runJson(['mindspace', 'search', '--vault', vault, '--state', state, 'OBSIDIAN_TARGET_TWO', '--json']);
  check('search finds Obsidian-edited content', searchAfterEdit.results.some(hit => hit.path === '00-Inbox/obsidian-target.md'), JSON.stringify(searchAfterEdit));
  evidence.obsidian_edit = { node_id: targetNodeBefore.node_id, external_edits: afterEdit.external_edits };

  // 5. MindSpace edits the same note through the managed authority; Obsidian
  // sees the update and reconciliation reports no self-write churn.
  const beforeMsEdit = runJson(['mindspace', 'notes', 'show', '--vault', vault, '--state', state, '00-Inbox/obsidian-target.md', '--json']);
  const editOutcome = runJson(['mindspace', 'notes', 'edit', '--vault', vault, '--state', state, '00-Inbox/obsidian-target.md', '--content=---\ncustom_unknown_key: keep-me-always\ntags: [ext, keep]\n---\n# 外部目标\n\nMINDSPACE_EDIT_THREE\n', '--expected-hash', beforeMsEdit.node.content_hash, '--expected-revision', beforeMsEdit.node.current_revision_id, '--json']);
  check('MindSpace note edit applied', editOutcome.outcome?.ok !== false, JSON.stringify(editOutcome).slice(0, 200));
  const seenEdit = await waitFor(async () => {
    const text = await page.evaluate(async () => {
      const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-target.md');
      return file ? await globalThis.app.vault.adapter.read(file.path) : null;
    });
    return text?.includes('MINDSPACE_EDIT_THREE') ? text : null;
  }, 'MindSpace edit visible in Obsidian');
  check('MindSpace edit preserved unknown frontmatter and is readable by Obsidian', seenEdit.includes('custom_unknown_key: keep-me-always'));
  const afterMsEdit = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  check('reconcile after MindSpace self-write reports no external edits', afterMsEdit.external_edits === 0, JSON.stringify(afterMsEdit));
  evidence.mindspace_edit = { visible_in_obsidian: true, self_write_external_edits: afterMsEdit.external_edits };

  // 6. Rename/move inside Obsidian preserves Node identity; asset move
  // preserves Asset/Source identity and page grounding.
  await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-target.md');
    await globalThis.app.fileManager.renameFile(file, '01-Projects/obsidian-target.md');
  });
  await waitFor(async () => { try { await access(path.join(vault, '01-Projects/obsidian-target.md')); return true; } catch { return false; } }, 'Obsidian note move');
  runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const moved = runJson(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']).find(node => node.path === '01-Projects/obsidian-target.md');
  check('Obsidian move preserves Node identity', moved?.node_id === targetNodeBefore.node_id, JSON.stringify(moved));
  evidence.node_move = { node_id: targetNodeBefore.node_id, to: '01-Projects/obsidian-target.md' };

  await page.evaluate(async target => {
    const file = globalThis.app.vault.getAbstractFileByPath(target);
    await globalThis.app.fileManager.renameFile(file, '01-Projects/manual-zh.pdf');
  }, pdfAsset.storage_path);
  await waitFor(async () => { try { await access(path.join(vault, '01-Projects/manual-zh.pdf')); return true; } catch { return false; } }, 'Obsidian asset move');
  runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const showAfter = runJson(['mindspace', 'assets', 'show', '--vault', vault, '--state', state, pdfAsset.asset_id, '--json']);
  check('asset move preserves Asset/Source identity', showAfter.asset.asset_id === pdfAsset.asset_id && showAfter.asset.storage_path === '01-Projects/manual-zh.pdf' && JSON.stringify(showAfter.sources.map(source => source.source_id).sort()) === JSON.stringify(pdfSourceIds), JSON.stringify(showAfter).slice(0, 300));
  evidence.asset_move_identity = { asset_id: pdfAsset.asset_id, new_storage_path: showAfter.asset.storage_path, sources_preserved: true };

  // 7. Delete in Obsidian: reconcile removes active node without rewriting others.
  await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('00-Inbox/obsidian-batch-0.md');
    await globalThis.app.vault.delete(file);
  });
  await waitFor(async () => { try { await access(path.join(vault, '00-Inbox/obsidian-batch-0.md')); return false; } catch { return true; } }, 'Obsidian delete');
  const afterDelete = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const remaining = runJson(['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json']);
  check('Obsidian delete removes active node', afterDelete.deleted >= 1 && !remaining.some(node => node.path === '00-Inbox/obsidian-batch-0.md'), JSON.stringify({ report: afterDelete, paths: remaining.map(n => n.path) }));
  evidence.obsidian_delete = { deleted: afterDelete.deleted };

  // 8. Graph View opens in real Obsidian and renders the vault.
  const graphOpened = await page.evaluate(async () => {
    await globalThis.app.commands.executeCommandById('graph:open');
    await new Promise(resolve => setTimeout(resolve, 2000));
    const leaves = globalThis.app.workspace.getLeavesOfType('graph');
    return leaves.length;
  });
  check('Obsidian Graph View opens', graphOpened >= 1, graphOpened);
  await page.screenshot({ path: path.join(outDir, 'r51-obsidian-graph.png') });

  // 9. Batch modify outside Obsidian + duplicate reconcile idempotence.
  await rename(path.join(vault, '00-Inbox/obsidian-batch-1.md'), path.join(vault, '02-Areas/obsidian-batch-1.md'));
  await writeFile(path.join(vault, '00-Inbox/batch-external.md'), '# 外部批量\n\n中文 文件名 与空格.txt\n');
  const beforeIdle = await walk(vault);
  const reconcileOne = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const reconcileTwo = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  check('duplicate reconcile is idempotent', reconcileTwo.adopted === 0 && reconcileTwo.external_edits === 0 && reconcileTwo.deleted === 0, JSON.stringify({ one: reconcileOne, two: reconcileTwo }));
  evidence.idempotent_reconcile = true;
  check('reconcile does not rewrite arbitrary Vault files', JSON.stringify((await walk(vault)).filter(p => !p.includes('/.obsidian/') && !p.includes('/state/'))) === JSON.stringify(beforeIdle.filter(p => !p.includes('/.obsidian/'))), 'vault file set changed');

  // 10. Obsidian config untouched by MindSpace reconcile.
  const obsidianBefore = {};
  for (const file of await walk(path.join(vault, '.obsidian'))) obsidianBefore[path.relative(vault, file)] = sha(await readFile(file));
  runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  const obsidianAfter = {};
  for (const file of await walk(path.join(vault, '.obsidian'))) obsidianAfter[path.relative(vault, file)] = sha(await readFile(file));
  check('MindSpace reconcile leaves .obsidian config untouched', JSON.stringify(obsidianBefore) === JSON.stringify(obsidianAfter));
  evidence.obsidian_config_untouched = true;

  // 11. Restart Obsidian on the same isolated profile: notes still visible
  // and adoptions persist after restart.
  await stopObsidian();
  const afterRestart = runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  check('reconcile after Obsidian shutdown is idle', afterRestart.adopted === 0 && afterRestart.deleted === 0, JSON.stringify(afterRestart));
  page = await startObsidian();
  const restartedFiles = await waitFor(async () => page.evaluate(() => {
    const files = globalThis.app.vault.getFiles().map(file => file.path);
    return files.includes('01-Projects/obsidian-target.md') && files.includes('03-Knowledge/中文 空间 笔记.md') && files.includes('01-Projects/manual-zh.pdf') ? files : null;
  }), 'Obsidian restart file list');
  check('Obsidian restart shows MindSpace and Obsidian notes', restartedFiles.includes('01-Projects/obsidian-target.md') && restartedFiles.includes('03-Knowledge/中文 空间 笔记.md'));
  const afterRestartView = await page.evaluate(async () => {
    const file = globalThis.app.vault.getAbstractFileByPath('01-Projects/obsidian-target.md');
    return file ? await globalThis.app.vault.adapter.read(file.path) : null;
  });
  check('Obsidian restart reads MindSpace-edited content', afterRestartView.includes('MINDSPACE_EDIT_THREE'));
  await page.screenshot({ path: path.join(outDir, 'r51-obsidian-restarted.png') });
  evidence.restart_consistency = true;

  // 12. No MindSpace-created circular rewrite: content unchanged after idle reconcile.
  const finalHash = sha(await readFile(path.join(vault, '01-Projects/obsidian-target.md')));
  runJson(['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json']);
  check('idle reconcile produces no circular writes', sha(await readFile(path.join(vault, '01-Projects/obsidian-target.md'))) === finalHash);

  evidence.passed = true;
  await writeFile(path.join(outDir, 'r51-obsidian-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.error = error.message;
  await writeFile(path.join(outDir, 'r51-obsidian-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.error('OBSIDIAN_R51_VALIDATION_FAILED:', error.message);
  process.exitCode = 1;
} finally {
  await stopObsidian().catch(() => {});
  if (!process.env.LEVELER_KEEP_R51_OBSIDIAN) await rm(temp, { recursive: true, force: true }).catch(() => {});
}
