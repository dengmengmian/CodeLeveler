import {SNAPSHOT_VERSIONED_COMMANDS} from '../src/command-policy.gen.mjs';
import {test} from 'node:test';import assert from 'node:assert/strict';import security from '../src/security.cjs';
const envelope=command=>({command_id:'id',session_id:'s1',expected_version:SNAPSHOT_VERSIONED_COMMANDS.includes(command.type)?7:null,issued_at:new Date().toISOString(),command});
test('desktop IPC cannot shut down runtime or issue incomplete permission commands',()=>{
 for(const type of ['quit','shutdown_when_idle','force_retire','set_permission_profile','run_goal','add_attachment'])assert.throws(()=>security.validateEnvelope(envelope({type})));
});
test('desktop permission menu accepts only three exact current-session modes',()=>{
 for(const mode of ['full_access','assisted','request_approval'])assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id:'s1',mode})));
 for(const mode of ['full','auto','restricted','auto_approve','FullAccess','',null,undefined,{},true])assert.throws(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id:'s1',mode})));
 for(const session_id of ['s2','',null,undefined,' '])assert.throws(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id,mode:'full_access'})));
 for(const extra of [{approval_policy:'auto_approve'},{network_scope:'all'},{resource_grants:[]},{sandbox:false}])assert.throws(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id:'s1',mode:'full_access',...extra})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id:'s1',mode:'assisted',contract:'v2'})));
 for(const contract of ['v1','V2','',null,2])assert.throws(()=>security.validateEnvelope(envelope({type:'set_permission_profile',session_id:'s1',mode:'assisted',contract})));
});
test('desktop rejects cross-session submission but accepts scoped text and live approvals',()=>{
 assert.throws(()=>security.validateEnvelope(envelope({type:'submit_message',session_id:'s2',content:'hi'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'submit_message',session_id:'s1',content:'hi'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'approval_decision',request_id:'a1',decision:'approve_once',session_id:'s1'})));
 assert.throws(()=>security.validateEnvelope(envelope({type:'approval_decision',request_id:'a1',decision:'approve_once'})));
 assert.throws(()=>security.validateEnvelope(envelope({type:'approval_decision',request_id:'a1',decision:'approve_once',session_id:'s2'})));
});
test('secret submissions validate captures, acknowledgement and session',()=>{
 const capture=(over={})=>({placeholder:'{{s}}',value:'sk-test-value',...over});
 const submit=(over={})=>({type:'submit_user_input',session_id:'s1',content:'use {{s}}',attachments:[],secret_captures:[capture()],plaintext_secret_ack:false,...over});
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(submit())));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(submit({content:'plain sk-test-value',secret_captures:[],plaintext_secret_ack:true}))));
 for(const bad of [
   submit({plaintext_secret_ack:true}),
   submit({content:'no placeholder'}),
   submit({content:'use {{s}} {{s}}'}),
   submit({secret_captures:[capture(),capture()]}),
   submit({secret_captures:[capture({placeholder:''})]}),
   submit({secret_captures:[capture({value:''})]}),
   submit({secret_captures:[capture({value:'a'.repeat(65537)})]}),
   submit({secret_captures:[capture({extra:1})]}),
   submit({session_id:'s2'}),
   submit({content:'a'.repeat(100001),secret_captures:[],plaintext_secret_ack:false}),
   submit({content:'',attachments:[],secret_captures:[],plaintext_secret_ack:false}),
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'use {{s}}',secret_captures:[capture()],plaintext_secret_ack:false})));
 assert.throws(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'',secret_captures:[],plaintext_secret_ack:false})));
 assert.throws(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s2',content:'x',secret_captures:[],plaintext_secret_ack:false})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'x',secret_captures:[],plaintext_secret_ack:false,attachments:[]})));
 const image={id:'a1',kind:'image',name:'a.png',mime_type:'image/png',size_bytes:3,sha256:'a'.repeat(64),width:null,height:null};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'x',secret_captures:[],plaintext_secret_ack:false,attachments:[image]}),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'x',secret_captures:[],plaintext_secret_ack:false,attachments:[{...image,kind:'text_file'}]}),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({type:'steer_user_input',session_id:'s1',content:'x',secret_captures:[],plaintext_secret_ack:false,attachments:[image]}),()=>false));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'capture_secret',session_id:'s1',request_id:'r1',value:'sk-test-value'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'capture_secret',session_id:'s1',request_id:'r1',value:'sk-test-value',key_hint:'API_KEY'})));
 for(const bad of [
   {type:'capture_secret',session_id:'s1',request_id:'r1',value:''},
   {type:'capture_secret',session_id:'s1',request_id:'r1',value:'a'.repeat(65537)},
   {type:'capture_secret',session_id:'s1',request_id:'',value:'x'},
   {type:'capture_secret',session_id:'s2',request_id:'r1',value:'x'},
   {type:'capture_secret',session_id:'s1',request_id:'r1',value:'x',extra:1},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)));
 const ref=`sec_${'a'.repeat(32)}`;
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'revoke_secret',session_id:'s1',secret_ref:ref})));
 for(const bad of [
   {type:'revoke_secret',session_id:'s1',secret_ref:'sec_short'},
   {type:'revoke_secret',session_id:'s1',secret_ref:`sec_${'A'.repeat(32)}`},
   {type:'revoke_secret',session_id:'s2',secret_ref:ref},
   {type:'revoke_secret',session_id:'s1',secret_ref:ref,extra:1},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)));
});
test('definition trust decisions are scoped, enumerated, and exact',()=>{
 for(const decision of ['allow_once','trust_current_version','deny'])assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'definition_trust_decision',request_id:'d1',decision,session_id:'s1'})));
 for(const session_id of ['s2','',null,undefined,' '])assert.throws(()=>security.validateEnvelope(envelope({type:'definition_trust_decision',request_id:'d1',decision:'allow_once',session_id})));
 for(const decision of ['allow','trust','deny_all','ALLOW_ONCE','',null,undefined,{}])assert.throws(()=>security.validateEnvelope(envelope({type:'definition_trust_decision',request_id:'d1',decision,session_id:'s1'})));
 for(const request_id of ['',null,undefined,'   ','a'.repeat(257)])assert.throws(()=>security.validateEnvelope(envelope({type:'definition_trust_decision',request_id,decision:'deny',session_id:'s1'})));
 assert.throws(()=>security.validateEnvelope(envelope({type:'definition_trust_decision',request_id:'d1',decision:'deny',session_id:'s1',content:'x'})));
});
test('desktop accepts current-session model, title, and archive commands using existing contracts',()=>{
 for(const command of [{type:'select_model',session_id:'s1',model:{provider:'openai',model:'gpt-4o'}},{type:'rename_session',session_id:'s1',name:'新名称'},{type:'archive_session',session_id:'s1'},{type:'unarchive_session',session_id:'s1'}])assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)));
});
test('model, rename, archive commands reject wrong session, missing fields, and unknown authority',()=>{
 const commands=[{type:'select_model',session_id:'s1',model:{provider:'openai',model:'gpt-4o'}},{type:'rename_session',session_id:'s1',name:'新名称'},{type:'archive_session',session_id:'s1'},{type:'unarchive_session',session_id:'s1'}];
 for(const command of commands){
  for(const session_id of ['s2','',null,undefined])assert.throws(()=>security.validateEnvelope(envelope({...command,session_id})));
  assert.throws(()=>security.validateEnvelope(envelope({...command,permission:'full'})));
 }
 for(const model of [null,{}, {provider:'',model:'m'},{provider:'p',model:''},{provider:'p',model:'m',token:'secret'},{provider:' ',model:'m'},{provider:'p',model:'a'.repeat(257)},'p/m'])assert.throws(()=>security.validateEnvelope(envelope({type:'select_model',session_id:'s1',model})));
 for(const name of ['',null,undefined,'   ','a'.repeat(257)])assert.throws(()=>security.validateEnvelope(envelope({type:'rename_session',session_id:'s1',name})));
 for(const type of ['delete_session','set_default_model','set_permission_profile'])assert.throws(()=>security.validateEnvelope(envelope({type,session_id:'s1'})));
});
test('new session commands cannot target blank session identities',()=>{
 for(const type of ['select_model','rename_session','archive_session','unarchive_session']){
  const command={type,session_id:'   ',...(type==='select_model'?{model:{provider:'p',model:'m'}}:type==='rename_session'?{name:'title'}:{})};
  assert.throws(()=>security.validateEnvelope({...envelope(command),session_id:'   '}));
 }
});
test('image-only input is supported while unknown submit authority stays rejected',()=>{
 const image={id:'image',kind:'image',name:'image.png',mime_type:'image/png',size_bytes:20,sha256:'a'.repeat(64),width:4,height:3};
 const command={type:'submit_message',session_id:'s1',content:'',attachments:[image]};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(command),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({...command,read_path:'/etc/passwd'}),()=>true));
});

