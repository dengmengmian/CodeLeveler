// Deliberately reorder the query receipt, reply and live feed.
if (process.argv.includes('--version')) { console.log('0.0.0-fixture'); process.exit(0); }
const tasks = ['small','zero','late','failure','compact'].map(id => ({id,title:id,source_id:'test',status:'answered'}));
const send = frame => process.stdout.write(JSON.stringify(frame)+'\n');
const snapshot = id => ({id,goal:id,task_status:'answered',messages:[{id,role:'user',text:id}],history:{entries:[]}});
let failed = false, compacted = false, readings = 0;
require('node:readline').createInterface({input:process.stdin}).on('line', line => {
  const {id,method,params} = JSON.parse(line);
  const reply = result => send({id,ok:true,result});
  if (method === 'list_tasks') return reply({tasks,source_errors:[]});
  if (method === 'open') return reply({session:snapshot(params.session_id),source_id:'test'});
  if (method === 'snapshot') return reply(snapshot(params.session_id));
  if (method === 'providers') return reply({providers:[],models:[]});
  if (method !== 'deliver') return reply({});
  const {session_id,command} = params.envelope;
  const emit = data => send({event:'runtime',session_id,data});
  const accounting = effective_input_tokens => ({used_tokens:500,effective_input_tokens,input_capacity_tokens:1000});
  if (command.type === 'query_session_history') emit({type:'session_history_loaded',query_id:command.query_id,entries:[]});
  if (command.type === 'query_context') {
    if (session_id === 'failure' && !failed) {
      failed = true;
      return send({id,ok:false,error:{kind:'runtime',message:'PRIVATE_FAILURE'}});
    }
    const loaded = value => emit({type:'context_loaded',query_id:command.query_id,accounting:value});
    if (session_id === 'late') {
      if (++readings <= 2) {
        emit({type:'context_usage',accounting:accounting(320)});
        loaded(accounting(110));
      } else {
        tasks.find(task => task.id === 'late').status = 'running';
        loaded(null);
      }
    } else if (session_id === 'compact') {
      if (!compacted) {
        compacted = true;
        emit({type:'context_compacted',from:10,to:3});
        loaded(accounting(550));
      } else loaded(null);
    } else loaded(accounting({small:8,zero:0,failure:420}[session_id]));
  }
  reply({ok:true});
});
