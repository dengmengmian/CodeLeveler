// Real Electron/Main/bridge/Runtime attachment with synthetic durable history.
// No inference, provider request, tool execution, or user's session is involved.
import { expandTurnProcess } from './tool-inspector.mjs';
import {_electron as electron} from 'playwright';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile} from 'node:fs/promises';
import {DatabaseSync} from 'node:sqlite';
import {createServer} from 'node:http';
import {spawn} from 'node:child_process';
import path from 'node:path';import {fileURLToPath} from 'node:url';
const root=fileURLToPath(new URL('..',import.meta.url));
const output=process.env.LEVELER_ACCEPTANCE_OUTPUT||path.resolve(root,'../../../docs/dev/conversation-fixes/performance');await mkdir(output,{recursive:true});
const temp=await mkdtemp('/tmp/clhp-'),home=path.join(temp,'home');await mkdir(home);
let providerRequests=0;const server=createServer((_req,res)=>{providerRequests++;res.writeHead(500);res.end('Inference is not part of this acceptance');});await new Promise(r=>server.listen(0,'127.0.0.1',r));
await writeFile(path.join(home,'config.toml'),`default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`,{mode:0o600});
let app,page,runtime;const errors=[],timings={},turns=80;
async function launch(){app=await electron.launch({args:[root,`--user-data-dir=${path.join(temp,'profile')}`],env:{...process.env,ELECTRON_RUN_AS_NODE:undefined,LEVELER_BINARY:process.env.LEVELER_BINARY||path.resolve(root,'../../../target/debug/leveler'),LEVELER_HOME:home,LEVELER_CONFIG_DIR:undefined,LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'1'}});page=await app.firstWindow();page.setDefaultTimeout(30000);page.on('pageerror',e=>errors.push(e.message));await page.waitForSelector('#new-session');}
async function close(){await app.evaluate(({app})=>app.exit(0));app=null;}
async function exited(pid){const deadline=Date.now()+20000;while(Date.now()<deadline){try{process.kill(pid,0);}catch(error){if(error.code==='ESRCH')return;throw error;}await new Promise(r=>setTimeout(r,100));}throw Error('Isolated runtime did not exit normally');}
async function blockedIndexOpen(source,id){
 const directory=path.join(home,'state/projects/blocked-audit');await mkdir(directory,{recursive:true});
 const lock=new DatabaseSync(path.join(directory,'sessions.db'));
 lock.exec("CREATE TABLE sessions(id TEXT PRIMARY KEY,repository TEXT,goal TEXT,status TEXT,model TEXT,state TEXT,created_at TEXT,updated_at TEXT);PRAGMA journal_mode=DELETE;BEGIN EXCLUSIVE");
 try{return await new Promise((resolve,reject)=>{
  const child=spawn(process.env.LEVELER_BINARY||path.resolve(root,'../../../target/debug/leveler'),['desktop-bridge'],{env:{...process.env,LEVELER_HOME:home,LEVELER_CONFIG_DIR:undefined,LEVELER_DAEMON_IDLE_TIMEOUT_SECS:'1'}});
  const started=performance.now(),responses=[],result={};let buffer='';
  const timer=setTimeout(()=>{child.kill();reject(Error('Concurrent discovery/open exceeded 20 seconds'));},20000);
  child.on('error',reject);child.stdout.on('data',chunk=>{buffer+=chunk;for(let end;(end=buffer.indexOf('\n'))>=0;){const raw=buffer.slice(0,end);buffer=buffer.slice(end+1);const frame=JSON.parse(raw);if(frame.id==='index'||frame.id==='open'){if(!frame.ok){reject(Error(`Concurrent ${frame.id} request failed`));child.stdin.end();return;}responses.push(frame.id);result[frame.id]=Math.round(performance.now()-started);if(frame.id==='index')result.source_errors=frame.result.source_errors.length;if(responses.length===2)child.stdin.end();}}});
  child.on('close',code=>{clearTimeout(timer);if(code===0&&responses.length===2)resolve({...result,order:responses});else reject(Error('Concurrent bridge did not finish both responses'));});
  child.stdin.write(JSON.stringify({id:'index',method:'list_tasks',params:{}})+'\n'+JSON.stringify({id:'open',method:'open',params:{source_id:source,session_id:id}})+'\n');
 });}finally{lock.exec('ROLLBACK');lock.close();}
}
function seed(source,id){const db=new DatabaseSync(source);try{db.exec('PRAGMA foreign_keys=ON;BEGIN');const turn=db.prepare("INSERT INTO turns(id,session_id,ordinal,kind,status,created_at,finished_at) VALUES(?,?,?,'chat','completed',?,?)");const message=db.prepare('INSERT INTO session_messages(session_id,turn_id,ordinal,payload,created_at) VALUES(?,?,?,?,?)');const event=db.prepare('INSERT INTO events(id,session_id,turn_id,sequence,type,payload,created_at) VALUES(?,?,?,?,?,?,?)');let sequence=0,ordinal=0;const start=Date.now()-turns*10000;for(let i=0;i<turns;i++){const tid=`perf-turn-${i}`;const at=ms=>new Date(start+i*10000+ms).toISOString();turn.run(tid,id,i+1,at(0),at(9000));message.run(id,tid,++ordinal,JSON.stringify({role:'user',content:[{type:'text',text:`Synthetic history request ${i}`}]}),at(1));const record=(type,payload,ms)=>event.run(`perf-event-${++sequence}`,id,tid,sequence,type,JSON.stringify({type,payload}),at(ms));record('turn_started',{turn_id:tid,kind:{kind:'chat'}},0);for(let j=0;j<3;j++){const call_id=`perf-${i}-${j}`;record('tool_call_started',{call_id,name:'read_file',arguments:JSON.stringify({path:`synthetic/${i}-${j}.txt`}),parallel:false,model_step:j+1},100+j*100);record('tool_call_finished',{call_id,name:'read_file',is_error:false,preview:'SYNTHETIC HISTORY OUTPUT\n'+'read-only fixture output\n'.repeat(600)},150+j*100);}const text=`Synthetic history answer ${i}.\n\n`+'This is a durable rendering fixture, not an execution claim. '.repeat(12);record('assistant_message',{text,reasoning:[]},8000);message.run(id,tid,++ordinal,JSON.stringify({role:'assistant',content:[{type:'text',text}]}),at(8001));record('task_finished',{outcome:'completed',reason:null},9000);}db.prepare("UPDATE sessions SET status='completed',state='complete',collaboration='chat',updated_at=? WHERE id=?").run(new Date().toISOString(),id);db.exec('COMMIT');}finally{db.close();}}
async function open(id,expectedMessages,label){const start=performance.now();await page.locator(`.session-row[data-session-id="${id}"]`).click();await page.waitForFunction(({id,count})=>document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId===id&&document.querySelectorAll('#conversation .message').length===count&&document.querySelectorAll('#conversation button.turn-process-toggle[aria-expanded="false"]').length===count/2&&document.querySelector('#conversation-status').textContent!=='连接 Runtime…',{id,count:expectedMessages});await page.evaluate(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))));timings[label]=Math.round(performance.now()-start);}
try{
 await launch();const first=await page.evaluate(()=>window.desktop.createTask(null,crypto.randomUUID(),undefined,'chat'));const second=await page.evaluate(()=>window.desktop.createTask(null,crypto.randomUUID(),undefined,'chat'));const tasks=(await page.evaluate(()=>window.desktop.listTasks())).tasks;const source=tasks.find(t=>t.id===first.session.id).source_id;runtime=await page.evaluate(()=>window.desktop.runtimeInfo());process.kill(runtime.pid,0);await close();await exited(runtime.pid);
 seed(source,first.session.id);
 await launch();await page.locator(`.session-row[data-session-id="${first.session.id}"]`).waitFor();await open(first.session.id,turns*2,'cold_runtime_history_open_ms');runtime=await page.evaluate(()=>window.desktop.runtimeInfo());await open(second.session.id,0,'switch_to_empty_ms');await open(first.session.id,turns*2,'warm_history_open_ms');
 // Sample the newest turn only after both default-open measurements.
 assert.equal(await page.locator('#conversation .execution-group, #conversation .tool-row').count(),0);
 await expandTurnProcess(page);
 const group=page.locator('#conversation .execution-group');
 await group.locator(':scope > .execution-summary').click();
 const tools=group.locator('.tool-row');
 await tools.first().waitFor();
 assert.deepEqual(await tools.evaluateAll(rows=>rows.map(row=>row.dataset.toolId)),[0,1,2].map(j=>`perf-${turns-1}-${j}`));
 assert.deepEqual(errors,[]);assert.equal(providerRequests,0);
 const contention=await blockedIndexOpen(source,first.session.id);assert.equal(contention.source_errors,1,'the unrelated source must actually be locked');if(process.env.LEVELER_EXPECT_NONBLOCKING==='1')assert.equal(contention.order[0],'open','discovery still blocked history attachment');
 await page.screenshot({path:path.join(output,'real-history.png')});const report={scope:'real Electron/Main/bridge/Runtime with isolated synthetic persisted 80-turn / 240-tool history; zero inference or tool execution',turns,tools:turns*3,timings_ms:timings,unrelated_locked_index:contention,provider_requests:providerRequests,page_errors:errors,temporary_home:home,passed:true};await writeFile(path.join(output,'history-performance.json'),JSON.stringify(report,null,2));console.log(JSON.stringify(report));
}catch(error){await writeFile(path.join(output,'history-performance.json'),JSON.stringify({passed:false,error:error.message,timings_ms:timings,page_errors:errors},null,2));throw error;}finally{if(app)await close();await new Promise(r=>server.close(r));if(runtime?.pid)await exited(runtime.pid);}
