import { test } from 'node:test';
import assert from 'node:assert/strict';
import { projectSnapshot, applyEvent, commandEnvelope } from '../src/state.mjs';
import { conversationItems } from '../src/presentation.mjs';
const snapshot = { id:'session-1', messages:[{id:'u1',role:'user',text:'hello'}], task_status:'running', pending_interactions:[], active_tools:[] };
test('embedded snapshot history restores tools and chronology without a second query', () => {
 const entries = [
  {event:{type:'user_message_added',message:{id:'actual-user',role:'user',text:'durable input'}}},
  {event:{type:'tool_call_started',id:'embedded-tool',name:'read_file',arguments:'{}'}},
  {event:{type:'tool_call_completed',id:'embedded-tool',ok:true,preview:'durable output'}},
 ];
 const state = projectSnapshot({...snapshot,history:{entries,omitted_turns:0}});
 assert.deepEqual(state.messages.map(m=>m.id),['actual-user']);
 assert.equal(state.tools[0].preview,'durable output');
 assert.ok(state.nextSeq >= entries.length);
});
test('explicit refreshed history takes precedence over an older embedded snapshot history', () => {
 const old = {...snapshot,history:{entries:[{event:{type:'tool_call_started',id:'old',name:'read_file',arguments:'{}'}}]}};
 assert.equal(projectSnapshot(old,[]).tools.length,0);
 const current = projectSnapshot(old,[{event:{type:'tool_call_started',id:'new',name:'read_file',arguments:'{}'}}]);
 assert.deepEqual(current.tools.map(t=>t.id),['new']);
});
test('snapshot restores transcript and only live waiter approvals', () => {
  const state = projectSnapshot({...snapshot,pending_interactions:[{type:'approval',request:{id:'a1',summary:'run'}}]});
  assert.equal(state.messages[0].text,'hello');
  assert.deepEqual(state.approvals.map(a=>a.id),['a1']);
  const restored = projectSnapshot(snapshot, [{event:{type:'approval_requested',request:{id:'stale'}}}]);
  assert.deepEqual(restored.approvals,[]);
});
test('definition trust waiters survive the snapshot and live events', () => {
  const request = {
    id:'d1', session_id:'session-1', call_id:'c1', identity:'skill:.leveler/skills/x',
    display:'.leveler/skills/x', kind:'skill', scope:'project', source:'Agent Skills',
    location:'/workspace/.leveler/skills/x', state:'unapproved',
    current_digest:'sha256:new', current_content:'--- SKILL.md ---\nbody\n',
  };
  const state = projectSnapshot({...snapshot,pending_interactions:[
    {type:'approval',request:{id:'a1',summary:'run'}},
    {type:'definition_trust',request},
  ]});
  assert.deepEqual(state.approvals.map(a=>a.id),['a1']);
  assert.deepEqual(state.definitionTrust.map(d=>d.id),['d1']);
  assert.equal(state.definitionTrust[0].current_content,'--- SKILL.md ---\nbody\n');
  const resolved = applyEvent(state,{type:'definition_trust_resolved',id:'d1'});
  assert.deepEqual(resolved.definitionTrust,[]);
  const requested = applyEvent(state,{type:'definition_trust_requested',request:{...request,id:'d2'}});
  assert.deepEqual(requested.definitionTrust.map(d=>d.id),['d1','d2']);
  const duplicate = applyEvent(requested,{type:'definition_trust_requested',request:{...request,id:'d2',state:'changed'}});
  assert.deepEqual(duplicate.definitionTrust.map(d=>d.id),['d1','d2']);
  assert.equal(duplicate.definitionTrust[1].state,'changed');
});
test('assistant stream does not invent completion or duplicate canonical messages', () => {
  let state = projectSnapshot(snapshot);
  state = applyEvent(state,{type:'assistant_message_started',message_id:'a1'});
  state = applyEvent(state,{type:'assistant_text_delta',message_id:'a1',delta:'Hello'});
  state = applyEvent(state,{type:'assistant_message_completed',message_id:'a1'});
  assert.equal(state.messages.at(-1).text,'Hello');
  assert.equal(state.status,'running');
  state = projectSnapshot({...snapshot,messages:[...snapshot.messages,{id:'a1',role:'assistant',text:'Hello'}],task_status:'answered'});
  assert.equal(state.messages.length,2);
  assert.equal(state.status,'answered');
});
test('tool evidence survives history replay but past approval cannot be clicked', () => {
  const state = projectSnapshot(snapshot,[{event:{type:'tool_call_started',id:'t1',name:'read_file',arguments:'{}'}},{event:{type:'tool_call_completed',id:'t1',ok:true,preview:'file contents'}}]);
  assert.equal(state.tools[0].preview,'file contents');
  assert.equal(state.tools[0].status,'success');
});
test('archived tool images attach to their call and survive history replay', () => {
  const image = {sha256:'a'.repeat(64),mime_type:'image/png',width:4,height:3};
  const state = projectSnapshot(snapshot,[
    {event:{type:'tool_call_started',id:'t1',name:'view_image',arguments:'{"path":"a.png"}'}},
    {event:{type:'tool_call_completed',id:'t1',ok:true,preview:'已加载图片 a.png'}},
    {event:{type:'tool_call_images',id:'t1',images:[image]}},
  ]);
  assert.deepEqual(state.tools[0].images,[image]);
  // The completion may arrive after the images event: merging by id keeps the
  // refs instead of replacing the whole row.
  const late = applyEvent(state,{type:'tool_call_images',id:'t1',images:[image,{...image,sha256:'b'.repeat(64)}],error:null});
  assert.equal(late.tools[0].images.length,2);
  assert.equal(late.tools[0].status,'success');
  const failed = applyEvent(state,{type:'tool_call_images',id:'t2',images:[],error:'图片无法保存到本地存储'});
  assert.equal(failed.tools.find(t=>t.id==='t2').imagesError,'图片无法保存到本地存储');
});
test('user messages keep the image refs the runtime persisted', () => {
  const refs = [{sha256:'c'.repeat(64),mime_type:'image/png',width:2,height:1,name:'shot.png'}];
  const state = projectSnapshot({...snapshot,messages:[{id:'u2',role:'user',text:'看图',images:1,image_refs:refs}]});
  assert.deepEqual(state.messages[0].image_refs,refs);
  const live = applyEvent(state,{type:'user_message_added',message:{id:'u3',role:'user',text:'再看',images:1,image_refs:refs}});
  assert.deepEqual(live.messages.at(-1).image_refs,refs);
});
test('runtime resolves waiter and envelope carries one stable idempotency id', () => {
  let state=projectSnapshot(snapshot);
  state=applyEvent(state,{type:'approval_requested',request:{id:'a1'}});
  state=applyEvent(state,{type:'approval_resolved',id:'a1'});
  assert.deepEqual(state.approvals,[]);
  const envelope=commandEnvelope('session-1',{type:'submit_message',session_id:'session-1',content:'hi'});
  assert.equal(envelope.session_id,'session-1');
  assert.equal(envelope.expected_version,null);
  assert.ok(envelope.command_id);
  assert.ok(Date.parse(envelope.issued_at));
});
import { approvalDecisions, clarificationAnswer } from '../src/state.mjs';
test('human consent never offers standing approvals',()=>{
 assert.deepEqual(approvalDecisions({requires_human_consent:true,always_persists:true}),['approve_once','deny']);
});
test('clarifications honor single/multi/text bounds and labels',()=>{
 assert.throws(()=>clarificationAnswer({kind:'single',options:[]},{picks:[],text:'fake'}));
 assert.throws(()=>clarificationAnswer({kind:'multi',options:['A','B'],min_choices:1,max_choices:1},{picks:['A','B']}));
 assert.equal(clarificationAnswer({kind:'multi',options:['A','B'],min_choices:1},{picks:['B']}),'B');
 assert.equal(clarificationAnswer({kind:'text'},{text:'hello'}),'hello');
});
import { applySessionMetadata } from '../src/state.mjs';
test('metadata-only session update preserves runtime live transcript and tool evidence',()=>{
 let state=projectSnapshot(snapshot);
 state=applyEvent(state,{type:'user_message_added',message:{id:'live-user',role:'user',text:'accepted live input'}});
 state=applyEvent(state,{type:'tool_call_started',id:'live-tool',name:'read_file',arguments:'{}'});
 const next=applySessionMetadata(state,{...snapshot,messages:[],goal:'retitled',task_status:'running'});
 assert.equal(next.messages.at(-1).text,'accepted live input');
 assert.equal(next.tools[0].id,'live-tool');
 assert.equal(next.session.goal,'retitled');
 assert.equal(next.status,'running');
});
test('an unordered metadata confirmation cannot clear the live plan or diff',()=>{
 let state=projectSnapshot({...snapshot,task_status:'idle'});
 state=applyEvent(state,{type:'plan_updated',plan:{steps:[{index:0,description:'Read',status:'running'}]}});
 state=applyEvent(state,{type:'diff_failed',message:'not a work tree'});
 // A snapshot fetched at command admission predates the turn's plan and has no
 // sequence, so it cannot prove the plan or diff were cleared.
 const next=applySessionMetadata(state,{...snapshot,goal:'retitled',task_status:'running',plan:null,diff:null},{liveProjection:false});
 assert.equal(next.session.goal,'retitled');
 // The admission status is still adopted: it is what makes the running
 // controls (the stop button) appear for the accepted turn.
 assert.equal(next.status,'running');
 assert.equal(next.plan.steps[0].description,'Read');
 assert.equal(next.diffError,'not a work tree');
});
test('a delayed running admission update cannot clear or rewind a streamed plan', () => {
  const before = { ...snapshot, plan: null, last_sequence: 1 };
  const prior = { state: 'completed', steps: [{ description: 'Prior turn', status: 'done' }] };
  const live = applyEvent(projectSnapshot(before), {
    type: 'plan_updated', plan: { steps: [{ description: 'Current turn', status: 'running' }] },
  });
  assert.deepEqual(applySessionMetadata(live, before).plan, live.plan);
  assert.deepEqual(applySessionMetadata(live, { ...before, plan: prior }).plan, live.plan);
  assert.deepEqual(applySessionMetadata(live, {
    ...before, task_status: 'completed', plan: { ...live.plan, state: 'completed' },
  }).plan, { ...live.plan, state: 'completed' });
});
test('a metadata read can recover the active plan committed after admission', () => {
  const prior = { state: 'completed', steps: [{ index: 0, description: 'Earlier plan', status: 'done' }] };
  const active = { state: 'active', steps: [{ index: 0, description: 'Current goal', status: 'running' }] };
  const state = projectSnapshot({ ...snapshot, plan: prior });
  const confirmed = applySessionMetadata(state, { ...snapshot, plan: active }, { liveProjection: false });
  assert.deepEqual(confirmed.plan, active);
  assert.deepEqual(applySessionMetadata(confirmed, { ...snapshot, plan: prior }, { liveProjection: false }).plan, active);
});
test('reasoning never becomes transcript or exposed state (Contract v1 §I5)',()=>{
 let state=projectSnapshot({id:'s1',messages:[],status:'running'});
 state=applyEvent(state,{type:'reasoning_delta',delta:'Provider reasoning'});
 // Raw reasoning is not carried at all: it is neither a message nor view state
 // the renderer could paint.
 assert.equal(state.messages.length,0);
 assert.equal('reasoningText' in state,false);
 state=applyEvent(state,{type:'assistant_attempt_reset',message_id:null});
 assert.equal(state.messages.length,0);
});
test('plan updates and metadata come only from runtime projections',()=>{
 let state=projectSnapshot({...snapshot,plan:{steps:[{index:0,description:'Read',status:'pending'}]}});
 assert.equal(state.plan.steps[0].status,'pending');
 state=applyEvent(state,{type:'plan_updated',plan:{steps:[{index:0,description:'Read',status:'done'}]}});
 assert.equal(state.plan.steps[0].status,'done');
 assert.equal(applySessionMetadata(state,{...snapshot,task_status:'answered',plan:null}).plan,null);
});
test('plan lifecycle survives restore and only a live update becomes active',()=>{
 let state=projectSnapshot({...snapshot,plan:{steps:[{index:0,description:'Read',status:'done'}],state:'completed'}});
 assert.equal(state.plan.state,'completed');
 state=applyEvent(state,{type:'plan_updated',plan:{steps:[{index:0,description:'Next',status:'running'}]}});
 assert.equal(state.plan.state,'active');
 state=applySessionMetadata(state,{...snapshot,task_status:'interrupted',plan:{steps:[{index:0,description:'Done',status:'done'}],state:'interrupted'}});
 assert.equal(state.plan.state,'interrupted');
});
test('history tools retain their message boundary across multiple turns',()=>{
 const state=projectSnapshot({...snapshot,messages:[...snapshot.messages,{id:'a1',role:'assistant',text:'first'},{id:'u2',role:'user',text:'second'},{id:'a2',role:'assistant',text:'second answer'}]},[
 {event:{type:'user_message_added',message:{id:'u1'}}},
 {event:{type:'tool_call_started',id:'t1',name:'read_file'}},
 {event:{type:'assistant_message_started',message_id:'a1'}},
 {event:{type:'user_message_added',message:{id:'u2'}}},
 {event:{type:'tool_call_started',id:'t2',name:'bash'}}]);
 assert.deepEqual(state.tools.map(t=>t.anchor),['u1','u2']);
});
test('diff event preserves real changed-file projection',()=>{
 let state=projectSnapshot(snapshot);
 state=applyEvent(state,{type:'diff_updated',diff:{files:[{path:'a.rs',added:2,removed:1,patch:null}]}});
 assert.equal(state.diff.files[0].path,'a.rs');
});
test('unreadable diff discards stale clean evidence and recovers only on real projection',()=>{
 let state=projectSnapshot({...snapshot,diff:{files:[]}});
 state=applyEvent(state,{type:'diff_failed',message:'not a work tree'});
 assert.equal(state.diff,null);
 assert.equal(state.diffError,'not a work tree');
 state=applySessionMetadata(state,{...snapshot,diff:null});
 assert.equal(state.diffError,'not a work tree');
 state=applyEvent(state,{type:'diff_updated',diff:{files:[]}});
 assert.equal(state.diffError,null);
 assert.deepEqual(state.diff.files,[]);
});
test('assistant streaming indicator follows message lifecycle rather than task success',()=>{
 let state=projectSnapshot(snapshot);
 state=applyEvent(state,{type:'assistant_message_started',message_id:'a1'});
 assert.equal(state.streamingMessageId,'a1');
 state=applyEvent(state,{type:'assistant_message_completed',message_id:'a1'});
 assert.equal(state.streamingMessageId,null);
 assert.equal(state.status,'running');
});


