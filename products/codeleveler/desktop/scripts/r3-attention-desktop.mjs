// R3 Attention Desktop deterministic acceptance.
//
// Real Electron + bridge + Runtime on an isolated HOME/Vault with a test-only
// tool-call provider. Dream returns no_op + defer + conflict; the UI must show
// only the persisted defer/conflict issues, allow settle/reopen/ignore and
// controlled reassessment, and keep those states across a reload.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-r3/evidence/attention-desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-r3-attention-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await writeFile(path.join(workspace, 'README.md'), '# R3 attention fixture\n');
spawnSync('git', ['init', '-q'], { cwd: workspace });
spawnSync('git', ['add', '.'], { cwd: workspace });
spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

function findPayload(value) {
  if (typeof value === 'string') {
    try {
      const parsed = JSON.parse(value);
      if (parsed && typeof parsed === 'object' && 'organizer_prompt_version' in parsed) return parsed;
    } catch { /* not a bare JSON payload */ }
    const key = '"organizer_prompt_version"';
    const keyAt = value.indexOf(key);
    const start = keyAt < 0 ? -1 : value.lastIndexOf('{', keyAt);
    if (start < 0) return null;
    let depth = 0;
    let inString = false;
    let escaped = false;
    for (let i = start; i < value.length; i += 1) {
      const ch = value[i];
      if (inString) {
        if (escaped) escaped = false;
        else if (ch === '\\') escaped = true;
        else if (ch === '"') inString = false;
        continue;
      }
      if (ch === '"') inString = true;
      else if (ch === '{') depth += 1;
      else if (ch === '}') {
        depth -= 1;
        if (depth === 0) {
          try { return JSON.parse(value.slice(start, i + 1)); } catch { return null; }
        }
      }
    }
    return null;
  }
  if (Array.isArray(value)) {
    for (const item of value) { const found = findPayload(item); if (found) return found; }
    return null;
  }
  if (value && typeof value === 'object') {
    for (const item of Object.values(value)) { const found = findPayload(item); if (found) return found; }
  }
  return null;
}

const requests = { turns: 0, captures: 0, organizers: 0 };
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw);
  const tools = (body.tools ?? []).map(tool => tool.function?.name);
  const jsonTool = (name, args) => {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      id: `r3-${name}`, object: 'chat.completion', created: 1, model: 'm',
      choices: [{
        index: 0,
        message: {
          role: 'assistant', content: null,
          tool_calls: [{ id: `call_${name}`, type: 'function', function: { name, arguments: JSON.stringify(args) } }],
        },
        finish_reason: 'tool_calls',
      }],
      usage: { prompt_tokens: 100, completion_tokens: 30 },
    }));
  };
  if (tools.includes('record_memory_observations')) {
    requests.captures += 1;
    jsonTool('record_memory_observations', {
      outcome: 'observations',
      observations: [{
        type: 'project',
        topic_hint: 'Deployment',
        statement: 'The deployment cadence might change to weekly.',
        keywords: ['deployment', 'cadence'],
        aliases: [],
        body: null,
      }],
    });
    return;
  }
  if (tools.includes('record_mindspace_proposals')) {
    requests.organizers += 1;
    const payload = findPayload(body.messages ?? body);
    const captureFile = payload?.claimed_observations?.[0]?.capture_file;
    const nodeId = payload?.similar_existing_nodes?.[0]?.node_id;
    if (!captureFile || (requests.organizers === 1 && !nodeId)) {
      jsonTool('record_mindspace_proposals', { items: [{ decision: 'no_op', reason: 'fixture missing target', evidence: [captureFile ?? 'missing'] }] });
      return;
    }
    if (requests.organizers === 1) {
      jsonTool('record_mindspace_proposals', {
        items: [
          { decision: 'no_op', reason: 'no durable value', evidence: [captureFile] },
          { decision: 'defer', reason: 'evidence is uncertain', evidence: [captureFile] },
          { decision: 'conflict', node_id: nodeId, reason: 'contradicts the existing rule', evidence: [captureFile] },
          {
            decision: 'create_new',
            category: 'inbox',
            title: 'Deployment cadence draft',
            filename: 'deployment-cadence-draft',
            content: 'The deployment cadence might change to weekly.',
            evidence: [captureFile],
          },
        ],
      });
    } else {
      jsonTool('record_mindspace_proposals', {
        items: [{ decision: 'no_op', reason: 'reassessed no durable change', evidence: [captureFile] }],
      });
    }
    return;
  }
  requests.turns += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: `FIXTURE_OK_${requests.turns}` }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'r3', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