test('diff query accepts only selected-session optional bounded query identity',()=>{
 for(const fields of [{},{query_id:'query-1'}])assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'request_diff',session_id:'s1',...fields})));
 for(const fields of [{session_id:'s2'},{session_id:''},{query_id:''},{query_id:' '},{query_id:null},{query_id:42},{query_id:'a'.repeat(257)},{path:'/private'},{include_all:true}])assert.throws(()=>security.validateEnvelope(envelope({type:'request_diff',session_id:'s1',...fields})));
});

test('recovery, recap, side question and diagnostics stay bound to the selected session',()=>{
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'btw',session_id:'s1',question:'为什么？'})));
 for(const bad of [{type:'btw',session_id:'s2',question:'x'},{type:'btw',session_id:'s1',question:''},{type:'btw',session_id:'s1',question:'x',path:'/etc/passwd'}])assert.throws(()=>security.validateEnvelope(envelope(bad)));
 for(const type of ['cancel_btw','recap','acknowledge_crash_window'])assert.doesNotThrow(()=>security.validateEnvelope(envelope({type,session_id:'s1'})));
 for(const type of ['cancel_btw','recap','acknowledge_crash_window'])assert.throws(()=>security.validateEnvelope(envelope({type,session_id:'s2'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'restore_checkpoint',session_id:'s1',checkpoint_id:'chk-1'})));
 for(const bad of [{type:'restore_checkpoint',session_id:'s1',checkpoint_id:''},{type:'restore_checkpoint',session_id:'s2',checkpoint_id:'chk-1'},{type:'restore_checkpoint',session_id:'s1',checkpoint_id:'a'.repeat(257)},{type:'restore_checkpoint',session_id:'s1',checkpoint_id:'chk-1',path:'/tmp'}])assert.throws(()=>security.validateEnvelope(envelope(bad)));
 const query={type:'query_diagnostics',requester_session_id:'s1',query_id:'q1',locale:'zh'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(query)));
 const {locale,...withoutLocale}=query;
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(withoutLocale)));
 for(const bad of [{...query,requester_session_id:'s2'},{...query,query_id:''},{...query,locale:'fr'},{...query,path:'/tmp'}])assert.throws(()=>security.validateEnvelope(envelope(bad)));
});

