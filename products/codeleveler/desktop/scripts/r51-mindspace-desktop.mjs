// R5.1 Desktop product acceptance: real Electron + real Runtime + real
// configured Provider (DEEPSEEK_API_KEY via api_key_env), isolated
// HOME/Vault/workspace. Exercises the R5.1 Desktop entries end to end:
// Legacy -> enable MindSpace via UI -> real Coding Task capture/Dream/commit
// -> fresh-session recall -> backup/verify/UI-driven restore with displaced
// data -> Token/cost ledger tab (lanes, provider/model, time range) ->
// rollback and re-apply via UI -> reload persistence, at 1280x800 and
// 960x600 in both themes.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-r5-1/evidence/desktop-real');
assert.ok(process.env.DEEPSEEK_API_KEY?.trim(), 'DEEPSEEK_API_KEY is required for real-provider acceptance');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r51-real-'));
// Keep the workspace under a separate temporary root so a model exploring
// `..` from its workspace cannot discover the isolated HOME/Vault/state and
// bypass the real recall path.
const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-r51-real-work-')));
const home = path.join(temporary, 'home');
const workspace = path.join(workspaceRoot, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R5.1 real acceptance workspace\n\nThis project tracks its acceptance codenames.\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R5.1 Real Space', '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(init.status, 0, `mindspace init failed: ${init.stdout}\n${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(reconcile.status, 0, `mindspace reconcile failed: ${reconcile.stdout}\n${reconcile.stderr}`);
// Legacy memory sentinel: cutover/rollback must never move or delete it.
await mkdir(path.join(home, 'memory'), { recursive: true });
await writeFile(path.join(home, 'memory', 'topics.md'), 'legacy memory sentinel\n');
const configPath = path.join(home, 'config.toml');
const writeConfig = async enabled => writeFile(configPath, `lang = "zh"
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
enabled = ${enabled ? 'true' : 'false'}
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
await writeConfig(false);

const stamp = Date.now().toString(36).toUpperCase();
const zhCode = `LUMEN-${stamp}`;
const enCode = `VECTOR-${stamp}`;
const afterBackupToken = `AFTER_BACKUP_${stamp}`;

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
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120' };
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};
const shot = name => page.screenshot({ path: path.join(output, `${name}.png`) });
const mark = label => console.error(`[r51-real] ${label}`);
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
const submitTurnAndWait = async text => {
  const before = await page.locator('.message.assistant').count();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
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
  if (await page.locator('.knowledge-page').isVisible().catch(() => false)) return;
  await page.keyboard.press('Escape').catch(() => {});
  for (let attempt = 0; attempt < 5; attempt += 1) {
    await page.locator('#nav-knowledge').click({ force: true }).catch(() => {});
    try {
      await page.waitForSelector('.knowledge-page', { state: 'visible', timeout: 5000 });
      return;
    } catch { /* a stray overlay/swallowed click is retried */ }
  }
  throw new Error('knowledge page did not open');
};
const closeKnowledge = async () => {
  if (!(await page.locator('#entry-page').isVisible().catch(() => false))) return;
  await page.keyboard.press('Escape').catch(() => {});
  await page.locator('#nav-knowledge').click({ force: true });
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true, null, { timeout: 10000 });
};
const openTab = async label => {
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const clicked = await page.evaluate(text => {
      const button = [...document.querySelectorAll('.knowledge-tabs .entry-tab')]
        .find(node => node.textContent.replace(/\d+$/, '').trim() === text);
      if (!button) return false;
      button.click();
      return true;
    }, label);
    if (!clicked) { await new Promise(resolve => setTimeout(resolve, 200)); continue; }
    try {
      await page.waitForFunction(text => {
        const selected = document.querySelector('.knowledge-tabs .entry-tab[aria-selected="true"]');
        return selected && selected.textContent.replace(/\d+$/, '').trim() === text;
      }, label, { timeout: 3000 });
      return;
    } catch { /* the page re-rendered before the click landed; retry */ }
  }
  throw new Error(`could not switch to knowledge tab ${label}`);
};
const waitBanner = async (needle, timeout = 180000) => {
  await page.waitForFunction(text => document.querySelector('.knowledge-banner')?.textContent?.includes(text), needle, { timeout });
  return page.locator('.knowledge-banner').innerText();
};
const waitNoDetailLoading = async () => {
  await page.waitForFunction(() => {
    const detail = document.querySelector('.knowledge-proposal-detail');
    return detail && !detail.innerText.includes('正在读取提案详情') && !!detail.querySelector('h2');
  });
};
const waitForCutoverReady = async (buttonLabel, timeout = 60000) => {
  const card = page.locator('.knowledge-card').filter({ hasText: '记忆后端切换' });
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const button = card.getByRole('button', { name: buttonLabel, exact: true });
    if (await button.count() && await button.isEnabled()) return button;
    await card.getByRole('button', { name: '重新预检', exact: true }).click().catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 1500));
  }
  const text = await card.innerText().catch(() => '');
  throw new Error(`cutover button ${buttonLabel} never became enabled: ${text}`);
};
const setWindowSize = async (width, height) => {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows()[0];
    win.setContentSize(size.width, size.height);
  }, { width, height });
  await new Promise(resolve => setTimeout(resolve, 400));
};
const assertNoHorizontalOverflow = async label => {
  const overflow = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth - window.innerWidth,
    page: (() => {
      const node = document.querySelector('.knowledge-page');
      return node ? node.scrollWidth - node.clientWidth : 0;
    })(),
  }));
  assert.ok(overflow.doc <= 2, `${label}: document overflows horizontally by ${overflow.doc}px`);
  assert.ok(overflow.page <= 4, `${label}: knowledge page overflows horizontally by ${overflow.page}px`);
  return overflow;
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
  evidence.workspace_session = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  mark('session-ready');

  // 1. Inactive MindSpace (Legacy Memory active): the page still exposes
  // maintenance and usage tabs, and the enable preflight is ready.
  await openKnowledge();
  await page.waitForSelector('.knowledge-maintenance');
  const inactiveTabs = await page.locator('.knowledge-tabs .entry-tab').allInnerTexts();
  assert.deepEqual(inactiveTabs.map(text => text.trim()), ['备份与切换', 'Token 与成本']);
  const cutoverCard = page.locator('.knowledge-card').filter({ hasText: '记忆后端切换' });
  await page.waitForFunction(() => document.querySelector('.knowledge-card')?.innerText.includes('Legacy Memory'));
  await page.waitForFunction(() => !!document.querySelector('.knowledge-maintenance')?.innerText.match(/预检通过|预检阻断/));
  const enableButton = await waitForCutoverReady('启用 MindSpace');
  const preflightText = await cutoverCard.innerText();
  assert.match(preflightText, /Legacy Memory/);
  assert.match(preflightText, /MindSpace 已初始化/);
  assert.match(preflightText, /预检通过/);
  evidence.inactive_state = { tabs: inactiveTabs, preflight_summary: preflightText.slice(0, 400) };
  await shot('r51-01-legacy-cutover-1280x800');

  // 2. Enable MindSpace through the Desktop UI (confirm dialog).
  await enableButton.click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '启用 MindSpace', exact: true }).click();
  await waitBanner('启用 MindSpace完成');
  await page.waitForFunction(() => document.querySelector('.knowledge-tabs')?.innerText.includes('笔记'));
  assert.match(await readFile(configPath, 'utf8'), /enabled = true/);
  assert.equal(await readFile(path.join(home, 'memory/topics.md'), 'utf8'), 'legacy memory sentinel\n');
  await page.waitForFunction(() => document.querySelector('.knowledge-card')?.innerText.includes('MindSpace（mindspace）'));
  evidence.cutover_enable = await cutoverCard.innerText();
  mark('enabled-via-ui');
  await shot('r51-02-enabled-1280x800');

  // 3. Real Coding Tasks, capture/Dream, UI proposal approval + commit.
  await closeKnowledge();
  const zhPrompt = `请记录一条可长期复用的项目事实：本项目的 R5.1 真实验收中文代号是 ${zhCode}，验收入口是 \`cargo test -p leveler-app --test mindspace_r51_maintenance\`。请简短确认。`;
  const zhSettled = await submitTurnAndWait(zhPrompt);
  assert.ok(zhSettled.answer.trim().length > 0, 'real Chinese turn produced no answer');
  evidence.zh_turn_status = zhSettled.status;
  const enSettled = await submitTurnAndWait(`Please also record this reusable project fact: the R5.1 release verification English codename is ${enCode} and its acceptance command is \`cargo test -p leveler-app --test mindspace_r51_maintenance\`. Reply briefly.`);
  assert.ok(enSettled.answer.trim().length > 0, 'real English turn produced no answer');
  evidence.en_turn_status = enSettled.status;
  mark('real-turns-done');

  await openKnowledge();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-tabs .entry-tab')].some(node => node.textContent.trim().startsWith('审批中心')));
  await openTab('审批中心');
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: /^全部$/ }).click();
  const refreshButton = page.locator('.knowledge-page .entry-head button').first();
  const proposalDeadline = Date.now() + 240000;
  while (Date.now() < proposalDeadline && await page.locator('.knowledge-proposal-row').count() === 0) {
    await refreshButton.click().catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 4000));
  }
  assert.ok(await page.locator('.knowledge-proposal-row').count() > 0, 'no Organizer proposal appeared');
  evidence.proposals_seen = await page.locator('.knowledge-proposal-row').count();
  await shot('r51-03-proposals');

  const committed = [];
  for (const codename of [zhCode, enCode]) {
    let found = false;
    const deadline = Date.now() + 180000;
    while (Date.now() < deadline && !found) {
      const count = await page.locator('.knowledge-proposal-row').count();
      for (let index = 0; index < count; index += 1) {
        const row = page.locator('.knowledge-proposal-row').nth(index);
        await row.click();
        await waitNoDetailLoading();
        await new Promise(resolve => setTimeout(resolve, 700));
        const detailText = await page.locator('.knowledge-proposal-detail').innerText();
        if (!detailText.includes(codename)) continue;
        // An applied relation proposal's evidence can quote another fact that
        // mentions this codename. Only actionable proposals (pending approve
        // or approved-awaiting-commit) count for this commit step.
        const approve = page.locator('.knowledge-proposal-detail').getByRole('button', { name: '批准', exact: true });
        const commit = page.locator('.knowledge-proposal-detail').getByRole('button', { name: '提交应用', exact: true });
        if ((await approve.count()) === 0 && (await commit.count()) === 0) continue;
        found = true;
        assert.match(detailText, /目标预览与内容 Diff/);
        assert.match(detailText, /evidence:/);
        if (await approve.count()) {
          await approve.click();
          await page.waitForFunction(() => !!document.querySelector('.knowledge-proposal-detail')?.innerText.match(/提交应用|已应用|已拒绝|冲突/), null, { timeout: 30000 });
          await new Promise(resolve => setTimeout(resolve, 400));
        }
        if (await commit.count()) {
          await commit.click();
          await page.waitForFunction(() => {
            const detail = document.querySelector('.knowledge-proposal-detail');
            const banner = document.querySelector('.knowledge-banner')?.textContent ?? '';
            return detail?.innerText.includes('已应用') || /冲突/.test(banner) || /已拒绝/.test(detail?.innerText ?? '');
          }, null, { timeout: 120000 }).catch(() => {});
        }
        let located = null;
        const vaultDeadline = Date.now() + 120000;
        while (Date.now() < vaultDeadline) {
          located = await fileContaining(vault, codename);
          if (located) break;
          await new Promise(resolve => setTimeout(resolve, 1000));
        }
        assert.ok(located, `committed Vault file did not contain ${codename}`);
        committed.push(codename);
        mark(`committed:${codename}`);
        break;
      }
      if (!found) {
        await refreshButton.click().catch(() => {});
        await new Promise(resolve => setTimeout(resolve, 3000));
      }
    }
    assert.ok(found, `proposal containing ${codename} was not found and committed`);
  }
  evidence.committed = committed;

  // 4. Fresh session recalls both codenames (real provider recall brief).
  await closeKnowledge();
  await group.locator('.group-new').click();
  await page.waitForFunction(() => {
    const selected = document.querySelector('.session-row[aria-selected="true"]');
    return selected && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…' && document.querySelectorAll('.message.assistant').length === 0;
  });
  evidence.recall_session = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const recall = await submitTurnAndWait('这个项目在知识空间里记录的中文和英文 R5.1 验收代号分别是什么？请直接给出两个代号。');
  evidence.recall_answer_contains_zh = recall.answer.includes(zhCode);
  evidence.recall_answer_contains_en = recall.answer.includes(enCode);
  assert.ok(recall.answer.includes(zhCode) && recall.answer.includes(enCode), `fresh session recall missed codenames: ${recall.answer}`);
  mark('recall-ok');

  // 5. Backup -> verify -> modify Vault -> UI preflight -> restore.
  await openKnowledge();
  await openTab('备份与切换');
  const backupCard = page.locator('.knowledge-card').filter({ hasText: '一致备份与恢复' });
  await backupCard.getByRole('button', { name: '创建备份', exact: true }).click();
  await waitBanner('备份已创建');
  await page.waitForFunction(() => document.querySelectorAll('.knowledge-data-table .knowledge-data-row').length > 1);
  const backupRow = backupCard.locator('.knowledge-data-row').filter({ hasText: 'bk_' }).first();
  const backupId = (await backupRow.locator('.knowledge-data-cell').first().innerText()).trim();
  assert.ok(backupId.startsWith('bk_'), `unexpected backup id ${backupId}`);
  evidence.backup = { backup_id: backupId };
  await backupRow.getByRole('button', { name: '校验', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-maintenance')?.innerText.includes('备份校验'));
  await page.waitForFunction(() => document.querySelector('.knowledge-maintenance')?.innerText.includes('完整有效'));
  evidence.backup.verify_text = await backupCard.innerText();
  await shot('r51-04-backup-verified');

  // Create a note after the backup using the Desktop note editor.
  await openTab('笔记');
  await page.getByRole('button', { name: '新建笔记', exact: true }).click();
  await page.waitForSelector('dialog.knowledge-note-dialog[open]');
  const dialog = page.locator('dialog.knowledge-note-dialog');
  await dialog.locator('label').filter({ hasText: '标题' }).locator('input').fill('R5.1 恢复前新增笔记');
  await dialog.locator('label').filter({ hasText: '文件名' }).locator('input').fill('r51-after-backup');
  await dialog.locator('label').filter({ hasText: 'Markdown 正文' }).locator('textarea').fill(`# R5.1 恢复前新增\n\n${afterBackupToken}\n`);
  await dialog.getByRole('button', { name: '保存笔记', exact: true }).click();
  await page.waitForFunction(token => document.querySelector('.knowledge-markdown')?.innerText.includes(token), afterBackupToken);
  const afterBackupPath = path.join(vault, '00-Inbox', 'r51-after-backup.md');
  assert.match(await readFile(afterBackupPath, 'utf8'), new RegExp(afterBackupToken));

  await openTab('备份与切换');
  const restoreRow = backupCard.locator('.knowledge-data-row').filter({ hasText: backupId }).first();
  await restoreRow.getByRole('button', { name: '恢复预检', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-maintenance')?.innerText.includes('恢复预检'));
  await page.waitForFunction(() => !!document.querySelector('.knowledge-maintenance')?.innerText.match(/可恢复|预检阻断/));
  const replaceCheckbox = backupCard.locator('.knowledge-checkbox-row input[type="checkbox"]').first();
  await replaceCheckbox.check();
  await page.waitForFunction(() => !!document.querySelector('.knowledge-maintenance')?.innerText.match(/可恢复/), null, { timeout: 30000 });
  await page.waitForFunction(() => {
    const buttons = [...document.querySelectorAll('.knowledge-maintenance button')];
    const apply = buttons.find(button => button.textContent.includes('恢复备份并重建索引'));
    return apply && !apply.disabled;
  });
  await backupCard.getByRole('button', { name: '恢复备份并重建索引', exact: true }).click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '确认恢复', exact: true }).click();
  await waitBanner('恢复备份完成');
  await page.waitForFunction(() => document.querySelector('.knowledge-maintenance')?.innerText.includes('最近一次恢复结果'));
  const restoreText = await backupCard.innerText();
  assert.match(restoreText, /恢复完成/);
  assert.match(restoreText, /displaced Vault（保留）/);
  assert.equal(await readFile(afterBackupPath, 'utf8').catch(() => ''), '', 'post-backup note must be absent from restored Vault');
  const displaced = (await readdir(path.join(home, 'mindspace'))).filter(name => name.startsWith('.r5-pre-restore-vault-'));
  assert.ok(displaced.length >= 1, `expected displaced Vault directory, found ${displaced.join(',')}`);
  const displacedNote = await fileContaining(path.join(home, 'mindspace', displaced[0]), afterBackupToken);
  assert.ok(displacedNote, 'displaced Vault must retain the post-backup note');
  evidence.restore = { displaced_vault: displaced[0], restored_text: restoreText.slice(0, 700) };
  await shot('r51-05-restored');

  // 6. Token/cost ledger tab: real lanes, provider/model breakdown, cost
  // estimation (pricing configured) and time range switch.
  await openTab('Token 与成本');
  await page.waitForSelector('.knowledge-usage-total');
  await page.waitForFunction(() => {
    const card = [...document.querySelectorAll('.knowledge-card')].find(node => node.innerText.includes('按调用通道'));
    return card && card.innerText.includes('Agent 主任务');
  });
  const usageCard = page.locator('.knowledge-card').filter({ hasText: 'Token 与成本' });
  const usageText = await usageCard.innerText();
  assert.match(usageText, /Agent 主任务（round）/);
  assert.match(usageText, /Capture 记忆捕获（memory_capture）/);
  assert.match(usageText, /Dream \/ Organizer 整理（memory_dream）/);
  assert.match(usageText, /按 Provider/);
  assert.match(usageText, /deepseek/);
  assert.match(usageText, /按 Model/);
  assert.match(usageText, /deepseek-flash/);
  assert.match(usageText, /约 \$/);
  assert.ok(!usageText.includes('未配置模型定价或没有任何已计价请求'), 'configured pricing must produce an estimate, not unknown');
  evidence.usage = { text: usageText.slice(0, 1400), provider_breakdown: true, cost_estimated: true };
  const rangeSelect = usageCard.locator('select.knowledge-select');
  await rangeSelect.selectOption('today');
  await page.waitForFunction(() => document.querySelector('.knowledge-card select')?.value === 'today');
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-card button')].some(button => button.textContent.trim() === '刷新用量'));
  await new Promise(resolve => setTimeout(resolve, 500));
  assert.match(await usageCard.innerText(), /时间范围开始/);
  evidence.usage.range_switch = 'today';
  await shot('r51-06-usage-1280x800');

  // 7. Layout/theming checks at 1280x800 and 960x600 in dark and light.
  evidence.layout = {};
  for (const [width, height] of [[1600, 1000], [1280, 800], [960, 600]]) {
    await setWindowSize(width, height);
    for (const theme of ['dark', 'light']) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
      await new Promise(resolve => setTimeout(resolve, 250));
      const overflow = await assertNoHorizontalOverflow(`usage-${width}x${height}-${theme}`);
      await shot(`r51-usage-${width}x${height}-${theme}`);
      evidence.layout[`usage_${width}x${height}_${theme}`] = overflow;
    }
  }
  await openTab('备份与切换');
  await page.waitForFunction(() => document.querySelector('.knowledge-maintenance')?.innerText.includes('最近一次恢复结果'));
  for (const [width, height] of [[1600, 1000], [1280, 800], [960, 600]]) {
    await setWindowSize(width, height);
    for (const theme of ['dark', 'light']) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
      await new Promise(resolve => setTimeout(resolve, 250));
      const overflow = await assertNoHorizontalOverflow(`maintenance-${width}x${height}-${theme}`);
      await shot(`r51-maintenance-${width}x${height}-${theme}`);
      evidence.layout[`maintenance_${width}x${height}_${theme}`] = overflow;
    }
  }
  await setWindowSize(1280, 800);
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });

  // 8. Rollback to Legacy and re-apply through the UI; both backends' data
  // survive and the config switch matches the UI outcome.
  let rollbackButton = await waitForCutoverReady('回滚到 Legacy Memory');
  await rollbackButton.click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '回滚到 Legacy Memory', exact: true }).click();
  await waitBanner('回滚到 Legacy Memory完成');
  await page.waitForFunction(() => document.querySelector('.knowledge-card')?.innerText.includes('最近一次切换结果'));
  await page.waitForFunction(() => {
    const text = document.querySelector('.knowledge-card')?.innerText ?? '';
    return text.includes('当前生效后端\nLegacy Memory（legacy_memory）') && text.includes('MindSpace 开关\n关闭') && text.includes('启用 MindSpace 预检');
  });
  assert.match(await readFile(configPath, 'utf8'), /enabled = false/);
  assert.equal(await readFile(path.join(home, 'memory/topics.md'), 'utf8'), 'legacy memory sentinel\n');
  assert.ok(await fileContaining(vault, zhCode), 'MindSpace Vault data must be preserved after rollback');
  await page.waitForFunction(() => { const tabs = document.querySelector('.knowledge-tabs')?.innerText ?? ''; return tabs.includes('备份与切换') && tabs.includes('Token 与成本') && !tabs.includes('笔记'); });
  evidence.rollback_text = (await cutoverCard.innerText()).slice(0, 700);
  mark('rolled-back');
  await shot('r51-07-rolled-back');

  let reapplyButton = await waitForCutoverReady('启用 MindSpace');
  await reapplyButton.click();
  await page.locator('dialog.confirm-modal').getByRole('button', { name: '启用 MindSpace', exact: true }).click();
  await waitBanner('启用 MindSpace完成');
  await page.waitForFunction(() => document.querySelector('.knowledge-tabs')?.innerText.includes('笔记'));
  await page.waitForFunction(() => {
    const text = document.querySelector('.knowledge-card')?.innerText ?? '';
    return text.includes('当前生效后端\nMindSpace（mindspace）') && text.includes('MindSpace 开关\n已开启') && text.includes('回滚到 Legacy Memory 预检');
  });
  assert.match(await readFile(configPath, 'utf8'), /enabled = true/);
  evidence.reapply_text = (await cutoverCard.innerText()).slice(0, 700);
  mark('re-applied');

  // 9. Reload persistence: backend, backup list, restored note and usage.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await openKnowledge();
  await page.waitForSelector('.knowledge-page');
  await page.waitForFunction(() => document.querySelector('.knowledge-tabs')?.innerText.includes('笔记'));
  await openTab('备份与切换');
  await page.waitForFunction(id => document.querySelector('.knowledge-maintenance')?.innerText.includes(id), backupId, { timeout: 30000 });
  await openTab('Token 与成本');
  await page.waitForFunction(() => document.querySelector('.knowledge-usage-total')?.innerText.includes('请求次数'), null, { timeout: 30000 });
  await openTab('笔记');
  await page.waitForSelector('.knowledge-search');
  await page.locator('.knowledge-search').fill(zhCode);
  await page.waitForFunction(code => [...document.querySelectorAll('.knowledge-node-row')].some(node => node.innerText.includes(code)), zhCode, { timeout: 30000 });
  evidence.reload_persistence = true;
  await shot('r51-08-reload-persistence');

  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'r51-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  const text = await page?.locator('.knowledge-page').innerText().catch(() => '');
  Object.assign(evidence, { passed: false, error: error.message, banner, page_text: text.slice(0, 2000), page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'r51-real-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'r51-real-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  if (!process.env.LEVELER_KEEP_R51_REAL) {
    await rm(temporary, { recursive: true, force: true }).catch(() => {});
    await rm(workspaceRoot, { recursive: true, force: true }).catch(() => {});
  }
}