const vault = path.join(home, 'mindspace', 'vault');
const state = path.join(home, 'mindspace', 'state');
const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', 'R3 Attention', '--json'], {
  env: { ...process.env, LEVELER_HOME: home }, encoding: 'utf8', timeout: 30000,
});
assert.equal(init.status, 0, `init failed: ${init.stderr}`);
const spaceId = JSON.parse(init.stdout).space_id;
await writeFile(path.join(home, 'config.toml'), `lang = "en"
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
auto_dream = true
dream_min_pending = 1
idle_secs = 1
recall_limit = 5
recall_max_bytes = 4096
`, { mode: 0o600 });

const evidence = { scope: 'fixture tool-call provider, isolated HOME/Vault, real Electron+bridge+Runtime', space_id: spaceId, passed: false };
const errors = [];
let app;
let page;
const mark = label => console.error(`[r3-attention] ${label}`);
const launch = async () => {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30' };
  delete env.LEVELER_DESKTOP_EXE;
  env.LEVELER_BINARY = binary;
  app = await electron.launch(desktopLaunchOptions({ root, profile: path.join(temporary, 'profile'), env }));
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};
const openTab = async label => {
  await page.locator('.knowledge-tabs .entry-tab').filter({ hasText: label }).first().click();
};
const selectIssueFilter = async label => {
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: new RegExp(`^${label}$`) }).click();
};
const waitIssueRow = async text => {
  await page.waitForFunction(value => [...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes(value)), text, { timeout: 60000 });
};
const clickIssueRow = async text => {
  const row = page.locator('.knowledge-issue-row').filter({ hasText: text }).first();
  await row.click();
  await page.waitForFunction(() => {
    const detail = document.querySelector('.knowledge-detail-body');
    return detail && detail.querySelector('h2') && !detail.innerText.includes('正在读取待处理详情');
  });
  await new Promise(resolve => setTimeout(resolve, 400));
};
const actionButton = name => page.locator('.knowledge-detail-body').getByRole('button', { name, exact: true });
try {
  mark('launch');
  await launch();
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  const group = page.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor();
  await group.locator('.group-new').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');

  // Existing note for the conflict target.
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-stats');
  await openTab('笔记');
  await page.waitForSelector('.knowledge-toolbar');
  await page.getByRole('button', { name: '新建笔记', exact: true }).click();
  const dialog = page.locator('dialog.knowledge-note-dialog');
  await dialog.waitFor();
  await dialog.locator('select').selectOption('03-Knowledge');
  await dialog.locator('label').filter({ hasText: '标题' }).locator('input').fill('Deployment Cadence Policy');
  await dialog.locator('label').filter({ hasText: '文件名' }).locator('input').fill('deployment-cadence');
  await dialog.locator('label').filter({ hasText: 'Markdown 正文' }).locator('textarea').fill('Deployment cadence is monthly.');
  await dialog.getByRole('button', { name: '保存笔记', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.knowledge-markdown')?.innerText.includes('Deployment cadence is monthly'));
  assert.match(await readFile(path.join(vault, '03-Knowledge', 'deployment-cadence.md'), 'utf8'), /monthly/);

  // One turn triggers Capture then Dream; the mock Organizer returns
  // no_op + defer + conflict.
  await page.locator('#nav-knowledge').click();
  await page.waitForFunction(() => document.querySelector('#entry-page')?.hidden === true);
  await page.locator('#message').fill('The deployment cadence might change to weekly.');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('FIXTURE_OK_1'), null, { timeout: 60000 });
  const deadline = Date.now() + 60000;
  while (Date.now() < deadline && (requests.captures < 1 || requests.organizers < 1)) await new Promise(resolve => setTimeout(resolve, 500));
  assert.ok(requests.captures >= 1 && requests.organizers >= 1, `capture/dream did not run: ${JSON.stringify(requests)}`);
  evidence.organizer_first = requests.organizers;
  mark(`dream-done captures=${requests.captures} organizers=${requests.organizers}`);

  // Attention tab: only defer and conflict exist (no_op excluded).
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-page');
  await openTab('待处理');
  await page.waitForSelector('.knowledge-attention');
  await waitIssueRow('evidence is uncertain');
  await waitIssueRow('contradicts the existing rule');
  const openRows = await page.locator('.knowledge-issue-row').count();
  assert.equal(openRows, 2, `expected exactly defer+conflict open issues, got ${openRows}`);
  evidence.open_issues = openRows;
  mark('issues-visible-2');

  // Conflict: ignore, verify under ignored filter, reopen.
  await clickIssueRow('contradicts the existing rule');
  let detailText = await page.locator('.knowledge-detail-body').innerText();
  assert.match(detailText, /原始 Observation/);
  assert.match(detailText, /evidence:/);
  assert.match(detailText, /contradicts the existing rule/);
  await actionButton('忽略').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('contradicts the existing rule')));
  await selectIssueFilter('已忽略');
  await waitIssueRow('contradicts the existing rule');
  await clickIssueRow('contradicts the existing rule');
  await actionButton('重新打开').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('contradicts the existing rule')));
  await selectIssueFilter('待处理');
  await waitIssueRow('contradicts the existing rule');
  evidence.conflict_ignore_reopen = true;
  mark('conflict-ignore-reopen');

  // Defer: defer -> deferred filter -> reopen -> controlled reassessment (no_op => resolved).
  await clickIssueRow('evidence is uncertain');
  await actionButton('暂缓').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('evidence is uncertain')));
  await selectIssueFilter('已暂缓');
  await waitIssueRow('evidence is uncertain');
  await clickIssueRow('evidence is uncertain');
  await actionButton('重新打开').click();
  await page.waitForFunction(() => ![...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('evidence is uncertain')));
  await selectIssueFilter('待处理');
  await waitIssueRow('evidence is uncertain');
  await clickIssueRow('evidence is uncertain');
  await actionButton('重新评估').click();
  await page.waitForFunction(() => (document.querySelector('.knowledge-banner')?.textContent ?? '').includes('重新评估完成'), null, { timeout: 60000 });
  await selectIssueFilter('已解决');
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('resolved') && row.textContent.includes('defer')), null, { timeout: 60000 });
  evidence.defer_reassessed_resolved = true;
  mark('defer-reassessed');

  // Approval center: pending proposal -> approve -> human file appears ->
  // commit reports conflict without overwriting the human bytes; conflict
  // actions are visible and keeping the human version changes nothing.
  await openTab('审批中心');
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: /^全部$/ }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-proposal-row')].some(row => row.textContent.includes('deployment-cadence-draft')), null, { timeout: 60000 });
  const proposalRow = page.locator('.knowledge-proposal-row').filter({ hasText: 'deployment-cadence-draft' }).first();
  await proposalRow.click();
  await page.waitForFunction(() => {
    const detail = document.querySelector('.knowledge-proposal-detail');
    return detail && detail.querySelector('h2') && !detail.innerText.includes('正在读取提案详情');
  });
  await new Promise(resolve => setTimeout(resolve, 500));
  let proposalDetail = await page.locator('.knowledge-proposal-detail').innerText();
  assert.match(proposalDetail, /原始事实与证据（Observation）/);
  assert.match(proposalDetail, /目标预览与内容 Diff/);
  assert.match(proposalDetail, /pending|approved/);
  evidence.proposal_state_before = proposalDetail.includes('\napproved\n') ? 'approved' : 'pending';
  const approve = page.locator('.knowledge-proposal-detail').getByRole('button', { name: '批准', exact: true });
  if (await approve.count()) {
    await approve.click();
    await page.waitForSelector('.knowledge-proposal-detail button:has-text("提交应用")', { timeout: 30000 });
  }
  const conflictFile = path.join(vault, '00-Inbox', 'deployment-cadence-draft.md');
  await writeFile(conflictFile, '# Human version\n\nHUMAN_OVERRIDE_KEEP\n');
  await page.locator('.knowledge-proposal-detail').getByRole('button', { name: '提交应用', exact: true }).click();
  await page.waitForFunction(() => {
    const detail = document.querySelector('.knowledge-proposal-detail');
    return detail?.innerText.includes('conflicted') && [...detail.querySelectorAll('button')].some(button => button.textContent.includes('预留') || button.textContent.includes('保留人工版本'));
  }, null, { timeout: 60000 }).catch(async () => {
    await page.waitForFunction(() => document.querySelector('.knowledge-proposal-detail')?.innerText.includes('conflicted'), null, { timeout: 60000 });
  });
  assert.match(await readFile(conflictFile, 'utf8'), /HUMAN_OVERRIDE_KEEP/);
  proposalDetail = await page.locator('.knowledge-proposal-detail').innerText();
  assert.match(proposalDetail, /conflicted/);
  assert.match(proposalDetail, /保留人工版本/);
  assert.match(proposalDetail, /基于最新内容重新创建受控提案/);
  await page.locator('.knowledge-proposal-detail').getByRole('button', { name: '保留人工版本', exact: true }).click();
  assert.match(await readFile(conflictFile, 'utf8'), /HUMAN_OVERRIDE_KEEP/);
  await page.waitForFunction(() => (document.querySelector('.knowledge-banner')?.textContent ?? '').includes('未覆盖任何内容'));
  evidence.approval_conflict_no_overwrite = true;
  evidence.conflict_actions_visible = true;
  await page.screenshot({ path: path.join(output, 'approval-conflict.png') });
  mark('proposal-conflict-ui');

  // Persistence across renderer reload.
  await page.reload();
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.waitForSelector('.session-row');
  await page.locator('.session-row').first().click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
  await page.locator('#nav-knowledge').click();
  await page.waitForSelector('.knowledge-page');
  await openTab('待处理');
  await page.waitForSelector('.knowledge-attention');
  await selectIssueFilter('已解决');
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-issue-row')].some(row => row.textContent.includes('resolved') && row.textContent.includes('defer')), null, { timeout: 60000 });
  await selectIssueFilter('待处理');
  await waitIssueRow('contradicts the existing rule');
  await openTab('审批中心');
  await page.locator('.knowledge-filter-tabs .entry-tab').filter({ hasText: /^冲突$/ }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.knowledge-proposal-row')].some(row => row.textContent.includes('deployment-cadence-draft') && row.textContent.includes('conflicted')), null, { timeout: 60000 });
  evidence.reload_persistence = true;
  await page.screenshot({ path: path.join(output, 'attention-desktop.png') });
  assert.deepEqual(errors, []);
  Object.assign(evidence, { organizer_calls: requests.organizers, page_errors: errors, passed: true });
  await writeFile(path.join(output, 'attention-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  const banner = await page?.locator('.knowledge-banner').allInnerTexts().catch(() => []);
  Object.assign(evidence, { passed: false, error: error.message, banner, page_errors: errors, requests });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'attention-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'attention-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await new Promise(resolve => server.close(resolve));
  if (!process.env.LEVELER_KEEP_R3_ATTENTION) await rm(temporary, { recursive: true, force: true }).catch(() => {});
}
