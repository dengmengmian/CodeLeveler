import {test} from 'node:test';
import assert from 'node:assert/strict';
import {applyEvent, mergeRestoredConversation, projectSnapshot} from '../src/state.mjs';
import {conversationItems} from '../src/presentation.mjs';

const snapshot = {id: 'session', messages: [], task_status: 'running'};
const user = id => ({type: 'user_message_added', message: {id, role: 'user', text: id}});
const start = (id, name = 'capability', model_step = 1) => ({
  type: 'tool_call_started', id, name, arguments: '{}', model_step,
});
const end = (id, ok = true, preview = id) => ({type: 'tool_call_completed', id, ok, preview});
const run = events => events.reduce(applyEvent, projectSnapshot(snapshot));
const views = s => conversationItems(s).filter(item => item.kind === 'execution').map(item => item.execution);
const groups = s => views(s).map(view => view.toolIds);
const projectionPaths = events => {
  const live = run(events);
  const history = projectSnapshot(snapshot, events.map(event => ({event})));
  return [live, history, mergeRestoredConversation(history, live)];
};

test('one and two independent calls stay direct, three contiguous calls group across model steps', () => {
  const events = [user('a'), start('one'), end('one')];
  assert.deepEqual(groups(run(events)), [['one']]);
  events.push(start('two', 'computer_act', 2), end('two', false));
  assert.deepEqual(groups(run(events)), [['one'], ['two']]);
  events.push(start('three', 'computer_act', 3));
  assert.equal(views(run(events))[0].status, 'running');
  events.push(end('three'), {type: 'turn_answered'});
  for (const state of projectionPaths(events)) {
    assert.deepEqual(groups(state), [['one', 'two', 'three']]);
    assert.equal(views(state)[0].failed, 1);
    assert.notEqual(views(state)[0].status, 'ok');
    assert.deepEqual(state.tools.map(row => row.status), ['success', 'failed', 'success']);
  }
});

test('a pending approval in the same round has its own row until resolved', () => {
  const events = [
    user('a'), start('one'), end('one'), start('two'),
    {type: 'approval_requested', request: {id: 'pick', call_id: 'two'}},
    start('three'), end('three'),
  ];
  const live = run(events);
  const restored = projectSnapshot({...snapshot, pending_interactions: [{type: 'approval', request: events[4].request}]}, events);
  for (const state of [live, restored]) {
    assert.deepEqual(groups(state), [['one'], ['two'], ['three']]);
    assert.deepEqual(views(state).map(view => view.waiting), [false, true, false]);
    const resolved = applyEvent(state, {type: 'approval_resolved', id: 'pick'});
    assert.equal(views(resolved)[0].status, 'running');
    assert.equal(views(applyEvent(resolved, end('two', false)))[0].failed, 1);
  }
});

test('independent review, plan, clarification and child operations break a run', () => {
  for (const name of ['update_plan','update_goal','request_user_input','spawn_agent','wait_task','report_review']) {
    const state = run([user('a'), start('one'), end('one'), start('two', name), end('two', false), start('three'), end('three')]);
    assert.deepEqual(groups(state), [['one'], ['two'], ['three']], name);
  }
  const state = run([user('a'), start('one','read'), end('one'), start('two','read'), end('two'), start('three','read'), end('three')]);
  state.reviews = [{id: 'review', seq: state.tools[0].seq + 0.5}];
  assert.deepEqual(groups(state), [['one'], ['two', 'three']]);
  assert.deepEqual(conversationItems(state).map(item => item.kind), ['user', 'execution', 'review', 'execution']);
});

test('parallel finish order, a repeated start and a late chunk do not replace recorded results', () => {
  const output = '[progress] building project...\nSame failure again';
  for (const state of projectionPaths([
    user('a'), ...['a','b','c'].map(id => ({...start(id), parallel: true})),
    end('c'), end('a', false, output), end('b'), end('b'), start('a'),
    {type: 'tool_call_output', id: 'a', chunk: 'lost chunk'},
  ])) {
    assert.deepEqual(groups(state), [['a','b','c']]);
    assert.equal(state.tools[0].preview, output);
    assert.equal(state.tools[0].status, 'failed');
    assert.deepEqual(state.tools.map(tool => tool.batch), [0,0,0]);
  }
});