test('upload draft keeps early authoritative ref across late queued receipt and deduplicates it', async () => {
 const {uploadDraft}=await import('../src/state.mjs');
 const attachment={id:'ref-1',kind:'image',name:'photo.png'};
 let draft=uploadDraft([], {status:'uploading',key:'pick-1'});
 draft=uploadDraft(draft,{status:'ready',key:'pick-1',attachment});
 draft=uploadDraft(draft,{status:'queued',key:'pick-1',import_id:'command-1'});
 draft=uploadDraft(draft,{status:'ready',attachment});
 assert.equal(draft.length,1);assert.equal(draft[0].status,'ready');assert.deepEqual(draft[0].attachment,attachment);
});
test('upload failure preserves draft evidence and removal does not mutate Runtime ref', async () => {
 const {uploadDraft}=await import('../src/state.mjs');
 const ref={id:'document-1',kind:'document',name:'note.pdf'};
 const draft=uploadDraft([],{status:'ready',attachment:ref});
 const failed=uploadDraft(draft,{status:'unknown',key:'pick-2',error:{message:'outcome unknown'}});
 assert.equal(failed[0].attachment,ref);assert.equal(failed[1].status,'unknown');
 assert.deepEqual(uploadDraft(draft,{remove:'document-1'}),[]);assert.equal(ref.id,'document-1');
});