test('tool output queries carry only a call id, a bounded part and a byte window',()=>{
 const base={type:'query_tool_output',session_id:'s1',query_id:'q1',call_id:'call_abc-123',offset:0,max_bytes:65536};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(base)));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({...base,index:0,offset:1024,max_bytes:262144})));
 for(const bad of [
   {...base,session_id:'s2'},
   {...base,call_id:''},
   {...base,call_id:'a'.repeat(257)},
   {...base,call_id:'../../etc/passwd'},
   {...base,call_id:'a b'},
   {...base,offset:-1},
   {...base,offset:1.5},
   {...base,offset:1073741825},
   {...base,max_bytes:0},
   {...base,max_bytes:262145},
   {...base,max_bytes:'65536'},
   {...base,index:-1},
   {...base,index:1025},
   {...base,index:1.5},
   {...base,path:'/etc/passwd'},
   {...base,query_id:null},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)));
});

test('existing settings reads require exact scoped correlated query fields',()=>{
 const simple=['list_skills','query_context'];
 const queries=[...simple.map(type=>({type,session_id:'s1',query_id:'q1'})),{type:'get_skill',session_id:'s1',query_id:'q1',name:'reviewer'},{type:'query_observability',session_id:'s1',query_id:'q1',center_seq:null,before:0,after:100}];
 for(const command of queries){
  assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)));
  for(const fields of [{session_id:'s2'},{session_id:' '},{query_id:undefined},{query_id:null},{query_id:''},{query_id:' '},{query_id:'a'.repeat(257)},{path:'/private'},{mutate:true}])assert.throws(()=>security.validateEnvelope(envelope({...command,...fields})));
 }
 for(const name of ['default','reviewer','skill-1','a'.repeat(64)])assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'get_skill',session_id:'s1',query_id:'q',name})));
 for(const name of ['',null,'../agent','.hidden','a b','a'.repeat(65)])assert.throws(()=>security.validateEnvelope(envelope({type:'get_skill',session_id:'s1',query_id:'q',name})));
 const command=queries.at(-1);
 for(const fields of [{center_seq:-1},{center_seq:0.5},{center_seq:Number.MAX_SAFE_INTEGER+1},{center_seq:'2'},{before:-1},{after:101},{before:0.5},{after:null},{limit:1}])assert.throws(()=>security.validateEnvelope(envelope({...command,...fields})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({...command,center_seq:Number.MAX_SAFE_INTEGER,before:100,after:0})));
 for(const type of ['list_agents','get_agent','create_agent','update_agent','delete_agent'])assert.throws(()=>security.validateEnvelope(envelope({type,session_id:'s1',query_id:'q'})));
});


test('settings require a safe observed version while merge commands keep null',()=>{
 const rename={type:'rename_session',session_id:'s1',name:'observed'};
 for(const version of [null,undefined,-1,0.5,'7',Number.MAX_SAFE_INTEGER+1])assert.throws(()=>security.validateEnvelope({...envelope(rename),expected_version:version}));
 for(const version of [0,7])assert.doesNotThrow(()=>security.validateEnvelope({...envelope(rename),expected_version:version}));
 assert.throws(()=>security.validateEnvelope({...envelope({type:'submit_message',session_id:'s1',content:'hello'}),expected_version:7}));
});

test('existing task cancellation and continuation stay bounded to the selected session',()=>{
 const commands=[{type:'cancel_task',session_id:'s1'},{type:'resume_task',session_id:'s1',content:'继续'}];
 for(const command of commands){
  assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)));
  for(const fields of [{session_id:'s2'},{session_id:''},{session_id:null},{permission:'full'}])assert.throws(()=>security.validateEnvelope(envelope({...command,...fields})));
 }
 for(const content of ['',null,42,'a'.repeat(100001)])assert.throws(()=>security.validateEnvelope(envelope({type:'resume_task',session_id:'s1',content})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'resume_task',session_id:'s1',content:'a'.repeat(100000)})));
});

test('background task cancellation is bounded to the selected session and exact task',()=>{
 const command={type:'cancel_background_task',session_id:'s1',task_id:'host-1'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)));
 for(const fields of [{session_id:'s2'},{session_id:''},{session_id:' '},{task_id:''},{task_id:' '},{task_id:null},{task_id:42},{pid:1},{signal:'SIGKILL'},{expected_version:1}])assert.throws(()=>security.validateEnvelope(envelope({...command,...fields})));
});

test('fork accepts only the selected session and carries no versioned authority',()=>{
 const fork={type:'fork_session',session_id:'s1'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(fork)));
 for(const fields of [{session_id:'s2'},{session_id:''},{session_id:' '},{session_id:null},{name:'copy'},{expected_version:0}])assert.throws(()=>security.validateEnvelope(envelope({...fork,...fields})));
});

test('compaction is a selected-session command with no versioned authority',()=>{
 const command={type:'compact_context',session_id:'s1'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)));
 for(const fields of [{session_id:'s2'},{session_id:' '},{content:'x'},{expected_version:1}])assert.throws(()=>security.validateEnvelope(envelope({...command,...fields})));
});

test('scheduled automation is session-scoped, bounded and forwarded as a structured request',()=>{
 const valid={type:'manage_schedule',requester_session_id:'s1',query_id:'q1',request:{action:'list',filter:'all'}};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(valid)));
 for(const fields of [{requester_session_id:'s2'},{requester_session_id:''},{requester_session_id:' '},{query_id:''},{query_id:'a'.repeat(257)},{request:null},{request:[]},{request:'list'},{request:{}},{request:{action:'a'.repeat(33)}},{request:{action:'list',extra:'x'.repeat(200000)}},{path:'/private'},{expected_version:7}])assert.throws(()=>security.validateEnvelope(envelope({...valid,...fields})));
});