test('a cancelled or completed turn does not leave a missing tool result running or invent success', () => {
  for (const type of ['turn_cancelled', 'turn_completed', 'turn_interrupted']) {
    for (const state of projectionPaths([
      user('a'), start('x'), start('y'), start('z'),
      {...end('y', false), stop: 'confirmed'}, {...end('z', false), stop: 'unconfirmed'}, {type},
    ])) {
      assert.deepEqual(state.tools.map(tool => tool.status), ['unknown','cancelled','unknown']);
      assert.equal(views(state)[0].running, false);
    }
  }
});

test('reused provider call ids do not replace earlier failures or inherit approval state', () => {
  const events = [
    user('a'), start('id'), end('id', false, 'first'), {type: 'turn_completed'},
    user('b'), start('id'), {type: 'approval_requested', request: {id: 'pick', call_id: 'id'}},
  ];
  assert.deepEqual(views(run(events)).map(view => view.waiting), [false, true]);
  events.push({type: 'approval_resolved', id: 'pick'}, end('id', true, 'second'));
  for (const state of projectionPaths(events)) {
    assert.deepEqual(state.tools.map(row => row.callId ?? row.id), ['id','id']);
    assert.equal(new Set(state.tools.map(row => row.id)).size, 2);
    assert.deepEqual(state.tools.map(tool => tool.preview), ['first','second']);
    assert.deepEqual(views(state).map(view => view.status), ['failed','ok']);
  }
});

test('a stale history keeps interleaved live tool calls and prose in arrival order', () => {
  const old = [user('a'), start('a'), end('a'), {type: 'turn_completed'}];
  const events = [
    ...old, user('b'), start('b'), end('b'), {type: 'assistant_message_started', message_id: 'p'},
    {type: 'assistant_text_delta', message_id: 'p', delta: 'checking'}, start('c'), end('c'),
  ];
  const live = run(events);
  const history = projectSnapshot(snapshot, old);
  const order = state => conversationItems(state).map(item => item.execution?.id ?? item.kind);
  assert.deepEqual(order(mergeRestoredConversation(history, live)), order(live));
});

test('a durable turn start separates calls when no user bubble survives replay', () => {
  const events = [start('a','read'), end('a'), start('b','read'), end('b'), start('c','read'), end('c')];
  const state = projectSnapshot(snapshot, events.map((event, i) => ({turn_start: i === 0 || i === 2, event})));
  assert.deepEqual(groups(state), [['a'], ['b','c']]);
});

test('a late start restores metadata without resetting a recorded result or changing order', () => {
  const state = run([user('a'), end('x', false, 'denied'), start('y'), start('x','command')]);
  assert.equal(state.tools[0].name, 'command');
  assert.equal(state.tools[0].status, 'failed');
  assert.equal(state.tools[0].preview, 'denied');
  assert.ok(state.tools[0].seq < state.tools[1].seq);
});

test('a call id reused by a later step is distinct from a duplicate start', () => {
  for (const state of projectionPaths([
    user('a'), start('k'), end('k', false), start('k'), start('k', 'command', 2), end('k'),
  ])) {
    assert.deepEqual(state.tools.map(t => t.name), ['capability','command']);
    assert.deepEqual(state.tools.map(t => t.status), ['failed','success']);
  }
});

test('a stale active snapshot cannot replace a durable result, an absent outcome stays unknown', () => {
  const state = projectSnapshot({...snapshot, active_tools: [start('old')]}, [
    start('old'), end('old', false), start('bad'), {type: 'tool_call_completed', id: 'bad', preview: 'ok'},
    {type: 'turn_completed'},
  ]);
  assert.deepEqual(state.tools.map(t => t.status), ['failed','unknown']);
});