test('upload events require exact current command id; old and missing ids cannot settle another import', async()=>{
 const {uploadDraft,applyUploadEvent}=await import('../src/state.mjs');
 const draft=uploadDraft([],{key:'pick',status:'queued',import_id:'new-command'});
 const ref={id:'file-2',kind:'image',name:'same.png'};
 for(const command_id of [undefined,'old-command']){
  assert.deepEqual(applyUploadEvent(draft,{type:'attachment_added',command_id,attachment:ref}),draft);
  assert.deepEqual(applyUploadEvent(draft,{type:'attachment_processing_failed',command_id,error:'late failure'}),draft);
 }
 const completed=applyUploadEvent(draft,{type:'attachment_added',command_id:'new-command',attachment:ref});
 assert.equal(completed[0].status,'ready');assert.equal(completed[0].attachment,ref);
 const failed=applyUploadEvent(draft,{type:'attachment_processing_failed',command_id:'new-command',error:'read failed'});
 assert.equal(failed[0].status,'failed');assert.equal(failed[0].error.message,'read failed');
});

test('upload success arriving before queued IPC reply settles only the exact returned import', async()=>{
 const {uploadDraft,reconcileUploadReply}=await import('../src/state.mjs');
 const uploading=uploadDraft([],{key:'pick',status:'uploading'});
 const attachment={id:'real-ref',kind:'image',name:'same.png'};
 const early=[{type:'attachment_added',command_id:'old',attachment:{...attachment,id:'old-ref'}},{type:'attachment_added',command_id:'new',attachment}];
 const result=reconcileUploadReply(uploading,{key:'pick',status:'queued',import_id:'new'},early);
 assert.equal(result[0].status,'ready');assert.equal(result[0].attachment.id,'real-ref');
 const mismatch=reconcileUploadReply(uploading,{key:'pick',status:'queued',import_id:'another'},early);
 assert.equal(mismatch[0].status,'queued');assert.equal(mismatch[0].attachment,undefined);
 const failed=reconcileUploadReply(uploading,{key:'pick',status:'queued',import_id:'new'},[{type:'attachment_processing_failed',command_id:'new',error:'conversion failed'}]);
 assert.equal(failed[0].status,'failed');assert.equal(failed[0].error.message,'conversion failed');
});