test('MCP management is session-scoped, exact and carries only environment names',()=>{
 const stdio={name:'echo',transport:'stdio',command:'/usr/bin/python3',args:['-u','/tmp/echo.py'],env:[{key:'API_KEY',source:'API_KEY'}],enabled:true};
 const http={name:'remote',transport:'streamable_http',url:'https://example.com/mcp',headers:[{key:'X-API-Key',source:'SERVICE_KEY'}],bearer_token_env:'SERVICE_TOKEN',enabled:false};
 const request=r=>({type:'manage_mcp',requester_session_id:'s1',query_id:'q1',request:r});
 for(const valid of [
   {action:'list'},{action:'reload'},{action:'reconnect',server:'echo'},{action:'remove',server:'echo'},
   {action:'set_enabled',server:'echo',enabled:false},{action:'add',spec:stdio},{action:'update',original_name:'echo',spec:http},
 ])assert.doesNotThrow(()=>security.validateEnvelope(envelope(request(valid))));
 for(const bad of [
   request({action:'delete'}),
   request({action:'list',extra:1}),
   request({action:'reconnect',server:'../escape'}),
   request({action:'set_enabled',server:'echo',enabled:'yes'}),
   request({action:'add',spec:{...stdio,url:'https://example.com/mcp'}}),
   request({action:'add',spec:{...stdio,command:'   '}}),
   request({action:'add',spec:{...stdio,env:[{key:'API_KEY',source:'sk-live-secret'}]}}), // shape-valid; the runtime refuses the value
   request({action:'add',spec:{...http,command:'npx'}}),
   request({action:'add',spec:{...http,url:'ftp://example.com/mcp'}}),
   request({action:'add',spec:{...http,url:'https://user:pass@example.com/mcp'}}),
   request({action:'add',spec:{...http,url:'https://example.com/mcp?token=abc'}}),
   request({action:'add',spec:{...stdio,token:'secret'}}),
   {type:'manage_mcp',requester_session_id:'s2',query_id:'q1',request:{action:'list'}},
   {...request({action:'list'}),path:'/private'},
   {...request({action:'list'}),expected_version:7},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)), undefined, JSON.stringify(bad));
});

test('desktop mode switching accepts only the three exact current-session axes',()=>{
 const command=(over={})=>({type:'set_product_axes',session_id:'s1',work_profile:'single',collaboration:'goal',...over});
 for(const collaboration of ['chat','plan','goal'])assert.doesNotThrow(()=>security.validateEnvelope(envelope(command({collaboration}))));
 for(const collaboration of ['Chat','Goal','auto','',null,undefined,'orchestrate',{}])assert.throws(()=>security.validateEnvelope(envelope(command({collaboration}))));
 for(const session_id of ['s2','',null,undefined,' '])assert.throws(()=>security.validateEnvelope(envelope(command({session_id}))));
 for(const work_profile of ['',null,undefined,'x'.repeat(65)])assert.throws(()=>security.validateEnvelope(envelope(command({work_profile}))));
 for(const extra of [{mode:'assisted'},{expected_version:1},{permission:'full'}])assert.throws(()=>security.validateEnvelope(envelope({...command(),...extra})));
});

test('Skill reads are session-bound, exact and bounded',()=>{
 const list=over=>({type:'list_skills',session_id:'s1',query_id:'q1',...over});
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(list())));
 for(const over of [{session_id:'s2'},{session_id:''},{query_id:''},{query_id:' '},{query_id:'a'.repeat(257)},{extra:1},{name:'deploy'}])assert.throws(()=>security.validateEnvelope(envelope(list(over))),undefined,JSON.stringify(over));
 const get=over=>({type:'get_skill',session_id:'s1',name:'deploy',query_id:'q1',...over});
 for(const name of ['deploy','pdf2','my_skill','a.b-c_1'])assert.doesNotThrow(()=>security.validateEnvelope(envelope(get({name}))));
 for(const over of [{name:''},{name:null},{name:'.hidden'},{name:'../escape'},{name:'a/b'},{name:'a b'},{name:'a'.repeat(65)},{session_id:'s2'},{query_id:''},{extra:1}])assert.throws(()=>security.validateEnvelope(envelope(get(over))),undefined,JSON.stringify(over));
});

test('Review requests name one selected-session object and nothing else',()=>{
 const run=over=>({type:'run_review',session_id:'s1',focus:'检查并发',scope:{kind:'workspace'},...over});
 for(const scope of [
   {kind:'auto'},{kind:'current_task'},{kind:'workspace'},{kind:'project'},{kind:'session'},
   {kind:'commit',rev:'HEAD~1'},{kind:'branch',base:'origin/main'},{kind:'paths',paths:['src/lib.rs']},
 ])assert.doesNotThrow(()=>security.validateEnvelope(envelope(run({scope}))),undefined,JSON.stringify(scope));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(run({model:{provider:'p',model:'m'}}))));
 // Another stored session is not an object this client can name.
 assert.throws(()=>security.validateEnvelope(envelope(run({scope:{kind:'session',session_id:'s2'}}))));
 for(const over of [
   {session_id:'s2'},{focus:null},{focus:'中'.repeat(3000)},
   {scope:{kind:'nope'}},{scope:null},{scope:{kind:'workspace',extra:1}},
   {scope:{kind:'commit',rev:'--upload-pack=x'}},{scope:{kind:'commit',rev:''}},
   {scope:{kind:'branch',base:'-x'}},
   {scope:{kind:'paths',paths:[]}},{scope:{kind:'paths',paths:['../etc/passwd']}},
   {scope:{kind:'paths',paths:['/etc/passwd']}},{scope:{kind:'paths',paths:['a','b','c','d','e','f','g','h','i','j','k','l','m','n','o','p','q','r','s','t','u','v','w','x','y','z','1','2','3','4','5','6','7','8','9','10','11','12','13','14','15','16','17','18','19','20','21','22','23','24','25']}},
   {model:{provider:'',model:'m'}},{model:{provider:'p',model:'',}},{model:{provider:'p',model:'m',extra:1}},
   {unexpected:true},
 ])assert.throws(()=>security.validateEnvelope(envelope(run(over))),undefined,JSON.stringify(over));
});

