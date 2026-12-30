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
  for(const id of ['approval','approvals','questions','singlequestion']){
   await open(id);
   const state=await page.evaluate(()=>{const c=document.querySelector('#conversation-scroll').getBoundingClientRect();const t=document.querySelector('#takeover');const r=t.getBoundingClientRect();const cards=[...t.children].map(n=>({x:n.getBoundingClientRect().x,width:n.getBoundingClientRect().width}));return {height:innerHeight,bottom:r.bottom,conversationHeight:c.height,overflow:getComputedStyle(t).overflowY,cards};});
   observations.push({id,width,...state});
   check(state.bottom<=height+1,`${id} takeover leaves ${width}x${height} viewport`);
   check(state.conversationHeight>=64,`${id} hides conversation at ${width}x${height}`);
   check(state.cards.every(card=>card.width>width*.35),`${id} cards were squeezed into columns`);
   if(state.bottom<=height+1){const button=page.locator('#takeover button').last();await button.scrollIntoViewIfNeeded();const box=await button.boundingBox();check(box.y>=0&&box.y+box.height<=height+1,`${id} actions are unreachable`);}
   if(id==='questions'){
    const q=page.locator('.clarification-card').first();
    await q.waitFor();
    const geometry=await page.evaluate(()=>{
     const card=document.querySelector('.clarification-card').getBoundingClientRect();
     const takeover=document.querySelector('#takeover').getBoundingClientRect();
     const composer=document.querySelector('#composer-card').getBoundingClientRect();
     const row=document.querySelector('.clarification-card .choice-row');
     return {card:{left:card.left,width:card.width},takeover:{bottom:takeover.bottom},composer:{left:composer.left,width:composer.width,top:composer.top,visible:getComputedStyle(document.querySelector('#composer-card')).display!=='none'},rowHeight:row.getBoundingClientRect().height,rowMinHeight:parseFloat(getComputedStyle(row).minHeight)};
    });
    check(geometry.composer.visible,'clarification card and ordinary composer must be visible together');
    check(Math.abs(geometry.card.left-geometry.composer.left)<=1&&Math.abs(geometry.card.width-geometry.composer.width)<=1,'clarification card and composer are not aligned at the same width');
    check(Math.abs(geometry.composer.top-geometry.takeover.bottom-8)<=1.5,'clarification card must sit 8px above the ordinary composer');
    check(Math.abs(geometry.rowMinHeight-36)<=1&&geometry.rowHeight>=geometry.rowMinHeight-1,'choice rows must keep compact 36px minimum height');
    check((await q.locator('.clarification-head .clarification-kind').innerText()).trim()==='问题','clarification header label missing');
    check(await q.locator('.clarification-kind svg').count()===1,'clarification header question icon missing');
    check(await q.locator('.clarification-collapse').count()===1,'clarification collapse control missing');
    check(JSON.stringify(await q.locator('.interaction-question').first().locator('.choice-number').allInnerTexts())===JSON.stringify(['1','2','3']),'choice numbers missing');
    check(await q.locator('.interaction-question').first().locator('input[type=radio]').count()===3,'native choice inputs must remain');
    const send=q.locator('.clarification-send');
    check(await send.isDisabled(),'clarification send must be disabled without an answer');
    const draft='折叠保留草稿';
    const other=q.locator('.interaction-other').first();
    await other.fill(draft);
    check(await send.isEnabled(),'clarification send must enable after typing an answer');
    await other.fill('');
    check(await send.isDisabled(),'clarification send must disable again when the answer is cleared');
    await other.fill(draft);
    check((await other.getAttribute('placeholder'))==='或自行撰写回复','clarification free-text placeholder missing');
    await q.locator('.clarification-collapse').click();
    check(await q.locator('.clarification-body').isHidden(),'collapse must hide the question body');
    check(await q.locator('.clarification-collapse').getAttribute('aria-expanded')==='false','collapse must expose aria-expanded state');
    await q.locator('.clarification-collapse').click();
    check(await q.locator('.clarification-body').isVisible(),'expanded state must restore the question body');
    check((await q.locator('.interaction-other').first().inputValue())===draft,'collapse must preserve the typed draft');
    await other.fill('');
    await q.locator('.interaction-question .choice-row').first().click();
    check(await send.isEnabled(),'clarification send must enable after selecting an option');
    check(await q.locator('.clarification-add-image').count()===1,'clarification image attachment control missing');
    check(await q.locator('.interaction-question').first().locator('.choice-row').first().locator('input').isChecked(),'row click must keep native selection state');
    const radio=q.locator('.interaction-question').first().locator('input[type=radio]').first();
    await radio.focus();
    check(await radio.evaluate(node=>document.activeElement===node),'native choice input must keep keyboard focus');
    const chrome=await q.evaluate(node=>{const style=getComputedStyle(node);return {padding:style.padding,borderRadius:style.borderRadius,boxShadow:style.boxShadow};});
    check(chrome.padding==='16px'&&chrome.borderRadius==='20px'&&chrome.boxShadow==='none','clarification card chrome must be 16px padding, 20px radius, no shadow');
    if(width===520){
     await page.evaluate(()=>{document.documentElement.dataset.theme='dark';});
     await page.locator('#takeover').evaluate(node=>{node.scrollTop=0;});
     await page.screenshot({path:path.join(output,`questions-dark-${width}.png`)});
     await page.locator('#takeover').evaluate(node=>{node.scrollTop=node.scrollHeight;});
     await page.screenshot({path:path.join(output,`questions-dark-actions-${width}.png`)});
     await page.locator('#takeover').evaluate(node=>{node.scrollTop=0;});
     await page.evaluate(()=>{document.documentElement.dataset.theme='light';});
    }
   }
   if(id==='singlequestion'){
    const q=page.locator('.clarification-card').first();
    await q.waitFor();
    const geometry=await page.evaluate(()=>{
     const card=document.querySelector('.clarification-card').getBoundingClientRect();
     const box=selector=>{const node=document.querySelector(selector);if(!node)return null;const rect=node.getBoundingClientRect();return {left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom,width:rect.width,height:rect.height,centerY:rect.top+rect.height/2};};
     const rows=[...document.querySelectorAll('.clarification-card .choice-row')].map(node=>{const rect=node.getBoundingClientRect();const label=node.querySelector('.choice-label');const labelRect=label.getBoundingClientRect();return {height:rect.height,top:rect.top,labelHeight:labelRect.height,lineHeight:parseFloat(getComputedStyle(label).lineHeight)};});
     const attach=document.querySelector('.clarification-attachments');
     return {card:{left:card.left,right:card.right,bottom:card.bottom},pencil:box('.clarification-edit-icon'),input:box('.clarification-other-row input'),other:box('.clarification-other-row'),image:box('.clarification-add-image'),skip:box('.clarification-skip'),send:box('.clarification-send'),rows,attach:attach?{hidden:attach.hidden||getComputedStyle(attach).display==='none',children:attach.children.length}:{hidden:true,children:0}};
    });
    check(geometry.pencil&&geometry.input&&geometry.other&&geometry.image&&geometry.skip&&geometry.send,'single question bottom row controls missing');
    const controls=[geometry.pencil,geometry.input,geometry.image,geometry.skip,geometry.send].filter(Boolean);
    check(controls.every(box=>Math.abs(box.centerY-controls[0].centerY)<=1),'single question bottom row controls must share one vertically centered line');
    check(geometry.other&&geometry.image&&geometry.skip&&geometry.send&&geometry.other.right<=geometry.image.left+1&&geometry.image.right<=geometry.skip.left+1&&geometry.skip.right<=geometry.send.left+1,'single question bottom row must order reply, image, skip, send left to right');
    check(controls.every(box=>box.left>=geometry.card.left-1&&box.right<=geometry.card.right+1),'single question bottom row overflows card');
    check(geometry.attach.hidden||geometry.attach.children===0,'single question empty attachments row must not add a row');
    check(geometry.rows.length===4,'single question must render four options');
    check(geometry.rows.every(row=>row.height>=35),'single question options must keep compact minimum height');
    check(geometry.rows.slice(1).every((row,index)=>Math.abs(row.top-geometry.rows[index].top-geometry.rows[index].height)<=1),'single question options must stack with no extra gap');
    if(width<=520)check(geometry.rows.some(row=>row.labelHeight>row.lineHeight+1),'single question long option labels must wrap');
   }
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
 await open('children');
 await page.locator('#header-summary-toggle').click();
 await page.waitForFunction(() => !document.querySelector('#summary-panel').hidden);
 await page.locator('#summary-panel .summary-section-link').filter({hasText:'协作分工'}).click();
 await page.waitForFunction(() => !document.querySelector('#rightbar').hidden && !!document.querySelector('.subagent-list'));
 const colors=await page.locator('.subagent-state').evaluateAll(nodes=>nodes.map(n=>({text:n.textContent,color:getComputedStyle(n).color})));check(colors.find(n=>n.text==='失败')?.color!==colors.find(n=>n.text==='已完成')?.color,'failed child uses success color');
 await page.screenshot({path:path.join(output,'children.png')});
 await open('failedchildren');const summaryState=page.locator('#header-summary-toggle .summary-state-dot');check(await summaryState.evaluate(node=>node.dataset.state)==='error','settled failed children show an error indicator on the single summary entry');
 assert.deepEqual(errors,[]);await writeFile(path.join(output,'layout-evidence.json'),JSON.stringify({failures,observations,colors,errors},null,2));assert.deepEqual(failures,[]);console.log('Conversation layout acceptance passed.');
}finally{if(app)await app.evaluate(({app})=>app.exit(0));}
