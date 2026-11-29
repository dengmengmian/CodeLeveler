import {test} from 'node:test';import assert from 'node:assert/strict';import {fileURLToPath} from 'node:url';import {setTimeout as delay} from 'node:timers/promises';import bridgeModule from '../src/bridge.cjs';
const fixture=fileURLToPath(new URL('./fixtures/bridge.cjs',import.meta.url));
const retryFixture=fileURLToPath(new URL('./fixtures/bridge-retry.cjs',import.meta.url));
// Bridge spawns its binary with fixed production args. Tests point that argv at
// the current Node interpreter and the fixture script, so the same peer runs on
// every platform without a shell wrapper (Windows cannot spawn a shebang file).
function peer(file=fixture){return {binary:process.execPath,args:[file]};}
async function until(check,timeout=3000){const started=Date.now();for(;;){if(await check())return;if(Date.now()-started>timeout)throw new Error('condition not met in time');await delay(20);}}
test('JSONL transport correlates responses, routes events and retains delivery uncertainty',async()=>{
 const {binary,args}=peer();const frames=[];const bridge=new bridgeModule.Bridge(binary,{args,onEvent:frame=>frames.push(frame),retryDelaysMs:[]});
 try{assert.deepEqual(await Promise.all([bridge.request('one',{n:1}),bridge.request('two',{n:2})]),[{n:1},{n:2}]);assert.equal(frames.filter(f=>f.event==='runtime').length,2);await assert.rejects(bridge.request('reject'),error=>error.kind==='outcome_unknown');}finally{await bridge.close();}
});
test('a lost bridge rejects the in-flight request as uncertain, never as success',async()=>{
 const {binary,args}=peer();const bridge=new bridgeModule.Bridge(binary,{args,retryDelaysMs:[10,20]});
 try{const lost=bridge.request('exit');await assert.rejects(lost,error=>error.kind==='outcome_unknown');}finally{await bridge.close();}
});
test('the bridge respawns after the child exits and serves later requests',async()=>{
 const {binary,args}=peer(retryFixture);const states=[];const bridge=new bridgeModule.Bridge(binary,{args,onState:state=>states.push(state),retryDelaysMs:[10,20]});
 try{
   const first=bridge.request('exit');await assert.rejects(first,error=>error.kind==='outcome_unknown');
   await until(()=>states.some(state=>state.state==='reconnecting'));
   let result=null;await until(async()=>{try{result=await bridge.request('one',{n:1});return true;}catch{return false;}});
   assert.equal(result.params.n,1);
   assert.equal(states.filter(state=>state.state==='reconnecting').length>=1,true);
 }finally{await bridge.close();}
});
test('a request made while the child is gone is definitely not sent',async()=>{
 const {binary,args}=peer(retryFixture);const bridge=new bridgeModule.Bridge(binary,{args,retryDelaysMs:[100]});
 try{
   await assert.rejects(bridge.request('exit'),error=>error.kind==='outcome_unknown');
   await assert.rejects(bridge.request('one'),error=>error.kind==='not_sent');
 }finally{await bridge.close();}
});
test('closing stops respawn and rejects later calls as closed',async()=>{
 const {binary,args}=peer(retryFixture);const states=[];const bridge=new bridgeModule.Bridge(binary,{args,onState:state=>states.push(state),retryDelaysMs:[10]});
 try{
   await bridge.close();
   await assert.rejects(bridge.request('one'),error=>error.kind==='closed');
   await delay(60);
   assert.equal(states.some(state=>state.state==='reconnecting'&&state.attempt>0),false);
 }finally{/* closed above */}
});