test('switching workspace preserves Home text but restores new-task ownership from an existing conversation',async()=>{
 const {workspaceDraftText}=await import('../src/state.mjs');
 assert.equal(workspaceDraftText({isHome:true,text:'Home draft',homeDraft:'older home'}),'Home draft');
 assert.equal(workspaceDraftText({isHome:false,text:'private task draft',homeDraft:'new-task draft'}),'new-task draft');
 assert.equal(workspaceDraftText({isHome:false,text:'private task draft'}),'');
});

test('stored ordinary file gives actionable product error before send and leaves references intact',async()=>{
 const {attachmentSubmissionError}=await import('../src/state.mjs');
 const refs=[{id:'stored-document',kind:'document',name:'notes.txt'}];
 assert.equal(attachmentSubmissionError(refs),'普通文件已上传，当前暂不能发送给模型。移除附件后可发送文字。');
 assert.deepEqual(refs,[{id:'stored-document',kind:'document',name:'notes.txt'}]);
 assert.equal(attachmentSubmissionError([{id:'image',kind:'image'}]),'');
 assert.equal(attachmentSubmissionError([]),'');
});

test('permission commands do not change displayed authority until the selected session snapshot confirms',async()=>{
 const {permissionCommand,permissionConfirmed,applySessionMetadata}=await import('../src/state.mjs');
 const original=projectSnapshot({...snapshot,mode:'assisted'});
 const command=permissionCommand('session-1','full_access');
 assert.deepEqual(command,{type:'set_permission_profile',session_id:'session-1',mode:'full_access'});
 assert.equal(original.session.mode,'assisted');
 assert.equal(permissionConfirmed(original,'session-1','full_access'),false);
 const confirmed=applySessionMetadata(original,{...snapshot,mode:'full_access'});
 assert.equal(permissionConfirmed(confirmed,'session-1','full_access'),true);
 assert.equal(permissionConfirmed({...confirmed,session:{...confirmed.session,id:'next-task'}},'session-1','full_access'),false);
 assert.throws(()=>permissionCommand('session-1','invented_mode'));
 for(const mode of ['full_access','assisted','request_approval'])assert.equal(permissionCommand('session-1',mode).mode,mode);
});

test('Workbench defaults docked at 360, overlays only when center cannot fit, and fullscreen leaves saved width alone',async()=>{
 const {workbenchLayout}=await import('../src/state.mjs');
 const preferences={width:360,docked:true,expanded:false};
 assert.deepEqual(workbenchLayout({...preferences,viewport:1280,sidebarWidth:260}),{overlay:false,width:360,showContext:false});
 assert.deepEqual(workbenchLayout({...preferences,viewport:900,sidebarWidth:260}),{overlay:true,width:360,showContext:false});
 const expanded=workbenchLayout({...preferences,expanded:true,viewport:1280,sidebarWidth:260});
 assert.equal(expanded.width,1280);assert.equal(expanded.showContext,true);assert.equal(preferences.width,360);
 const wide=workbenchLayout({...preferences,width:620,viewport:1600,sidebarWidth:260});
 assert.equal(wide.showContext,true);assert.equal(wide.width,620);
 const narrow=workbenchLayout({...preferences,viewport:320,sidebarWidth:56});assert.ok(narrow.width<=264);
});