test('group projection never copies a raw mixed failure preview or classifies dynamic names by substring', () => {
  const events = [user('a'), start('a','external_command_preview'), end('a'), start('b','mcp__server__read_file'), end('b'), start('c','command')];
  const mixed = run([...events, end('c', false, 'secret failure\n[progress] Same failure again')]);
  assert.doesNotMatch(JSON.stringify(views(mixed)), /secret failure|Same failure again/);
  assert.equal(mixed.tools[2].preview, 'secret failure\n[progress] Same failure again');
  assert.equal(views(run([...events,end('c')]))[0].label, '共 3 项操作');
});

test('durations follow the actual invocation including reused ids', () => {
  for (const state of projectionPaths([
    user('a'), start('a'), {...end('a'), duration_ms:50}, start('a','command',2), {...end('a'), duration_ms:108},
  ])) assert.deepEqual(state.tools.map(t=>t.durationMs),[50,108]);
});

test('completion-only catch-up adds the result without dropping replayed call metadata', () => {
  const restored = projectSnapshot(snapshot,[user('a'),start('x','read')]);
  const live = run([end('x',false,'first')]);
  const merged = mergeRestoredConversation(restored,live);
  assert.equal(merged.tools[0].name,'read');
  assert.equal(merged.tools[0].status,'failed');
  assert.equal(merged.tools[0].preview,'first');
});

test('trajectory and conversation share tool outcomes, unresolved calls and distinct reused call identities', async () => {
  const {projectTrajectory} = await import('../src/trajectory.mjs');
  const events = [
    user('a'), start('a'), {...end('a',false),stop:'unconfirmed'}, start('b'), {...end('b',false),stop:'confirmed'},
    start('a','command',2), end('a'), start('w','wait_task'), {type:'tool_task_outcome',id:'w',outcome:'failed'}, end('w'),
    start('x'), {type:'turn_cancelled'}, user('b'), start('a'), end('a',false), {type:'turn_answered'},
  ];
  const projection = projectTrajectory(events.map(event => ({event,turn_start:event.type === 'user_message_added'})));
  const records = projection.records.filter(record=>record.kind==='tool');
  assert.deepEqual(records.map(record=>record.status),['unknown','stopped','success','failed','unknown','failed']);
  assert.deepEqual(records.map(record=>record.status==='stopped'?'cancelled':record.status),run(events).tools.map(t=>t.status));
  assert.equal(records[0].id,'tool:a');
  assert.equal(new Set(records.map(r=>r.id)).size,6);
  assert.match(projection.records.find(r=>r.subtype==='turn_cancelled').text,/5 次工具调用/);
});

test('duplicate start events do not count as new invocations in the trajectory', async () => {
  const {projectTrajectory} = await import('../src/trajectory.mjs');
  const events = [start('id'), start('id'), end('id',false), start('id'), end('id',false), {type:'turn_cancelled'}];
  const {records} = projectTrajectory(events);
  assert.deepEqual(records.filter(r=>r.kind==='tool').map(r=>r.status),['failed']);
  assert.match(records.at(-1).text,/1 次工具调用/);
});

test('history pending live tail resolves a reused protocol id against its newest invocation', () => {
  const previous = [user('old'), start('x','read'), end('x',false,'earlier failure'), {type:'turn_completed'}];
  const latest = [user('new'), start('x','write'), end('x',true,'written')];
  for (const count of [0,1,2,3]) {
    const history = projectSnapshot(snapshot,[...previous, ...latest.slice(0,count)]);
    const pending = latest.reduce(applyEvent,projectSnapshot(snapshot,[],{awaitingHistory:true}));
    const merged = mergeRestoredConversation(history,pending);
    assert.deepEqual(merged.tools.map(t=>[t.name,t.status,t.preview]),[
      ['read','failed','earlier failure'],['write','success','written'],
    ], 'latest events in replay: ' + count);
    assert.equal(new Set(merged.tools.map(t=>t.id)).size,2);
    assert.deepEqual(merged.tools.map(t=>t.callId??t.id),['x','x']);
    assert.deepEqual(merged.tools.map(t=>t.turnScope),[0,1]);
    assert.deepEqual(groups(merged),merged.tools.map(t=>[t.id]));
    assert.deepEqual(mergeRestoredConversation(history,merged).tools.map(t=>t.status),['failed','success']);
  }
});

