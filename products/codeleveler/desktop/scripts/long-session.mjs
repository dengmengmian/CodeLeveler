// Synthetic render/interaction acceptance. This is not real Runtime dogfood.
import { inspectTool } from './tool-inspector.mjs';
import {_electron as electron} from 'playwright';
import { shortcut } from './shortcut.mjs';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,chmod} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import os from 'node:os';
import http from 'node:http';
import {performance} from 'node:perf_hooks';
const root=path.resolve(fileURLToPath(new URL('..',import.meta.url)));
const output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.join(root, '../../../test-output/desktop');await mkdir(output,{recursive:true});
const temporary=await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-long-'));const home=path.join(temporary,'home');await mkdir(home,{recursive:true});
const wrapper=path.join(temporary,'bridge');
const quote=value=>"'"+value.replaceAll("'","'\\''")+"'";
await writeFile(wrapper,`#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root,'test/fixtures/long-session.cjs'))}\n`);await chmod(wrapper,0o700);
const server=http.createServer((request,response)=>{response.writeHead(200,{'Content-Type':'text/html'});response.end('<!doctype html><title>Synthetic browser fixture</title><h1>Real native browser content</h1><p>This is an HTTP test fixture, not an Agent browser.</p>');});await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
const url=`http://127.0.0.1:${server.address().port}/`;
let application,page;const timings={},errors=[];
async function timed(name,fn){const start=performance.now();await fn();timings[name]=Math.round(performance.now()-start);assert.ok(timings[name]<3000,`${name} took ${timings[name]}ms; interaction exceeded 3s budget`);}
function visibleMessage(text,timeout=15000){return page.waitForFunction(needle=>{
 const scroll=document.querySelector('#conversation-scroll');if(!scroll)return false;
 const box=scroll.getBoundingClientRect();
 return [...document.querySelectorAll('.message')].some(el=>{
  const r=el.getBoundingClientRect();
  return r.width>0&&r.height>0&&r.bottom>box.top+1&&r.top<box.bottom-1&&(el.textContent||'').includes(needle);
 });
},text,{timeout});}
function visibleTranscript(timeout=15000){return page.waitForFunction(()=>{
 const scroll=document.querySelector('#conversation-scroll');if(!scroll)return false;
 const box=scroll.getBoundingClientRect();
 return [...document.querySelectorAll('.message')].some(el=>{
  const r=el.getBoundingClientRect();
  return r.width>0&&r.height>0&&r.bottom>box.top+1&&r.top<box.bottom-1&&(el.textContent||'').includes('Synthetic');
 });
},null,{timeout});}
const scrollEdge=which=>page.evaluate(async edge=>{
 const list=document.querySelector('#conversation-scroll');const frame=()=>new Promise(resolve=>requestAnimationFrame(resolve));
 if(edge==='top'){list.scrollTop=0;await frame();await frame();return;}
 for(let i=0;i<6;i+=1){list.scrollTop=list.scrollHeight;await frame();await frame();if(list.scrollTop+list.clientHeight>=list.scrollHeight-2)break;}
},which);
async function scrollToSelector(selector){await page.evaluate(async sel=>{
 const list=document.querySelector('#conversation-scroll');const frame=()=>new Promise(resolve=>requestAnimationFrame(resolve));
 const start=list.scrollTop;
 for(let y=start;y<=start+4000;y+=250){list.scrollTop=y;await frame();await frame();const el=document.querySelector(sel);if(!el)continue;const r=el.getBoundingClientRect(),b=list.getBoundingClientRect();if(r.width>0&&r.height>0&&r.bottom>b.top+1&&r.top<b.bottom-1)return;}
 throw new Error(`selector not visible after scrolling: ${sel}`);
},selector);}
async function scrollBottomUntil(text,timeout=8000){const deadline=Date.now()+timeout;while(Date.now()<deadline){await scrollEdge('bottom');if(await page.evaluate(needle=>{const scroll=document.querySelector('#conversation-scroll');if(!scroll)return false;const box=scroll.getBoundingClientRect();return [...document.querySelectorAll('.message')].some(el=>{const r=el.getBoundingClientRect();return r.width>0&&r.height>0&&r.bottom>box.top+1&&r.top<box.bottom-1&&(el.textContent||'').includes(needle);});},text))return;await page.waitForTimeout(150);}throw new Error(`tail message not visible after ${timeout}ms: ${text}`);}
function waitThought(timeout=15000){return page.waitForFunction(()=>{
 const el=document.querySelector('.thought-row.thought-live .thought-preview');
 if(!el||(el.textContent||'').length<=10)return false;
 const r=el.getBoundingClientRect();return r.width>0&&r.height>0;
},null,{timeout});}
function liveStreaming(timeout=8000){return page.waitForFunction(()=>{
 const scroll=document.querySelector('#conversation-scroll');if(!scroll)return false;
 const box=scroll.getBoundingClientRect();
 return [...document.querySelectorAll('[data-message-id="a99"] .markdown')].some(el=>{
  const r=el.getBoundingClientRect();
  return r.width>0&&r.height>0&&r.bottom>box.top+1&&r.top<box.bottom-1&&(el.textContent||'').includes('streaming');
 });
},null,{timeout});}
try{
 application=await electron.launch({args:[root,`--user-data-dir=${path.join(temporary,'electron-profile')}`],env:{...process.env,HOME:home,XDG_CONFIG_HOME:path.join(home,'.config'),LEVELER_BINARY:wrapper}});application.process().stderr.on('data',data=>process.stderr.write(data));page=await application.firstWindow();page.on('console',message=>{if(message.type()==='error')console.error(message.text());});page.setDefaultTimeout(15000);page.on('pageerror',error=>errors.push(error.message));
 await application.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows()[0].setSize(1600,1000));
 await page.waitForFunction(()=>document.querySelector('.session-row[data-session-id="long"]'));
 await timed('open_history',async()=>{await page.locator('.session-row[data-session-id="long"]').click();await visibleTranscript(15000);});
 await timed('scroll_top',async()=>{await scrollEdge('top');await visibleMessage('Synthetic turn 1',5000);});
 await timed('expand_16k_tool',async()=>{await scrollToSelector('.execution-group');await page.locator('.execution-group').first().locator('summary').click();await page.locator('.tool-row[data-tool-id="t0-2"] summary').waitFor({state:'visible',timeout:5000});await page.locator('.tool-row[data-tool-id="t0-2"] summary').click();assert.equal((await inspectTool(page, page.locator('.tool-row[data-tool-id="t0-2"]'), dialog => dialog.locator('.tool-terminal-output').innerText())).length,16000);});
 await page.keyboard.press(shortcut('T'));await page.waitForFunction(()=>window.desktop.browserState().then(state=>state.tabs.length===1));await page.locator('.browser-address-wrap input').fill(url);await page.locator('.browser-address-wrap input').press('Enter');
 await page.waitForFunction(url=>window.desktop.browserState().then(state=>state.tabs.some(tab=>tab.url===url&&!tab.loading)),url);
 await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
 await page.screenshot({path:path.join(output,'long-session-browser.png')});
 await page.locator('#message').fill('synthetic streaming start');await page.locator('#send').click();
 await scrollBottomUntil('streaming',8000);await liveStreaming(8000);await waitThought(15000);
 await timed('type_while_browser_and_streaming',async()=>{await page.locator('#message').fill('输入响应测试 during streaming');assert.equal(await page.locator('#message').inputValue(),'输入响应测试 during streaming');});
 await timed('scroll_during_streaming',async()=>{await scrollBottomUntil('streaming',5000);await liveStreaming(5000);});
 await page.screenshot({path:path.join(output,'long-session-streaming.png')});
 await timed('switch_short_task',async()=>{await page.locator('.session-row[data-session-id="short"]').click();await page.getByText('Short task switch target',{exact:true}).waitFor();assert.equal(await page.locator('.execution-group').count(),0);});
 await timed('restore_long_task',async()=>{await page.locator('.session-row[data-session-id="long"]').click();await visibleTranscript(10000);await scrollBottomUntil('Synthetic response 100',5000);await waitThought(10000);});
 assert.deepEqual(errors,[]);
 const evidence={scope:'test-only synthetic JSONL bridge; not real Runtime or Agent Browser dogfood',rendering:'windowed',turns:100,messages:200,tools:300,verified:{firstScreenTail:'Synthetic response 100',head:'Synthetic turn 1',expandedToolOutputChars:16000,streaming:true,switchRestore:true},each_completed_tool_output_chars:16000,reasoning_source_chars:'Synthetic provider reasoning, no execution claim.\n'.length*2200,live_reasoning_preview_chars:await page.locator('.thought-row.thought-live .thought-preview').evaluate(n=>n.textContent.length),native_browser:'security preferences covered by browser-dock.mjs',timings_ms:timings,interaction_budget_ms:3000,page_errors:errors,passed:true};
 await writeFile(path.join(output,'long-session-evidence.json'),JSON.stringify(evidence,null,2)+'\n');console.log(JSON.stringify(evidence,null,2));
}catch(error){if(page&&!page.isClosed())await page.screenshot({path:path.join(output,'long-session-failure.png')}).catch(()=>{});await writeFile(path.join(output,'long-session-evidence.json'),JSON.stringify({passed:false,error:error.message,timings_ms:timings,page_errors:errors},null,2)+'\n');throw error;}
finally{if(application)await application.evaluate(({app})=>app.exit(0)).catch(()=>{});await new Promise(resolve=>server.close(resolve));}