test('diff query retains prior evidence until correlated result, ignores foreign responses and keeps broadcasts authoritative',async()=>{
 const {beginDiffQuery}=await import('../src/state.mjs');
 const previous={files:[{path:'before.txt',added:1,removed:0}]};
 let state=beginDiffQuery(projectSnapshot({...snapshot,diff:previous}),'request-1');
 assert.equal(state.diffQuery.status,'pending');assert.deepEqual(state.diff,previous);
 state=applyEvent(state,{type:'diff_updated',query_id:'another-task-query',diff:{files:[]}});
 assert.deepEqual(state.diff,previous);assert.equal(state.diffQuery.status,'pending');
 state=applyEvent(state,{type:'diff_failed',query_id:'old',message:'old error'});assert.equal(state.diffError,null);
 state=applyEvent(state,{type:'diff_updated',diff:{files:[{path:'broadcast.txt'}]}});
 assert.equal(state.diff.files[0].path,'broadcast.txt');assert.equal(state.diffQuery.status,'pending');
 state=applyEvent(state,{type:'diff_updated',query_id:'request-1',diff:{files:[]}});
 assert.deepEqual(state.diff.files,[]);assert.equal(state.diffQuery.status,'confirmed');
});
test('diff timeout is unknown rather than clean and late previous query cannot override a new request',async()=>{
 const {beginDiffQuery,expireDiffQuery}=await import('../src/state.mjs');
 let state=beginDiffQuery(projectSnapshot({...snapshot,diff:{files:[{path:'known.txt'}]}}),'old-query');
 state=expireDiffQuery(state,'old-query','结果未确认');assert.equal(state.diffQuery.status,'unknown');assert.equal(state.diff.files[0].path,'known.txt');
 state=beginDiffQuery(state,'new-query');state=applyEvent(state,{type:'diff_updated',query_id:'old-query',diff:{files:[]}});assert.equal(state.diff.files[0].path,'known.txt');
 state=applyEvent(state,{type:'diff_failed',query_id:'new-query',message:'not a work tree'});assert.equal(state.diff,null);assert.equal(state.diffError,'not a work tree');assert.equal(state.diffQuery.status,'failed');
 const other=projectSnapshot({...snapshot,id:'other-task',diff:{files:[{path:'other.txt'}]}});
 assert.deepEqual(applyEvent(other,{type:'diff_updated',query_id:'new-query',diff:{files:[]}}).diff,other.diff);
});

test('discard acknowledgement removes the stable draft key even when a late exact upload event made it ready',async()=>{
 const {uploadDraft,applyUploadEvent}=await import('../src/state.mjs');
 const unknown=uploadDraft([],{key:'draft-k',import_id:'import-i',status:'unknown'});
 const event={type:'attachment_added',command_id:'import-i',attachment:{id:'saved-ref',kind:'image',name:'photo.png'}};
 const ready=applyUploadEvent(unknown,event);assert.equal(ready[0].status,'ready');
 const removed=uploadDraft(ready,{remove:'draft-k'});assert.deepEqual(removed,[]);
 assert.deepEqual(applyUploadEvent(removed,event),[]);
 const another=uploadDraft(ready,{key:'other-k',import_id:'other-i',status:'unknown'});
 assert.deepEqual(uploadDraft(another,{remove:'draft-k'}).map(item=>item.key),['other-k']);
 assert.deepEqual(uploadDraft(ready,{remove:'saved-ref'}),[]);
});

test('settings reads register before ACK and accept only owned typed results, retaining confirmed facts through unknown',async()=>{
 const {beginReadQuery,applyReadResult,expireReadQuery}=await import('../src/state.mjs');
 const prior={data:{accounting:{total:7}},status:'confirmed'};
 let read=beginReadQuery(prior,'s1','q1','context_loaded');
 assert.equal(read.status,'pending');assert.deepEqual(read.data,prior.data);
 const early={session_id:'s1',event:'runtime',data:{type:'context_loaded',query_id:'q1',accounting:null}};
 assert.equal(applyReadResult(read,{...early,session_id:'s2'}),read);
 assert.equal(applyReadResult(read,{...early,data:{...early.data,query_id:'old'}}),read);
 assert.equal(applyReadResult(read,{...early,data:{type:'notification',message:'warning'}}),read);
 read=applyReadResult(read,early);assert.equal(read.status,'confirmed');assert.equal(read.data.accounting,null);
 assert.equal(expireReadQuery(read,'q1','timeout'),read);
 read=beginReadQuery(read,'s1','q2','skills_loaded');read=expireReadQuery(read,'q2','结果未确认');
 assert.equal(read.status,'unknown');assert.equal(read.data.accounting,null);
 const partial={session_id:'s1',event:'runtime',data:{type:'skills_loaded',query_id:'q2',skills:[],problems:[{error:'broken definition'}]}};
 assert.equal(applyReadResult(read,partial).data.problems.length,1);
});

test('settings envelope carries the displayed version and refuses an unobserved version',()=>{
 const rename={type:'rename_session',session_id:'s1',name:'new title'};
 assert.throws(()=>commandEnvelope('s1',rename),/snapshot version required/);
 assert.equal(commandEnvelope('s1',rename,17).expected_version,17);
 assert.equal(commandEnvelope('s1',{type:'cancel_current_turn',session_id:'s1'},17).expected_version,null);
});

