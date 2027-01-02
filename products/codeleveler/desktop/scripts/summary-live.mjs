// Real Electron, Bridge, Runtime, delegation and formal Plan. Only the
// provider replies and native directory picker are scripted in this test.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';
import assert from 'node:assert/strict';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'summary-'));
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'project');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(temporary, 'evidence');
for (const dir of [home, workspace, output]) await mkdir(dir, { recursive: true });
const evidence = { scope: 'real Electron + Runtime, test-only SSE provider', errors: [], calls: [] };
const gates = Array.from({ length: 3 }, () => Promise.withResolvers());
const steps = ['检查输入', '核对需求', '核对文档', '验证结果', '交付'];
const revised = ['检查输入', '记录缺失的文件', '等待用户提供文件'];
let childRound = 0;
let planRound = 0;
let phase = 'delegate';
const server = createServer(async (request, response) => {
  try {
    let raw = '';
    for await (const chunk of request) raw += chunk;
    const body = JSON.parse(raw);
    const names = (body.tools ?? []).map(tool => tool.function?.name);
    if (!names.length) {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    const send = (delta, finish) => {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      for (const [payload, reason] of [[delta, null], [{}, finish]]) {
        response.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: payload, finish_reason: reason }] }) + '\n\n');
      }
      response.end('data: [DONE]\n\n');
    };
    const tool = (name, args) => {
      assert.ok(names.includes(name), 'Runtime did not advertise ' + name);
      const id = 'summary-' + evidence.calls.length;
      evidence.calls.push(name);
      send({ tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }, 'tool_calls');
    };
    const answer = text => send({ role: 'assistant', content: text }, 'stop');
    if (phase === 'delegate') {
      const round = childRound++;
      if (round === 0) return tool('capability', { action: 'enable', id: 'multi_agent' });
      if (round === 1) return tool('spawn_agent', { role: 'explorer', task: '核对项目名称', run_in_background: false });
      if (round === 2) {
        await gates[0].promise;
        return answer('项目名称为 project。');
      }
      return answer('已收到子智能体的结果。');
    }
    const round = planRound++;
    if (round === 1) await gates[1].promise;
    if (round < 2) return tool('update_plan', {
      plan: (round ? revised : steps).map((step, i) => ({ step, status: i < round ? 'completed' : i === round ? 'in_progress' : 'pending' })),
    });
    // The Runtime requests one confirmation when a plan still has open steps.
    if (round === 2 || round === 3) {
      await gates[2].promise;
      return tool('update_goal', { status: 'blocked', summary: '缺少输入文件。' });
    }
    return answer('请提供输入文件。');
  } catch (error) {
    evidence.errors.push(error.message);
    response.destroy();
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model = "fixture/m"
[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"
[models.m]
provider = "fixture"
model_id = "m"
context_window = 131072
parallel_tool_calls = false
`, { mode: 0o600 });
let app, page;
const shot = name => page.screenshot({ path: path.join(output, name + '.png'), scale: 'css' });
try {
  app = await electron.launch({
    args: [root, '--user-data-dir=' + path.join(temporary, 'profile')],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
      LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler') },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => evidence.errors.push(error.message));
  await app.evaluate(({ BrowserWindow, dialog }, folder) => {
    BrowserWindow.getAllWindows()[0].setContentSize(1380, 860);
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, workspace);
  await page.waitForFunction(async () => { try { return (await window.desktop.connectionStatus()).state === 'connected'; } catch { return false; } });
  await page.evaluate(() => {
    globalThis.observed = [];
    window.desktop.onEvent(({data}) => {
      if (['sub_agent_updated', 'sub_agent_state_changed', 'plan_updated', 'turn_blocked', 'turn_failed'].includes(data?.type)) {
        globalThis.observed.push({ type: data.type, done: data.done, state: data.state, steps: data.plan?.steps?.length });
      }
    });
  });
  await page.locator('#add-workspace').click();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('project'));
  const send = async value => {
    await page.locator('#message').fill(value);
    await page.locator('#send').click();
  };
  assert.equal(await page.locator('#summary-panel').isVisible(), false);
  await send('请委派一个只读子智能体核对项目名称。');
  const children = page.locator('[data-section="collaboration"]');
  await children.locator('[data-kind="child"][data-tone="running"]').waitFor();
  assert.equal(await children.locator('[data-kind="child"]').count(), 1);
  await shot('child-running');
  gates[0].resolve();
  await children.locator('[data-kind="aggregate"]').click();
  await children.locator('[data-kind="child"][data-tone="done"]').waitFor();
  await page.locator('.message.assistant.final').filter({ hasText: '已收到子智能体的结果' }).waitFor();
  await shot('child-complete');
  phase = 'plan';
  await send('/goal 按计划检查输入文件并核对需求，缺失时报告阻塞。');
  const plan = page.locator('[data-section="plan"]');
  await plan.locator('.summary-plan-progress').filter({ hasText: '0/5' }).waitFor();
  assert.deepEqual(await plan.locator('.step-text').allTextContents(), steps);
  const fold = plan.locator('button');
  await fold.press('Space');
  assert.ok(await plan.locator('.summary-items').isHidden());
  await fold.press('Enter');
  assert.ok(await plan.locator('.summary-items').isVisible());
  await shot('plan-original');
  const resize = async (width, height) => {
    await app.evaluate(({ BrowserWindow }, size) => BrowserWindow.getAllWindows()[0].setContentSize(...size), [width, height]);
    await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h, [width, height]);
  };
  await resize(520, 520);
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.locator('html[data-theme="dark"]').waitFor();
  await page.locator('#header-summary-toggle').click();
  await page.locator('#summary-panel.summary-float').waitFor();
  await page.keyboard.press('Tab');
  const status = await page.locator('#conversation-status').boundingBox();
  const tabs = await page.locator('#view-tabs').boundingBox();
  const panel = await page.locator('#summary-panel').boundingBox();
  const stop = await page.locator('#stop').boundingBox();
  evidence.narrow = { status, tabs, panel, stop };
  await shot('narrow-plan');
  assert.ok(status && tabs && panel && stop);
  assert.ok(panel.y + panel.height <= stop.y, 'summary overlaps the stop button');
  assert.ok(status.x + status.width <= tabs.x || status.y + status.height <= tabs.y, 'view tabs overlap running status');
  assert.ok(panel.y >= tabs.y + tabs.height && panel.y + panel.height <= 520 && panel.x >= 0 && panel.x + panel.width <= 520);
  await page.keyboard.press('Escape');
  assert.equal(await page.evaluate(() => document.activeElement.id), 'header-summary-toggle');
  await resize(1380, 860);
  await page.emulateMedia({ colorScheme: 'light' });
  await page.locator('html[data-theme="light"]').waitFor();
  await page.locator('#summary-panel.summary-dock').waitFor();
  await page.locator('#header-right-toggle').click();
  await page.locator('#header-summary-toggle').click();
  await page.locator('#summary-panel.summary-float').waitFor();
  gates[1].resolve();
  await plan.locator('.summary-plan-progress').filter({ hasText: '1/3' }).waitFor();
  assert.deepEqual(await plan.locator('.step-text').allTextContents(), revised);
  assert.equal(await page.locator('#rightbar').isVisible(), true);
  await shot('plan-replaced');
  await page.keyboard.press('Escape');
  gates[2].resolve();
  await page.waitForFunction(() => globalThis.observed.some(event => event.type === 'turn_blocked'));
  evidence.terminal = await page.evaluate(async () => {
    const { task_status, plan } = await window.desktop.snapshot(document.querySelector('.session-row[aria-selected="true"]').dataset.sessionId);
    return { task_status, plan_state: plan?.state, steps: plan?.steps.map(step => step.status) };
  });
  await page.locator('#header-summary-toggle .summary-state-dot[data-state="error"]').waitFor();
  await page.locator('#header-summary-toggle').click();
  assert.equal(await plan.getAttribute('data-state'), 'blocked');
  assert.equal(await plan.locator('.summary-plan-state').innerText(), '受阻');
  assert.equal(await plan.locator('[aria-current="step"]').count(), 0);
  await page.keyboard.press('Tab');
  await shot('plan-blocked');
  evidence.events = await page.evaluate(() => globalThis.observed);
  assert.deepEqual(evidence.events.filter(event => event.type === 'plan_updated').map(event => event.steps), [5, 3]);
  assert.ok(evidence.events.some(event => event.type === 'sub_agent_updated' && event.done));
  assert.deepEqual(evidence.errors, []);
  evidence.passed = true;
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  evidence.events = await page?.evaluate(() => globalThis.observed).catch(() => []);
  await shot('failure').catch(() => {});
  throw error;
} finally {
  gates.forEach(gate => gate.resolve());
  console.log(JSON.stringify(evidence));
  await writeFile(path.join(output, 'summary-live.json'), JSON.stringify(evidence, null, 2));
  await app?.evaluate(({ app }) => app.exit(0)).catch(() => {});
  server.closeAllConnections();
  await new Promise(resolve => server.close(resolve));
}