test('catch-up honors occurrence and matching anchors for reused ids with identical parameters', () => {
  const first = [user('old'),start('x','command'),end('x',false,'first'),{type:'turn_completed'}];
  const latest = [user('new'),start('x','command'),end('x',true,'second')];
  const waiting = projectSnapshot(snapshot,[],{awaitingHistory:true});
  const replay = projectSnapshot(snapshot,[...first,...latest.slice(0,2)]);
  for (const rows of [latest,latest.slice(1),latest.slice(2)]) {
    const merged = mergeRestoredConversation(replay,rows.reduce(applyEvent,waiting));
    assert.deepEqual(merged.tools.map(t=>t.preview),['first','second']);
    assert.equal(merged.tools[1].anchor,'new');
  }
  const both = run([...first,...latest]);
  const short = projectSnapshot(snapshot,first);
  assert.deepEqual(mergeRestoredConversation(short,both).tools.map(t=>t.preview),['first','second']);
});

test('trajectory copy values and command activity mask secrets and leave normal JSON intact', async () => {
  const {projectTrajectory} = await import('../src/trajectory.mjs');
  const label='curl --token test-credential';
  const events = [
    {...start('x','computer_act'),arguments:'{"action":"type","text":"private-input"}'},
    {...end('x',true,'password=private-value'),applied_diff:'+token=private-token'},
    {...start('y','read'),arguments:'{"path":  "a.txt"}'},
    {type:'command_progress',label,elapsed_ms:123},
  ];
  const projection=projectTrajectory(events);
  assert.doesNotMatch(JSON.stringify(projection.records),/private-input|private-value|private-token|test-credential/);
  assert.equal(projection.records[1].arguments,'{"path":  "a.txt"}');
  assert.equal(run(events).activity,'curl --token [已脱敏]');
  assert.equal(events.at(-1).label,label);
});

test('conflicting duplicate completions preserve the first observed outcome and diagnostics', async () => {
  const {projectTrajectory} = await import('../src/trajectory.mjs');
  const events=[start('a','command'),end('a',false,'failure'),end('a',true,'late')];
  const record=projectTrajectory(events).records[0];
  assert.equal(record.status,'failed');
  assert.equal(record.ok,false);
  assert.equal(record.preview,run(events).tools[0].preview);
});

test('late live image refs supplement settled calls without replacing durable attachments', () => {
  const history=[start('img','view_image'),end('img')];
  const durable={type:'tool_call_images',id:'img',images:[{sha256:'durable'}]};
  for (const extra of [{images:[{sha256:'live'}]}, {error:'archiving failed',images:[]}]) {
    for (const saved of [false,true]) {
      const restored=projectSnapshot(snapshot,saved ? [...history,durable] : history);
      const live=applyEvent(restored,{type:'tool_call_images',id:'img',...extra});
      const [tool]=mergeRestoredConversation(restored,live).tools;
      assert.deepEqual(tool.images, saved ? durable.images : extra.images);
      assert.equal(tool.imagesError,saved ? null : extra.error ?? null);
    }
  }
});

test('a streamed turn terminal arriving before history is not counted as an older terminal', () => {
  const first = [user('old'),start('x','command'),end('x',false,'first'),{type:'turn_completed'}];
  const latest = [user('new'),start('x','command'),end('x',true,'second'),{type:'turn_completed'}];
  for (let count=0;count<=latest.length;count++) {
    const replay=projectSnapshot(snapshot,[...first,...latest.slice(0,count)]);
    const pending=latest.reduce(applyEvent,projectSnapshot(snapshot,[],{awaitingHistory:true}));
    const merged=mergeRestoredConversation(replay,pending);
    assert.deepEqual(merged.tools.map(t=>t.preview),['first','second']);
    assert.deepEqual(merged.tools.map(t=>t.turnScope),[0,1]);
    assert.equal(merged.turnTerminals.length,2);
  }
});