test('a live turn after durable history takes its own sequence, never an earlier turn\'s', () => {
  const history = [
    { event: { type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'first' } } },
    { event: { type: 'tool_call_started', id: 't1', name: 'apply_patch', arguments: '{}' } },
    { event: { type: 'tool_call_completed', id: 't1', ok: true, preview: 'applied', applied_diff: '--- a/one.md\n+++ b/one.md\n@@ -1 +1 @@\n-a\n+b\n' } },
    { event: { type: 'assistant_message_started', message_id: 'a1' } },
    { event: { type: 'assistant_text_delta', message_id: 'a1', delta: 'first done' } },
    { event: { type: 'turn_answered' } },
  ];
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'answered', pending_interactions: [], active_tools: [] }, history);
  state = applyEvent(state, { type: 'user_message_added', message: { id: 'u2', role: 'user', text: 'second' } });
  state = applyEvent(state, { type: 'tool_call_started', id: 't2', name: 'apply_patch', arguments: '{}' });
  state = applyEvent(state, { type: 'tool_call_completed', id: 't2', ok: true, preview: 'applied', applied_diff: '--- a/two.md\n+++ b/two.md\n@@ -1 +1 @@\n-a\n+b\n' });
  state = applyEvent(state, { type: 'assistant_message_started', message_id: 'a2' });
  state = applyEvent(state, { type: 'assistant_text_delta', message_id: 'a2', delta: 'second done' });
  const first = state.messages.find(message => message.id === 'a1');
  assert.ok(first.seq < state.tools.find(tool => tool.id === 't2').seq, 'the live turn reused a sequence from the replayed history');
  const changes = conversationItems(state)
    .filter(item => item.kind === 'execution' && item.execution.variant === 'edit')
    .map(item => item.execution.files.map(file => file.path));
  assert.deepEqual(changes, [['one.md'], ['two.md']], 'each turn owns only its own confirmed changes');
});

test('a terminal event clears the live activity label that would mask the settled status', () => {
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [] });
  state = applyEvent(state, { type: 'agent_activity', label: '正在请求模型' });
  assert.equal(state.activity, '正在请求模型');
  state = applyEvent(state, { type: 'turn_answered' });
  assert.equal(state.activity, '');
  assert.equal(state.lastTerminal, 'no_final_answer');
});

test('a re-delivered tool event updates in place instead of adding a row', () => {
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [] });
  const started = { type: 'tool_call_started', id: 't1', name: 'apply_patch', arguments: '{}' };
  const finished = { type: 'tool_call_completed', id: 't1', ok: true, preview: 'applied', applied_diff: '--- a/x.md\n+++ b/x.md\n@@ -1 +1 @@\n-a\n+b\n' };
  state = applyEvent(applyEvent(state, started), started);
  state = applyEvent(applyEvent(state, finished), finished);
  assert.equal(state.tools.length, 1);
  assert.equal(state.tools[0].status, 'success');
  assert.equal(state.tools[0].appliedDiff.split('\n')[1], '+++ b/x.md');
});

test('a finished command releases the live activity label', () => {
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [] });
  state = applyEvent(state, { type: 'tool_call_started', id: 't1', name: 'shell_command', arguments: '{"cmd":"git fetch"}' });
  state = applyEvent(state, { type: 'command_progress', label: 'git fetch --all --prune', elapsed_ms: 3000 });
  assert.equal(state.activity, 'git fetch --all --prune');
  state = applyEvent(state, { type: 'tool_call_completed', id: 't1', ok: true, preview: 'done' });
  assert.equal(state.activity, '');
});

test('the runtime snapshot is the only source of the session collaboration axis', () => {
  const goal = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [], collaboration: 'goal' });
  assert.equal(goal.session.collaboration, 'goal');
  // An older runtime omits the field; the interactive default is chat.
  const legacy = projectSnapshot({ id: 's', messages: [], task_status: 'idle', pending_interactions: [], active_tools: [] });
  assert.equal(legacy.session.collaboration, undefined);
});

test('paused and blocked goal turns are their own terminal receipts, never completions', () => {
  const build = (type, reason, seq) => {
    let state = projectSnapshot({ id: 's', messages: [{ id: 'u1', role: 'user', text: 'goal' }], task_status: 'running', pending_interactions: [], active_tools: [] });
    state = applyEvent(state, { type: 'assistant_message_started', message_id: 'a1' });
    state = applyEvent(state, { type: 'assistant_text_delta', message_id: 'a1', delta: 'the window stopped' });
    state = applyEvent(state, { type, reason, seq });
    return { state, receipt: conversationItems(state).find(item => item.kind === 'turn_receipt') };
  };
  const blocked = build('turn_blocked', '需要外部数据', 5);
  assert.equal(blocked.state.lastTerminal, 'blocked');
  assert.equal(blocked.receipt?.terminal.status, 'blocked');
  assert.equal(blocked.receipt?.terminal.label, '目标受阻');
  assert.equal(blocked.receipt?.terminal.tone, 'warning');
  const paused = build('turn_paused', '等待你授权继续', 5);
  assert.equal(paused.state.lastTerminal, 'paused');
  assert.equal(paused.receipt?.terminal.status, 'paused');
  assert.equal(paused.receipt?.terminal.label, '已暂停');
  assert.equal(paused.receipt?.terminal.tone, 'muted');
});

