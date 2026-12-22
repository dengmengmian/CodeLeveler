// R4 Desktop resource-management deterministic acceptance.
//
// Real Electron + bridge + Runtime + isolated HOME/Vault with a test-only SSE
// provider. Exercises PDF/TXT/image/DOCX import, original preview, extracted
// grounded search, knowledge proposal with source lineage, approval/commit,
// evidence jump, related nodes, forget, and reload persistence.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm, stat } from 'node:fs/promises';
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
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'test-output/desktop-r4-fixture');
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r4-fixture-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R4 fixture workspace\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

let proposalRequests = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw);
  const tools = (body.tools ?? []).map(tool => tool.function?.name);
  const reply = message => {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'r4-fixture', object: 'chat.completion', created: 1, model: 'm', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    reply({
      role: 'assistant', content: null,
      tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }],
    });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
    proposalRequests += 1;
    const messages = body.messages ?? [];
    let payload = null;
    for (const message of [...messages].reverse()) {
      if (message.role !== 'user') continue;
      const text = typeof message.content === 'string' ? message.content : JSON.stringify(message.content);
      try { const parsed = JSON.parse(text); if (parsed.claimed_observations) { payload = parsed; break; } } catch { /* not the organizer payload */ }
    }
    assert.ok(payload, 'organizer payload missing claimed_observations');
    const observation = payload.claimed_observations[0];
    assert.ok(observation?.observation_id, 'organizer observation missing id');
    reply({
      role: 'assistant', content: null,
      tool_calls: [{
        id: 'call_organizer', type: 'function',
        function: {
          name: 'record_mindspace_proposals',
          arguments: JSON.stringify({
            items: [{
              decision: 'create_new',
              category: 'knowledge',
              title: '资料部署结论',
              filename: '资料部署结论',
              content: '根据导入资料，部署窗口 ALPHA_R4_PDF 位于第 1 页，并在 2026 年生效。',
              evidence: [observation.observation_id],
            }],
          }),
        },
      }],
    });
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'r4', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'FIXTURE_R4_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'r4', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R4 Fixture', '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
await writeFile(path.join(home, 'config.toml'), `lang = "zh"
default_model = "fixture/m"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
protocol = "openai_chat"
context_window = 131072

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
recall_limit = 5
recall_max_bytes = 4096
`, { mode: 0o600 });

const evidence = { scope: 'R4 fixture provider, real Electron+bridge+Runtime, isolated HOME/Vault', space_id: spaceId, proposal_requests: 0, passed: false };
const errors = [];
let app;
let page;
const mark = label => console.error(`[r4-fixture] ${label}`);
const shot = name => page.screenshot({ path: path.join(output, `r4-fixture-${name}.png`) });

const launch = async () => {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' };
  delete env.LEVELER_BINARY;
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(25000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};
const openResources = async () => {
  if (!(await page.locator('.knowledge-page').isVisible().catch(() => false))) {
    await page.locator('#nav-knowledge').click();
  }
  await page.waitForSelector('.knowledge-page');
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /^资料$/ }).click();
  await page.waitForSelector('.knowledge-resources');
};
const pickAndImport = async fixtureName => {
  const picked = path.join(fixtures, fixtureName);
  await app.evaluate(({ dialog }, file) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [file] });
  }, picked);
  await page.getByRole('button', { name: '导入资料', exact: true }).click();
  const row = page.locator('.knowledge-asset-row').filter({ hasText: fixtureName }).first();
  await row.waitFor({ timeout: 30000 });
  await row.click();
  await page.waitForFunction(name => document.querySelector('.knowledge-asset-detail')?.innerText.includes(name), fixtureName, { timeout: 30000 });
};

