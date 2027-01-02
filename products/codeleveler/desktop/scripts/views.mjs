// G: real Runtime plans and Git diff in an isolated temporary workspace.
// Only provider output and native folder choice use explicit test-only seams.
import {_electron as electron} from 'playwright';
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {shortcut} from './shortcut.mjs';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdtemp,mkdir,writeFile,rename,realpath} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import os from 'node:os';
const exec=promisify(execFile),root=path.resolve(fileURLToPath(new URL('..',import.meta.url))),temporary=await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : os.tmpdir(), 'leveler-desktop-views-')),home=path.join(temporary,'home'),workspace=path.join(temporary,'workspace'),output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.join(root, '../../../test-output/desktop');await mkdir(home);await mkdir(workspace);await mkdir(output,{recursive:true});
// macOS resolves Documents independently of HOME. Isolate new chats and forks too.
const profile = path.join(temporary, 'profile');
const managedBase = path.join(temporary, 'managed');
await mkdir(profile);
await mkdir(managedBase);
await writeFile(path.join(profile, 'managed-workspace.json'), JSON.stringify({ path: managedBase }));
const shortBefore='first\nsecond\n',longBefore=Array.from({length:160},(_,i)=>`original-${i}: `+'x'.repeat(240)).join('\n')+'\n';await writeFile(path.join(workspace,'note.txt'),shortBefore);await writeFile(path.join(workspace,'long.txt'),longBefore);await exec('git',['init'],{cwd:workspace});await exec('git',['add','note.txt','long.txt'],{cwd:workspace});await exec('git',['-c','user.name=Desktop Fixture','-c','user.email=fixture@example.invalid','commit','-m','Test-only fixture baseline'],{cwd:workspace});await writeFile(path.join(workspace,'note.txt'),'first changed\nsecond changed\n');await writeFile(path.join(workspace,'long.txt'),Array.from({length:160},(_,i)=>`updated-${i}: `+'y'.repeat(240)).join('\n')+'\n');
const steps = ['检查项目结构', '验证项目构建', '整理验证结果'];
const planPrompt = '检查项目结构、验证构建，并整理结果。';
const secondPrompt = '检查另一个会话的计划状态。';
const answer = '已检查项目结构，构建通过，相关结果已整理。';
const gates = Array.from({length: 3}, () => Promise.withResolvers());
const providerErrors = [];
let calls = 0;
const server = createServer(async (request, response) => {
  try {
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    const tools = (body.tools ?? []).map(tool => tool.function?.name);
    if (!tools.length) {
      response.writeHead(200, {'content-type':'application/json'});
      response.end(JSON.stringify({choices:[{message:{role:'assistant',content:'{"candidates":[]}'},finish_reason:'stop'}]}));
      return;
    }
    calls += 1;
    const promptIndex = body.messages.findLastIndex(message => message.role === 'user' &&
      [planPrompt, secondPrompt].some(prompt => JSON.stringify(message.content ?? '').includes(prompt)));
    const prompt = JSON.stringify(body.messages[promptIndex]?.content ?? '');
    const toolResults = body.messages.slice(promptIndex + 1).filter(message => message.role === 'tool').length;
    let toolCall;
    let content = '当前会话暂无需要规划的步骤。';
    if (prompt.includes(planPrompt)) {
      if (toolResults > 0 && toolResults <= gates.length) await gates[toolResults - 1].promise;
      const statuses = [
        ['completed', 'in_progress', 'pending'],
        ['completed', 'completed', 'in_progress'],
        ['completed', 'completed', 'completed'],
      ][toolResults];
      if (statuses) {
        toolCall = {name:'update_plan', arguments:{
          explanation:'验证当前项目', plan:steps.map((step, index) => ({step, status:statuses[index]})),
        }};
      } else if (toolResults === 3) {
        toolCall = {name:'update_goal', arguments:{status:'complete', summary:answer, deliver_answer:true}};
      }
      content = answer + '\n\n' + [
        '项目目录和构建配置已检查。', '本次验证覆盖源码和桌面端构建入口。',
        '检查输出中未出现构建错误。',
      ].join('\n\n');
    } else if (prompt.includes(secondPrompt)) {
      if (!toolResults) toolCall = {name:'update_plan', arguments:{plan:[
        {step:'确认新会话范围', status:'completed'},
        {step:'继续另一项工作', status:'pending'},
      ]}};
      content = '已结束本轮回复，其余步骤仍待执行。';
    }
    if (toolCall) assert.ok(tools.includes(toolCall.name), `provider schema exposes ${toolCall.name}`);
    const delta = toolCall ? {tool_calls:[{index:0,id:'g-plan-'+toolResults,type:'function',function:{
      name:toolCall.name, arguments:JSON.stringify(toolCall.arguments),
    }}]} : {content};
    response.writeHead(200, {'content-type':'text/event-stream'});
    for (const [part, finish] of [[delta, null], [{}, toolCall ? 'tool_calls' : 'stop']]) {
      response.write('data: '+JSON.stringify({id:'views',object:'chat.completion.chunk',created:1,model:'fixture',
        choices:[{index:0,delta:part,finish_reason:finish}]})+'\n\n');
    }
    response.end('data: [DONE]\n\n');
  } catch (error) {
    providerErrors.push(error.message);
    response.writeHead(500);
    response.end('fixture failed');
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home,'config.toml'),`default_model = "fixture/m"\n[providers.fixture]\nprotocol = "openai_chat"\nbase_url = "http://127.0.0.1:${server.address().port}"\napi_key = "test-only"\n[models.m]\nprovider = "fixture"\nmodel_id = "fixture-model"\ncontext_window = 131072\nparallel_tool_calls = false\n`,{mode:0o600});
let app,page,id;const errors=[],evidence={scope:'G real Desktop/Runtime, registered update_plan tool and real temporary Git diff; isolated home/workspace; test-only SSE provider and native-folder-picker seam'};
async function capture(name){await waitForLayout();await page.screenshot();const bytes=await app.evaluate(async({BrowserWindow})=>(await BrowserWindow.getAllWindows()[0].capturePage()).toPNG().toString('base64'));await writeFile(path.join(output,name+'.png'),Buffer.from(bytes,'base64'));}
async function requestDiff(){const count=await page.evaluate(()=>globalThis.__viewsEvents.length);if(await page.locator('.review-head').count()){const refresh=page.locator('.review-tools button[aria-label="重新读取"]').first();if(await refresh.count())await refresh.click();else{await page.locator('#message').fill('/diff');await page.locator('#message').press('Enter');}}else{await page.locator('#message').fill('/diff');await page.locator('#message').press('Enter');}await page.waitForSelector('.review-head, .review-status',{timeout:15000});await page.waitForFunction(count=>globalThis.__viewsEvents.slice(count).some(f=>f.data?.query_id&&['diff_updated','diff_failed'].includes(f.data.type)),count);return page.evaluate(count=>globalThis.__viewsEvents.slice(count).find(f=>f.data?.query_id&&['diff_updated','diff_failed'].includes(f.data.type)).data,count);}

async function launch() {
  app = await electron.launch({
    args:[root, '--user-data-dir='+profile],
    env:{...process.env, LEVELER_HOME:home, LEVELER_BINARY:process.env.LEVELER_BINARY ?? path.resolve(root,'../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'10'},
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
}
async function waitForLayout() {
  await page.waitForFunction(() => !document.getAnimations().some(animation =>
    animation.playState === 'running' && animation.effect?.getComputedTiming().iterations !== Infinity));
}
async function resize(width, height) {
  await app.evaluate(({BrowserWindow}, size) => BrowserWindow.getAllWindows()[0].setContentSize(...size), [width, height]);
  await page.waitForFunction(([w,h]) => innerWidth === w && innerHeight === h, [width, height]);
  await waitForLayout();
}
const visiblePlan = () => page.locator('[data-section="plan"]:visible');
async function expectPlan(state, count) {
  await page.locator(`[data-section="plan"][data-state="${state}"]:visible`).waitFor();
  await page.waitForFunction(value => document.querySelector('.summary-plan-progress')?.textContent === value, count);
}
async function selectSession(sessionId) {
  await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
  await page.waitForFunction(() => document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…');
}
async function send(prompt) {
  await page.locator('#message').fill(prompt);
  await page.locator('#send').click();
}
async function waitForAnswer(content) {
  await page.locator('.message.assistant .markdown').filter({hasText:content}).last().waitFor({timeout:60000});
  await page.locator('#send').waitFor();
}
const sessionId = () => page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
const toggleDock = () => page.keyboard.press(shortcut('Alt+b'));
async function addBlankTab() {
  const pane = page.locator('.right-pane').first();
  const before = await pane.locator('.pane-tab').count();
  await pane.locator('.add-tab').click();
  await page.waitForFunction(count => document.querySelectorAll('.pane-tab').length === count + 1, before);
  await page.waitForFunction(() => document.querySelector('.pane-tab[aria-selected="true"] .tab-title')?.textContent === '新标签页');
}
const planEvents = id => page.evaluate(id => globalThis.__viewsEvents.filter(frame =>
  frame.session_id === id && frame.data?.type === 'plan_updated').map(frame => frame.data.plan), id);

try {
  await launch();
  await app.evaluate(({dialog, nativeTheme}, folder) => {
    nativeTheme.themeSource = 'light';
    dialog.showOpenDialog = async () => ({canceled:false, filePaths:[folder]});
  }, workspace);
  await resize(1240, 820);
  await page.evaluate(() => {
    globalThis.__viewsEvents = [];
    window.desktop.onEvent(frame => globalThis.__viewsEvents.push(frame));
  });
  await page.locator('#add-workspace').click();
  await page.waitForFunction(() => document.querySelector('#workspace-picker')?.textContent.includes('workspace'));
  await send('先说明当前会话是否有执行计划。');
  await waitForAnswer('当前会话暂无需要规划的步骤。');
  id = await sessionId();
  assert.equal((await page.evaluate(id => window.desktop.snapshot(id), id)).plan, null);
  assert.equal(await visiblePlan().count(), 0);
  assert.equal(await page.locator('#conversation .plan-card-row').count(), 0);
  await capture('01-no-plan');

  await page.locator('#mode-picker').click();
  await page.locator('.menu .menu-item').filter({hasText:/^目标$/}).first().click();
  await page.waitForFunction(id => window.desktop.snapshot(id).then(snapshot => snapshot.collaboration === 'goal'), id);
  await send(planPrompt);
  await expectPlan('running', '1/3');
  assert.match(await visiblePlan().locator('[aria-current="step"] .step-text').innerText(), /^验证项目构建/);
  const runningBox = await visiblePlan().boundingBox();
  assert.deepEqual(await visiblePlan().locator('.step-text').allTextContents(), steps);
  assert.ok(await visiblePlan().locator('.summary-plan-progress').isVisible());
  await page.evaluate(() => { globalThis.__originalPlan = document.querySelector('#summary-panel'); });
  assert.equal(await page.locator('#conversation-plan, #conversation [data-section="plan"], #conversation .plan-card-row, .todo-dock').count(), 0);
  await capture('02-plan-running');

  // Resize during the same running plan. A growing draft cannot move focus or cover the entry.
  await resize(610, 530);
  const draft = page.locator('#message');
  await draft.fill('第一行\n第二行\n第三行\n第四行\n第五行');
  assert.equal(await draft.evaluate(node => node === document.activeElement), true);
  assert.equal(await visiblePlan().count(), 0);
  await page.locator('#header-summary-toggle').click();
  await expectPlan('running', '1/3');
  assert.equal(await page.locator('#summary-panel.summary-float').count(), 1);
  assert.equal(await page.locator('#summary-panel').evaluate(node => {
    const card = node.getBoundingClientRect();
    return card.left >= 0 && card.right <= innerWidth && card.top >= 0 && card.bottom <= innerHeight &&
      document.documentElement.scrollWidth === innerWidth;
  }), true);
  await capture('06-narrow-or-split');
  await page.keyboard.press('Escape');
  assert.equal(await visiblePlan().count(), 0);
  assert.equal(await draft.inputValue(), '第一行\n第二行\n第三行\n第四行\n第五行');
  await draft.fill('');
  await resize(1240, 820);
  await visiblePlan().waitFor();

  const inputSession = await page.context().newCDPSession(page);
  await inputSession.send('Input.imeSetComposition', {text:'验证', selectionStart:2, selectionEnd:2});
  gates[0].resolve();
  await expectPlan('running', '2/3');
  assert.match(await visiblePlan().locator('[aria-current="step"] .step-text').innerText(), /整理验证结果/);
  assert.equal(await draft.evaluate(node => node === document.activeElement), true);
  assert.equal(await draft.inputValue(), '验证');
  assert.equal(await page.evaluate(() => globalThis.__originalPlan === document.querySelector('#summary-panel')), true);
  await inputSession.send('Input.imeSetComposition', {text:'', selectionStart:0, selectionEnd:0});
  await inputSession.detach();

  gates[1].resolve();
  await expectPlan('completed', '3/3');
  gates[2].resolve();
  await waitForAnswer(answer);
  assert.equal(await page.locator('#conversation .plan-card-row, .todo-dock').count(), 0);
  // The receipt label is assistive-only (hidden visually); its presence is
  // the completed-turn fact. Visibility is not the contract.
  await page.locator('.turn-receipt-label').filter({hasText:'任务已完成'}).last().waitFor({ state: 'attached' });
  await waitForLayout();
  const completeBox = await visiblePlan().boundingBox();
  assert.equal(completeBox.height, runningBox.height);
  assert.equal(await visiblePlan().locator('[data-plan-status="done"]').count(), 3);
  assert.equal(await visiblePlan().locator('[aria-current="step"] .step-text').isVisible(), false);
  const snapshot = await page.evaluate(id => window.desktop.snapshot(id), id);
  assert.equal(snapshot.repository, await realpath(workspace));
  assert.equal(snapshot.plan.steps.length, 3);
  const updates = await planEvents(id);
  assert.deepEqual(updates.map(plan => plan.steps.filter(step => step.status === 'done').length), [1,2,3]);
  evidence.real_registered_plan_tool_updates = updates.length;
  await capture('03-plan-completed');

  // Scroll the transcript while the plan entry stays anchored to the viewport.
  const scroller = page.locator('#conversation-scroll');
  await scroller.hover({position:{x:40,y:150}});
  await page.mouse.wheel(0, -5000);
  await page.waitForFunction(() => document.querySelector('#conversation-scroll').scrollTop === 0);
  assert.deepEqual(await visiblePlan().boundingBox(), completeBox);
  const userMessage = page.locator('.message.user').getByText('先说明当前会话是否有执行计划。', {exact:true});
  await userMessage.scrollIntoViewIfNeeded();
  const textBox = await userMessage.boundingBox();
  await page.mouse.move(textBox.x + 1, textBox.y + textBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(textBox.x + textBox.width - 1, textBox.y + textBox.height / 2, {steps: 10});
  await page.mouse.up();
  const selection = await page.evaluate(() => window.getSelection().toString());
  assert.match(selection, /当前会话/);
  await page.keyboard.press(shortcut('c'));
  assert.equal(await app.evaluate(({clipboard}) => clipboard.readText()), selection);
  await scroller.evaluate(node => { node.scrollTop = node.scrollHeight; });
  const scrollTop = await scroller.evaluate(node => node.scrollTop);

  await toggleDock();
  await page.locator('.workspace-search').waitFor();
  assert.equal(await visiblePlan().count(), 0);
  const summary = page.locator('#header-summary-toggle');
  await summary.press('Enter');
  await expectPlan('completed', '3/3');
  assert.equal(await visiblePlan().count(), 1);
  assert.equal(await page.locator('.plan-view, #conversation-plan').count(), 0);
  assert.deepEqual(await visiblePlan().locator('.step-text').allTextContents(), steps);
  await capture('04-plan-detail-open');
  await page.keyboard.press('Escape');
  assert.equal(await summary.evaluate(node => node === document.activeElement), true);
  assert.equal(await visiblePlan().count(), 0);
  await requestDiff();
  await addBlankTab();
  await summary.click();
  await expectPlan('completed', '3/3');
  assert.equal(await page.locator('[data-section="changes"]').count(), 0, 'unrelated git changes do not become session changes');
  await page.keyboard.press('Escape');
  const changesTab = page.locator('.pane-tab').filter({hasText:/变更/});
  const blankTab = page.locator('.pane-tab').filter({hasText:/^新标签页$/});
  await requestDiff();
  assert.equal(await changesTab.count(), 1);
  await addBlankTab();
  await changesTab.click();
  await changesTab.click({button:'right'});
  await page.getByRole('menuitem', {name:'向右分栏'}).click();
  await page.locator('.right-pane').nth(1).locator('.review-head').waitFor();
  await blankTab.first().click();
  assert.equal(await page.locator('.review-head').count(), 1);
  await changesTab.press('Delete');
  assert.equal(await page.locator('.right-pane').count(), 1);
  await toggleDock();
  await visiblePlan().waitFor();
  await page.waitForFunction(top => Math.abs(document.querySelector('#conversation-scroll').scrollTop - top) <= 2, scrollTop);
  await capture('05-plan-detail-closed');
  evidence.plan_summary_visible = true;
  evidence.viewport = { anchored_on_scroll:true, selection_and_copy:true, compact_growth:true, focus_preserved:true, ime_composition_preserved:true };
  evidence.detail = { singleton:true, hides_on_open:true, restores_on_tab_switch:true, split_pane_focus:true, restores_scroll_after_close:true };

  // Create an unrelated session, then give it an unfinished plan. The first session remains independent.
  await page.locator('.group-new').first().click();
  await page.waitForFunction(id => document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId !== id, id);
  assert.equal(await visiblePlan().count(), 0);
  await send(secondPrompt);
  await waitForAnswer('已结束本轮回复');
  const otherId = await sessionId();
  await expectPlan('incomplete', '1/2');
  await visiblePlan().getByText('继续另一项工作').waitFor();
  await selectSession(id);
  await expectPlan('completed', '3/3');
  await selectSession(otherId);
  await expectPlan('incomplete', '1/2');
  await selectSession(id);
  await expectPlan('completed', '3/3');
  evidence.independent_sessions = true;
  evidence.completed_turn_with_incomplete_plan = true;
const diff=await requestDiff();assert.equal(diff.type,'diff_updated');assert.equal(diff.diff.files.length,2);assert.ok(diff.diff.files.some(f=>f.path==='note.txt'&&f.added===2&&f.removed===2));assert.ok(diff.diff.files.some(f=>f.path==='long.txt'&&f.patch.length>60000));await capture('views-overview');await page.locator('.review-file').click();await page.locator('.menu .menu-item').filter({hasText:'long.txt'}).first().click();await page.waitForFunction(()=>document.querySelector('.review-body')?.textContent.includes('updated-0'));const patch=page.locator('.review-body');const patchLength=(await patch.textContent()).length;assert.ok(patchLength>60000);await capture('views-changes');evidence.real_git_diff={files:2,note_added:2,note_removed:2,long_patch_chars:patchLength};
await rename(path.join(workspace,'.git'),path.join(workspace,'.git-unavailable'));const failed=await requestDiff();assert.equal(failed.type,'diff_failed');await page.waitForFunction(()=>!document.querySelector('.review-status.error')?.hidden);await capture('views-error');await rename(path.join(workspace,'.git-unavailable'),path.join(workspace,'.git'));const countBefore=await page.evaluate(()=>globalThis.__viewsEvents.filter(f=>f.data?.type==='diff_updated').length);const retry=page.locator('.review-status.error button');if(await retry.count())await retry.first().click();await page.waitForFunction(count=>globalThis.__viewsEvents.filter(f=>f.data?.type==='diff_updated').length>count,countBefore);await page.waitForFunction(()=>document.querySelector('.review-body')?.textContent.length>0);evidence.real_diff_error_retry=true;
await writeFile(path.join(workspace,'note.txt'),shortBefore);await writeFile(path.join(workspace,'long.txt'),longBefore);const empty=await requestDiff();assert.equal(empty.type,'diff_updated');assert.equal(empty.diff.files.length,0);await page.waitForFunction(()=>/没有.*变更|暂无.*变更/.test(document.querySelector('.review-status')?.textContent??''));await capture('views-empty');evidence.real_diff_empty=true;
await writeFile(path.join(workspace,'long.txt'),Array.from({length:160},(_,i)=>`narrow-${i}: `+'z'.repeat(240)).join('\n')+'\n');await requestDiff();await page.locator('.review-file').click();await page.locator('.menu .menu-item').filter({hasText:'long.txt'}).first().click();await page.waitForFunction(()=>document.querySelector('.review-body')?.textContent.includes('narrow-0'));await app.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows()[0].setSize(700,1000));await page.waitForFunction(()=>innerWidth===700);await page.evaluate(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))));assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);const overflow=await page.locator('.review-half').first().evaluate(n=>({x:getComputedStyle(n).overflowX,y:getComputedStyle(n).overflowY,scrolls:n.scrollWidth>n.clientWidth}));assert.equal(overflow.x,'auto');assert.equal(overflow.scrolls,true);await capture('views-narrow-long-patch');await page.screenshot({path:path.join(output,'views-before-restart.png')});
await app.evaluate(({app})=>app.exit(0));
app=await electron.launch({args:[root,'--user-data-dir='+profile],env:{...process.env,LEVELER_HOME:home,LEVELER_BINARY:process.env.LEVELER_BINARY??path.resolve(root,'../../../target/debug/leveler'),LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'10'}});
page=await app.firstWindow();page.setDefaultTimeout(15000);page.on('pageerror',err=>errors.push(err.message));
await page.waitForFunction(()=>window.desktop&&document.querySelector('#new-session')&&document.querySelector('#brand-version')?.textContent.startsWith('v'));
await page.waitForFunction(id=>!!document.querySelector(`.session-row[data-session-id="${id}"]`),id);
await page.locator(`.session-row[data-session-id="${id}"]`).click();
await page.waitForFunction(()=>document.querySelector('#conversation-status')?.textContent!=='连接 Runtime…');
const afterRestart=await page.evaluate(id=>window.desktop.snapshot(id),id);
evidence.plan_snapshot_after_restart=afterRestart.plan;
assert.ok(afterRestart.plan?.steps?.length,'the completed plan must survive a Desktop restart');
assert.equal(afterRestart.plan.state,'completed','a finished plan is history, not active work');
assert.equal(afterRestart.plan.steps.length,3);
assert.equal(afterRestart.plan.steps[1].status,'done');
await resize(1240, 820);
if(await page.locator('#rightbar').isVisible()) await toggleDock();
await expectPlan('completed', '3/3');
evidence.plan_summary_after_restart = await visiblePlan().count();
assert.deepEqual(await visiblePlan().locator('.step-text').allTextContents(), steps);
assert.equal(await visiblePlan().locator('[data-plan-status="done"]').count(), 3);
assert.equal(await page.locator('#conversation-plan').count(),0);
evidence.plan_persisted_after_restart=true;
await page.screenshot({path:path.join(output,'views-plan-after-restart.png')});
Object.assign(evidence,{narrow_patch_internal_overflow:overflow,provider_calls:calls,provider_errors:providerErrors,page_errors:errors,passed:true});assert.deepEqual(providerErrors,[]);assert.deepEqual(errors,[]);
}catch(err){Object.assign(evidence,{passed:false,error:err.message,provider_errors:providerErrors,page_errors:errors});if(page&&!page.isClosed()){
  evidence.failure_state = await page.evaluate(() => ({
    card: document.querySelector('[data-section="plan"]')?.outerHTML.slice(0,500),
    status: document.querySelector('#conversation-status')?.textContent,
    scroll: (({scrollTop, scrollHeight, clientHeight}) => ({scrollTop, scrollHeight, clientHeight}))(document.querySelector('#conversation-scroll')),
    error: document.querySelector('#composer-error')?.textContent,
    frames: (globalThis.__viewsEvents ?? []).slice(-25).map(frame => ({
      type: frame.data?.type ?? frame.event,
      status: frame.data?.session?.task_status,
      sequence: frame.data?.session?.last_sequence ?? frame.data?.seq,
      plan: (frame.data?.session?.plan ?? frame.data?.plan)?.steps?.map(step => step.status),
    })),
  })).catch(() => null);
  await capture('views-failure').catch(()=>{});
}throw err;}
finally{for (const gate of gates) gate.resolve();await writeFile(path.join(output,'views-evidence.json'),JSON.stringify(evidence,null,2)+'\n');console.log(JSON.stringify(evidence,null,2));if(app)await app.evaluate(({app})=>app.exit(0)).catch(()=>{});server.closeAllConnections();await new Promise(r=>server.close(r));}