test('a yielded goal window is not a terminal and never paints a receipt', () => {
  let state = projectSnapshot({ id: 's', messages: [{ id: 'u1', role: 'user', text: 'goal' }], task_status: 'running', pending_interactions: [], active_tools: [] });
  state = applyEvent(state, { type: 'assistant_message_started', message_id: 'a1' });
  state = applyEvent(state, { type: 'assistant_text_delta', message_id: 'a1', delta: 'window one done' });
  state = applyEvent(state, { type: 'turn_yielded', reason: '本窗口结束 · 继续同一目标', seq: 5 });
  assert.equal(state.lastTerminal, null);
  assert.equal(state.turnTerminals.length, 0);
  assert.equal(conversationItems(state).some(item => item.kind === 'turn_receipt'), false);
});

test('an omitted owed goal in a SessionUpdated clears the previous projection', () => {
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [], collaboration: 'goal' });
  const owed = { goal_id: 'g1', objective: 'ship it', running: true, user_paused: false };
  state = applySessionMetadata(state, { id: 's', task_status: 'running', collaboration: 'goal', execution_task: owed });
  assert.equal(state.session.execution_task.objective, 'ship it');
  // The runtime omits `execution_task` once the goal settles; the old badge
  // must not survive the merge.
  const settled = applySessionMetadata(state, { id: 's', task_status: 'completed', collaboration: 'chat' });
  assert.equal(settled.session.execution_task, undefined);
  assert.equal(settled.session.collaboration, 'chat');
});

test('a resumed Goal does not inherit an omitted budget terminal', () => {
  const snapshot = { id: 's', collaboration: 'goal', execution_task: { goal_id: 'g1', running: false },
    task_terminal: { sequence: 24, outcome: 'budget_limited', stop: 'budget_exhausted' } };
  const state = projectSnapshot(snapshot);
  const resumed = applySessionMetadata(state, { id: 's', collaboration: 'goal', task_status: 'running',
    execution_task: { goal_id: 'g1', running: true } });
  assert.equal(resumed.session.task_terminal, undefined);
  assert.equal(resumed.session.execution_task.goal_id, 'g1');
});

test('skill delivery is a runtime notice, deduplicated by sequence, and never a model answer', () => {
  let state = projectSnapshot({ id: 's', messages: [], task_status: 'running', pending_interactions: [], active_tools: [] });
  state = applyEvent(state, {
    type: 'skill_delivery',
    seq: 3,
    delivery: { entries: [{ name: 'deploy', requested_as: '/deploy', bytes: 42 }] },
  });
  assert.equal(state.messages.at(-1).kind, 'runtime_notice');
  assert.equal(state.messages.at(-1).text, '已加载技能 /deploy');
  assert.equal(state.messages.at(-1).seq, 3);
  const duplicate = applyEvent(state, {
    type: 'skill_delivery',
    seq: 3,
    delivery: { entries: [{ name: 'deploy', requested_as: '/deploy', bytes: 42 }] },
  });
  assert.equal(duplicate.messages.filter(message => message.id === 'skill-delivery-3').length, 1);
  const refused = applyEvent(state, {
    type: 'skill_delivery',
    seq: 4,
    delivery: { entries: [{ name: 'off', requested_as: '/off', bytes: 0, failure: 'disabled' }] },
  });
  assert.equal(refused.messages.at(-1).text, '技能 /off 未加载：技能已禁用');
  assert.equal(conversationItems(refused).some(item => item.role === 'assistant'), false);
});
test('user shell events become transcript rows, never messages or tools', () => {
  const base = projectSnapshot({ ...snapshot, user_shells: [] });
  let state = applyEvent(base, { type:'user_shell_started', execution_id:'ush-1', command:'git status', cwd:'/repo' });
  state = applyEvent(state, { type:'user_shell_output', execution_id:'ush-1', stream:'stdout', chunk:'clean\n' });
  assert.equal(state.messages.length, base.messages.length);
  assert.equal(state.tools.length, 0);
  assert.deepEqual(state.session.user_shells.map(shell => [shell.id, shell.status, shell.output_tail]), [['ush-1','running','clean\n']]);
  state = applyEvent(state, { type:'user_shell_exited', execution_id:'ush-1', exit_code:0, duration_ms:20, status:'success' });
  assert.equal(state.session.user_shells[0].status, 'success');
  assert.equal(state.session.user_shells[0].exit_code, 0);
  // Terminal bytes are for the attached emulator only; they never create a
  // durable row or enter the conversation projection.
  const next = applyEvent(state, { type:'user_shell_terminal_output', execution_id:'ush-1', data_base64:'aGk=' });
  assert.equal(next, state);
});

test('a metadata model change drops the previous model context accounting', () => {
 const base = projectSnapshot({ ...snapshot, model: { provider: 'p', model: 'a' } });
 base.contextUsage = { used_tokens: 1000, context_window_tokens: 128000, input_capacity_tokens: 96000 };
 const same = applySessionMetadata(base, { ...snapshot, model: { provider: 'p', model: 'a' } });
 assert.deepEqual(same.contextUsage, base.contextUsage);
 const switched = applySessionMetadata(base, { ...snapshot, model: { provider: 'p', model: 'b' } });
 assert.equal(switched.contextUsage, null);
});

test('the committed model, not the executing one, is the picker/header fact', async () => {
  const { sessionModelState } = await import('../src/state.mjs');
  const executing = { provider: 'deepseek', model: 'v3' };
  const configured = { provider: 'glm', model: '5' };
  const midTurn = sessionModelState({
    model: executing,
    configured_model: configured,
    model_switch: { model: configured, state: 'pending' },
    status: 'running',
  });
  assert.deepEqual(midTurn.configured, configured, 'the committed choice is what the session presents');
  assert.deepEqual(midTurn.executing, executing, 'the live turn still sends to the old model');
  assert.equal(midTurn.waiting, true, 'the structured pending state waits for the next request boundary');
});