test('Review queries and cancellation are session-bound and id-shaped',()=>{
 const review='review-01234567-89ab-cdef-0123-456789abcdef';
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'cancel_review',session_id:'s1',review_id:review})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'query_review_report',session_id:'s1',review_id:review,query_id:'q1'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'list_reviews',session_id:'s1',query_id:'q1'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'query_review_scopes',session_id:'s1',query_id:'q1'})));
 for(const bad of [
   {type:'cancel_review',session_id:'s2',review_id:review},
   {type:'cancel_review',session_id:'s1',review_id:'attack'},
   {type:'cancel_review',session_id:'s1',review_id:''},
   {type:'cancel_review',session_id:'s1',review_id:`review-${'x'.repeat(200)}`},
   {type:'query_review_report',session_id:'s1',review_id:review,query_id:''},
   {type:'query_review_report',session_id:'s1',review_id:'review-',query_id:'q1'},
   {type:'query_review_report',session_id:'s2',review_id:review,query_id:'q1'},
   {type:'list_reviews',session_id:'s1'},
   {type:'list_reviews',session_id:'s2',query_id:'q1'},
   {type:'list_reviews',session_id:'s1',query_id:'q1',review_id:review},
   {type:'query_review_scopes',session_id:'s1',query_id:'q1',scope:{kind:'workspace'}},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),undefined,JSON.stringify(bad));
});

test('memory commands are session-bound, path-bounded and digest-shaped',()=>{
 const hash='a'.repeat(64);
 const note={type:'remember_memory',session_id:'s1',query_id:'q1',content:'使用 pnpm，不要用 npm'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'query_memory',session_id:'s1',query_id:'q1'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'flush_memory',session_id:'s1',query_id:'q1'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'topics/preferences.md'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'workspace',path:'observations/_inbox/observation-1.md'})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(note)));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'run_memory_dream',session_id:'s1',query_id:'q1',batch:false})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'toggle_memory',session_id:'s1',query_id:'q1',enabled:true})));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'forget_memory',session_id:'s1',query_id:'q1',scope:'workspace',path:'topics/build.md',content_hash:hash})));
 for(const bad of [
   {...note,session_id:'s2'},
   {...note,content:''},
   {...note,content:'   '},
   {...note,content:'a'.repeat(64*1024+1)},
   {...note,content:42},
   {...note,extra:1},
   {...note,query_id:''},
   {type:'query_memory',session_id:'s1'},
   {type:'query_memory',session_id:'s1',query_id:' '},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'project',path:'topics/a.md'},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'/etc/passwd'},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'../MEMORY.md'},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'topics//a.md'},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'topics\\a.md'},
   {type:'read_memory_file',session_id:'s1',query_id:'q1',scope:'global',path:'a'.repeat(1025)},
   {type:'read_memory_file',session_id:'s2',query_id:'q1',scope:'global',path:'topics/a.md'},
   {type:'run_memory_dream',session_id:'s1',query_id:'q1',batch:'yes'},
   {type:'toggle_memory',session_id:'s1',query_id:'q1',enabled:1},
   {type:'forget_memory',session_id:'s1',query_id:'q1',scope:'global',path:'topics/a.md',content_hash:'abc'},
   {type:'forget_memory',session_id:'s1',query_id:'q1',scope:'global',path:'topics/a.md',content_hash:'g'.repeat(64)},
   {type:'forget_memory',session_id:'s1',query_id:'q1',scope:'global',path:'../a.md',content_hash:hash},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),undefined,JSON.stringify(bad));
});

test('the epoch budget query is session-bound and exact',()=>{
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'query_budget',session_id:'s1',query_id:'q1'})));
 for(const bad of [
   {type:'query_budget',session_id:'s1'},
   {type:'query_budget',session_id:'s1',query_id:' '},
   {type:'query_budget',session_id:'s2',query_id:'q1'},
   {type:'query_budget',session_id:'s1',query_id:'q1',extra:1},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),undefined,JSON.stringify(bad));
});
test('the desktop usage query is bound to one session and excludes wider ledger scopes',()=>{
 const query={type:'query_usage',session_id:'s1',query_id:'q1',scope:'session',utc_offset_minutes:0};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(query)));
 for(const overrides of [{scope:'all'},{scope:'turn'},{session_id:'s2'},{query_id:' '},{utc_offset_minutes:1},{arbitrary:true}]){
   assert.throws(()=>security.validateEnvelope(envelope({...query,...overrides})),undefined,JSON.stringify(overrides));
 }
});
test('desktop stop is a scoped interrupt with an explicit continuation choice',()=>{
 const interrupt=over=>({type:'interrupt_current_turn',session_id:'s1',start_next:true,...over});
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(interrupt())));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(interrupt({start_next:false}))));
 for(const bad of [
   interrupt({session_id:'s2'}),
   interrupt({start_next:'true'}),
   interrupt({start_next:1}),
   interrupt({start_next:null}),
   interrupt({extra:true}),
   {type:'interrupt_current_turn',session_id:'s1'},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)));
});
test('clarification answers and goals may carry registered pictures',()=>{
 const image={id:'a1',kind:'image',name:'a.png',mime_type:'image/png',size_bytes:3,sha256:'a'.repeat(64),width:null,height:null};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'answer_clarification',request_id:'c1',answer:'use this',attachments:[image],session_id:'s1'}),()=>true));
 // An image-only answer is a real answer for an open question.
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'answer_clarification',request_id:'c1',answer:'',attachments:[image],session_id:'s1'}),()=>true));
 // An empty answer with no pictures is the explicit skip (same contract as TUI Esc).
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'answer_clarification',request_id:'c1',answer:'',attachments:[],session_id:'s1'}),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({type:'answer_clarification',request_id:'c1',answer:'x',attachments:[{...image,kind:'text_file'}],session_id:'s1'}),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({type:'answer_clarification',request_id:'c1',answer:'x',attachments:[image],session_id:'s1'}),()=>false));
 assert.doesNotThrow(()=>security.validateEnvelope(envelope({type:'run_goal',session_id:'s1',content:'fix layout',attachments:[image],require_new_turn:false}),()=>true));
 assert.throws(()=>security.validateEnvelope(envelope({type:'run_goal',session_id:'s1',content:'fix layout',attachments:[image],require_new_turn:false}),()=>false));
});
test('desktop user shell commands are exact, bounded and session-bound',()=>{
 const shell={type:'run_user_shell',session_id:'s1',command:'git status'};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(shell)));
 for(const bad of [
   {type:'run_user_shell',session_id:'s1',command:''},
   {type:'run_user_shell',session_id:'s1',command:'   '},
   {type:'run_user_shell',session_id:'s1',command:'x'.repeat(65537)},
   {type:'run_user_shell',session_id:'s1',command:'pwd',extra:1},
   {type:'run_user_shell',session_id:'s2',command:'pwd'},
   {type:'run_user_shell',command:'pwd'},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),undefined,JSON.stringify(bad).slice(0,120));
 const interactive={type:'run_interactive_shell',session_id:'s1',command:'vim README.md',cols:100,rows:30};
 assert.doesNotThrow(()=>security.validateEnvelope(envelope(interactive)));
 for(const bad of [
   {type:'run_interactive_shell',session_id:'s1',command:'vim',cols:0,rows:30},
   {type:'run_interactive_shell',session_id:'s1',command:'vim',cols:100,rows:1001},
   {type:'run_interactive_shell',session_id:'s1',command:'vim',cols:100.5,rows:30},
   {type:'run_interactive_shell',session_id:'s1',command:'vim',cols:100},
   {type:'run_interactive_shell',session_id:'s1',command:'vim',cols:100,rows:30,extra:1},
   {type:'run_interactive_shell',session_id:'s2',command:'vim',cols:100,rows:30},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),undefined,JSON.stringify(bad));
});

