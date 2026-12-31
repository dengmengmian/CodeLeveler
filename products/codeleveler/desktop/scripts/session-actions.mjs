import {SNAPSHOT_VERSIONED_COMMANDS} from '../src/command-policy.gen.mjs';
// Real Electron Main/preload -> Rust bridge -> isolated Runtime acceptance.
// A test-only provider holds one turn open to verify the delete guard.
import {_electron as electron} from 'playwright';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,readFile,rename as moveFolder} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import os from 'node:os';
import {randomUUID} from 'node:crypto';
import {DatabaseSync} from 'node:sqlite';
import {provider} from '../test/fixtures/provider.mjs';
const root=path.resolve(fileURLToPath(new URL('..',import.meta.url)));
const temporary=await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-session-actions-')),home=path.join(temporary,'home');await mkdir(home);
const output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.join(root, '../../../test-output/desktop');await mkdir(output,{recursive:true});
const fixture=await provider();
const config=`default_model = "fixture/first"\n[providers.fixture]\nprotocol = "openai_chat"\nbase_url = "${fixture.baseURL}"\napi_key = "test-only-fixture"\n[models.first]\nprovider = "fixture"\nmodel_id = "first-model"\ncontext_window = 131072\n[models.second]\nprovider = "fixture"\nmodel_id = "second-model"\ncontext_window = 131072\n`;
await writeFile(path.join(home,'config.toml'),config,{mode:0o600});
let application,page,runtime,otherRuntime;
const errors=[];
async function launch(){
 application=await electron.launch({args:[root,`--user-data-dir=${path.join(temporary,'electron-profile')}`],env:{...process.env,LEVELER_BINARY:process.env.LEVELER_BINARY??path.resolve(root,'../../../target/debug/leveler'),LEVELER_HOME:home,LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'10'}});
 page=await application.firstWindow();page.setDefaultTimeout(15000);page.on('pageerror',error=>errors.push(error.message));
 await page.waitForFunction(()=>window.desktop&&document.querySelector('#new-session')&&document.querySelector('#brand-version')?.textContent.startsWith('v'));
}
async function command(sessionId,command){const observed=SNAPSHOT_VERSIONED_COMMANDS.includes(command.type)?await snapshot(sessionId):null;const expected_version=observed?observed.last_sequence??0:null;return page.evaluate(({sessionId,command,expected_version})=>window.desktop.deliver({command_id:crypto.randomUUID(),session_id:sessionId,expected_version,issued_at:new Date().toISOString(),command}),{sessionId,command,expected_version});}
const snapshot=id=>page.evaluate(id=>window.desktop.snapshot(id),id);
const index=()=>page.evaluate(()=>window.desktop.listTasks());
function rows(source,sql,...parameters){const db=new DatabaseSync(source,{readOnly:true});try{return db.prepare(sql).all(...parameters).map(row=>({...row}));}finally{db.close();}}
const deliver=envelope=>page.evaluate(envelope=>window.desktop.deliver(envelope),envelope);
function envelope(sessionId,command,expectedVersion=null){return {command_id:randomUUID(),session_id:sessionId,expected_version:expectedVersion,issued_at:new Date().toISOString(),command};}
async function close(){await application.close();application=null;}
async function awaitIdleExit(pid){
 const deadline=Date.now()+30000;
 while(Date.now()<deadline){
  try{process.kill(pid,0);}catch(error){if(error.code==='ESRCH')return {pid,normal_idle_exit_observed:true,signaled:false};throw error;}
  await new Promise(resolve=>setTimeout(resolve,100));
 }
 throw new Error(`Isolated Runtime ${pid} did not exit normally before deadline; no signal sent`);
}
async function recordIdleExit(pid){
 try{await writeFile(path.join(output,'cleanup-evidence.json'),JSON.stringify(await awaitIdleExit(pid),null,2)+'\n');}
 catch(error){await writeFile(path.join(output,'cleanup-evidence.json'),JSON.stringify({pid,normal_idle_exit_observed:false,signaled:false,error:error.message},null,2)+'\n');throw error;}
}
try{
 await launch();
 const assetStatuses=await application.evaluate(async({net})=>{const paths=['command-policy.gen.mjs','packages/conversation-presentation/conversation.mjs','unknown.mjs','%2e%2e%2fsecret','index.html'];const urls=paths.map(path=>'leveler-desktop://desktop/'+path).concat('leveler-desktop://unknown/index.html');return Promise.all(urls.map(async url=>({url,status:(await net.fetch(url)).status})));});
 assert.deepEqual(assetStatuses.map(asset=>asset.status),[200,200,404,404,200,404]);
 await page.waitForFunction(()=>document.querySelector('#brand-version')?.textContent.startsWith('v'));
 await writeFile(path.join(output,'renderer-assets-evidence.json'),JSON.stringify({asset_statuses:assetStatuses,renderer_initialized:true},null,2)+'\n');
 const creationId=randomUUID();const created=await page.evaluate(requestId=>window.desktop.createTask(null,requestId),creationId);const id=created.session.id;runtime=await page.evaluate(()=>window.desktop.runtimeInfo());
 const duplicateCreate=await page.evaluate(requestId=>window.desktop.createTask(null,requestId),creationId);assert.equal(duplicateCreate.session.id,id);
 const initialTask=(await index()).tasks.find(task=>task.id===id);assert.ok(initialTask);
 assert.equal(rows(initialTask.source_id,'SELECT COUNT(*) AS count FROM sessions')[0].count,1);
 assert.equal(rows(initialTask.source_id,'SELECT COUNT(*) AS count FROM tasks')[0].count,1);
 assert.equal(rows(initialTask.source_id,'SELECT COUNT(*) AS count FROM command_receipts WHERE command_id = ? AND status = ?',creationId,'completed')[0].count,1);
 const original=await snapshot(id);assert.equal(original.repository,null);assert.equal(original.available_models.length,2);assert.deepEqual(original.model,{provider:'fixture',model:'first'});
 const sameVersion=original.last_sequence??0;
 const raceInputs=['First concurrent title','Second concurrent title'].map(name=>envelope(id,{type:'rename_session',session_id:id,name},sameVersion));
 const race=await page.evaluate(inputs=>Promise.all(inputs.map(input=>window.desktop.deliver(input))),raceInputs);
 assert.equal(race.filter(reply=>reply.ok).length,1);const winner=race.findIndex(reply=>reply.ok);const loser=1-winner;assert.match(race[loser].error.message,/version conflict/);
 const raced=await snapshot(id);assert.equal(raced.title,raceInputs[winner].command.name);assert.equal(raced.last_sequence,sameVersion+1);
 assert.equal(rows(initialTask.source_id,'SELECT COALESCE(MAX(sequence),0) AS version FROM events WHERE session_id = ?',id)[0].version,raced.last_sequence);
 const renameInput=envelope(id,{type:'rename_session',session_id:id,name:'Isolated renamed acceptance task'},raced.last_sequence);
 const rename=await deliver(renameInput);assert.equal(rename.ok,true);
 const renamed=await snapshot(id);const duplicateRename=await deliver(renameInput);assert.equal(duplicateRename.ok,true);
 assert.deepEqual(await snapshot(id),renamed,'same CommandId replay must not change the snapshot');
 assert.equal(rows(initialTask.source_id,'SELECT COALESCE(MAX(sequence),0) AS version FROM events WHERE session_id = ?',id)[0].version,renamed.last_sequence);
 assert.equal(rows(initialTask.source_id,'SELECT COUNT(*) AS count FROM command_receipts WHERE command_id = ? AND status = ?',renameInput.command_id,'completed')[0].count,1);
assert.equal(renamed.title,'Isolated renamed acceptance task');assert.equal(renamed.goal,original.goal,'renaming must preserve the task objective');const task=(await index()).tasks.find(t=>t.id===id);assert.equal(task.title,renamed.title);
 const select=await command(id,{type:'select_model',session_id:id,model:{provider:'fixture',model:'second'}});assert.equal(select.ok,true);assert.deepEqual((await snapshot(id)).model,{provider:'fixture',model:'second'});
 const invalid=await command(id,{type:'select_model',session_id:id,model:{provider:'fixture',model:'not-configured'}});assert.equal(invalid.ok,false);assert.match(invalid.error.message,/not configured/);assert.deepEqual((await snapshot(id)).model,{provider:'fixture',model:'second'});
 // Reopening must restore durable settings even if the idle Runtime exited.
 await close();await launch();const refreshed=(await index()).tasks.find(t=>t.id===id);assert.equal(refreshed.title,renamed.title);
 await page.evaluate(task=>window.desktop.openTask(task),{id,source_id:task.source_id});const restored=await snapshot(id);assert.equal(restored.title,renamed.title);assert.deepEqual(restored.model,{provider:'fixture',model:'second'});
 const archive=await command(id,{type:'archive_session',session_id:id});assert.equal(archive.ok,true);assert.equal((await index()).tasks.some(t=>t.id===id),false);
 // Archiving hides navigation entries and preserves the existing session record.
 const preserved=await snapshot(id);assert.equal(preserved.title,renamed.title);assert.deepEqual(preserved.model,restored.model);
 await close();await launch();assert.equal((await index()).tasks.some(t=>t.id===id),false);
 await page.evaluate(task=>window.desktop.openTask(task),{id,source_id:task.source_id});const archivedReattach=await snapshot(id);assert.equal(archivedReattach.title,renamed.title);assert.equal((await index()).tasks.some(t=>t.id===id),false);
 await page.locator('#view-options').click();await page.getByRole('menuitemradio',{name:'仅归档',exact:true}).click();
 const archivedRow=page.locator(`.session-row[data-session-id="${id}"]`);await archivedRow.waitFor();
 await archivedRow.locator('.session-more').click();await page.getByRole('menuitem',{name:'取消归档',exact:true}).click();
 await page.waitForFunction(id=>window.desktop.listTasks().then(index=>index.tasks.some(task=>task.id===id)),id);
 await page.locator('#view-options').click();await page.getByRole('menuitemradio',{name:'默认（不含归档）',exact:true}).click();
 await page.locator(`.session-row[data-session-id="${id}"]`).waitFor();
 assert.equal((await index()).tasks.some(t=>t.id===id),true);
 assert.equal(fixture.requests.length,0);
 // Sidebar repaints must keep keyboard focus on the same session's action
 // control, including the debounced content-search repaint. Readiness comes
 // from DOM replacement, never a bare sleep.
 const focusState=sessionId=>page.evaluate(sessionId=>{
  const row=document.querySelector(`.session-row[data-session-id="${sessionId}"]`);
  const active=document.activeElement;
  const activeRow=active?.closest?.('.session-row')??null;
  const pin=row?.querySelector('.session-pin');
  return {
   rowExists:!!row,
   activeIsMore:!!row&&active===row.querySelector('.session-more'),
   activeSessionId:activeRow?.dataset.sessionId??null,
   activeSourceId:activeRow?.dataset.sourceId??null,
   pinWidth:pin?pin.getBoundingClientRect().width:0,
  };
 },sessionId);
 await page.locator('#session-search').click();
 const sidebarSearch=page.locator('.sidebar-search-input');
 await sidebarSearch.waitFor();
 await sidebarSearch.fill(renamed.title);
 await page.locator('.sidebar-search-note').filter({hasText:'内容搜索仅覆盖'}).waitFor();
 await page.locator(`.session-row[data-session-id="${id}"]`).waitFor();
 await page.locator(`.session-row[data-session-id="${id}"] .session-more`).focus();
 await page.mouse.move(0,0);
 const beforeRedraw=await focusState(id);
 assert.equal(beforeRedraw.activeIsMore,true,'keyboard focus starts on the session action');
 assert.equal(beforeRedraw.activeSessionId,id);
 assert.equal(beforeRedraw.activeSourceId,task.source_id);
 assert.ok(beforeRedraw.pinWidth>=24,'focused row reveals its pin control');
 // Capture the state and the repainted action node in the same page stack as
 // the synchronous repaint; a later lookup could return the node from the
 // debounced content-search repaint and wait for a disconnect that never comes.
 const immediateHandle=await page.evaluateHandle(({id,sourceId})=>{
  const input=document.querySelector('.sidebar-search-input');
  const oldMore=document.querySelector(`.session-row[data-session-id="${id}"] .session-more`);
  input.dispatchEvent(new Event('input',{bubbles:true}));
  const row=document.querySelector(`.session-row[data-session-id="${id}"]`);
  const active=document.activeElement;
  const pin=row?.querySelector('.session-pin');
  const more=row?.querySelector('.session-more');
  const activeRow=active?.closest?.('.session-row')??null;
  return {
   state:{
    redrawn:!!oldMore&&!oldMore.isConnected,
    rowExists:!!row,
    activeIsMore:!!row&&active===more,
    activeSessionId:activeRow?.dataset.sessionId??null,
    activeSourceId:activeRow?.dataset.sourceId??null,
    pinWidth:pin?pin.getBoundingClientRect().width:0,
   },
   more:more??null,
  };
 },{id,sourceId:task.source_id});
 const immediate=await (await immediateHandle.getProperty('state')).jsonValue();
 assert.equal(immediate.redrawn,true,'input event repaints the sidebar');
 assert.equal(immediate.rowExists,true);
 assert.equal(immediate.activeIsMore,true,'focus restored on the same row after the immediate repaint');
 assert.equal(immediate.activeSessionId,id);
 assert.equal(immediate.activeSourceId,task.source_id);
 assert.ok(immediate.pinWidth>=24,'restored focus reveals the pin control');
 const immediateMore=await immediateHandle.getProperty('more');
 await page.waitForFunction(node=>!node.isConnected,immediateMore);
 const second=await focusState(id);
 assert.equal(second.rowExists,true);
 assert.equal(second.activeIsMore,true,'focus restored after the debounced content-search repaint');
 assert.equal(second.activeSessionId,id);
 assert.equal(second.activeSourceId,task.source_id);
 assert.ok(second.pinWidth>=24,'second repaint keeps the pin control visible');
 await sidebarSearch.click();
 // A click places the caret inside the query; move it to the end and verify
 // before typing a real Space so the expected value ends with that space.
 const caret=await page.evaluate(()=>{
  const input=document.querySelector('.sidebar-search-input');
  input.setSelectionRange(input.value.length,input.value.length);
  return {focused:document.activeElement===input,value:input.value,start:input.selectionStart,end:input.selectionEnd,length:input.value.length};
 });
 assert.equal(caret.focused,true,'clicking the search input focuses it');
 assert.equal(caret.value,renamed.title);
 assert.equal(caret.start,caret.length,'caret is moved to the end of the query');
 assert.equal(caret.end,caret.length);
 // Capture the node from the synchronous repaint of the real keyboard input
 // in the same event dispatch stack; querying after press() could return the
 // node from the later debounced content-search repaint instead.
 await page.evaluate(id=>{
  window.__typingRepaint=null;
  window.__typingOldMore=document.querySelector(`.session-row[data-session-id="${id}"] .session-more`);
  const capture=event=>{
   if(!event.target?.matches?.('.sidebar-search-input'))return;
   document.removeEventListener('input',capture);
   window.__typingRepaint=document.querySelector(`.session-row[data-session-id="${id}"] .session-more`);
  };
  document.addEventListener('input',capture);
 },id);
 await sidebarSearch.press('Space');
 const typed=await page.evaluate(()=>{const input=document.querySelector('.sidebar-search-input');return {focused:document.activeElement===input,value:input?.value??null};});
 assert.equal(typed.focused,true,'typing in the search input keeps focus there');
 assert.equal(typed.value,`${renamed.title} `);
 const typingRepaint=await page.evaluate(()=>({
  captured:window.__typingRepaint instanceof window.Element,
  replaced:window.__typingRepaint instanceof window.Element&&window.__typingRepaint!==window.__typingOldMore&&!window.__typingOldMore?.isConnected,
  sessionId:window.__typingRepaint?.closest?.('.session-row')?.dataset.sessionId??null,
 }));
 assert.equal(typingRepaint.captured,true,'real Space input repaints the sidebar synchronously');
 assert.equal(typingRepaint.replaced,true,'the captured node comes from that synchronous repaint');
 assert.equal(typingRepaint.sessionId,id);
 const typingRow=await page.evaluateHandle(()=>window.__typingRepaint);
 await page.waitForFunction(node=>!node.isConnected,typingRow);
 const afterTyping=await page.evaluate(()=>{const input=document.querySelector('.sidebar-search-input');return {focused:document.activeElement===input,value:input?.value??null};});
 assert.equal(afterTyping.focused,true,'search input keeps focus across its repaint');
 assert.equal(afterTyping.value,`${renamed.title} `);
 await sidebarSearch.press('Escape');
 await page.waitForFunction(()=>!document.querySelector('.sidebar-search-input'));
 await page.locator(`.session-row[data-session-id="${id}"]`).waitFor();
 const closedSearch=await page.evaluate(id=>({
  searchClosed:!document.querySelector('.sidebar-search-input'),
  rowExists:!!document.querySelector(`.session-row[data-session-id="${id}"]`),
  focusInRow:!!document.activeElement?.closest?.('.session-row'),
 }),id);
 assert.equal(closedSearch.searchClosed,true);
 assert.equal(closedSearch.rowExists,true);
 assert.equal(closedSearch.focusInRow,false,'closing the filter does not transfer focus to a row');
 const workspace=path.join(temporary,'workspace');
 await mkdir(workspace);
 await writeFile(path.join(workspace,'untouched.txt'),'User file');
 await application.evaluate(({dialog},folder)=>{
  dialog.showOpenDialog=async()=>({canceled:false,filePaths:[folder]});
 },workspace);
 const other=await page.evaluate(async requestId=>{
  const folder=await window.desktop.chooseFolder();
  return await window.desktop.createTask(folder.id,requestId);
 },randomUUID());
 otherRuntime=await page.evaluate(()=>window.desktop.runtimeInfo());
 const otherSource=(await index()).tasks.find(task=>task.id===other.session.id)?.source_id;
 assert.ok(otherSource);
 assert.notEqual(otherSource,task.source_id);
 const longTitle=`Long title ${'x'.repeat(200)}`;
 assert.equal((await command(other.session.id,{type:'rename_session',session_id:other.session.id,name:longTitle})).ok,true);
 await close();await launch();assert.equal((await index()).tasks.find(t=>t.id===id)?.title,renamed.title);
 const deleteRow=page.locator(`.session-row[data-session-id="${id}"]`);
 await deleteRow.click();
 await page.waitForFunction(title=>document.querySelector('#conversation-title')?.textContent===title,renamed.title);
 async function openDelete(id){
  const row=page.locator(`.session-row[data-session-id="${id}"]`);
  await row.hover();
  await row.locator('.session-more').click();
  await page.getByRole('menuitem',{name:'删除会话',exact:true}).click({timeout:2500});
  return page.getByRole('dialog',{name:'删除会话？',exact:true});
 }
 const canceled=await openDelete(other.session.id);
 const confirmBody=await canceled.locator('.confirm-body').evaluate(body=>({
  text:body.textContent,
  fits:body.scrollWidth===body.clientWidth,
 }));
 assert.ok(confirmBody.text.includes(longTitle));
 assert.equal(confirmBody.fits,true);
 await canceled.getByRole('button',{name:'取消',exact:true}).click();
 assert.equal((await index()).tasks.some(task=>task.id===other.session.id),true);
 await application.evaluate((_electron,scriptPath)=>{
  const {Bridge}=process.getBuiltinModule('module').createRequire(scriptPath)(scriptPath);
  const request=Bridge.prototype.request;
  Bridge.prototype.request=function(method,...args){
   if(method!=='delete_session')return request.call(this,method,...args);
   Bridge.prototype.request=request;
   return Promise.reject(Object.assign(new Error('Fixture dropped the reply'),{kind:'outcome_unknown'}));
  };
 },path.join(root,'src/bridge.cjs'));
 const unknown=await openDelete(other.session.id);
 await unknown.getByRole('button',{name:'删除',exact:true}).click();
 await page.getByText('未收到删除确认。连接恢复后可刷新会话列表。',{exact:true}).waitFor();
 await page.getByRole('button',{name:'刷新会话列表',exact:true}).click();
 assert.equal((await index()).tasks.some(task=>task.id===other.session.id),true);
 await assert.rejects(
  ()=>page.evaluate(task=>window.desktop.deleteTask(task),{id:other.session.id,source_id:task.source_id}),
  /无法读取会话来源/,
 );
 await moveFolder(workspace,`${workspace}-moved`);
 try{
  const missing=await openDelete(other.session.id);
  await missing.getByRole('button',{name:'删除',exact:true}).click();
  await page.locator('#error-banner').filter({hasText:'工作区文件夹不可用'}).waitFor();
  assert.equal((await index()).tasks.some(task=>task.id===other.session.id),true);
 }finally{await moveFolder(`${workspace}-moved`,workspace);}
 const deleteOther=await openDelete(other.session.id);
 await deleteOther.getByRole('button',{name:'删除',exact:true}).click();
 await page.waitForFunction(id=>!document.querySelector(`.session-row[data-session-id="${id}"]`),other.session.id);
 assert.equal(await page.locator('#conversation-title').textContent(),renamed.title);
 assert.equal(rows(otherSource,'SELECT COUNT(*) AS count FROM sessions WHERE id = ?',other.session.id)[0].count,0);
 assert.equal(await readFile(path.join(workspace,'untouched.txt'),'utf8'),'User file');
 await page.locator('#message').fill('fixture-turn-hold');
 await page.locator('#message').press('Enter');
 await page.getByText('fixture-held-answer',{exact:true}).waitFor();
 const runningDelete=await openDelete(id);
 await runningDelete.getByRole('button',{name:'删除',exact:true}).click();
 await page.locator('#error-banner').filter({hasText:'会话仍然存在'}).waitFor();
 assert.equal(rows(task.source_id,'SELECT COUNT(*) AS count FROM sessions WHERE id = ?',id)[0].count,1);
 const canceledTurn=await command(id,{type:'cancel_task',session_id:id});
 assert.equal(canceledTurn.ok,true);
 await page.waitForFunction(id=>window.desktop.listTasks().then(index=>index.tasks.some(task=>task.id===id&&task.status==='cancelled')),id);
 const deleteCurrent=await openDelete(id);
 await deleteCurrent.getByRole('button',{name:'删除',exact:true}).click();
 await page.waitForFunction(id=>!document.querySelector(`.session-row[data-session-id="${id}"]`)&&!document.querySelector('.session-row[aria-selected="true"]'),id);
 assert.equal(rows(task.source_id,'SELECT COUNT(*) AS count FROM sessions WHERE id = ?',id)[0].count,0);
 assert.equal(await readFile(path.join(home,'config.toml'),'utf8'),config,'SelectModel must not rewrite the user default');assert.deepEqual(errors,[]);assert.deepEqual(fixture.errors,[]);
 const evidence={creation_request_id:creationId,same_creation_id_returned_original_session:true,durable_sessions:1,durable_tasks:1,same_snapshot_rename_replies:race,rename_winner:raceInputs[winner].command.name,duplicate_command_id:renameInput.command_id,duplicate_command_no_new_version:true,scope:'real Electron Main/preload + Rust bridge + Runtime, isolated fixture provider',temporary_home:home,session_id:id,source_id:task.source_id,runtime_pid:runtime.pid,rename_snapshot_and_index:true,desktop_reopen_rename_persisted:true,select_model_observed:restored.model,invalid_model_rejected:invalid.error.message,invalid_model_preserved_previous:true,default_config_unchanged:true,archive_hidden_from_default_index:true,archive_session_record_retained:true,archive_reattach_possible_with_known_source_and_id:true,archive_still_hidden_after_reattach:true,unarchive_menu_and_restart_verified:true,delete_cancel_preserved_session:true,delete_other_source_preserved_selection_and_files:true,delete_running_preserved_session:true,delete_current_cleared_selection_and_storage:true,provider_requests:fixture.requests.length,page_errors:errors,passed:true};
 await writeFile(path.join(output,'session-actions-evidence.json'),JSON.stringify(evidence,null,2)+'\n');console.log(JSON.stringify(evidence,null,2));
}catch(error){await writeFile(path.join(output,'session-actions-evidence.json'),JSON.stringify({passed:false,error:error.message,page_errors:errors},null,2)+'\n');throw error;}
finally{
 if(application)await close();await fixture.close();
 await Promise.all([runtime?.pid&&recordIdleExit(runtime.pid),otherRuntime?.pid&&awaitIdleExit(otherRuntime.pid)]);
}