test('terminal replay keeps a six-write six-read stream and its final answer when message anchors change', () => {
  const say = (id,text) => [
    {type:'assistant_message_started',message_id:id},
    {type:'assistant_text_delta',message_id:id,delta:text},
    {type:'assistant_message_completed',message_id:id},
  ];
  function events(live) {
    const rows = [user('files')];
    for (const [step,name] of [[1,'write'],[2,'read']]) {
      rows.push(...say('message-'+step,name));
      // A transient runtime message can own the live anchor without appearing in history.
      if (live) rows.push({type:'assistant_message_started',message_id:'transient-'+step});
      for (let i=0;i<6;i++) rows.push(start(name+i,name,step),end(name+i));
      if (live) rows.push({type:'assistant_attempt_reset',message_id:'transient-'+step});
    }
    rows.push(...say('final','finished'),{type:'delivery_committed',text:'finished'},{type:'turn_answered'});
    return rows;
  }
  const history=projectSnapshot(snapshot,events(false));
  const merged=mergeRestoredConversation(history,run(events(true)));
  assert.deepEqual(conversationItems(merged).filter(item=>item.kind==='final').map(item=>item.text),['finished']);
  assert.deepEqual(merged.tools.map(row=>row.id),history.tools.map(row=>row.id));
  assert.deepEqual(groups(merged),groups(history));
});

test('an in-flight history query aligns identical prompts to the latest eligible invocation', () => {
  const again = id => ({type:'user_message_added',message:{id,role:'user',text:'again'}});
  for (const id of ['y','x']) {
    const history = projectSnapshot(snapshot,[
      again('old'),start('x','read'),end('x',false,'earlier failure'),{type:'turn_completed'},
      again('new2'),start(id,'read'),
    ]);
    const pending = [again('new'),start(id,'read'),end(id,true,'success')]
      .reduce(applyEvent,projectSnapshot(snapshot,[],{awaitingHistory:true}));
    const merged=mergeRestoredConversation(history,pending);
    assert.deepEqual(merged.messages.map(row=>row.id),['old','new2']);
    assert.deepEqual(merged.tools.map(row=>[row.anchor,row.turnScope,row.status,row.preview]),[
      ['old',0,'failed','earlier failure'],['new2',1,'success','success'],
    ]);
  }
});

test('reopening before a steer is persisted remaps the live tool anchor for subsequent replays', () => {
  const question = id => ({type:'user_message_added',message:{id,role:'user',text:'same prompt'}});
  const stream = [start('first','command'),end('first'),user('steer'),start('second','command',2)];
  const suspended = run([question('live'),...stream]);
  const resumed = mergeRestoredConversation(projectSnapshot(snapshot,[question('restored')]),suspended);
  assert.equal(resumed.tools[0].anchor,'restored');
  const settled = projectSnapshot(snapshot,[question('history'),...stream,end('second'),{type:'turn_cancelled'}]);
  const merged = mergeRestoredConversation(settled,resumed);
  assert.deepEqual(merged.tools.map(row=>row.id),['first','second']);
});

test('a live reply beyond pending history does not prevent matching a repeated prompt and result', () => {
  const again = id => ({type:'user_message_added',message:{id,role:'user',text:'again'}});
  const history = projectSnapshot(snapshot,[
    again('old'),start('x','read'),end('x',false),{type:'turn_completed'},
    again('new2'),start('x','read'),
  ]);
  const live = [again('new'),start('x','read'),end('x'),{type:'assistant_text_delta',message_id:'answer',delta:'done'}]
    .reduce(applyEvent,projectSnapshot(snapshot,[],{awaitingHistory:true}));
  const merged=mergeRestoredConversation(history,live);
  assert.deepEqual(merged.messages.map(row=>row.id),['old','new2','answer']);
  assert.deepEqual(merged.tools.map(row=>row.status),['failed','success']);
});