test('confirm_plan is a bounded session-scoped user command', () => {
  const valid = { type: 'confirm_plan', session_id: 's1', content: '0. read\n1. test' };
  assert.doesNotThrow(() => security.validateEnvelope(envelope(valid)));
  for (const bad of [
    { ...valid, content: '' },
    { ...valid, content: '   ' },
    { ...valid, content: 'x'.repeat(100001) },
    { ...valid, session_id: 'other' },
    { ...valid, extra: true },
  ]) assert.throws(() => security.validateEnvelope(envelope(bad)));
});

test('MindSpace Knowledge Space commands are bounded, session-scoped and exact',()=>{
 const hash='a'.repeat(64);
 const valid=[
   {type:'query_mind_space',session_id:'s1',query_id:'q'},
   {type:'list_mind_space_nodes',session_id:'s1',query_id:'q',space_id:'sp_1',directory:'00-Inbox',limit:200,offset:0},
   {type:'read_mind_space_node',session_id:'s1',query_id:'q',node_id:'nd_1',max_content_bytes:262144,links_offset:100},
   {type:'read_mind_space_revision',session_id:'s1',query_id:'q',node_id:'nd_1',revision_id:'rev_1'},
   {type:'search_mind_space',session_id:'s1',query_id:'q',query:'验收',limit:100,offset:0},
   {type:'query_mind_space_graph',session_id:'s1',query_id:'q',max_nodes:300,max_edges:600},
   {type:'list_mind_space_proposals',session_id:'s1',query_id:'q',state:'pending',limit:200,offset:0},
   {type:'read_mind_space_proposal',session_id:'s1',query_id:'q',proposal_id:'prp_1'},
   {type:'decide_mind_space_proposal',session_id:'s1',query_id:'q',proposal_id:'prp_1',action:'approve',expected_content_hash:hash,reason:'ok'},
   {type:'commit_mind_space_proposal',session_id:'s1',query_id:'q',proposal_id:'prp_1',expected_content_hash:hash},
   {type:'list_mind_space_issues',session_id:'s1',query_id:'q',status:'open',kind:'conflict',limit:100,offset:0},
   {type:'read_mind_space_issue',session_id:'s1',query_id:'q',issue_id:'iss_1'},
   {type:'decide_mind_space_issue',session_id:'s1',query_id:'q',issue_id:'iss_1',issue_revision:1,action:'resolve',reason:'done'},
   {type:'reassess_mind_space_issue',session_id:'s1',query_id:'q',issue_id:'iss_1',issue_revision:1},
   {type:'create_mind_space_note',session_id:'s1',query_id:'q',title:'标题',content:'正文',directory:undefined,filename:undefined},
   {type:'update_mind_space_note',session_id:'s1',query_id:'q',node_id:'nd_1',content:'正文',expected_content_hash:hash,expected_revision_id:'rev_1'},
   {type:'restore_mind_space_revision',session_id:'s1',query_id:'q',node_id:'nd_1',revision_id:'rev_0',expected_content_hash:hash,expected_revision_id:'rev_1'},
   {type:'set_mind_space_auto_commit',session_id:'s1',query_id:'q',enabled:true},
   {type:'query_mind_space_health',session_id:'s1',query_id:'q'},
   {type:'preview_mind_space_layout_migration',session_id:'s1',query_id:'q'},
   {type:'apply_mind_space_layout_migration',session_id:'s1',query_id:'q',expected_plan_hash:hash},
   {type:'reassess_mind_space_proposal',session_id:'s1',query_id:'q',proposal_id:'prp_1',expected_content_hash:hash},
   {type:'list_mind_space_assets',session_id:'s1',query_id:'q',space_id:'sp_1',parse_status:'parsed',limit:200,offset:0},
   {type:'read_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',max_original_bytes:8388608,max_chunks:200},
   {type:'search_mind_space_assets',session_id:'s1',query_id:'q',query:'部署窗口',limit:100,offset:0},
   {type:'import_mind_space_asset',session_id:'s1',query_id:'q',path:'/Users/test/Documents/report.pdf',reference_only:false},
   {type:'retry_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1'},
   {type:'extract_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1'},
   {type:'forget_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,remove_original:true},
   {type:'propose_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',focus:'部署窗口'},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',model:'mock/mv',consent:false,reanalyze:false,allow_unknown_remote_retry:false,pages:[1,2]},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'understand',page_range:{start:1,end:3},question:'说明什么？',all_pages:false,operation_id:'op-1'},
   {type:'consent_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',task_id:`vst_${'a'.repeat(26)}`,expected_content_hash:hash},
   {type:'cancel_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',task_id:`vst_${'a'.repeat(26)}`},
 ];
 for(const command of valid){
   assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)),command.type);
   assert.throws(()=>security.validateEnvelope(envelope({...command,session_id:'s2'})),command.type);
   assert.throws(()=>security.validateEnvelope(envelope({...command,extra:1})),command.type);
 }
 for(const bad of [
   {type:'query_mind_space',session_id:'s1'},
   {type:'read_mind_space_node',session_id:'s1',query_id:'q',node_id:'nd_1',links_offset:-1},
   {type:'read_mind_space_node',session_id:'s1',query_id:'q',node_id:'nd_1',links_offset:4294967296},
   {type:'create_mind_space_note',session_id:'s1',query_id:'q',title:'',content:'正文'},
   {type:'create_mind_space_note',session_id:'s1',query_id:'q',title:'标题',content:''},
   {type:'create_mind_space_note',session_id:'s1',query_id:'q',title:'标题',content:'正文',path:'/etc/passwd'},
   {type:'update_mind_space_note',session_id:'s1',query_id:'q',node_id:'nd_1',content:'正文',expected_content_hash:'bad',expected_revision_id:'rev_1'},
   {type:'decide_mind_space_proposal',session_id:'s1',query_id:'q',proposal_id:'prp_1',action:'write_file',expected_content_hash:hash},
   {type:'decide_mind_space_issue',session_id:'s1',query_id:'q',issue_id:'iss_1',issue_revision:0,action:'resolve'},
   {type:'apply_mind_space_layout_migration',session_id:'s1',query_id:'q',expected_plan_hash:'not-a-hash'},
   {type:'query_mind_space',session_id:'s1',query_id:'q',path:'/private'},
   {type:'list_mind_space_assets',session_id:'s1',query_id:'q',limit:0},
   {type:'read_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',max_original_bytes:8388609},
   {type:'search_mind_space_assets',session_id:'s1',query_id:'q',query:'   '},
   {type:'import_mind_space_asset',session_id:'s1',query_id:'q',path:'relative/file.txt'},
   {type:'import_mind_space_asset',session_id:'s1',query_id:'q',path:'/tmp/a\u0000b.txt'},
   {type:'import_mind_space_asset',session_id:'s1',query_id:'q',path:'/tmp/a.txt',reference_only:'yes'},
   {type:'forget_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:'bad'},
   {type:'propose_mind_space_asset',session_id:'s1',query_id:'q',asset_id:'ast_1',focus:'x'.repeat(201)},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',pages:[0]},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',pages:[1,1]},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',pages:[2001]},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',page_range:{start:3,end:2}},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',page_range:{start:1,end:201}},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'vision'},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',model:'no-slash'},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',operation_id:'bad/id'},
   {type:'request_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',expected_content_hash:hash,kind:'ocr',question:'x'.repeat(501)},
   {type:'consent_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',task_id:'vst_bad',expected_content_hash:hash},
   {type:'cancel_mind_space_visual_analysis',session_id:'s1',query_id:'q',asset_id:'ast_1',task_id:'not-a-task'},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),JSON.stringify(bad));
});

