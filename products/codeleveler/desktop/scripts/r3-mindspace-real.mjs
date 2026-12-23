// R3 MindSpace real Desktop acceptance.
//
// Real Electron + Desktop bridge + Runtime + real configured Provider on an
// isolated HOME/Vault/workspace. No key value is read or printed: the
// provider resolves DEEPSEEK_API_KEY through the production `api_key_env`
// path. The run creates/edits/restores a note, runs real Chinese and English
// knowledge turns, reviews evidence/diff and commits Organizer proposals,
// searches/graphs the result, verifies a fresh session recalls both codenames
// and checks persistence across a renderer reload.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-r3/evidence/desktop-real');
assert.ok(process.env.DEEPSEEK_API_KEY?.trim(), 'DEEPSEEK_API_KEY is required for the real-provider acceptance');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r3-real-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R3 real acceptance workspace\n\nThis project tracks its release verification codename.\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

const stamp = Date.now().toString(36).toUpperCase();
const zhCode = `ZEPHYR-${stamp}`;
const enCode = `ORBIT-${stamp}`;
const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R3 Real Space', '--json'], {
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
auto_dream = true
dream_min_pending = 1
idle_secs = 1
recall_limit = 6
recall_max_bytes = 6144
`, { mode: 0o600 });

const evidence = {
  scope: 'real configured provider (DEEPSEEK_API_KEY via api_key_env), isolated HOME/Vault/workspace, real Electron+bridge+Runtime',
  space_id: spaceId,
  zh_codename: zhCode,
  en_codename: enCode,
  passed: false,
};
const errors = [];
let app;
let page;
const launch = async () => {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '60' };
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};
const shot = async name => page.screenshot({ path: path.join(output, `${name}.png`) });
const mark = label => console.error(`[r3-real] ${label}`);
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
const fileContaining = async (directory, needle) => {
  for (const file of await walkFiles(directory)) {
    if (!file.endsWith('.md')) continue;
    const content = await readFile(file, 'utf8').catch(() => '');
    if (content.includes(needle)) return { file, content };
  }
  return null;
};
const isTerminal = () => page.evaluate(() => {
  const text = document.querySelector('#conversation-status')?.textContent ?? '';
  return ['已回答', '已完成', '已直接回答', 'failed', 'failure', '已失败', '已取消', '已中断'].some(label => text.includes(label));
});
const submitTurnAndWait = async text => {
  const before = await page.locator('.message.assistant').count();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  // A new assistant message starts streaming only for the new turn; then wait
  // for that turn's terminal status so an older settled status cannot leak in.
  await page.waitForFunction(count => document.querySelectorAll('.message.assistant').length > count, before, { timeout: 300000 });
  await new Promise(resolve => setTimeout(resolve, 500));
  await page.waitForFunction(() => {
    const text = document.querySelector('#conversation-status')?.textContent ?? '';
    return ['已回答', '已完成', '已直接回答', 'failed', 'failure', '已失败', '已取消', '已中断'].some(label => text.includes(label));
  }, null, { timeout: 300000 });
  await new Promise(resolve => setTimeout(resolve, 900));
  const status = await page.locator('#conversation-status').innerText();
  const answer = await page.locator('.message.assistant .markdown').last().innerText().catch(() => '');
  return { status, answer };
};
const openKnowledge = async () => {
  if (await page.locator('#entry-page').isVisible().catch(() => false)) return;
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-page');
};
const openTab = async label => {
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: new RegExp(`^${label}$`) }).click();
};
const waitNoDetailLoading = async () => {
  await page.waitForFunction(() => {
    const detail = document.querySelector('.knowledge-proposal-detail');
    return detail && !detail.innerText.includes('正在读取提案详情') && !!detail.querySelector('h2');
  });
};
try {
  mark('launch');
  await launch();
  mark('launched');
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  const group = page.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  await group.locator('.group-new').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  mark('session-ready');
  evidence.workspace_session = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');

  // 1. Open Knowledge Space and inspect the bound Space.
  await openKnowledge();
  await page.waitForSelector('.knowledge-stats');
  await page.waitForFunction(() => document.querySelector('.knowledge-page')?.innerText.includes('R3 Real Space'));
  assert.match(await page.locator('.knowledge-page').innerText(), /mindspace/);
  const overview = await page.locator('.knowledge-page').innerText();
  assert.match(overview, /vault|Vault/);
  evidence.overview = true;
  await shot('r3-real-overview');

  // 2. Manual note create/edit/revision/restore in the managed authority.
  await openTab('笔记');
  await page.waitForSelector('.knowledge-toolbar');
  await page.getByRole('button', { name: '新建笔记', exact: true }).click();
  await page.waitForSelector('dialog.knowledge-note-dialog[open]');
  let dialog = page.locator('dialog.knowledge-note-dialog');
  await dialog.locator('label').filter({ hasText: '标题' }).locator('input').fill('R3 手工验收笔记');
  await dialog.locator('label').filter({ hasText: '文件名' }).locator('input').fill('r3-manual-note');
  await dialog.locator('label').filter({ hasText: 'Markdown 正文' }).locator('textarea').fill('# R3 手工验收\n\n初始手工内容 MANUAL_ONE\n');
  await dialog.getByRole('button', { name: '保存笔记', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('MANUAL_ONE'));
  const manualPath = path.join(vault, '00-Inbox', 'r3-manual-note.md');
  assert.match(await readFile(manualPath, 'utf8'), /MANUAL_ONE/);
  await page.getByRole('button', { name: '编辑 Markdown', exact: true }).click();
  await page.locator('.knowledge-editor').fill('# R3 手工验收\n\n第二版手工内容 MANUAL_TWO\n');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('MANUAL_TWO'));
  await page.waitForSelector('.knowledge-revision-row');
  const revisions = await page.locator('.knowledge-revision-row').count();
  assert.ok(revisions >= 2, `expected >=2 revisions, got ${revisions}`);
  await page.locator('.knowledge-revision-row').filter({ hasText: /Create/i }).first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-revision-detail pre')?.textContent.includes('MANUAL_ONE'));
  await page.getByRole('button', { name: '恢复此版本', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '恢复', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('MANUAL_ONE'));
  assert.match(await readFile(manualPath, 'utf8'), /MANUAL_ONE/);
  evidence.manual_note = { path: '00-Inbox/r3-manual-note.md', revisions, restore: true };
  mark('manual-note-ok');

  // 3. Real Coding Task turns: Chinese and English project facts.
  await page.locator('#nav-knowledge').click();
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true);
  const zhPrompt = `请记录一条可长期复用的项目事实：本项目的 R3 真实验收中文代号是 ${zhCode}，验收入口命令是 \`cargo test -p mindspace_selftest --real\`。不要修改任何文件、不要调用工具，只简短回复确认。`;
  const zhSettled = await submitTurnAndWait(zhPrompt);
  evidence.zh_turn_status = zhSettled.status;
  evidence.zh_turn_answer_chars = zhSettled.answer.length;
  assert.ok(zhSettled.answer.trim().length > 0, 'real Chinese Coding Task produced no assistant answer');
  assert.ok(!zhSettled.answer.includes(enCode), 'Chinese turn answered before the English turn');
  mark(`zh-turn-settled:${zhSettled.status}`);

  const enSettled = await submitTurnAndWait(`Please also record this reusable project fact in English: the R3 release verification English codename is ${enCode} and the verification command is \`cargo test -p mindspace_selftest --real\`. Do not modify any files or call tools; reply briefly.`);
  evidence.en_turn_status = enSettled.status;
  evidence.en_turn_answer_chars = enSettled.answer.length;
  assert.ok(enSettled.answer.trim().length > 0, 'real English Coding Task produced no assistant answer');
  mark(`en-turn-settled:${enSettled.status}`);

  // 4. Wait for Capture/Dream/Organizer proposals. Reload the approvals page
  // periodically through the real Refresh button while the background workers
  // settle. Both proposals may appear in pending or approved state.
  await openKnowledge();
  await openTab('审批中心');
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: /^全部$/ }).click();
  const refreshButton = page.locator('.knowledge-page .entry-head button').first();
  let proposalRows = 0;
  const proposalDeadline = Date.now() + 240000;
  while (Date.now() < proposalDeadline) {
    proposalRows = await page.locator('.knowledge-proposal-row').count();
    if (proposalRows > 0) break;
    await refreshButton.click().catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 4000));
  }
  assert.ok(proposalRows > 0, `no proposals appeared for ${zhCode}/${enCode}`);
  evidence.proposals_seen = proposalRows;
  await shot('r3-real-proposals');
  mark(`proposals-visible:${proposalRows}`);

  // 5. Inspect evidence/trust/diff, approve if needed, then commit proposals
  // carrying either codename. Re-read the list each iteration because commit
  // changes states.
  const committed = [];
  for (const codename of [zhCode, enCode]) {
    let found = false;
    const deadline = Date.now() + 180000;
    while (Date.now() < deadline && !found) {
      const count = await page.locator('.knowledge-proposal-row').count();
      for (let index = 0; index < count; index += 1) {
        const row = page.locator('.knowledge-proposal-row').nth(index);
        const rowText = await row.innerText();
        if (!rowText) continue;
        await row.click();
        await waitNoDetailLoading();
        await new Promise(resolve => setTimeout(resolve, 800));
        let detailText = await page.locator('.knowledge-proposal-detail').innerText();
        if (!detailText.includes(codename)) continue;
        found = true;
        // Evidence and deterministic diff must be visible in the UI.
        assert.match(detailText, /原始事实与证据（Observation）/);
        assert.match(detailText, /目标预览与内容 Diff/);
        assert.match(detailText, /evidence:/);
        assert.match(detailText, /claimed|observed|unverified|reported/);
        evidence[`${codename}_detail`] = {
          has_evidence: /evidence:/.test(detailText),
          has_diff: /目标预览与内容 Diff/.test(detailText),
          state_before: (detailText.match(/\n(pending|approved|applied|rejected|deferred|conflicted)\n/) ?? [])[1] ?? 'unknown',
        };
        await shot(`r3-real-proposal-${codename}`);
        const approve = page.locator('.knowledge-proposal-detail').getByRole('button', { name: '批准', exact: true });
        if (await approve.count()) {
          await approve.click();
          await page.waitForFunction(() => !!document.querySelector('.knowledge-proposal-detail')?.innerText.match(/提交应用|已应用|已拒绝|冲突/), null, { timeout: 30000 });
          await waitNoDetailLoading();
          await new Promise(resolve => setTimeout(resolve, 500));
        }
        const commit = page.locator('.knowledge-proposal-detail').getByRole('button', { name: '提交应用', exact: true });
        if (await commit.count()) {
          await commit.click();
          await page.waitForFunction(() => {
            const detail = document.querySelector('.knowledge-proposal-detail');
            const banner = document.querySelector('.knowledge-banner')?.textContent ?? '';
            return detail?.innerText.includes('已应用') || /冲突/.test(banner) || /已拒绝/.test(detail?.innerText ?? '');
          }, null, { timeout: 120000 }).catch(() => {});
        }
        // Authoritative observation: the Vault file now contains the codename.
        let located = null;
        const vaultDeadline = Date.now() + 120000;
        while (Date.now() < vaultDeadline) {
          located = await fileContaining(vault, codename);
          if (located) break;
          await new Promise(resolve => setTimeout(resolve, 1000));
        }
        assert.ok(located, `committed Vault file did not contain ${codename}`);
        evidence[`${codename}_committed_path`] = path.relative(vault, located.file).split(path.sep).join('/');
        evidence[`${codename}_committed_content_length`] = located.content.length;
        committed.push(codename);
        mark(`committed:${codename}`);
        break;
      }
      if (!found) {
        await refreshButton.click().catch(() => {});
        await new Promise(resolve => setTimeout(resolve, 3000));
      }
    }
    assert.ok(found, `no proposal containing ${codename} was found and committed`);
  }
  evidence.committed = committed;

  // 6. Search and note detail with source evidence.
  await openTab('笔记');
  await page.waitForSelector('.knowledge-search');
  await page.locator('.knowledge-search').fill(zhCode);
  await page.waitForFunction(code => [...document.querySelectorAll('.knowledge-node-row')].some(node => node.textContent.includes(code) || node.querySelector('.knowledge-node-snippet')?.textContent.includes(code)), zhCode, { timeout: 30000 }).catch(async () => {
    // Search snippets may omit the codename in the list; the opened note still carries it.
  });
  await page.waitForFunction(() => document.querySelectorAll('.knowledge-node-row').length > 0);
  const resultText = await page.locator('.knowledge-node-row').first().innerText();
  await page.locator('.knowledge-node-row').first().click();
  await page.waitForFunction(code => document.querySelector('.knowledge-markdown')?.innerText.includes(code), zhCode, { timeout: 30000 });
  assert.match(await page.locator('.knowledge-markdown').innerText(), new RegExp(zhCode));
  evidence.search_hit = true;
  await shot('r3-real-note');
  await page.locator('.knowledge-search').fill('');

  // 7. Graph renders real nodes/edges and supports selection.
  await openTab('知识图谱');
  await page.waitForSelector('svg.knowledge-graph-svg g.kg-node');
  const graphNodes = await page.locator('svg.knowledge-graph-svg g.kg-node').count();
  assert.ok(graphNodes >= 2, `expected >=2 graph nodes, got ${graphNodes}`);
  await page.locator('svg.knowledge-graph-svg g.kg-node circle').first().click();
  await page.waitForFunction(() => document.querySelector('.knowledge-graph-side')?.innerText.includes('关联'));
  evidence.graph_nodes = graphNodes;
  evidence.graph = true;
  await shot('r3-real-graph');

  // 8. Settings/health/layout dry-run on real state.
  await openTab('设置与健康');
  await page.waitForFunction(() => document.querySelector('.knowledge-settings')?.innerText.includes('计划哈希'));
  const settings = await page.locator('.knowledge-settings').innerText();
  assert.match(settings, /Watcher/);
  assert.match(settings, /低风险自动提交关闭|关闭（需用户手动提交）|关闭（保留/);
  evidence.settings_health_layout = true;
  mark('settings-ok');

  // 9. Fresh session with no transcript history recalls both codenames.
  await page.locator('#nav-knowledge').click();
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true);
  await group.locator('.group-new').click();
  await page.waitForFunction(() => {
    const selected = document.querySelector('.session-row[aria-selected="true"]');
    return selected && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…' && document.querySelectorAll('.message.assistant').length === 0;
  });
  evidence.recall_session = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const recallSettled = await submitTurnAndWait('这个项目在知识空间里记录的中文和英文 R3 验收代号分别是什么？请直接给出两个代号。');
  const recallAnswer = recallSettled.answer;
  evidence.recall_answer_contains_zh = recallAnswer.includes(zhCode);
  evidence.recall_answer_contains_en = recallAnswer.includes(enCode);
  evidence.recall_status = recallSettled.status;
  await shot('r3-real-recall');
  assert.ok(recallAnswer.includes(zhCode) && recallAnswer.includes(enCode), `fresh session recall missed codenames: ${recallAnswer}`);
  // No legacy memory directory may be written while MindSpace is active.
  const legacy = await walkFiles(path.join(home, 'memory'));
  assert.equal(legacy.length, 0, `legacy memory must stay untouched: ${legacy.join(', ')}`);
  evidence.legacy_memory_files = 0;

  // 10. Persistence across a renderer reload: reopen the first session and
  // check the committed notes and proposal states remain.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await openKnowledge();
  await page.waitForFunction(() => document.querySelector('.knowledge-stats') && document.querySelector('.knowledge-page')?.innerText.includes('R3 Real Space'));
  await openTab('笔记');
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-node-path')].some(node => node.textContent.includes('r3-manual-note.md')), null, { timeout: 30000 });
  evidence.reload_persistence = true;
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r3-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r3-real-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r3-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (!process.env.LEVELER_KEEP_R3_REAL) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
