// Real Electron layout acceptance with an explicitly synthetic, non-executing peer.
import {_electron as electron} from 'playwright';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile} from 'node:fs/promises';
import path from 'node:path';import os from 'node:os';import {fileURLToPath} from 'node:url';
const root=fileURLToPath(new URL('..',import.meta.url));
const output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.resolve(root,'../../../docs/dev/conversation-fixes');
await mkdir(output,{recursive:true});
const temp=await mkdtemp(path.join(os.tmpdir(),'conversation-layout-'));
const quote=v=>"'"+v.replaceAll("'","'\\''")+"'";const wrapper=path.join(temp,'bridge');
await writeFile(wrapper,`#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root,'test/fixtures/conversation-layout.cjs'))} "$@"\n`,{mode:0o700});
let app,page;const failures=[],errors=[],observations=[];
const check=(condition,message)=>{if(!condition)failures.push(message);};
async function resize(width,height){await app.evaluate(({BrowserWindow},s)=>BrowserWindow.getAllWindows()[0].setContentSize(s.width,s.height),{width,height});await page.waitForFunction(s=>innerWidth===s.width&&innerHeight===s.height,{width,height});await page.waitForFunction(()=>!document.getAnimations().some(a=>a.playState==='running'&&a.effect?.getComputedTiming().iterations!==Infinity));}
async function open(id){if(!await page.locator(`.session-row[data-session-id="${id}"]`).count())await page.locator('.group-overflow').first().click();await page.evaluate(id=>document.querySelector(`.session-row[data-session-id="${id}"]`).click(),id);await page.waitForFunction(id=>document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId===id,id);await page.waitForFunction(()=>document.querySelector('#conversation-status').textContent!=='连接 Runtime…');}
try{
 app=await electron.launch({args:[root,`--user-data-dir=${path.join(temp,'profile')}`],env:{...process.env,ELECTRON_RUN_AS_NODE:undefined,LEVELER_BINARY:wrapper,LEVELER_HOME:temp}});page=await app.firstWindow();page.setDefaultTimeout(15000);page.on('pageerror',e=>errors.push(e.message));await page.waitForSelector('.session-row');
 for(const [width,height] of [[1240,900],[520,520]]){
  await resize(width,height);
  for(const id of ['approval','approvals','questions']){
   await open(id);
   const state=await page.evaluate(()=>{const c=document.querySelector('#conversation-scroll').getBoundingClientRect();const t=document.querySelector('#takeover');const r=t.getBoundingClientRect();const cards=[...t.children].map(n=>({x:n.getBoundingClientRect().x,width:n.getBoundingClientRect().width}));return {height:innerHeight,bottom:r.bottom,conversationHeight:c.height,overflow:getComputedStyle(t).overflowY,cards};});
   observations.push({id,width,...state});
   check(state.bottom<=height+1,`${id} takeover leaves ${width}x${height} viewport`);
   check(state.conversationHeight>=64,`${id} hides conversation at ${width}x${height}`);
   check(state.cards.every(card=>card.width>width*.35),`${id} cards were squeezed into columns`);
   if(state.bottom<=height+1){const button=page.locator('#takeover button').last();await button.scrollIntoViewIfNeeded();const box=await button.boundingBox();check(box.y>=0&&box.y+box.height<=height+1,`${id} actions are unreachable`);}
   await page.screenshot({path:path.join(output,`${id}-${width}.png`)});
  }
  await open('plan');
  await page.locator('#conversation-plan').waitFor();
  const spaced=await page.locator('#conversation-plan').evaluate(card=>{const rect=card.getBoundingClientRect();const viewport=document.querySelector('#conversation-viewport').getBoundingClientRect();return rect.left>=viewport.left&&rect.right<=viewport.right&&rect.top>=viewport.top&&rect.bottom<=viewport.bottom;});
  check(spaced,'plan summary extends outside the conversation viewport');
  await open('abandoned');check(!(await page.locator('#conversation-plan').innerText()).match(/0\s*\/\s*0/),'abandoned plan has misleading 0/0 progress');
  await open('goal');const objective=page.locator('#goal-status-objective:visible');
  if(await objective.count()){await objective.click();await page.locator('.goal-objective-detail').waitFor();check(await page.locator('.goal-objective-detail').innerText()===await objective.getAttribute('title'),'goal disclosure truncated the objective');await page.screenshot({path:path.join(output,`goal-${width}.png`)});await page.keyboard.press('Escape');}else failures.push('long objective has no disclosure');
 }
 await resize(1240,900);
 await page.evaluate(() => {
  window.desktop.onEvent(frame => {
   if (frame.session_id === 'replay' && frame.data?.type === 'plan_updated' && frame.data.plan.steps.length === 1) {
    globalThis.__stalePlanUpdateSeen = true;
   }
  });
 });
 await open('replay');
 await page.waitForFunction(() => globalThis.__stalePlanUpdateSeen &&
   document.querySelector('#conversation-plan')?.dataset.state === 'completed');
 const replayed = page.locator('#conversation-plan:visible');
 check(await replayed.count() === 1 && await replayed.locator('.conversation-plan-count').textContent() === '2/2',
   'duplicate live events and older sequenced frames must leave the restored plan intact');
 observations.push({id:'replay',duplicate_updates:true,stale_snapshot_ignored:true,stale_sequenced_event_ignored:true});
 await open('children');await page.getByRole('button',{name:'3 个子智能体，正在运行',exact:true}).click();await page.locator('.header-agent-row').first().click();
 const colors=await page.locator('.subagent-state').evaluateAll(nodes=>nodes.map(n=>({text:n.textContent,color:getComputedStyle(n).color})));check(colors.find(n=>n.text==='失败')?.color!==colors.find(n=>n.text==='已完成')?.color,'failed child uses success color');
 await page.screenshot({path:path.join(output,'children.png')});
 await open('failedchildren');const childHeader=page.getByRole('button',{name:'3 个子智能体',exact:true});check(await childHeader.evaluate(node=>node.querySelector('.header-state-dot').dataset.state)==='failed','settled failed children show a success indicator in the header');
 assert.deepEqual(errors,[]);await writeFile(path.join(output,'layout-evidence.json'),JSON.stringify({failures,observations,colors,errors},null,2));assert.deepEqual(failures,[]);console.log('Conversation layout acceptance passed.');
}finally{if(app)await app.evaluate(({app})=>app.exit(0));}