test('desktop maintenance commands validate backup, restore, cutover and usage fields',()=>{
 const base={session_id:'s1',query_id:'q1'};
 for(const command of [
  {type:'query_mind_space_backups',...base},
  {type:'create_mind_space_backup',...base},
  {type:'verify_mind_space_backup',...base,backup_id:'bk_1-abc'},
  {type:'preview_mind_space_restore',...base,backup_id:'bk_1-abc',replace_existing:true,allow_forget_revival:false},
  {type:'apply_mind_space_restore',...base,backup_id:'bk_1-abc',replace_existing:true,allow_forget_revival:false},
  {type:'query_mind_space_cutover',...base,direction:'to_legacy'},
  {type:'apply_mind_space_cutover',...base,direction:'to_mind_space'},
  {type:'query_mind_space_usage',...base,since:'2026-01-01T00:00:00.000Z',until:'2026-01-02T00:00:00.000Z'},
  {type:'query_mind_space_usage',...base},
 ])assert.doesNotThrow(()=>security.validateEnvelope(envelope(command)),JSON.stringify(command));
 for(const bad of [
  {type:'verify_mind_space_backup',...base},
  {type:'verify_mind_space_backup',...base,backup_id:'..'},
  {type:'verify_mind_space_backup',...base,backup_id:'bk/a'},
  {type:'create_mind_space_backup',...base,extra:true},
  {type:'preview_mind_space_restore',...base,backup_id:'bk_1',replace_existing:'yes'},
  {type:'apply_mind_space_restore',...base,backup_id:'bk_1',allow_forget_revival:1},
  {type:'query_mind_space_cutover',...base,direction:'full_access'},
  {type:'apply_mind_space_cutover',...base,direction:null},
  {type:'apply_mind_space_cutover',...base},
  {type:'query_mind_space_usage',...base,since:'not-a-date'},
  {type:'query_mind_space_usage',...base,until:42},
  {type:'query_mind_space_usage',...base,space_id:'sp_1'},
  {type:'apply_mind_space_cutover',...base,direction:'to_legacy',space_id:'sp_1'},
 ])assert.throws(()=>security.validateEnvelope(envelope(bad)),JSON.stringify(bad));
});

