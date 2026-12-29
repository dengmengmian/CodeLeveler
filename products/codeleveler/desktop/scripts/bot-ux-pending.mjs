// Exercise the native Host and independently observe the same decisions in
// the Electron window, a PTY and the CLI. No external actions are performed.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { execFile } from 'node:child_process';
import { access, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { botJourney } from './bot-ux-fixture.mjs';

const driver = fileURLToPath(new URL('./bot-ux-pty.py', import.meta.url));
const review = [{id:'file',description:'Check the delivery file',check:{kind:'workspace_file',path:'report.md',min_bytes:1}}];
let delegate;
function response(request) {
  const names = (request.tools || []).map(t => t.function.name);
  if (names.includes('worker_create') && delegate) {
    const args = delegate;
    delegate = null;
    return {tool:'worker_create',args};
  }
  if (names.includes('update_goal') && !names.includes('worker_create')) {
    const result = request.messages.find(m => m.role === 'tool');
    if (!result) return {tool:'request_permissions',args:{network:true,action:'Check consent without connecting to any network'}};
    if (!request.messages.some(m=>m.tool_calls?.some(t=>t.function.name==='update_goal'))) {
      return {tool:'update_goal',args:{status:'complete',summary:'No network used.'}};
    }
  }
  return 'No further action.';
}

await botJourney('pending',response,async f=>{
  const {page,project,workspace,env,binary,execute,query,evidence,record,screenshot,git}=f;
  const out=path.resolve(process.env.LEVELER_ACCEPTANCE_OUTPUT || fileURLToPath(new URL('../../../../test-output/desktop/bot-ux',import.meta.url)),'pending');
  const cli=async(...args)=>JSON.parse((await execute(binary,['--repo',workspace,'bot',...args,'--json'])).stdout);
  const row=id=>page.locator('#bot-shortcuts [data-entry-id="'+id+'"]');
  const badge=page.locator('#nav-needs');
  const fold=page.locator('#bot-fold');
  const actions=page.locator('.bot-need-row [data-bot-act=open-session]');
  const close=()=>page.locator('[data-bot-act=close-bots]').click();
  const waitCount=async n=>{
    await page.waitForFunction(n=>document.querySelector('#nav-needs')?.dataset.count===String(n),n);
    assert.equal(await badge.isVisible(),Boolean(n));
    const bots=await cli('list');
    const items=bots.flatMap(b=>b.attention);
    assert.equal(items.length,n);
    assert.equal(new Set(items.map(i=>i.key)).size,n);
    evidence.observations.push(items.map(i=>[i.kind,i.key,i.group_id,i.member_id,i.task_id,i.worker_id]));
    return items;
  };
  const create=async name=>(await query({type:'create',request_id:randomUUID(),create:{name,workspace}})).bot;
  const task=async(bot_ref,title,session_id)=>{
    const result=await query({type:'task_create',request_id:randomUUID(),bot_ref,create:{title,session_id,workspace,acceptance:review}});
    assert.equal(result.type,'task',result.message);
    return result.task;
  };
  const dispatch=async(id,t,name)=>cli('worker','create',id,'--task',t.id,'--title',name,'--brief','Ask before doing anything. No external actions.');
  const cancel=async (bot_ref,t)=>{
    const current=(await query({type:'task_list',bot_ref,include_closed:true})).tasks.find(i=>i.id===t.id);
    const result=await query({type:'task_cancel',bot_ref,task_id:t.id,expected_version:current.version});
    assert.equal(result.type,'task',result.message);
  };
  evidence.observations=[];
  await git('commit','--allow-empty','-qm','Isolated workspace');
  await project();
  // Create the owning Bot with an explicit fixed project so its tasks can
  // dispatch Workers; open it through the global directory row.
  const a = await create('Guide');
  await row(a.id).waitFor();
  await row(a.id).locator('.bot-quick').click();
  await page.locator('.bot-welcome').waitFor();
  await waitCount(0);
  const t=await task(a.id,'Read the guide');
  const first=await dispatch(a.id,t,'Read one');
  const [approval]=await waitCount(1);
  assert.equal(approval.session_id,first.session_id);
  const number=row(a.id).locator('.bot-mini');
  assert.equal(await number.innerText(),'1');
  await number.click();
  await actions.waitFor();
  assert.equal(await actions.count(),1);
  assert.equal(await actions.getAttribute('data-session'),first.session_id);
  await screenshot('single');
  record('N01 N02 N10 One actual approval, one recipient. Number opened only the matching item.');
  const config=path.join(env.LEVELER_HOME,'config.toml');
  await writeFile(config,'lang="zh"\n'+await readFile(config,'utf8'));
  const viewer=await mkdtemp(path.join(out,'viewer-'));
  const watch=promisify(execFile)('python3',[driver,'watch',viewer],{
    cwd:workspace,env:{...env,LANG:'zh_CN.UTF-8',TERM:'xterm-256color',COLORTERM:'truecolor'},timeout:80000,
  });
  const ready=async()=>{
    for (let n=0;n<300;n++) {
      try {await access(path.join(viewer,'watch-ready.txt'));return;}
      catch (err) {if(err.code!=='ENOENT') throw err;}
      await delay(100);
    }
    assert.fail('PTY did not display the approval');
  };
  await Promise.race([ready(),watch.then(()=>assert.fail('Viewer exited early'))]);
  await actions.click();
  const prompt=page.locator('.approval-card');
  await prompt.waitFor();
  await screenshot('desktop-decision');
  await prompt.getByText('允许一次',{exact:true}).click();
  await prompt.waitFor({state:'hidden'});
  await watch;
  await access(path.join(viewer,'watch-cleared.txt'));
  await waitCount(0);
  assert.equal((await cli('pending',a.id)).filter(i=>i.session_id===first.session_id&&i.state==='approved').length,1);
  record('N11 N15 Desktop approved once. An already open PTY cleared automatically and CLI retained one approval.');
  await page.locator('#bot-back').click();
  await close();
  const b=await create('Tester');
  const ta=await task(a.id,'Check permissions');
  const tb=await task(b.id,'Check output');
  await dispatch(a.id,ta,'Check first');
  await dispatch(b.id,tb,'Check second');
  await waitCount(2);
  await dispatch(a.id,ta,'Check third');
  const concurrent=await waitCount(3);
  assert.equal(concurrent.filter(i=>i.task_id===ta.id).length,2);
  assert.equal(await number.innerText(),'2');
  assert.equal(await row(b.id).locator('.bot-mini').innerText(),'1');
  await number.click();
  await actions.nth(1).waitFor();
  assert.equal(await actions.count(),2);
  await screenshot('object');
  await close();
  record('N03 N05 N06 Two Bots and three distinct approvals. Two share the same task. Object filter is exact.');
  await fold.click();
  await page.locator('#bot-shortcuts').waitFor({state:'hidden'});
  await waitCount(3);
  await badge.click();
  await actions.nth(2).waitFor();
  assert.equal(await actions.count(),3);
  assert.equal(await page.locator('#bot-shortcuts').isVisible(),false);
  await screenshot('folded-total');
  await close();
  await page.locator('#bot-add').click();
  await page.getByRole('menuitem',{name:'新建 Bot',exact:true}).waitFor();
  assert.equal(await page.locator('#bot-shortcuts').isVisible(),false);
  await page.keyboard.press('Escape');
  await fold.click();
  await cancel(a.id,ta);
  await waitCount(1);
  await cancel(b.id,tb);
  await waitCount(0);
  record('N08 N09 N17 N18 N24 Fold, aggregate and creation act independently. Cancelled tasks released all requests.');

  const members=[a.id,b.id];
  const name='Joint review';
  const {group}=await query({type:'group_create',request_id:randomUUID(),members,name});
  const group_id=group.id;
  const saved=await query({type:'group_update',group_id,expected_version:group.version,members,name,roles:{},mode:'collaborative'});
  assert.equal(saved.type,'group',saved.message);
  await row(group_id).locator('.bot-quick').click();
  await page.locator('#group-recipient').click();
  await page.getByRole('menuitem',{name:a.name,exact:true}).click();
  await page.locator('#group-recipient').filter({hasText:a.name}).waitFor();
  await page.locator('.bot-welcome').waitFor();
  const opened=(await query({type:'group_get',group_id})).group;
  assert.ok(opened.sessions[a.id]);
  const tg=await task(a.id,'Shared review',opened.sessions[a.id]);
  delegate={task_id:tg.id,title:'Inspect candidate',group_member_id:b.id,brief:'Request permission. Do not use the network.'};
  await page.locator('#message').fill('Ask Tester for a read-only check');
  await page.locator('#send').click();
  const [item]=await waitCount(1);
  assert.equal(item.group_id,group_id);
  assert.equal(item.member_id,b.id);
  assert.equal(item.task_id,tg.id);
  assert.equal(await row(group_id).locator('.bot-mini').innerText(),'1');
  assert.equal(await page.locator('#bot-shortcuts .bot-mini:visible').count(),1);
  await row(group_id).locator('.bot-mini').click();
  await actions.waitFor();
  assert.equal(await actions.count(),1);
  const label=await actions.locator('..').innerText();
  assert.ok(label.includes(name)&&label.includes(b.name));
  assert.doesNotMatch(label,/[a-f\d]{8}-[a-f\d]{4}-/i);
  await screenshot('group-owner');
  record('N04 N05 N10 Delegated group approval appeared once with the actual member and correct task.');
  await close();
  await cancel(a.id,tg);
  await waitCount(0);

  const more=[];
  for(let i=1;i<=7;i++) more.push(await create('Extra '+i));
  await page.locator('#nav-bots').filter({hasText:'10'}).waitFor();
  const visible=await page.locator('#bot-shortcuts .bot-quick-row').evaluateAll(rows=>rows.map(r=>r.dataset.entryId));
  const offscreen=more.find(x=>!visible.includes(x.id));
  const hiddenTask=await task(offscreen.id,'Background check');
  await dispatch(offscreen.id,hiddenTask,'Check background');
  await waitCount(1);
  assert.deepEqual(await page.locator('#bot-shortcuts .bot-quick-row').evaluateAll(rows=>rows.map(r=>r.dataset.entryId)),visible);
  assert.equal(await row(offscreen.id).count(),0);
  await page.locator('#nav-bots').click();
  await page.locator('#bot-directory select').selectOption({index:6});
  const filtered=page.locator('#bot-directory .bot-quick-row');
  assert.equal(await filtered.count(),1);
  assert.equal(await filtered.getAttribute('data-entry-id'),offscreen.id);
  await page.keyboard.press('Escape');
  await badge.click();
  await actions.waitFor();
  assert.ok((await actions.locator('..').innerText()).includes(offscreen.name));
  await screenshot('beyond-shortcuts');
  await close();
  record('U12 N07 No reorder during a Worker request. A hidden owner remained in the total, directory pending filter and actionable list.');
  const foreign=path.join(f.dir,'another-project');
  await mkdir(foreign);
  await f.choose(foreign);
  await page.evaluate(async()=>window.desktop.connectBotProject((await window.desktop.chooseFolder()).id));
  const inaccessible=(await query({type:'list'})).bots.find(x=>x.id===offscreen.id);
  assert.equal(inaccessible.accessible_here,false);
  // Cross-host attention stays visible with its source project; only the
  // owning Host may answer the approval itself.
  assert.ok(
    Array.isArray(inaccessible.attention)
      && inaccessible.attention.some(item => item.task_id === hiddenTask.id && item.workspace === workspace),
    JSON.stringify(inaccessible.attention),
  );
  assert.equal((await cli('list')).find(x=>x.id===offscreen.id).attention.length,1);
  await f.choose(workspace);
  await page.evaluate(async()=>window.desktop.connectBotProject((await window.desktop.chooseFolder()).id));
  await cancel(offscreen.id,hiddenTask);
  await waitCount(0);
  record('N22 Cross-project attention kept its source project for a Bot not accessible on this Host.');
});
