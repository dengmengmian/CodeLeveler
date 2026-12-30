// Read-only visual-audit transport. All content here is explicit synthetic test data.
if(process.argv.includes('--version')){console.log('0.0.0-audit');process.exit(0);}
const readline=require('node:readline');
const para='布局验收：一段可读的中文说明，包含较长的描述，检查换行、状态和操作按钮是否可见。';
const approval=i=>({type:'approval',request:{id:`approval-${i}`,call_id:`call-${i}`,tool:'run_command',summary:para.repeat(3),command:'test-command '+('very-long-argument-'.repeat(40)),risks:['写入工作区','运行测试'],grant:null,requires_human_consent:false,always_persists:true}});
const base=id=>({id,goal:`audit ${id}`,repository:null,model:null,task_status:'answered',messages:[{id:`${id}-message`,role:'assistant',text:para+'\n\n'+para}],pending_interactions:[],active_tools:[]});
const plan={state:'active',steps:Array.from({length:24},(_,index)=>({index,description:para.repeat(index===1?8:2),status:index===0?'done':index===1?'running':index===23?'abandoned':'pending'}))};
const snapshots={plain:base('plain'),plan:{...base('plan'),plan},abandoned:{...base('abandoned'),plan:{state:'interrupted',steps:[{index:0,description:'被替换的计划步骤',status:'abandoned'}]}},goal:{...base('goal'),collaboration:'goal',task_status:'running',execution_task:{goal_id:'goal-audit',objective:para.repeat(12),running:true,user_paused:false},plan},approval:{...base('approval'),task_status:'waiting_user',pending_interactions:[approval(1)]},approvals:{...base('approvals'),task_status:'waiting_user',pending_interactions:[approval(1),approval(2),approval(3)]},questions:{...base('questions'),task_status:'waiting_user',pending_interactions:[{type:'clarification',request:{id:'question-audit',questions:Array.from({length:3},(_,i)=>({header:`选择${i}`,question:para.repeat(2),kind:'single',options:[para,para,para],allow_other:true}))}}]},singlequestion:{...base('singlequestion'),task_status:'waiting_user',pending_interactions:[{type:'clarification',request:{id:'question-single-audit',questions:[{header:'选择',question:para,kind:'single',options:[para,para,para,para],allow_other:true}]}}]},longword:{...base('longword'),messages:[{id:'longword-m',role:'assistant',text:'长路径：`'+('unbroken-path-'.repeat(90))+'`\n\n> '+para.repeat(8)+'\n\n```text\n'+('long-source-line-'.repeat(120))+'\n```'}]}};
snapshots.children={...base('children'),children:[{id:'failed-child',nickname:'失败子任务',done:true,ok:false,role:'worker',summary:para},{id:'done-child',nickname:'成功子任务',done:true,ok:true,role:'worker'},{id:'live-child',nickname:'运行中的子任务',done:false,phase:'执行中',role:'worker'}]};
snapshots.failedchildren={...snapshots.children,id:'failedchildren',goal:'failed children',children:snapshots.children.children.map(child=>({...child,done:true}))};
const replay = { ...base('replay'), last_sequence: 12, task_status: 'running', plan: null };
const recoveredPlan = { state: 'completed', steps: [
  { index: 0, description: '检查恢复结果', status: 'done' },
  { index: 1, description: '确认历史版本', status: 'done' },
] };
snapshots.replay = replay;
const footerHistory = [
  {at:'2026-10-23T05:42:00Z',event:{type:'user_message_added',message:{id:'footer-user',role:'user',text:'Synthetic footer acceptance'}}},
  {at:'2026-10-23T05:43:00Z',event:{type:'assistant_message_started',message_id:'footer-answer'}},
  {at:'2026-10-23T05:43:00Z',event:{type:'assistant_text_delta',message_id:'footer-answer',delta:'布局验收回答：用量与操作栏同排，计划只有一个入口。'}},
  {event:{type:'turn_usage',usage:{requests:2,unmeasured_requests:0,input_tokens:9000,output_tokens:1000,cached_input_tokens:8100}}},
  {turn_elapsed_ms:24000,event:{type:'turn_answered'}},
];
snapshots.footer={...base('footer'),plan:recoveredPlan,history:{entries:footerHistory}};
let selected=null;
function send(value){process.stdout.write(JSON.stringify(value)+'\n');}
readline.createInterface({input:process.stdin}).on('line',line=>{const request=JSON.parse(line),params=request.params??{};const reply=result=>send({id:request.id,ok:true,result});
if(request.method==='list_tasks')reply({tasks:Object.values(snapshots).map(s=>({id:s.id,title:s.goal,source_id:'audit',primary_workspace:null,status:s.task_status})),source_errors:[]});
else if(request.method==='open'){selected=params.session_id;reply({session:snapshots[selected],source_id:'audit'});}
else if(request.method==='snapshot')reply(snapshots[params.session_id]);
else if(request.method==='providers')reply({providers:[],models:[],resolved_default_model:null});
else if(request.method==='secret_scan')reply({findings:[],use_targets:[],use_fields:[]});
else if(request.method==='deliver'){reply({ok:true});const c=params.envelope.command;const session=params.envelope.session_id;if(c.type==='query_session_history')send({event:'runtime',session_id:session,data:{type:'session_history_loaded',query_id:c.query_id,entries:session==='footer'?footerHistory:[]}});if(c.type==='query_session_history' && session==='replay'){
  const runtime = data => send({event:'runtime',session_id:session,data});
  const update = {type:'plan_updated',seq:13,plan:recoveredPlan};
  runtime(update);
  runtime(update);
  send({event:'snapshot',session_id:session,data:{...replay,last_sequence:14,task_status:'answered',plan:recoveredPlan}});
  const stalePlan = {...recoveredPlan,steps:recoveredPlan.steps.slice(0,1)};
  send({event:'snapshot',session_id:session,data:{...replay,last_sequence:12,plan:stalePlan}});
  runtime({type:'plan_updated',seq:13,plan:stalePlan});
}
if(c.type==='query_budget')send({event:'runtime',session_id:session,data:{type:'budget_loaded',query_id:c.query_id,status:{level:'warning',model_tokens:643509,cost_known:true,cost_usd_micros:91500,duration_ms:123456,limits:{soft_limit_percent:80,max_model_tokens:800000}}}});}
else reply({});});