test('differing model fields without the structured pending state are not waiting', async () => {
  const { sessionModelState } = await import('../src/state.mjs');
  const executing = { provider: 'deepseek', model: 'v3' };
  const configured = { provider: 'glm', model: '5' };
  const midTurn = sessionModelState({ model: executing, configured_model: configured, status: 'running' });
  assert.equal(midTurn.waiting, false, 'the client must not infer a wait from the two model fields');
});

test('a structured rejection ends the wait and exposes its reason', async () => {
  const { sessionModelState, applySessionMetadata } = await import('../src/state.mjs');
  const executing = { provider: 'deepseek', model: 'v3' };
  const configured = { provider: 'glm', model: '5' };
  const rejectedSession = {
    model: executing,
    configured_model: configured,
    model_switch: { model: configured, state: 'rejected', rejection: 'tool_calling_unsupported' },
    status: 'running',
  };
  const state = sessionModelState(rejectedSession);
  assert.equal(state.waiting, false, 'a rejection ends the waiting state');
  assert.equal(state.rejected?.rejection, 'tool_calling_unsupported');
  assert.deepEqual(state.configured, configured, 'the committed choice is unchanged');

  const base = { session: { id: 's', model: executing, configured_model: configured } };
  const next = applySessionMetadata(base, { id: 's', model: executing, configured_model: configured, status: 'running' });
  assert.equal(next.session.model_switch, undefined, 'omitting the field clears the previous rejection');
});

test('an idle session presents its committed model with no waiting state', async () => {
  const { sessionModelState } = await import('../src/state.mjs');
  const model = { provider: 'glm', model: '5' };
  const idle = sessionModelState({ model, configured_model: model, status: 'idle' });
  assert.deepEqual(idle.configured, model);
  assert.equal(idle.waiting, false, 'nothing is waiting when no turn is running');
});

test('a legacy snapshot without configured_model falls back to its model', async () => {
  const { sessionModelState } = await import('../src/state.mjs');
  const model = { provider: 'deepseek', model: 'v3' };
  const legacy = sessionModelState({ model, status: 'idle' });
  assert.deepEqual(legacy.configured, model);
});

test('wait_task structured task outcome is distinct from the tool operation result', () => {
  const started = { event: { type: 'tool_call_started', id: 'w1', name: 'wait_task', arguments: '{}' } };
  const complete = { event: { type: 'tool_call_completed', id: 'w1', ok: true, preview: 'status: killed', exit_code: null, stop: null } };
  const state = projectSnapshot(snapshot, [
    started,
    { event: { type: 'tool_task_outcome', id: 'w1', outcome: 'cancelled' } },
    complete,
  ]);
  assert.equal(state.tools[0].status, 'cancelled');
  assert.equal(state.tools[0].taskOutcome, 'cancelled');

  const failed = projectSnapshot(snapshot, [
    started,
    { event: { type: 'tool_task_outcome', id: 'w1', outcome: 'failed' } },
    complete,
  ]);
  assert.equal(failed.tools[0].status, 'failed');

  const completed = projectSnapshot(snapshot, [
    started,
    { event: { type: 'tool_task_outcome', id: 'w1', outcome: 'completed' } },
    complete,
  ]);
  assert.equal(completed.tools[0].status, 'success');

  const unknown = projectSnapshot(snapshot, [
    started,
    { event: { type: 'tool_task_outcome', id: 'w1', outcome: 'unknown' } },
    complete,
  ]);
  assert.equal(unknown.tools[0].status, 'unknown');

  // An operation error carries no task outcome and remains a failed call.
  const operationError = projectSnapshot(snapshot, [
    started,
    { event: { type: 'tool_call_completed', id: 'w1', ok: false, preview: 'unknown task', exit_code: null, stop: null } },
  ]);
  assert.equal(operationError.tools[0].status, 'failed');
});

test('context reads belong to both configured and executing model, including a reverted switch', () => {
  const a = {provider:'p',model:'a'}, b = {provider:'p',model:'b'};
  const base = projectSnapshot({...snapshot, status:'running', model:a, configured_model:b});
  base.contextUsage = {used_tokens:50, input_capacity_tokens:100};
  base.contextQuery = {sessionId:base.session.id, id:'context-1', status:'pending'};
  const unchanged = applySessionMetadata(base, {...base.session});
  assert.deepEqual(unchanged.contextUsage, base.contextUsage);
  for (const update of [{model:b, configured_model:b}, {model:a, configured_model:a}]) {
    const next = applySessionMetadata(base, {...base.session, ...update});
    assert.equal(next.contextUsage, null);
    assert.equal(next.contextQuery, null);
  }
});

test('another client resolving the last live waiter restores the active turn only', () => {
  const waiting = projectSnapshot({ ...snapshot, task_status:'waiting_user', status:'running',
    pending_interactions:[{type:'approval',request:{id:'a'}},{type:'clarification',request:{id:'q'}}] });
  const one = applyEvent(waiting,{type:'approval_resolved',id:'a'});
  assert.equal(one.status,'waiting_user');
  assert.equal(applyEvent(one,{type:'clarification_resolved',id:'other'}).status,'waiting_user');
  assert.equal(applyEvent(one,{type:'clarification_resolved',id:'q'}).status,'running');
  assert.equal(applyEvent({...one,status:'cancelled'},{type:'clarification_resolved',id:'q'}).status,'cancelled');
});
