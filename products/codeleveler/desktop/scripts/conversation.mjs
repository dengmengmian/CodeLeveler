// Real Runtime + test-only streaming provider. Markdown is returned through the
// real model protocol and never injected into the UI DOM by the harness.
import {_electron as electron} from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {mkdtemp,mkdir,writeFile,readFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import os from 'node:os';
if(process.env.LEVELER_CONVERSATION_SCENARIO==='full-execution'){await import('./conversation-runtime.mjs');}else{
const root=path.resolve(fileURLToPath(new URL('..',import.meta.url)));
const temporary=await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-conversation-')),home=path.join(temporary,'home');await mkdir(home);
const output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.join(root, '../../../test-output/desktop');await mkdir(output,{recursive:true});
const literalCode='const sample = "<script>window.__markdownExecuted = true</script>";\nconst padding = "'+'x'.repeat(120)+'";\nconsole.log(sample);';
let rich='',providerCalls=0,imageRequests=0,documentRequests=0,streamWrites=0;const providerErrors=[];
const server=createServer(async(request,response)=>{
 try{
  if(request.url==='/track.png'){imageRequests++;response.writeHead(200,{'content-type':'image/png'});response.end();return;}
  if(request.url==='/docs'){documentRequests++;response.writeHead(200,{'content-type':'text/html'});response.end('<!doctype html><title>Conversation linked page</title><h1>Actual manual browser page</h1>');return;}
  if(request.method!=='POST'){response.writeHead(404);response.end();return;}
  let text='';for await(const chunk of request)text+=chunk;const body=JSON.parse(text);
  if(!(body.tools??[]).length){response.writeHead(200,{'content-type':'application/json'});response.end(JSON.stringify({id:'auxiliary',choices:[{index:0,message:{role:'assistant',content:'Fixture auxiliary response.'},finish_reason:'stop'}]}));return;}
  providerCalls++;const users=body.messages.filter(m=>m.role==='user');const long=String(users.at(-1)?.content).includes('conversation-long');
  const answer=long?'# Long streaming response\n\n'+Array.from({length:180},(_,i)=>`第 ${i+1} 段：**真实流式测试**，用于验证会话滚动和 Composer 并发输入。\n\n`).join('')+'\nLONG_STREAM_COMPLETE':rich;
  response.writeHead(200,{'content-type':'text/event-stream'});
  const write=(delta,finish_reason=null)=>{streamWrites++;response.write('data: '+JSON.stringify({id:'conversation-fixture',object:'chat.completion.chunk',created:1,model:'fixture-model',choices:[{index:0,delta,finish_reason}]})+'\n\n');};
  for(let offset=0;offset<answer.length;offset+=long?80:45){write({content:answer.slice(offset,offset+(long?80:45))});await new Promise(resolve=>setTimeout(resolve,long?30:20));}
  write({},'stop');response.end('data: [DONE]\n\n');
 }catch(error){providerErrors.push(error.message);response.destroy(error);}
});await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
const baseURL=`http://127.0.0.1:${server.address().port}`;
rich=`# Rich conversation acceptance\n\nThis is **rendered bold** and *rendered emphasis*, with \`inline code\`.\n\n- First bullet\n- Second bullet\n\n1. First ordered\n2. Second ordered\n\n> A visible quoted result.\n\n\`\`\`js\n${literalCode}\n\`\`\`\n\n| Name | Count | Alpha | Beta | Gamma | Delta | Epsilon | Zeta |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n| Files | 3 | one | two | three | four | five | six |\n\n[Safe documentation](${baseURL}/docs)\n\n<script>window.__markdownExecuted = true</script>\n\n<img src="${baseURL}/track.png" onerror="window.__markdownExecuted = true">\n\n[Dangerous link](javascript:alert%281%29)\n\n![External tracking image](${baseURL}/track.png)\n\nRICH_STREAM_COMPLETE`;
await writeFile(path.join(home,'config.toml'),`default_model = "fixture/m"\n[providers.fixture]\nprotocol = "openai_chat"\nbase_url = "${baseURL}"\napi_key = "test-only-fixture"\n[models.m]\nprovider = "fixture"\nmodel_id = "fixture-model"\ncontext_window = 131072\n`,{mode:0o600});
const binary=process.env.LEVELER_BINARY??path.resolve(root,'../../../target/debug/leveler');
const producer={source_sha:execFileSync('git',['rev-parse','HEAD'],{cwd:root,encoding:'utf8'}).trim(),source_changes:execFileSync('git',['status','--porcelain'],{cwd:root,encoding:'utf8'}).trim(),binary_path:binary,binary_version:execFileSync(binary,['--version'],{encoding:'utf8'}).trim(),binary_sha256:createHash('sha256').update(await readFile(binary)).digest('hex'),script_sha256:createHash('sha256').update(await readFile(fileURLToPath(import.meta.url))).digest('hex')};
await writeFile(path.join(output,'producer-evidence.json'),JSON.stringify(producer,null,2)+'\n');
let application,page,clipboardCaptured=false,runtime,primaryError;const pageErrors=[],evidence={scope:'real Desktop / Runtime streaming test-only provider, isolated home',temporary_home:home,producer};
async function cleanupRuntime(){
 if(!runtime){await writeFile(path.join(output,'cleanup-evidence.json'),JSON.stringify({runtime_observed:false,signaled:false})+'\n');return;}
 const deadline=Date.now()+45000;let gone=false;
 while(Date.now()<deadline){try{process.kill(runtime.pid,0);}catch(error){if(error.code==='ESRCH'){gone=true;break;}throw error;}await new Promise(resolve=>setTimeout(resolve,100));}
 const cleanup={runtime_pid:runtime.pid,runtime_id:runtime.runtime_id,normal_idle_exit_observed:gone,signaled:false};
 await writeFile(path.join(output,'cleanup-evidence.json'),JSON.stringify(cleanup,null,2)+'\n');
 if(!gone&&!primaryError)throw new Error('Isolated Runtime did not exit normally; no signal sent');
}
async function capture(name){await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));await page.screenshot();const image=await application.evaluate(async({BrowserWindow})=>(await BrowserWindow.getAllWindows()[0].capturePage()).toPNG().toString('base64'));await writeFile(path.join(output,name+'.png'),Buffer.from(image,'base64'));}
async function settled(marker){await page.waitForFunction(marker=>document.querySelector('.message.assistant:last-of-type .markdown')?.textContent.includes(marker)&&['已回答','已完成'].includes(document.querySelector('#conversation-status').textContent),marker,{timeout:60000});}
try{
 application=await electron.launch({args:[root,`--user-data-dir=${path.join(temporary,'electron-profile')}`],env:{...process.env,LEVELER_HOME:home,LEVELER_BINARY:binary,LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'10'}});page=await application.firstWindow();page.setDefaultTimeout(15000);page.on('pageerror',error=>pageErrors.push(error.message));await page.waitForFunction(()=>window.desktop&&document.querySelector('#new-session')&&document.querySelector('#brand-version')?.textContent.startsWith('v'));
 await page.locator('#message').fill('conversation-rich: render the structured answer');await page.locator('#send').click();await settled('RICH_STREAM_COMPLETE');runtime=await page.evaluate(()=>window.desktop.runtimeInfo());assert.ok(Number.isInteger(runtime.pid)&&runtime.pid>0,'own Runtime PID must be observed');evidence.runtime=runtime;
 const sessionId=await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
 const snapshot=await page.evaluate(id=>window.desktop.snapshot(id),sessionId);
 assert.ok(snapshot.title || snapshot.goal,'the real Runtime session must have a title');
 assert.equal(await page.locator('#composer-docks .goal-dock').count(),0,'a session title must not become an editable goal above the composer');
 evidence.session_title_not_composer_goal=true;
 const body=page.locator('.message.assistant .markdown').last();
 for(const tag of ['h1','strong','em','ul','ol','blockquote','pre code','table th','table td'])assert.ok(await body.locator(tag).count(),`${tag} missing from real assistant response`);
 assert.equal(await body.locator('strong').first().textContent(),'rendered bold');assert.equal(await body.locator('pre code').textContent(),literalCode);
 // Shared code block: one header, real language, wrap toggle and aria state; no legacy banner.
 const codeBlock=body.locator('.md-code-block').first();assert.equal(await codeBlock.count(),1);
 assert.equal(await body.locator('.code-banner').count(),0);assert.equal(await body.locator('.code-copy').count(),0);
 assert.equal(await codeBlock.locator('.md-code-head').count(),1);assert.equal(await codeBlock.locator('.md-code-lang').innerText(),'js');
 assert.equal(await codeBlock.locator('pre.md-pre code.language-js').count(),1);
 const codeWrap=codeBlock.locator('.md-wrap-btn');assert.equal(await codeWrap.getAttribute('aria-label'),'自动换行');assert.equal(await codeWrap.getAttribute('aria-pressed'),'false');
 await codeWrap.click();assert.equal(await codeWrap.getAttribute('aria-pressed'),'true');assert.equal(await codeBlock.locator('pre.md-pre').evaluate(n=>n.classList.contains('wrap')),true);
 await codeWrap.click();assert.equal(await codeWrap.getAttribute('aria-pressed'),'false');assert.equal(await codeBlock.locator('pre.md-pre').evaluate(n=>n.classList.contains('wrap')),false);
 const codeCopy=codeBlock.locator('.md-copy-btn');assert.equal(await codeCopy.getAttribute('aria-label'),'复制 js 代码');assert.equal(await codeCopy.innerText(),'复制');
 assert.equal(await codeBlock.locator('svg').count(),0);
 // The message action controls own SVG icons; they are not model-authored Markdown.
 assert.equal(await body.locator('script,img,svg,iframe,object').evaluateAll(nodes=>nodes.filter(node=>!(node.tagName.toLowerCase()==='svg'&&node.closest('button.md-copy-btn,button.md-wrap-btn,button.message-copy'))).length),0);
 assert.equal(await page.evaluate(()=>typeof window.__markdownExecuted),'undefined');assert.equal(imageRequests,0);
 const badLinks=await body.locator('a[href]').evaluateAll(nodes=>nodes.map(n=>n.getAttribute('href')).filter(href=>!/^https?:\/\//i.test(href)));assert.deepEqual(badLinks,[]);const docsLink=body.locator('a.markdown-link[href]');assert.deepEqual(await docsLink.evaluateAll(nodes=>nodes.map(n=>n.getAttribute('href'))),[baseURL+'/docs']);
 await capture('conversation-rich-markdown');
 await application.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows()[0].setSize(700,860));await page.waitForFunction(()=>innerWidth===700);await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
 const narrow=await page.evaluate(()=>{const pre=document.querySelector('.message.assistant pre');const table=document.querySelector('.message.assistant .markdown-table');return {mainOverflow:document.documentElement.scrollWidth>innerWidth,codeOverflow:getComputedStyle(pre).overflowX,tableOverflow:getComputedStyle(table).overflowX,codeScrolls:pre.scrollWidth>pre.clientWidth,tableScrolls:table.scrollWidth>table.clientWidth};});assert.equal(narrow.mainOverflow,false);assert.equal(narrow.codeOverflow,'auto');assert.equal(narrow.tableOverflow,'auto');assert.equal(narrow.codeScrolls,true);assert.equal(narrow.tableScrolls,true);evidence.narrow=narrow;await body.locator('.markdown-table').evaluate(n=>n.scrollIntoView({block:'center'}));await capture('conversation-rich-narrow');await application.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows()[0].setSize(1280,860));
 // UI copy actions must put the actual content on the operating-system clipboard.
 await application.evaluate(async({clipboard,ClipboardItem})=>{const saved=[];for(const item of await clipboard.read()){const data=Object.create(null);for(const type of item.types)data[type]=await item.getType(type);saved.push(new ClipboardItem(data));}globalThis.__conversationClipboard=saved;});clipboardCaptured=true;
 const message=body.locator('..');const copyCode=message.locator('.md-copy-btn[aria-label="复制 js 代码"]').first();await copyCode.click();await page.waitForTimeout(150);const copiedCode=await application.evaluate(({clipboard})=>clipboard.readText());assert.equal(copiedCode,literalCode);assert.equal(await copyCode.innerText(),'已复制');
 const copyMessage=message.locator('.message-copy').first();await copyMessage.click();await page.waitForTimeout(150);const copiedMessage=await application.evaluate(({clipboard})=>clipboard.readText());assert.equal(copiedMessage,rich);
 // Explicit test-only API fault seam; production failure feedback is unchanged.
 await application.evaluate(({ipcMain})=>{globalThis.__conversationCopyHandler=ipcMain._invokeHandlers.get('desktop:copy-text');ipcMain.removeHandler('desktop:copy-text');ipcMain.handle('desktop:copy-text',()=>{throw new Error('Test-only clipboard write rejected');});});
 try{await copyCode.click();const toast=page.locator('.toast').last();await toast.waitFor();assert.equal(await copyCode.innerText(),'复制失败');assert.match(await toast.innerText(),/复制失败/);assert.match(await toast.innerText(),/Test-only clipboard write rejected/);}finally{await application.evaluate(({ipcMain})=>{ipcMain.removeHandler('desktop:copy-text');ipcMain.handle('desktop:copy-text',globalThis.__conversationCopyHandler);delete globalThis.__conversationCopyHandler;});}evidence.copy_failure_feedback_test_seam=true;
 await page.keyboard.press(shortcut('F'));await page.locator('#find-input').fill('rendered bold');await page.waitForFunction(()=>document.querySelector('#find-count').textContent==='1 / 1');
 assert.equal(await body.locator('strong').first().textContent(),'rendered bold');await capture('conversation-rich-search');await page.locator('#find-close').click();
 await docsLink.click();for(let i=0;i<100;i++){const state=await page.evaluate(()=>window.desktop.browserState());if(state.tabs.length===1&&state.tabs[0].url===baseURL+'/docs'&&state.tabs[0].title==='Conversation linked page'&&!state.tabs[0].loading)break;await page.waitForTimeout(100);}const nativeState=await page.evaluate(()=>window.desktop.browserState());assert.equal(nativeState.tabs.length,1);assert.equal(nativeState.tabs[0].url,baseURL+'/docs');assert.equal(documentRequests,1);evidence.safe_link_native_manual_browser=true;await page.locator('.pane-chrome button[aria-label="收起右侧边栏"]').first().click();
 await page.locator('#new-session').click();
 await page.waitForFunction(id=>document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId!==id,sessionId);
 await page.locator(`.session-row[data-session-id="${sessionId}"]`).click();
 await page.waitForFunction(()=>document.querySelector('.message.assistant .markdown')?.textContent.includes('RICH_STREAM_COMPLETE'));
 assert.equal(await page.locator('#composer-docks .goal-dock').count(),0,'history replay must not restore a title as a composer goal');
 evidence.history_title_not_composer_goal=true;
 await page.locator('#message').fill('conversation-long: stream long Markdown');await page.locator('#send').click();await page.waitForFunction(()=>document.querySelectorAll('.message.assistant').length===2&&document.querySelector('.message.assistant:last-of-type .markdown')?.textContent.includes('第 5 段'));
 const start=Date.now();await page.locator('#message').fill('Draft remains editable while streaming');assert.equal(await page.locator('#message').inputValue(),'Draft remains editable while streaming');evidence.streaming_input_ms=Date.now()-start;assert.ok(evidence.streaming_input_ms<1500);
 const charsBefore=await page.locator('.message.assistant .markdown').last().evaluate(n=>n.textContent.length);await page.evaluate(()=>{document.querySelector('#conversation-scroll').scrollTop=0;});await page.waitForFunction(chars=>document.querySelector('.message.assistant:last-of-type .markdown').textContent.length>chars+200,charsBefore);assert.ok(await page.locator('#conversation-scroll').evaluate(n=>n.scrollTop<100),'incoming chunks must preserve the reader position at the top');await capture('conversation-streaming-top');
 await settled('LONG_STREAM_COMPLETE');assert.equal(await page.locator('#message').inputValue(),'Draft remains editable while streaming');evidence.final_reader_scroll_top=await page.locator('#conversation-scroll').evaluate(n=>n.scrollTop);assert.ok(evidence.final_reader_scroll_top<100,'terminal refresh must preserve reader position');
 assert.ok(await page.locator('.message.assistant').last().locator('strong').count()>=180);assert.ok(await page.locator('#conversation-scroll').evaluate(n=>n.scrollHeight>n.clientHeight));
 assert.equal(imageRequests,0);assert.deepEqual(providerErrors,[]);assert.deepEqual(pageErrors,[]);
 Object.assign(evidence,{semantic_markdown:true,code_literal_preserved:true,message_clipboard_exact:true,code_clipboard_exact:true,rendered_text_search:true,raw_html_and_script_inert:true,image_nodes:0,image_requests:imageRequests,provider_calls:providerCalls,stream_writes:streamWrites,long_paragraphs:180,draft_preserved:true,page_errors:pageErrors,provider_errors:providerErrors,passed:true});await writeFile(path.join(output,'conversation-evidence.json'),JSON.stringify(evidence,null,2)+'\n');console.log(JSON.stringify(evidence,null,2));
}catch(error){primaryError=error;const observed=page&&!page.isClosed()?await page.evaluate(()=>({forbidden_nodes:[...document.querySelectorAll('.message.assistant .markdown script,.message.assistant .markdown img,.message.assistant .markdown svg,.message.assistant .markdown iframe,.message.assistant .markdown object')].map(node=>node.outerHTML),markdown_executed:typeof window.__markdownExecuted})).catch(()=>null):null;Object.assign(evidence,{passed:false,error:error.message,page_errors:pageErrors,provider_errors:providerErrors,image_requests:imageRequests,provider_calls:providerCalls,observed});await writeFile(path.join(output,'conversation-evidence.json'),JSON.stringify(evidence,null,2)+'\n');if(page&&!page.isClosed())await capture('conversation-failure').catch(()=>{});throw error;}
finally{
 try{if(application&&clipboardCaptured)await application.evaluate(async({clipboard})=>{const original=globalThis.__conversationClipboard;if(original.length)await clipboard.write(original);else clipboard.clear();delete globalThis.__conversationClipboard;});}
 finally{if(application)await application.close();await new Promise(resolve=>server.close(resolve));await cleanupRuntime();}
}

}
