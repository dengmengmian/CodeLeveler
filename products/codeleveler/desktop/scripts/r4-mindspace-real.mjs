// R4 real Desktop acceptance: real configured Provider (DEEPSEEK_API_KEY via
// api_key_env), real Electron + bridge + Runtime, real PDF fixture, real
// Organizer proposal with page-grounded source lineage, approval/commit,
// search/jump to original page, fresh-session recall and reload persistence.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const fixtures = process.env.LEVELER_R4_FIXTURES || path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-r4/evidence/desktop-real');
assert.ok(process.env.DEEPSEEK_API_KEY?.trim(), 'DEEPSEEK_API_KEY is required for real-provider acceptance');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r4-real-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R4 real acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R4 Real Space', '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
await writeFile(path.join(home, 'config.toml'), `lang = "zh"
default_model = "deepseek/deepseek-flash"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
max_output_tokens = 65536
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "${spaceId}"
auto_capture = true
auto_dream = false
dream_min_pending = 1
idle_secs = 120
recall_limit = 6
recall_max_bytes = 6144
`, { mode: 0o600 });

const evidence = {
  scope: 'real configured provider (DEEPSEEK_API_KEY via api_key_env), isolated HOME/Vault/workspace, real Electron+bridge+Runtime',
  space_id: spaceId,
  passed: false,
};
const errors = [];
let app;
let page;
const mark = label => console.error(`[r4-real] ${label}`);
const shot = name => page.screenshot({ path: path.join(output, `${name}.png`) });
const walkFiles = async directory => {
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
const fileContaining = async (directory, needles) => {
  for (const file of await walkFiles(directory)) {
    if (!file.endsWith('.md')) continue;
    const content = await readFile(file, 'utf8').catch(() => '');
    if (needles.some(needle => content.includes(needle))) return { file, content };
  }
  return null;
};
const openKnowledge = async () => {
  if (await page.locator('.knowledge-page').isVisible().catch(() => false)) return;
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-page');
};
const openTab = async label => {
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: new RegExp(label) }).click();
};
const submitTurnAndWait = async text => {
  const before = await page.locator('.message.assistant').count();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  await page.waitForFunction(count => document.querySelectorAll('.message.assistant').length > count, before, { timeout: 300000 });
  await new Promise(resolve => setTimeout(resolve, 500));
  await page.waitForFunction(() => {
    const status = document.querySelector('#conversation-status')?.textContent ?? '';
    return ['已回答', '已完成', '已直接回答', 'failed', 'failure', '已失败', '已取消', '已中断'].some(label => status.includes(label));
  }, null, { timeout: 300000 });
  await new Promise(resolve => setTimeout(resolve, 800));
  return {
    status: await page.locator('#conversation-status').innerText(),
    answer: await page.locator('.message.assistant .markdown').last().innerText().catch(() => ''),
  };
};
try {
  mark('launch');
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '60' };
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  const group = page.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor();
  await group.locator('.group-new').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  mark('session-ready');

  // Import the real 2-page Chinese PDF through the native-picker seam.
  await openKnowledge();
  await openTab('资料');
  await page.waitForSelector('.knowledge-resources');
  const fixturePdf = path.join(fixtures, 'manual-zh.pdf');
  await app.evaluate(({ dialog }, file) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [file] }); }, fixturePdf);
  await page.getByRole('button', { name: '导入资料', exact: true }).click();
  await page.waitForSelector('.knowledge-asset-row', { timeout: 60000 });
  await page.locator('.knowledge-asset-row').filter({ hasText: 'manual-zh.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('ALPHA_R4_PDF'), null, { timeout: 60000 });
  let detailText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailText, /parsed/i, detailText);
  assert.match(detailText, /部署手册 第一页/, detailText);
  assert.match(detailText, /第 1 页/, detailText);
  const assetId = await page.locator('.knowledge-asset-detail .knowledge-mono').first().innerText();
  evidence.asset_id = assetId;
  evidence.pdf_import_parse_preview = true;
  await shot('r4-real-pdf-detail');
  mark('pdf-imported');

  // Ask the real Organizer to analyze bounded page-grounded evidence.
  const focusInput = page.locator('.knowledge-asset-proposal input.knowledge-search');
  await focusInput.fill('部署窗口 ALPHA_R4_PDF 第几页');
  let proposalCreated = false;
  for (let attempt = 1; attempt <= 2 && !proposalCreated; attempt += 1) {
    await page.getByRole('button', { name: '生成知识提案', exact: true }).click();
    await page.waitForFunction(() => {
      const text = document.querySelector('.knowledge-banner')?.innerText ?? '';
      return (text.includes('资料知识提案：') && !text.includes('Accepted')) || text.includes('资料知识提案失败');
    }, null, { timeout: 300000 });
    const banner = await page.locator('.knowledge-banner').innerText();
    evidence[`proposal_attempt_${attempt}`] = banner;
    if (banner.includes('created')) proposalCreated = true;
    else await new Promise(resolve => setTimeout(resolve, 2000));
  }
  assert.ok(proposalCreated, `real organizer produced no proposal: ${JSON.stringify(evidence)}`);
  mark('proposal-created');

  await openTab('审批中心');
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: /^全部$/ }).click();
  await page.waitForSelector('.knowledge-proposal-row', { timeout: 60000 });
  let found = false;
  let committed = null;
  for (let index = 0; index < await page.locator('.knowledge-proposal-row').count(); index += 1) {
    const row = page.locator('.knowledge-proposal-row').nth(index);
    await row.click();
    await page.waitForFunction(() => !!document.querySelector('.knowledge-detail-body h2'), null, { timeout: 30000 });
    await new Promise(resolve => setTimeout(resolve, 500));
    const text = await page.locator('.knowledge-detail-body').innerText();
    if (!/ALPHA_R4_PDF|部署窗口|2026/.test(text)) continue;
    found = true;
    assert.match(text, /原始事实与证据（Observation）/);
    assert.match(text, /目标预览与内容 Diff/);
    const jump = page.getByRole('button', { name: '打开原件', exact: true }).first();
    await jump.waitFor({ timeout: 15000 });
    evidence.proposal_evidence_and_lineage = true;
    await shot('r4-real-proposal-detail');
    const approve = page.locator('.knowledge-detail-body').getByRole('button', { name: '批准', exact: true });
    if (await approve.count()) {
      await approve.click();
      await page.waitForFunction(() => document.querySelector('.knowledge-detail-body')?.innerText.includes('approved'), null, { timeout: 30000 });
    }
    const commit = page.locator('.knowledge-detail-body').getByRole('button', { name: '提交应用', exact: true });
    if (await commit.count()) {
      await commit.click();
      await page.waitForFunction(() => document.querySelector('.knowledge-detail-body')?.innerText.includes('applied'), null, { timeout: 60000 });
    }
    for (let attempt = 0; attempt < 30 && !committed; attempt += 1) {
      committed = await fileContaining(vault, ['ALPHA_R4_PDF', '2026-12-22', '部署窗口']);
      if (!committed) await new Promise(resolve => setTimeout(resolve, 1000));
    }
    assert.ok(committed, 'committed knowledge note not found in Vault');
    evidence.committed_file = path.relative(vault, committed.file).split(path.sep).join('/');
    evidence.committed_has_reference = /ALPHA_R4_PDF|2026|部署/.test(committed.content);
    break;
  }
  assert.ok(found, 'no real-provider proposal with document evidence found');
  mark('committed');

  // Evidence jump from the proposal opens the asset at the grounded page/chunk.
  await openTab('审批中心');
  await page.waitForSelector('.knowledge-proposal-row');
  const targetRow = page.locator('.knowledge-proposal-row').filter({ hasText: /create_node|update_node/ }).first();
  await targetRow.click().catch(() => {});
  await page.waitForFunction(() => !!document.querySelector('.knowledge-detail-body h2'), null, { timeout: 30000 });
  const jump = page.getByRole('button', { name: '打开原件', exact: true }).first();
  await jump.waitFor({ timeout: 15000 });
  await jump.click();
  await page.waitForSelector('.knowledge-resources .knowledge-asset-detail');
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('manual-zh.pdf'));
  await page.waitForSelector('.knowledge-asset-chunk.selected');
  assert.match(await page.locator('.knowledge-asset-chunk.selected').innerText(), /ALPHA_R4_PDF/);
  evidence.evidence_jump_to_page = true;
  mark('evidence-jump');

  // Explicit asset search returns page 1 grounding and is usable from the UI.
  await page.locator('.knowledge-resources .knowledge-search').first().fill('ALPHA_R4_PDF');
  await page.waitForFunction(() => document.querySelector('.knowledge-pane-title')?.innerText.includes('资料搜索结果'), null, { timeout: 30000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('第 1 页') || row.innerText.includes('page 1')), null, { timeout: 30000 });
  evidence.asset_search_page = 1;
  mark('asset-search');

  // Fresh session (no transcript) recalls the document evidence from prompt.
  await page.locator('#nav-knowledge').click();
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true);
  await group.locator('.group-new').click();
  await page.waitForFunction(() => {
    const selected = document.querySelector('.session-row[aria-selected="true"]');
    return selected && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…' && document.querySelectorAll('.message.assistant').length === 0;
  });
  const recall = await submitTurnAndWait('知识空间里的资料《manual-zh.pdf》中，ALPHA_R4_PDF 出现在第几页？请引用来源。');
  evidence.recall_status = recall.status;
  evidence.recall_answer = recall.answer.slice(0, 1000);
  assert.ok(recall.answer.trim().length > 0, 'real recall answer empty');
  assert.match(recall.answer, /1|一|第一页|ALPHA_R4_PDF/, `recall answer ungrounded: ${recall.answer}`);
  evidence.real_provider_recall = true;
  await shot('r4-real-recall');
  mark('recall-ok');

  const legacy = await walkFiles(path.join(home, 'memory'));
  assert.equal(legacy.length, 0, `legacy memory files: ${legacy.join(', ')}`);
  evidence.legacy_memory_files = 0;

  // Reload persistence.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await openKnowledge();
  await openTab('资料');
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('manual-zh.pdf')), null, { timeout: 30000 });
  evidence.reload_persistence = true;
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r4-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r4-real-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r4-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (!process.env.LEVELER_KEEP_R4_REAL) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