test('only the knowledge window can configure a Space on its independent channel', () => {
 const session_id = 'mindspace:workspace';
 const command = { type: 'configure_mind_space', session_id, query_id: 'q', create: true, name: '笔记', vault_path: '/a/vault', state_path: '/a/state' };
 const request = { ...envelope(command), session_id };
 security.validateMindspaceEnvelope(request);
 assert.throws(() => security.validateEnvelope(request));
 for (const change of [{name:' '},{create:1},{vault_path:'relative'},{state_path:'bad\0path'},{space_id:'sp_other'},{extra:1}]) {
   assert.throws(() => security.validateMindspaceEnvelope({...request,command:{...command,...change}}));
 }
 assert.throws(() => security.validateMindspaceEnvelope(envelope({type:'query_mind_space',session_id:'s1',query_id:'q'})));
});

test('the knowledge window memory commands stay typed and space-less on its channel', () => {
 const session_id = 'mindspace:workspace';
 const hash = 'a'.repeat(64);
 const accept = command => assert.doesNotThrow(() => security.validateMindspaceEnvelope({ ...envelope(command), session_id }), JSON.stringify(command));
 const reject = command => assert.throws(() => security.validateMindspaceEnvelope({ ...envelope(command), session_id }), JSON.stringify(command));
 accept({ type: 'query_memory', session_id, query_id: 'q' });
 accept({ type: 'read_memory_file', session_id, query_id: 'q', scope: 'global', path: '06-Memory/Preferences/a.md' });
 accept({ type: 'remember_memory', session_id, query_id: 'q', content: '回答保持简洁' });
 accept({ type: 'run_memory_dream', session_id, query_id: 'q', batch: false });
 accept({ type: 'flush_memory', session_id, query_id: 'q' });
 accept({ type: 'toggle_memory', session_id, query_id: 'q', enabled: true });
 accept({ type: 'forget_memory', session_id, query_id: 'q', scope: 'global', path: '06-Memory/Preferences/a.md', content_hash: hash });
 for (const bad of [
   { type: 'remember_memory', session_id, query_id: 'q', content: '   ' },
   { type: 'run_memory_dream', session_id, query_id: 'q' },
   { type: 'forget_memory', session_id, query_id: 'q', scope: 'global', path: '06-Memory/Preferences/a.md', content_hash: 'abc' },
   { type: 'forget_memory', session_id, query_id: 'q', scope: 'project', path: '06-Memory/Preferences/a.md', content_hash: hash },
   { type: 'forget_memory', session_id, query_id: 'q', scope: 'global', path: '06-Memory/../a.md', content_hash: hash },
   { type: 'query_memory', session_id, query_id: 'q', space_id: 'sp_1' },
   { type: 'remember_memory', session_id, query_id: 'q', content: 'x', extra: 1 },
   { type: 'toggle_memory', session_id, query_id: 'q', enabled: 'yes' },
 ]) reject(bad);
});

test('knowledge window admits governance commands and rejects malformed shapes', () => {
 const session_id = 'mindspace:workspace';
 const hash = 'b'.repeat(64);
 const base = { session_id, query_id: 'q' };
 const accept = command => assert.doesNotThrow(() => security.validateMindspaceEnvelope({ ...envelope(command), session_id }), JSON.stringify(command));
 const reject = command => assert.throws(() => security.validateMindspaceEnvelope({ ...envelope(command), session_id }), JSON.stringify(command));
 accept({ type: 'correct_memory_fact', ...base, path: '06-Memory/Preferences/a.md', fact: '旧事实', new_fact: '新事实' });
 accept({ type: 'forget_memory_fact', ...base, scope: 'global', path: '06-Memory/Preferences/a.md', content_hash: hash, fact: '旧事实' });
 accept({ type: 'archive_memory', ...base, path: '06-Memory/Preferences/a.md' });
 accept({ type: 'restore_memory', ...base, path: '06-Memory/Preferences/a.md' });
 accept({ type: 'promote_memory', ...base, paths: ['06-Memory/Preferences/a.md'], title: '知识标题', content: '正文' });
 accept({ type: 'promote_memory', ...base, paths: ['06-Memory/Preferences/a.md'], title: '知识标题', content: '正文', directory: '03-Knowledge' });
 accept({ type: 'control_memory_dream', ...base, action: 'status' });
 accept({ type: 'control_memory_dream', ...base, action: 'pause' });
 accept({ type: 'control_memory_dream', ...base, action: 'resume' });
 accept({ type: 'control_memory_dream', ...base, action: 'cancel' });
 accept({ type: 'reindex_memory', ...base });
 for (const bad of [
   { type: 'correct_memory_fact', ...base, path: '06-Memory/Preferences/a.md', fact: 'a\nb', new_fact: 'c' },
   { type: 'correct_memory_fact', ...base, path: '../a.md', fact: 'a', new_fact: 'b' },
   { type: 'forget_memory_fact', ...base, scope: 'global', path: '06-Memory/Preferences/a.md', content_hash: 'abc', fact: 'a' },
   { type: 'archive_memory', ...base, path: '06-Memory/Preferences/a.md', space_id: 'sp_1' },
   { type: 'promote_memory', ...base, paths: [], title: 't', content: 'c' },
   { type: 'promote_memory', ...base, paths: ['06-Memory/Preferences/a.md'], title: 't', content: 'c', directory: '../escape' },
   { type: 'control_memory_dream', ...base, action: 'reset' },
   { type: 'reindex_memory', ...base, extra: 1 },
 ]) reject(bad);
});
