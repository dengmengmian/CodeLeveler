// R4.1 real Desktop + real Provider acceptance for model-native vision/OCR:
// real Electron + bridge + Runtime, isolated HOME/Vault/workspace, real PNG
// and scanned PDF fixtures, real configured DeepSeek vision model, explicit
// consent dialog before upload, OCR / understanding results, text-layer page
// skip, source lineage, search and reload persistence.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, appendFile, rm } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const fixtures = process.env.LEVELER_R41_FIXTURES || path.join(repoRoot, 'docs/dev/mindspace-r4-1/fixtures');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-r4-1/evidence/desktop-real');
assert.ok(process.env.DEEPSEEK_API_KEY?.trim(), 'DEEPSEEK_API_KEY is required for real-provider acceptance');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r41-real-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const sourceDir = path.join(temporary, 'source');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(sourceDir, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R4.1 real acceptance workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R4.1 Real Space', '--json'], {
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
reliable_context = 786432
max_output_tokens = 65536
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
pricing = { input_usd_per_mtok = 0.1389, output_usd_per_mtok = 0.2778 }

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
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 6
recall_max_bytes = 6144
`, { mode: 0o600 });

const imageSource = path.join(sourceDir, '页面文字样本.png');
const scanSource = path.join(sourceDir, '扫描页样本.pdf');
const textPdfSource = path.join(sourceDir, '文本层手册.pdf');
spawnSync('cp', [path.join(fixtures, 'text-zh-p1.png'), imageSource]);
spawnSync('cp', [path.join(fixtures, 'scan-zh-p1.pdf'), scanSource]);
spawnSync('cp', [path.join(repoRoot, 'docs/dev/mindspace-r4/fixtures/manual-zh.pdf'), textPdfSource]);

const evidence = {
  scope: 'real configured vision provider (DEEPSEEK_API_KEY via api_key_env), real Electron+bridge+Runtime, isolated HOME/Vault, real PNG/PDF fixtures',
  space_id: spaceId,
  passed: false,
};
const errors = [];
let app;
let page;
let consentShotIndex = 0;
const mark = label => console.error(`[r41-real] ${label}`);
const shot = name => page.screenshot({ path: path.join(output, `${name}.png`) });
const sha256 = data => createHash('sha256').update(data).digest('hex');
const walkFiles = async dir => {
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  const files = [];
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) files.push(...await walkFiles(full));
    else files.push(full);
  }
  return files;
};
const openKnowledge = async () => {
  if (await page.locator('.knowledge-page').isVisible().catch(() => false)) return;
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-page');
};
const openTab = async label => {
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: new RegExp(label) }).click();
};
const importThroughDialog = async file => {
  await app.evaluate(({ dialog }, chosen) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [chosen] }); }, file);
  await page.getByRole('button', { name: '导入资料', exact: true }).click();
  await page.waitForFunction(folder => {
    const name = folder.split(/[\\/]/).pop();
    return [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes(name));
  }, file.split(/[\\/]/).pop(), { timeout: 60000 });
  await page.locator('.knowledge-asset-row').filter({ hasText: file.split(/[\\/]/).pop() }).first().click();
  await page.waitForSelector('.knowledge-asset-detail');
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('模型原生视觉解析'), null, { timeout: 30000 });
};
const waitCompletedVisual = async (needle) => {
  await page.waitForFunction(text => {
    const detail = document.querySelector('.knowledge-asset-detail');
    if (!detail) return false;
    const cards = [...detail.querySelectorAll('.knowledge-visual-row')];
    return cards.some(card => card.innerText.includes('分析完成') && card.innerText.includes(text));
  }, needle, { timeout: 240000 });
};
const confirmVisualConsent = async () => {
  const dialog = page.locator('.confirm-modal');
  await dialog.waitFor({ state: 'visible', timeout: 30000 });
  const text = await dialog.innerText();
  assert.match(text, /Provider \/ Model/i, text);
  assert.match(text, /deepseek/i, text);
  assert.match(text, /预计上传规模/i, text);
  assert.match(text, /估算|费用/i, text);
  assert.match(text, /model_derived|不可信数据/i, text);
  consentShotIndex += 1;
  await shot(`r41-consent-${consentShotIndex}`);
  return text;
};

try {
  mark('launch');
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120' };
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

  await openKnowledge();
  await openTab('资料');
  await page.waitForSelector('.knowledge-resources');

  // 1. Image OCR through the real UI, provider and consent boundary.
  await importThroughDialog(imageSource);
  const visionPanel = page.locator('.knowledge-asset-visual');
  await visionPanel.waitFor();
  const panelText = await visionPanel.innerText();
  assert.match(panelText, /deepseek\/deepseek-flash/, panelText);
  const previewBox = await page.locator('.knowledge-asset-preview').boundingBox();
  const visualBox = await visionPanel.boundingBox();
  evidence.split_layout = !!(previewBox && visualBox && previewBox.x < visualBox.x);
  if (!evidence.split_layout) {
    // narrow window may stack; verify both sections exist instead of requiring side-by-side
    assert.ok(previewBox && visualBox);
  }
  const imgOk = await page.locator('.knowledge-asset-preview img.knowledge-asset-image').evaluate(img => img.complete && img.naturalWidth > 0);
  assert.ok(imgOk, 'original image preview did not render');
  await page.getByRole('button', { name: '提取图片文字', exact: true }).click();
  const consentText = await confirmVisualConsent();
  evidence.consent_dialog_shown = true;
  evidence.consent_dialog_mentions_model = /deepseek/.test(consentText);
  await page.locator('.confirm-modal button.primary').click();
  mark('image-consent-confirmed');
  await waitCompletedVisual('ALPHA_R4_PDF');
  const imageDetail = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(imageDetail, /部署手册/);
  assert.match(imageDetail, /ALPHA_R4_PDF/);
  assert.match(imageDetail, /model_derived/);
  assert.match(imageDetail, /用量：/);
  assert.match(imageDetail, /requests|次请求/i);
  assert.match(imageDetail, /ocr/);
  await shot('r41-real-image-ocr');
  evidence.image_ocr = true;
  evidence.image_preview_and_result_visible = true;
  mark('image-ocr-complete');

  // 1b. Manual confirmation/correction through the existing note dialog and
  // KnowledgeCommitAuthority: the user edits the prefilled note, while the
  // original file and the model-derived visual result stay untouched.
  const originalAsset = (await walkFiles(vault)).find(file => file.endsWith('页面文字样本.png'));
  assert.ok(originalAsset, 'imported original asset not found in vault');
  const originalBefore = sha256(await readFile(originalAsset));
  const completedCard = page.locator('.knowledge-visual-row').filter({ hasText: 'ALPHA_R4_PDF' }).filter({ hasText: '分析完成' }).first();
  await completedCard.getByRole('button', { name: '以笔记确认/修正', exact: true }).click();
  const noteDialog = page.locator('.knowledge-note-dialog');
  await noteDialog.waitFor({ state: 'visible', timeout: 15000 });
  const prefillTitle = await noteDialog.locator('input[type="text"]').nth(1).inputValue();
  const prefillContent = await noteDialog.locator('textarea').inputValue();
  assert.match(prefillTitle, /确认\/修正/);
  assert.match(prefillContent, /来源资料：页面文字样本\.png/);
  assert.match(prefillContent, /model_derived/);
  assert.match(prefillContent, /ALPHA_R4_PDF/);
  assert.match(prefillContent, /deepseek/);
  const correctedTitle = '人工确认修正：页面文字样本 OCR';
  const correctedContent = prefillContent
    .replace('2026 年生效', '2027 年生效（用户人工修正）')
    + '\n- 用户确认：以上文字由人工核对并修正，原始模型输出仍保留在视觉解析记录中。\n';
  await noteDialog.locator('input[type="text"]').nth(1).fill(correctedTitle);
  await noteDialog.locator('textarea').fill(correctedContent);
  await noteDialog.locator('button.primary').click();
  await page.waitForFunction(() => {
    const heading = document.querySelector('.knowledge-viewer h2')?.innerText ?? '';
    return heading.includes('人工确认修正：页面文字样本 OCR');
  }, null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.knowledge-viewer')?.innerText.includes('历史版本（1）'), null, { timeout: 30000 });
  const viewerText = await page.locator('.knowledge-viewer').innerText();
  assert.match(viewerText, /修订 rev_/);
  assert.match(viewerText, /人工确认修正/);
  assert.match(viewerText, /2027 年生效（用户人工修正）/);
  assert.match(viewerText, /用户确认/);
  assert.match(viewerText, /model_derived/);
  assert.match(viewerText, /知识提案|user_note_created|user/);
  const notePathRelative = (await page.locator('.knowledge-viewer .knowledge-node-path').first().innerText()).trim();
  assert.ok(notePathRelative.endsWith('.md'), `unexpected note path: ${notePathRelative}`);
  const noteAbsolute = path.join(vault, notePathRelative);
  const noteInitial = await readFile(noteAbsolute, 'utf8');
  assert.match(noteInitial, /2027 年生效（用户人工修正）/);
  assert.match(noteInitial, /mkp_type: "?note"?/);
  // Revision detail is persisted through Commit Authority and readable.
  await page.locator('.knowledge-revision-row').first().click();
  await page.waitForSelector('.knowledge-revision-detail', { timeout: 15000 });
  assert.match(await page.locator('.knowledge-revision-detail').innerText(), /2027 年生效（用户人工修正）/);
  const originalAfter = sha256(await readFile(originalAsset));
  assert.equal(originalAfter, originalBefore, 'note confirmation must not modify original asset bytes');
  const legacyAfterNote = await walkFiles(path.join(home, 'memory'));
  assert.equal(legacyAfterNote.length, 0, `legacy memory files after note: ${legacyAfterNote.join(', ')}`);
  evidence.note_confirmation_e2e = true;
  evidence.note_source_lineage = true;
  evidence.note_revision_visible = true;
  evidence.note_original_asset_unchanged = true;
  evidence.note_legacy_memory_files = 0;
  await shot('r41-real-note-confirmed');
  mark('note-confirmed');

  // 1c. Stale base hash cannot overwrite a newer edit: simulate an external
  // concurrent edit while the UI editor is open, then try to save.
  await page.getByRole('button', { name: '编辑 Markdown', exact: true }).click();
  const editor = page.locator('textarea[aria-label="Markdown 编辑器"]');
  await editor.waitFor({ state: 'visible' });
  const staleDraft = `${await editor.inputValue()}\n- 过期草稿不能覆盖外部编辑（STALE_DRAFT_SHOULD_NOT_WRITE）\n`;
  await editor.fill(staleDraft);
  const externalLine = '- 外部并发编辑保留（EXTERNAL_CONCURRENT_EDIT）';
  await appendFile(noteAbsolute, `\n${externalLine}\n`);
  await page.locator('.knowledge-viewer-actions button.primary').click();
  await page.waitForSelector('.knowledge-conflict', { timeout: 30000 });
  const conflictText = await page.locator('.knowledge-conflict').innerText();
  assert.match(conflictText, /保存冲突：未覆盖任何一方内容/);
  const afterConflictFile = await readFile(noteAbsolute, 'utf8');
  assert.ok(afterConflictFile.includes(externalLine), 'external edit was lost after stale save');
  assert.ok(!afterConflictFile.includes('STALE_DRAFT_SHOULD_NOT_WRITE'), 'stale draft overwrote newer content');
  evidence.note_cas_stale_hash_rejected = true;
  evidence.note_cas_conflict_text = conflictText.slice(0, 400);
  await shot('r41-real-note-cas-conflict');
  await page.getByRole('button', { name: '重新加载服务器版本', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('.knowledge-conflict'), null, { timeout: 30000 });
  mark('note-cas-verified');

  // Return to the asset detail: model output is still labeled model-derived and
  // distinct from the user's corrected note.
  await openTab('资料');
  await page.locator('.knowledge-asset-row').filter({ hasText: '页面文字样本.png' }).first().click();
  await waitCompletedVisual('ALPHA_R4_PDF');
  const detailAfterNote = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailAfterNote, /model_derived/);
  assert.match(detailAfterNote, /ALPHA_R4_PDF/);
  assert.ok(!detailAfterNote.includes('2027 年生效（用户人工修正）'), 'visual analysis row must keep original model output');
  evidence.note_model_result_distinct = true;

  // Search indexed OCR text from the same single index.
  await page.locator('.knowledge-resources .knowledge-search').first().fill('ALPHA_R4_PDF');
  await page.waitForFunction(() => document.querySelector('.knowledge-pane-title')?.innerText.includes('资料搜索结果'), null, { timeout: 30000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('页面文字样本.png')), null, { timeout: 30000 });
  evidence.image_ocr_search_hit = true;
  await page.locator('.knowledge-resources .knowledge-search').first().fill('');
  await page.waitForFunction(() => !document.querySelector('.knowledge-pane-title')?.innerText.includes('资料搜索结果'), null, { timeout: 30000 });
  mark('search-hit');

  // 2. Scanned PDF page OCR (local render → vision model).
  await importThroughDialog(scanSource);
  const pageInput = page.locator('.knowledge-asset-visual input[aria-label="PDF 页面范围"]');
  await pageInput.fill('1');
  await page.getByRole('button', { name: '提取扫描文字', exact: true }).click();
  await confirmVisualConsent();
  await page.locator('.confirm-modal button.primary').click();
  mark('scan-consent-confirmed');
  await waitCompletedVisual('ALPHA_R4_PDF');
  const scanDetail = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(scanDetail, /第 1 页|page 1/);
  assert.match(scanDetail, /model_derived/);
  assert.match(scanDetail, /ocr/);
  await shot('r41-real-scan-ocr');
  evidence.scanned_pdf_ocr = true;
  mark('scan-ocr-complete');

  // 3. Text-layer PDF: OCR skips genuinely text-layer pages.
  await importThroughDialog(textPdfSource);
  await page.locator('.knowledge-asset-visual input[aria-label="PDF 页面范围"]').fill('1-2');
  await page.getByRole('button', { name: '提取扫描文字', exact: true }).click();
  await page.waitForFunction(() => {
    const text = document.querySelector('.knowledge-banner')?.innerText ?? '';
    return text.includes('跳过') || text.includes('文本层') || text.includes('skipped_text_layer');
  }, null, { timeout: 30000 });
  const skipBanner = await page.locator('.knowledge-banner').innerText();
  evidence.text_pdf_skip_banner = skipBanner;
  const textPdfVisualRows = await page.locator('.knowledge-asset-visual .knowledge-visual-row').count();
  assert.equal(textPdfVisualRows, 0, 'text-layer OCR must not create provider requests');
  evidence.text_layer_pdf_skips_vision_ocr = true;
  await shot('r41-real-text-pdf-skip');
  mark('text-pdf-skipped');

  // 4. Image understanding with a user question.
  await page.locator('.knowledge-asset-row').filter({ hasText: '页面文字样本.png' }).first().click().catch(async () => {
    await page.locator('.knowledge-resources .knowledge-search').first().fill('页面文字样本');
    await page.waitForSelector('.knowledge-asset-row');
    await page.locator('.knowledge-asset-row').filter({ hasText: '页面文字样本.png' }).first().click();
  });
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('页面文字样本.png'), null, { timeout: 30000 });
  await page.locator('.knowledge-asset-visual input[aria-label="视觉理解问题"]').fill('这张页面图片主要写了什么？');
  await page.getByRole('button', { name: '理解图片内容', exact: true }).click();
  await confirmVisualConsent();
  await page.locator('.confirm-modal button.primary').click();
  mark('understand-consent-confirmed');
  await page.waitForFunction(() => {
    const cards = [...document.querySelectorAll('.knowledge-asset-visual .knowledge-visual-row')];
    return cards.some(card => card.innerText.includes('图片内容理解') && card.innerText.includes('分析完成'));
  }, null, { timeout: 240000 });
  const understandDetail = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(understandDetail, /这张页面主要包含|部署手册|ALPHA_R4_PDF/);
  assert.match(understandDetail, /模型解释|视觉描述/);
  assert.match(understandDetail, /对问题的回答/);
  await shot('r41-real-understand');
  evidence.image_understanding = true;
  mark('understand-complete');

  // Reload persistence of analyses and results.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await openKnowledge();
  await openTab('资料');
  await page.locator('.knowledge-asset-row').filter({ hasText: '页面文字样本.png' }).first().click();
  await waitCompletedVisual('ALPHA_R4_PDF');
  const reloadedAssetText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(reloadedAssetText, /model_derived/);
  assert.ok(!reloadedAssetText.includes('2027 年生效（用户人工修正）'));
  await openTab('笔记');
  await page.locator('.knowledge-node-row').filter({ hasText: '人工确认修正：页面文字样本 OCR' }).first().click();
  await page.waitForFunction(() => {
    const viewer = document.querySelector('.knowledge-viewer')?.innerText ?? '';
    return viewer.includes('人工确认修正：页面文字样本 OCR') && viewer.includes('外部并发编辑保留') && viewer.includes('model_derived');
  }, null, { timeout: 30000 });
  evidence.note_reload_persistence = true;
  evidence.reload_persistence = true;
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r41-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  const detail = await page?.locator('.knowledge-asset-detail').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, detail: detail.map(text => text.slice(0, 4000)), page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r41-real-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r41-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (!process.env.LEVELER_KEEP_R41_REAL) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