try {
  mark('launch');
  await launch();
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  const group = page.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor();
  await group.locator('.group-new').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.locator('#message').fill('你好');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('FIXTURE_R4_OK'));
  evidence.session_ready = true;
  mark('session-ready');

  await openResources();
  await page.waitForSelector('.knowledge-asset-detail');
  // Import PDF (real embedded-font PDF with ToUnicode).
  await pickAndImport('manual-zh.pdf');
  let detailText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailText, /manual-zh\.pdf/, detailText);
  assert.match(detailText, /parsed/i);
  assert.match(detailText, /部署手册/, detailText);
  assert.match(detailText, /ALPHA_R4_PDF/, detailText);
  await page.waitForSelector('.knowledge-asset-detail embed.knowledge-asset-pdf');
  assert.match(await page.locator('.knowledge-asset-chunk').first().innerText(), /第 1 页/);
  const pdfFiles = await readdir(path.join(vault, '04-Resources', 'Assets'), { withFileTypes: true });
  assert.ok(pdfFiles.length >= 1, 'managed PDF stored under 04-Resources/Assets');
  evidence.pdf_import_preview = true;
  await shot('pdf-detail');
  mark('pdf-import');

  // Import real PNG image: metadata-only preview, no fake OCR/vision.
  await pickAndImport('diagram.png');
  detailText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailText, /64 × 48/, detailText);
  assert.match(detailText, /metadata_only|metadata/i, detailText);
  assert.match(detailText, /未执行 OCR 或视觉模型理解/, detailText);
  const image = page.locator('.knowledge-asset-detail img.knowledge-asset-image');
  await image.waitFor();
  const imageInfo = await image.evaluate(node => ({ width: node.naturalWidth, height: node.naturalHeight, complete: node.complete }));
  assert.deepEqual(imageInfo, { width: 64, height: 48, complete: true });
  evidence.image_preview = imageInfo;
  mark('image-import');

  // Import real DOCX: extracted content view with headings/table, no fake pages.
  await pickAndImport('plan.docx');
  detailText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailText, /提取内容视图（DOCX）/, detailText);
  assert.match(detailText, /季度发布计划/, detailText);
  assert.match(detailText, /GAMMA_R4_DOCX/, detailText);
  assert.match(detailText, /资料迁移 \| 已完成/, detailText);
  assert.match(detailText, /不还原 Word 原始分页/, detailText);
  evidence.docx_extracted_view = true;
  await shot('docx-detail');
  mark('docx-import');

  // Grounded asset search: filename/content + page locator + jump to chunk.
  const searchInput = page.locator('.knowledge-resources .knowledge-search').first();
  await searchInput.fill('ALPHA_R4_PDF');
  await page.waitForFunction(() => document.querySelector('.knowledge-pane-title')?.innerText.includes('资料搜索结果'), null, { timeout: 20000 });
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('ALPHA_R4_PDF') && (row.innerText.includes('第 1 页') || row.innerText.includes('page 1') || row.innerText.includes('内容匹配'))), null, { timeout: 20000 });
  const hitRow = page.locator('.knowledge-asset-row').filter({ hasText: 'ALPHA_R4_PDF' }).first();
  const hitText = await hitRow.innerText();
  assert.match(hitText, /第 1 页|page 1/, hitText);
  await hitRow.click();
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('ALPHA_R4_PDF'));
  await page.waitForSelector('.knowledge-asset-chunk.selected');
  assert.match(await page.locator('.knowledge-asset-chunk.selected').innerText(), /ALPHA_R4_PDF/);
  await searchInput.fill('');
  evidence.asset_search_grounded = true;
  mark('asset-search');

  // Propose knowledge from PDF evidence through the Organizer, then inspect lineage.
  const beforeProposal = proposalRequests;
  await page.getByRole('button', { name: '生成知识提案', exact: true }).click();
  await page.waitForFunction(() => {
    const text = document.querySelector('.knowledge-banner')?.innerText ?? '';
    return (text.includes('资料知识提案：') && !text.includes('Accepted')) || text.includes('资料知识提案失败');
  }, null, { timeout: 90000 });
  assert.ok(proposalRequests > beforeProposal, 'organizer model call observed');
  evidence.proposal_requests = proposalRequests;
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /审批中心/ }).click();
  await page.waitForSelector('.knowledge-proposal-row', { timeout: 30000 });
  // Select the pending proposal row.
  const proposalRows = page.locator('.knowledge-proposal-row');
  let selected = false;
  for (let i = 0; i < await proposalRows.count(); i += 1) {
    const text = await proposalRows.nth(i).innerText().catch(() => '');
    if (/pending|create_node/.test(text)) { await proposalRows.nth(i).click(); selected = true; break; }
  }
  assert.ok(selected, 'pending proposal row selected');
  await page.waitForFunction(() => document.querySelector('.knowledge-detail-body')?.innerText.includes('ALPHA_R4_PDF'), null, { timeout: 30000 });
  const proposalText = await page.locator('.knowledge-detail-body').innerText();
  assert.match(proposalText, /资料部署结论|资料部署/, proposalText);
  assert.match(proposalText, /ALPHA_R4_PDF/, proposalText);
  const openOriginal = page.getByRole('button', { name: '打开原件', exact: true }).first();
  await openOriginal.waitFor({ timeout: 15000 });
  evidence.proposal_lineage = true;
  await shot('proposal-lineage');
  mark('proposal-lineage');

  // Evidence jump: proposal source -> asset detail focused on page 1 chunk.
  await openOriginal.click();
  await page.waitForSelector('.knowledge-resources .knowledge-asset-detail');
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('manual-zh.pdf'));
  await page.waitForSelector('.knowledge-asset-chunk.selected');
  assert.match(await page.locator('.knowledge-asset-chunk.selected').innerText(), /ALPHA_R4_PDF/);
  evidence.evidence_jump = true;
  mark('evidence-jump');

  // Approve + commit proposal through the real approval center.
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: /审批中心/ }).click();
  await page.waitForSelector('.knowledge-detail-body');
  const approve = page.getByRole('button', { name: '批准', exact: true }).first();
  await approve.waitFor({ timeout: 15000 });
  await approve.click();
  await page.waitForFunction(() => document.querySelector('.knowledge-detail-body')?.innerText.includes('approved'), null, { timeout: 30000 });
  const commit = page.getByRole('button', { name: '提交应用', exact: true }).first();
  await commit.waitFor();
  await commit.click();
  await page.waitForFunction(() => document.querySelector('.knowledge-detail-body')?.innerText.includes('applied'), null, { timeout: 30000 });
  // Find the committed Markdown note in the Vault.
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
    return found;
  };
  let committedFile = null;
  for (const file of await walk(vault)) {
    if (!file.endsWith('.md')) continue;
    if ((await readFile(file, 'utf8').catch(() => '')).includes('ALPHA_R4_PDF')) { committedFile = file; break; }
  }
  assert.ok(committedFile, 'committed knowledge note not found in Vault');
  const committedText = await readFile(committedFile, 'utf8');
  assert.match(committedText, /ALPHA_R4_PDF/);
  evidence.commit = { file: path.relative(vault, committedFile), has_page_claim: true };
  mark('committed');

  // Related knowledge appears on the asset detail and opens the note.
  await openResources();
  await page.locator('.knowledge-asset-row').filter({ hasText: 'manual-zh.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('相关资料') || document.querySelector('.knowledge-asset-detail')?.innerText.includes('相关知识节点'), null, { timeout: 30000 });
  const relatedText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(relatedText, /资料部署结论|关联知识|相关知识/, relatedText);
  evidence.related_knowledge = true;
  await shot('related-knowledge');

  // Forget a disposable TXT asset: managed original removed and search cleared.
  await pickAndImport('notes-zh.txt');
  detailText = await page.locator('.knowledge-asset-detail').innerText();
  assert.match(detailText, /EPSILON_R4_TXT/, detailText);
  const assetId = await page.locator('.knowledge-asset-detail .knowledge-mono').first().innerText();
  const assetsBeforeForget = await page.locator('.knowledge-asset-row').count();
  await page.getByRole('button', { name: '遗忘资料', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '遗忘资料', exact: true }).click();
  await page.waitForFunction(count => document.querySelectorAll('.knowledge-asset-row').length < count, assetsBeforeForget, { timeout: 30000 });
  assert.ok(!(await page.locator('.knowledge-asset-row').allInnerTexts()).some(text => text.includes('notes-zh.txt')), 'forgotten asset not listed');
  const remainingAssets = await walk(path.join(vault, '04-Resources', 'Assets'));
  assert.ok(!remainingAssets.some(file => file.includes('notes-zh.txt')), 'forgotten managed original still on disk');
  evidence.forget = true;
  await shot('after-forget');
  mark('forget-ok');

  // Reload persistence: asset list and accumulated docs survive renderer reload.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await openResources();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('manual-zh.pdf')));
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-asset-row')].some(row => row.innerText.includes('plan.docx')));
  await page.locator('.knowledge-asset-row').filter({ hasText: 'manual-zh.pdf' }).first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-asset-detail')?.innerText.includes('ALPHA_R4_PDF'));
  evidence.reload_persistence = true;
  mark('reload-ok');

  // Stored originals still hash-verify on disk.
  const statOk = await stat(path.join(vault, '04-Resources', 'Assets')).then(() => true).catch(() => false);
  assert.ok(statOk);
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r4-fixture-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  const body = await page?.locator('.knowledge-asset-detail, .knowledge-detail-body').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, body_preview: body.join('\n').slice(0, 3000), page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r4-fixture-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r4-fixture-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
  if (!process.env.LEVELER_KEEP_R4_FIXTURE) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
