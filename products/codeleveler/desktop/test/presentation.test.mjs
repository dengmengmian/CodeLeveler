import {test} from 'node:test';
import assert from 'node:assert/strict';
import { functionSource, moduleDepsFor, moduleSource, rendererSource } from './renderer-source.mjs';
import {modelLabel,workspaceLabel} from '../src/presentation.mjs';
test('model chrome renders the actual model reference without object coercion',()=>{
 assert.equal(modelLabel({provider:'fixture',model:'fixture-model'}),'fixture-model');
 assert.equal(modelLabel(null),'');
 assert.equal(modelLabel({provider:'fixture'}),'');
});
test('workspace chrome shows the name and keeps No Workspace explicit',()=>{
 assert.equal(workspaceLabel('/Users/name/Develop/workspace'),'workspace');
 assert.equal(workspaceLabel('C:\\Users\\name\\Project'),'Project');
 assert.equal(workspaceLabel(null),'No Workspace');
});
import {toolLabel,toolTarget,toolFailureReason,browserActivity} from '../src/presentation.mjs';
test('real tool names and command arguments have useful product labels',()=>{
 assert.equal(toolLabel({name:'shell_command'}),'运行命令');
 assert.equal(toolLabel({name:'list_files'}),'查看目录');
 assert.equal(toolLabel({name:'find_files'}),'查找文件');
 assert.equal(toolLabel({name:'web_search'}),'网页搜索');
 assert.equal(toolLabel({name:'web_fetch'}),'网页获取');
 assert.equal(toolTarget({arguments:JSON.stringify({program:'cargo',args:['test','-p','leveler-app']})}),'cargo test -p leveler-app');
});
test('a failed tool row names the first real reason without repeating the full output',()=>{
 const failed={name:'apply_patch',status:'failed',preview:'failed to apply hunk to src/math.mjs: could not find expected lines (searched from line 4):\nexport function add(left, right) {\n  return left - right;\n}\nNothing was written'};
 assert.equal(toolFailureReason(failed),'failed to apply hunk to src/math.mjs: could not find expected lines (searched from line 4):');
 assert.equal(toolFailureReason({name:'read_file',status:'failed',preview:'file not found: `missing-file.txt`.'}),'file not found: `missing-file.txt`.');
 const refusal = {name:'update_goal',status:'failed',preview:'[goal_refused:verification_refused]\nVerification evidence is missing.'};
 assert.equal(toolLabel(refusal), '更新目标');
 assert.equal(toolFailureReason(refusal), '验收证据不成立');
 assert.equal(toolFailureReason({...refusal, preview:'[goal_refused:future_gate]\nAdditional detail'}), '目标更新被拒绝');
 assert.equal(toolFailureReason({...refusal, name:'read_file'}), '[goal_refused:verification_refused]');
 // A command's exit code is already its own badge; the first line `exit: 7` adds nothing.
 assert.equal(toolFailureReason({name:'run_command',status:'failed',exit_code:7,preview:'exit: 7\n--- stderr ---\nboom'}),'');
 // A successful or still-running tool has no failure reason.
 assert.equal(toolFailureReason({name:'read_file',status:'success',preview:'ok'}),'');
 assert.equal(toolFailureReason({name:'read_file',status:'running'}),'');
});
test('Agent browser activity is an observed tool report, never a manual browser binding',()=>{ assert.equal(browserActivity({id:'r1',name:'read_file',arguments:'{}'}),null);
 assert.deepEqual(browserActivity({id:'b1',name:'browser_navigate',arguments:'{"url":"https://example.com"}',preview:'Page title: Example',status:'success'}),{id:'b1',label:'浏览网页',target:'https://example.com',preview:'Page title: Example',status:'success'});
 assert.equal(toolTarget({arguments:'bad-json'}),'');
});
import {sourceErrorSummary} from '../src/presentation.mjs';
test('repeated source errors remain failures with counts and distinct details',()=>{
 const result=sourceErrorSummary([{message:'no such column: owner_boot_id'},{message:'no such column: owner_boot_id'},{message:'workspace unavailable'}]);
 assert.equal(result.summary,'3 个任务来源读取失败（2 种错误）');
 assert.deepEqual(result.details,[{message:'no such column: owner_boot_id',count:2},{message:'workspace unavailable',count:1}]);
 assert.deepEqual(sourceErrorSummary([]),{summary:'',details:[]});
});
import {relativeActivity,permissionLabel,recentWorkspaces} from '../src/presentation.mjs';
test('task navigation uses a compact relative timestamp without changing facts',()=>{
 const now=Date.parse('2026-10-02T10:00:00Z');
 assert.equal(relativeActivity('2026-10-02T09:57:00Z',now),'3 分钟前');
 assert.equal(relativeActivity('2026-10-01T10:00:00Z',now),'1 天前');
 assert.equal(relativeActivity('invalid',now),'');
});
test('permission chrome reports actual runtime mode and never guesses an absent mode',()=>{
 assert.equal(permissionLabel('full_access'),'完全访问');
 assert.equal(permissionLabel('assisted'),'替我审批');
 assert.equal(permissionLabel('request_approval'),'请求批准');
 assert.equal(permissionLabel(undefined),'权限由 Runtime 决定');
});
test('recent workspaces are distinct real task locations and searchable by name',()=>{
 const tasks=[{primary_workspace:'/real/a'},{primary_workspace:null},{primary_workspace:'/real/a'},{primary_workspace:'/real/b'}];
 assert.deepEqual(recentWorkspaces(tasks),[{path:'/real/a',name:'a'},{path:'/real/b',name:'b'}]);
 assert.deepEqual(recentWorkspaces(tasks,'b'),[{path:'/real/b',name:'b'}]);
});
import {filterTasks,taskSearchResults} from '../src/presentation.mjs';
test('task filters combine exact runtime status and actual activity time without dropping unknown timestamps for all time',()=>{
 const now=Date.parse('2026-10-02T10:00:00Z');const tasks=[{id:'a',status:'running',last_activity_at:'2026-10-02T08:00:00Z'},{id:'b',status:'running',last_activity_at:'2026-09-30T08:00:00Z'},{id:'c',status:'failed',last_activity_at:'2026-09-01T08:00:00Z'},{id:'d',status:'running',last_activity_at:'invalid'}];
 assert.deepEqual(filterTasks(tasks,{status:'running',time:'today'},now).map(t=>t.id),['a']);
 assert.deepEqual(filterTasks(tasks,{status:'all',time:'7d'},now).map(t=>t.id),['a','b']);
 assert.deepEqual(filterTasks(tasks,{status:'all',time:'all'},now).map(t=>t.id),['a','b','c','d']);
});
test('global search exposes matching real tasks and distinct workspaces only',()=>{
 const tasks=[{id:'a',title:'修复 Desktop',primary_workspace:'/real/CodeLeveler'},{id:'b',title:'聊天',primary_workspace:null}];
 const results=taskSearchResults(tasks,'CodeLeveler');
 assert.deepEqual(results.map(r=>r.type),['task','workspace']);
 assert.equal(results[0].task.id,'a');
 assert.equal(results[1].workspace.path,'/real/CodeLeveler');
 assert.deepEqual(taskSearchResults(tasks,'no match'),[]);
});
import {renameCommand} from '../src/presentation.mjs';
test('inline rename validates user input before sending one current-session command',()=>{
 assert.deepEqual(renameCommand('current-task','  安装服务  '),{type:'rename_session',session_id:'current-task',name:'安装服务'});
 assert.throws(()=>renameCommand(null,'标题'),/选择任务/);
 assert.throws(()=>renameCommand('current-task',' \n '),/输入标题/);
 assert.throws(()=>renameCommand('current-task','字'.repeat(257)),/256/);
});
import {conversationMatches} from '../src/presentation.mjs';
test('conversation search retains message order and finds every occurrence case-insensitively',()=>{
 const messages=[{id:'u1',text:'Agent agent'},{id:'a1',text:'Another AGENT response'}];
 assert.deepEqual(conversationMatches(messages,'agent'),[{id:'u1',start:0,end:5},{id:'u1',start:6,end:11},{id:'a1',start:8,end:13}]);
 assert.deepEqual(conversationMatches(messages,'  '),[]);
 assert.deepEqual(messages.map(m=>m.text),['Agent agent','Another AGENT response']);
});
test('search offsets stay in visible text with unicode case folding and literal punctuation',()=>{
 assert.deepEqual(conversationMatches([{id:'u',text:'İ Agent [x]'}],'agent'),[{id:'u',start:2,end:7}]);
 assert.deepEqual(conversationMatches([{id:'u',text:'[x]'}],'[x]'),[{id:'u',start:0,end:3}]);
});
import {messageKind,messageRoleLabel} from '../src/presentation.mjs';
test('runtime notices carried as user messages keep runtime attribution',()=>{
 const notice={role:'user',kind:'runtime_notice',text:'Runtime restored'};
 assert.equal(messageKind(notice),'notice');
 assert.equal(messageRoleLabel(notice),'运行提示');
 assert.equal(messageKind({role:'user',text:'I wrote this'}),'user');
 assert.equal(messageRoleLabel({role:'assistant'}),'CodeLeveler');
});
import {historyQuestions} from '../src/presentation.mjs';
test('history prompts include user intent but exclude runtime notices on the same transport role',()=>{
 const messages=[{id:'u',role:'user',text:'Analyze project'},{id:'n',role:'user',kind:'runtime_notice',text:'Runtime restored'},{id:'a',role:'assistant',text:'Answer'}];
 assert.deepEqual(historyQuestions(messages).map(message=>message.id),['u']);
});

test('plan statuses use the actual Runtime states and retain unknown semantics',async()=>{
 const {planStepLabel}=await import('../src/presentation.mjs');
 assert.deepEqual(['pending','running','done','failed','skipped','abandoned'].map(planStepLabel),['待执行','进行中','已完成','失败','已跳过','已弃用']);
 assert.equal(planStepLabel('future_state'),'未知状态：future_state');
});
test('Workbench only offers views backed by plan steps, diff evidence or actual read failure',async()=>{
 const {availableWorkbenchViews}=await import('../src/presentation.mjs');
 assert.deepEqual(availableWorkbenchViews({}),['overview']);
 assert.deepEqual(availableWorkbenchViews({plan:{steps:[]}}),['overview']);
 assert.deepEqual(availableWorkbenchViews({plan:{steps:[{status:'pending'}]}}),['overview','plan']);
 assert.deepEqual(availableWorkbenchViews({diff:{files:[]}}),['overview','changes']);
 assert.deepEqual(availableWorkbenchViews({hasWorkspace:false,diff:{files:[]},diffError:'unreadable'}),['overview']);
 assert.deepEqual(availableWorkbenchViews({diffError:'unreadable'}),['overview','changes']);
 assert.deepEqual(availableWorkbenchViews({plan:{steps:[{}]},diff:{files:[]}}),['overview','plan','changes']);
});

test('browser tab keyboard navigation wraps real entries and supports Home End and vertical keys',async()=>{
 const {browserTabIndex}=await import('../src/presentation.mjs');
 assert.equal(browserTabIndex(3,0,'ArrowLeft'),2);assert.equal(browserTabIndex(3,2,'ArrowRight'),0);
 assert.equal(browserTabIndex(3,1,'Home'),0);assert.equal(browserTabIndex(3,0,'End'),2);
 assert.equal(browserTabIndex(3,0,'ArrowDown'),1);assert.equal(browserTabIndex(3,1,'ArrowUp'),0);
 assert.equal(browserTabIndex(0,0,'ArrowRight'),-1);
});
test('browser navigation controls and loading title project actual native tab state',async()=>{
 const {browserChrome}=await import('../src/presentation.mjs');
 assert.deepEqual(browserChrome(null),{title:'新标签',back:false,forward:false,reload:false,external:false,loading:false});
 const loading=browserChrome({url:'https://actual.example/',title:'',loading:true,canGoBack:true,canGoForward:false});
 assert.equal(loading.title,'https://actual.example/');assert.equal(loading.loading,true);assert.equal(loading.back,true);assert.equal(loading.forward,false);assert.equal(loading.reload,true);assert.equal(loading.external,true);
 const blank=browserChrome({url:'about:blank',title:'',loading:false,canGoBack:false,canGoForward:false});assert.equal(blank.title,'新标签');assert.equal(blank.external,false);
});

test('native Browser surface bounds clip fractional edges and reject offscreen or empty rectangles',async()=>{
 const {browserSurfaceBounds}=await import('../src/presentation.mjs');
 assert.deepEqual(browserSurfaceBounds({x:-10,y:-20,width:300,height:200},{width:200,height:100}),{x:0,y:0,width:200,height:100});
 assert.deepEqual(browserSurfaceBounds({x:10.2,y:20.2,width:30.6,height:40.6},{width:200,height:100}),{x:11,y:21,width:29,height:39});
 assert.equal(browserSurfaceBounds({x:0,y:120,width:100,height:50},{width:200,height:100}),null);
 assert.equal(browserSurfaceBounds({x:0,y:0,width:0,height:50},{width:200,height:100}),null);
});

test('overlay tab selection keeps its existing focused tab; actual opening moves focus into the workbench',async()=>{
 const {focusWorkbenchEntry}=await import('../src/presentation.mjs');
 assert.equal(focusWorkbenchEntry({wasOpen:true,focusInside:true,overlay:true}),false);
 assert.equal(focusWorkbenchEntry({wasOpen:false,focusInside:false,overlay:true}),true);
 assert.equal(focusWorkbenchEntry({wasOpen:true,focusInside:false,overlay:true}),true);
 assert.equal(focusWorkbenchEntry({wasOpen:false,focusInside:false,overlay:false}),false);
});
test('rejected address draft survives blur to error details until explicit navigation resolves it',async()=>{
 const {retainBrowserAddressOnBlur}=await import('../src/presentation.mjs');
 assert.equal(retainBrowserAddressOnBlur({dirty:true,rejected:true}),true);
 assert.equal(retainBrowserAddressOnBlur({dirty:false,rejected:true}),false);
 assert.equal(retainBrowserAddressOnBlur({dirty:true,rejected:false}),false);
});

test('sidebar workspace ownership groups exact paths, never basenames, with no duplicated task attribution',async()=>{
 const {workspaceTaskGroups,filterTasks}=await import('../src/presentation.mjs');
 const tasks=[{id:'loose',primary_workspace:null,status:'idle'},{id:'a',primary_workspace:'/alpha/devorder',status:'running'},{id:'b',primary_workspace:'/beta/devorder',status:'idle'},{id:'a2',primary_workspace:'/alpha/devorder',status:'idle'}];
 const grouped=workspaceTaskGroups(tasks);assert.deepEqual(grouped.loose.map(task=>task.id),['loose']);
 assert.deepEqual(grouped.spaces.map(space=>space.path),['/alpha/devorder','/beta/devorder']);
 assert.deepEqual(grouped.spaces[0].tasks.map(task=>task.id),['a','a2']);assert.equal(grouped.spaces[0].name,grouped.spaces[1].name);
 const attributed=[...grouped.loose,...grouped.spaces.flatMap(space=>space.tasks)].map(task=>task.id);
 assert.equal(attributed.length,tasks.length);assert.equal(new Set(attributed).size,tasks.length);
 const filtered=workspaceTaskGroups(filterTasks(tasks,{status:'running',time:'all'}));assert.equal(filtered.loose.length,0);assert.deepEqual(filtered.spaces.flatMap(space=>space.tasks).map(task=>task.id),['a']);
 assert.deepEqual(workspaceTaskGroups([]),{loose:[],spaces:[]});
});

test('attachment failures choose product text from structured codes, never message text',async()=>{
 const {attachmentErrorPresentation}=await import('../src/presentation.mjs');
 const large={message:'附件不能超过 20 MiB',code:'attachment_too_large'};
 const size=attachmentErrorPresentation(large);assert.equal(size.label,'附件不能超过 20 MiB，请选择较小的文件。');assert.equal(size.detail,large.message);
 assert.equal(attachmentErrorPresentation({message:'x',code:'attachment_not_image'}).label,'这里只能添加图片。普通文件请从工作区文件中引用。');
 assert.equal(attachmentErrorPresentation({message:'x',code:'attachment_changed'}).label,'读取期间文件发生变化，请重新选择。');
 assert.equal(attachmentErrorPresentation({message:'x',code:'attachment_not_regular'}).label,'请选择可读取的普通文件。');
 const misleading={message:'附件不能超过 20 MiB',code:'unknown_code'};
 assert.equal(attachmentErrorPresentation(misleading).label,'无法读取或上传附件，请检查文件后重试。');
 const unreadable={message:"Error invoking remote method 'desktop:attachment': Error: EACCES: permission denied, open '/private/user/file.txt'"};
 const failure=attachmentErrorPresentation(unreadable);assert.equal(failure.label,'无法读取或上传附件，请检查文件后重试。');assert.equal(failure.detail,unreadable.message);
 assert.ok(!failure.label.includes('desktop:')&&!failure.label.includes('/private/'));
});

test('closing a resized popup restores only a visible enabled focus target within an active workbench overlay', async()=>{
 const {focusRestoreIndex}=await import('../src/presentation.mjs');
 const targets=[{connected:true,visible:false,enabled:true,inWorkbench:false},{connected:true,visible:true,enabled:true,inWorkbench:false},{connected:true,visible:true,enabled:true,inWorkbench:true}];
 assert.equal(focusRestoreIndex(targets,false),1);
 assert.equal(focusRestoreIndex(targets,true),2);
 assert.equal(focusRestoreIndex([{connected:false,visible:true,enabled:true,inWorkbench:true},{connected:true,visible:true,enabled:false,inWorkbench:true}],true),-1);
});

test('slash command selection dispatches actual actions and preserves unsupported or disabled drafts instead of sending literals',async()=>{
 const {slashIntent,commandCandidates}=await import('../src/presentation.mjs');
 const commands=[{id:'find',label:'搜索对话',enabled:true},{id:'diff',label:'读取变更',enabled:false,reason:'需要工作空间'}];
 assert.deepEqual(slashIntent('/find',commands),{kind:'action',id:'find'});
 assert.deepEqual(slashIntent('/diff',commands),{kind:'blocked',reason:'需要工作空间'});
 assert.equal(slashIntent('/imaginary',commands).kind,'blocked');
 assert.equal(slashIntent('解释 /find 的含义',commands).kind,'message');
 assert.equal(commandCandidates('/f',commands).length,1);
 assert.equal(commandCandidates('normal text',commands).length,0);
});

test('leading slash names with unsupported arguments stay local while filesystem paths and comments remain prose',async()=>{
 const {slashIntent}=await import('../src/presentation.mjs');const commands=[{id:'settings',label:'设置',enabled:true}];
 assert.equal(slashIntent('/unknown arg',commands).kind,'blocked');
 assert.equal(slashIntent('/settings arg',commands).kind,'blocked');
 assert.deepEqual(slashIntent('/goal 修复测试',commands),{kind:'goal',content:'修复测试'});
 assert.equal(slashIntent('/settings   ',commands).kind,'action');
 assert.equal(slashIntent('/Users/a/file',commands).kind,'message');
 assert.equal(slashIntent('// comment',commands).kind,'message');
});

test('a command that takes an argument carries it as data, never as prose',async()=>{
 const {slashIntent}=await import('../src/presentation.mjs');
 const commands=[{id:'btw',label:'侧边提问',enabled:true,takesArgument:true},{id:'restore',label:'恢复',enabled:true}];
 assert.deepEqual(slashIntent('/btw 为什么这里用队列',commands),{kind:'action',id:'btw',argument:'为什么这里用队列'});
 // A command without the declared argument lane still refuses one.
 assert.equal(slashIntent('/restore all',commands).kind,'blocked');
 assert.equal(slashIntent('/btw ',commands).kind,'action');
});

test('/goal with an objective is a typed runtime command, never prose sent to the model',async()=>{
 const {slashIntent}=await import('../src/presentation.mjs');
 const commands=[{id:'goal',label:'目标',enabled:true}];
 assert.deepEqual(slashIntent('/goal 完成运营端全覆盖',commands),{kind:'goal',content:'完成运营端全覆盖'});
 assert.equal(slashIntent('/goal',commands).kind,'blocked');
 assert.deepEqual(slashIntent('/goal status',commands),{kind:'goal',content:'status'});
});

test('a resolved Skill is sent as a message, takes arguments, and a refused one keeps its reason',async()=>{
 const {slashIntent,commandCandidates}=await import('../src/presentation.mjs');
 const commands=[
   {id:'deploy',label:'deploy',enabled:true,kind:'skill'},
   {id:'off',label:'off',enabled:false,kind:'skill',reason:'技能已禁用'},
   {id:'pdf2',label:'pdf2',enabled:true,kind:'skill'},
   {id:'project:tools_v2',label:'tools_v2',enabled:false,kind:'skill',reason:'项目技能已禁用'},
 ];
 assert.equal(slashIntent('/deploy',commands).kind,'skill');
 assert.equal(slashIntent('/deploy staging',commands).kind,'skill');
 assert.equal(slashIntent('/off',commands).kind,'blocked');
 assert.equal(slashIntent('/off',commands).reason,'技能已禁用');
 assert.equal(slashIntent('/unknown',commands).kind,'blocked');
 assert.deepEqual(slashIntent('/pdf2 report.pdf',commands),{kind:'skill',id:'pdf2'});
 assert.deepEqual(slashIntent('/project:tools_v2 report.pdf',commands),{kind:'blocked',reason:'项目技能已禁用'});
 assert.equal(slashIntent('/unknown2 report.pdf',commands).kind,'message');
 assert.equal(commandCandidates('/pdf2',commands).length,1);
 assert.equal(commandCandidates('/project:help',[{id:'project:help',label:'help',enabled:true,kind:'skill'}]).length,1);
});

test('a bare slash lists enabled skills after the quick commands', async () => {
  const { slashMenuCandidates } = await import('../src/presentation.mjs');
  const commands = [
    { id: 'file', enabled: true },
    { id: 'model', enabled: true },
    { id: 'plan', enabled: true },
    { id: 'skills', enabled: true },
    { id: 'new', enabled: true },
    { id: 'settings', enabled: true },
    { id: 'help', enabled: true },
    { id: 'doctor', enabled: true },
    { id: 'thinking', enabled: true },
    { id: 'review', enabled: true },
    { id: 'diff', enabled: true },
    { id: 'find', enabled: true },
    { id: 'context', enabled: true },
    { id: 'usage', enabled: true },
    { id: 'deploy', enabled: true, kind: 'skill' },
    { id: 'off', enabled: false, kind: 'skill', reason: '技能已禁用' },
  ];
  assert.deepEqual(
    slashMenuCandidates('/', commands, { hasSession: false }).map(item => item.id),
    ['file', 'model', 'plan', 'skills', 'new', 'settings', 'help', 'deploy'],
  );
  assert.deepEqual(
    slashMenuCandidates('/', commands, { hasSession: true }).map(item => item.id),
    ['model', 'plan', 'help', 'thinking', 'review', 'diff', 'find', 'context', 'usage', 'deploy'],
  );
  assert.deepEqual(slashMenuCandidates('/dep', commands).map(item => item.id), ['deploy']);
  assert.deepEqual(slashMenuCandidates('/off', commands).map(item => item.id), ['off']);
  const { orderCommandGroups } = await import('../src/presentation.mjs');
  assert.deepEqual(
    orderCommandGroups([
      { id: 'file', group: 'add' },
      { id: 'model', group: 'agent' },
      { id: 'new', group: 'session' },
      { id: 'settings', group: 'system' },
      { id: 'fanui', group: 'skills' },
    ]).map(item => item.id),
    ['file', 'model', 'fanui', 'new', 'settings'],
  );
  assert.deepEqual(slashMenuCandidates('/doct', commands).map(item => item.id), ['doctor']);
});

test('a typed command or skill name is highlighted in the composer and the conversation', async () => {
  const { composerCommandSpan } = await import('../src/presentation.mjs');
  const commands = [
    { id: 'btw', enabled: true, aliases: [] },
    { id: 'file', enabled: true, aliases: ['image'] },
    { id: 'fanui', enabled: true, kind: 'skill', aliases: [] },
    { id: 'off', enabled: false, kind: 'skill', aliases: [] },
  ];
  assert.deepEqual(composerCommandSpan('/btw', commands), { before: '', token: '/btw', after: '', enabled: true });
  assert.deepEqual(composerCommandSpan('/btw 这是什么', commands), { before: '', token: '/btw', after: ' 这是什么', enabled: true });
  assert.equal(composerCommandSpan('/fanui 做一版', commands)?.token, '/fanui');
  assert.equal(composerCommandSpan('/image', commands)?.token, '/image');
  assert.equal(composerCommandSpan('/off', commands)?.enabled, false);
  assert.equal(composerCommandSpan('/nope', commands), null);
  assert.equal(composerCommandSpan('/bt', commands), null);
  assert.equal(composerCommandSpan('普通消息 /btw', commands), null);
  assert.equal(composerCommandSpan('https://example.com/btw', commands), null);
  assert.equal(composerCommandSpan('看路径 /usr/bin', commands), null);
  assert.deepEqual(composerCommandSpan('  /fanui', commands), { before: '  ', token: '/fanui', after: '', enabled: true });
  assert.deepEqual(composerCommandSpan('/btw 11112222', commands), { before: '', token: '/btw', after: ' 11112222', enabled: true });
  assert.equal(composerCommandSpan('/btw\n第二行仍是参数', commands)?.token, '/btw');
  assert.equal(composerCommandSpan('/btw\n第二行仍是参数', commands)?.after, '\n第二行仍是参数');
  assert.equal(
    composerCommandSpan('/remember 记录一下：R6-A 已完成', [{ id: 'remember', enabled: true, aliases: [] }])?.token,
    '/remember',
  );
  const paint = functionSource('paintComposerCommand') ?? '';
  const userMessage = functionSource('userMessageNode') ?? '';
  const html = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
  const tokens = readFileSync(new URL('../src/tokens.css', import.meta.url), 'utf8');
  assert.ok(paint, 'paintComposerCommand is present');
  assert.match(paint, /composerCommandSpan\(input\.value, runtimeApi\.commandCatalog\(\)\)/);
  assert.match(userMessage, /composerCommandSpan\(message\.text, deps\.commandCatalog\(\)\)/);
  assert.ok(moduleDepsFor('createConversationModule')?.includes('commandCatalog'),
    'entry must inject the command catalog into the conversation module');
  assert.match(paint, /const painted = !!span && !runtimeApi\.composingCommand/);
  assert.match(paint, /layer\.scrollTop = input\.scrollTop/);
  assert.match(html, /id="composer-highlight"/);
  assert.match(css, /\.composer-input\.command-painted/);
  assert.match(css, /\.composer-highlight \{[^}]*pointer-events: none/);
  assert.match(tokens, /--command-token: #161617;/);
  assert.match(tokens, /--command-token-bg: #e8e8e6;/);
  assert.match(tokens, /--command-token: #ededee;/);
  assert.match(tokens, /--command-token-bg: #333336;/);
  assert.doesNotMatch(css, /--command-token(?:-bg)?\s*:/, 'component styles consume the token instead of redeclaring it');
  const tokenRule = css.match(/(?:^|\n)\.slash-token \{[^}]*\}/)?.[0] ?? '';
  assert.match(tokenRule, /background: var\(--command-token-bg\)/);
  assert.match(tokenRule, /color: var\(--command-token\)/);
  assert.match(tokens, /--radius-sm: 6px;/);
  assert.match(tokenRule, /border-radius: var\(--radius-sm\)/);
  // Horizontal padding is cancelled by the matching negative margin so the
  // overlay glyphs stay on the textarea caret. Weight stays off this rule.
  assert.match(tokenRule, /padding: 1px 3px/);
  assert.match(tokenRule, /margin: 0 -3px/);
  assert.doesNotMatch(tokenRule, /font-weight|text-decoration|box-shadow|underline|border:/);
  assert.match(css, /\.message\.user \.slash-token \{ font-weight: 600; \}/);
  assert.doesNotMatch(tokenRule, /var\(--accent/);
  const menuToken = css.match(/(?:^|\n)\.command-token \{[^}]*\}/)?.[0] ?? '';
  assert.match(menuToken, /background: var\(--command-token-bg\)/);
  assert.match(menuToken, /color: var\(--command-token\)/);
});

test('right-clicking the composer offers undo through select-all', async () => {
  const { composerEditMenu } = await import('../src/presentation.mjs');
  const { menuAtPoint } = await import('../src/ui.mjs');
  const shape = field => composerEditMenu(field).map(item => item.divider ? '|' : item.command);
  assert.deepEqual(shape({ value: '你好', selectionStart: 0, selectionEnd: 2 }), [
    'undo', 'redo', '|', 'cut', 'copy', 'paste', '|', 'selectAll',
  ]);
  const empty = composerEditMenu({ value: '', selectionStart: 0, selectionEnd: 0 });
  assert.deepEqual(empty.filter(item => !item.divider).map(item => [item.label, item.icon, !!item.disabled]), [
    ['撤销', 'undo', false],
    ['重做', 'redo', false],
    ['剪切', 'scissors', true],
    ['复制', 'copy', true],
    ['粘贴', 'clipboard', false],
    ['全选', 'selectAll', true],
  ]);
  const caret = composerEditMenu({ value: '你好', selectionStart: 1, selectionEnd: 1 });
  assert.equal(caret.find(item => item.command === 'cut').disabled, true);
  assert.equal(caret.find(item => item.command === 'copy').disabled, true);
  assert.equal(caret.find(item => item.command === 'selectAll').disabled, false);
  const icons = readFileSync(new URL('../src/icons.mjs', import.meta.url), 'utf8');
  for (const name of ['undo', 'redo', 'scissors', 'clipboard', 'selectAll']) {
    assert.match(icons, new RegExp(`(?:^|\\n)  ${name}:`));
  }
  const renderer = rendererSource;
  assert.match(renderer, /\$\('message'\)\.addEventListener\('contextmenu'/);
  assert.match(renderer, /composerEditMenu\(input\)/);
  assert.match(renderer, /document\.execCommand\(command\)/);
  const viewport = { width: 800, height: 600 };
  assert.deepEqual(menuAtPoint({ x: 20, y: 30 }, { width: 180, height: 220 }, viewport), { left: 20, top: 30 });
  assert.deepEqual(menuAtPoint({ x: 760, y: 560 }, { width: 180, height: 220 }, viewport), { left: 580, top: 340 });
});

test('the desktop version and home copy match the TUI, and a bare slash does not cover the title', async () => {
  const { productVersionLabel } = await import('../src/presentation.mjs');
  assert.equal(productVersionLabel('1.0.29 (79a57da62d22)'), 'v1.0.29');
  assert.equal(productVersionLabel('v1.0.29'), 'v1.0.29');
  assert.equal(productVersionLabel(''), null);
  const renderer = rendererSource;
  const html = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
  const main = readFileSync(new URL('../src/main.cjs', import.meta.url), 'utf8');
  assert.match(html, /让每个模型发挥最大能力/);
  assert.match(html, /准备就绪，描述你的目标即可开始/);
  assert.doesNotMatch(html, /让模型把任务做完|本地运行时/);
  assert.match(renderer, /productVersionLabel\(info\?\.version\)/);
  assert.doesNotMatch(renderer, /· 桌面|模式切换接口尚未接入/);
  assert.match(renderer, /执行模式在顶栏或输入区切换，只影响之后的回合/);
  assert.match(main, /'--version'/);
  assert.match(css, /body\.home:has\(#command-popover\) \.home-hero/);
});

test('the public Settings shortcut opens once and respects composition and an existing modal without replacing its focus',async()=>{
 const {activateSettingsShortcut}=await import('../src/presentation.mjs');let opens=0;const open=()=>opens++;
 assert.equal(activateSettingsShortcut({composing:false,modalOpen:false,settingsOpen:false},open),true);
 assert.equal(opens,1);
 for(const state of [{composing:true,modalOpen:false,settingsOpen:false},{composing:false,modalOpen:true,settingsOpen:false},{composing:false,modalOpen:false,settingsOpen:true}])assert.equal(activateSettingsShortcut(state,open),false);
 assert.equal(opens,1);
});
import {turnTerminalFromEvent} from '../src/presentation.mjs';
test('durable TaskCancelled renders cancellation while publishing progress remains nonterminal',()=>{
 assert.equal(turnTerminalFromEvent('task_cancelled',[],[]),'cancelled');
 assert.equal(turnTerminalFromEvent('turn_finalizing',[],[]),null);
});

import { thoughtDuration } from '../src/presentation.mjs';
test('thoughtDuration uses the terminal thresholds',()=>{
 assert.equal(thoughtDuration(0),'<0.1s');
 assert.equal(thoughtDuration(99),'<0.1s');
 assert.equal(thoughtDuration(100),'0.1s');
 assert.equal(thoughtDuration(643),'0.6s');
 assert.equal(thoughtDuration(999),'1.0s');
 assert.equal(thoughtDuration(15000),'15s');
});

test('a compaction summary is its own runtime row, never user speech or an answer', async () => {
  const { messageKind, messageRoleLabel, historyQuestions, conversationItems } = await import('../src/presentation.mjs');
  const summary = { id: 'compact-1', role: 'user', kind: 'compaction_summary', text: '上下文已压缩' };
  assert.equal(messageKind(summary), 'summary');
  assert.equal(messageRoleLabel(summary), '上下文摘要');
  assert.deepEqual(historyQuestions([summary]), []);
  const items = conversationItems({ messages: [summary], tools: [], turnTerminals: [] });
  assert.deepEqual(items.map(item => item.kind), ['summary']);
  assert.equal(items[0].text, '上下文已压缩');
});

test('a command row names the command the runtime actually ran', async () => {
  const { toolTarget } = await import('../src/presentation.mjs');
  assert.equal(toolTarget({ name: 'shell_command', arguments: '{"cmd":"git fetch --all --prune"}' }), 'git fetch --all --prune');
});

test('an unrecognized tool keeps the reference wording and never claims to execute', async () => {
  const { toolLabel } = await import('../src/presentation.mjs');
  assert.equal(toolLabel({ name: 'mystery_tool' }), '工具调用');
  assert.equal(toolLabel({ name: 'browser_scroll' }), '浏览器操作');
});

test('an MCP tool card names the server and the remote tool, not only a display string', async () => {
  const { toolLabel } = await import('../src/presentation.mjs');
  assert.equal(toolLabel({ name: 'mcp__github__create_issue' }), 'MCP · github / create_issue');
  assert.equal(toolLabel({ name: 'mcp__a.b_server__read_file' }), 'MCP · a.b_server / read_file');
  assert.equal(toolLabel({ name: 'mcp__broken' }), '工具调用');
});

test('skills, subagents and harness controls keep their real identity', async () => {
  const { toolLabel } = await import('../src/presentation.mjs');
  assert.equal(toolLabel({ name: 'load_skill' }), '使用技能');
  assert.equal(toolLabel({ name: 'spawn_agent' }), '创建子智能体');
  assert.equal(toolLabel({ name: 'update_plan' }), '更新计划');
  assert.equal(toolLabel({ name: 'request_user_input' }), '询问用户');
});

test('a multi-step tool run collapses to one category sentence, not a count', async () => {
  const { executionView, executionStatusLabel, mergeExecutionViews } = await import('../src/presentation.mjs');
  const rows = [
    { id: 'c1', name: 'run_command', status: 'success', modelStep: 1, preview: 'ok', seq: 1 },
    { id: 'c2', name: 'run_command', status: 'success', modelStep: 1, preview: 'ok', seq: 2 },
    { id: 'r1', name: 'read_file', status: 'success', modelStep: 2, preview: 'ok', seq: 3 },
  ];
  const first = executionView({ kind: 'round', round: { modelStep: 1, tools: rows.slice(0, 2), status: 'ok', allOk: true, batches: [] } }, rows, new Set());
  const second = executionView({ kind: 'round', round: { modelStep: 2, tools: rows.slice(2), status: 'ok', allOk: true, batches: [] } }, rows, new Set());
  assert.equal(first.label, '执行了命令');
  const merged = mergeExecutionViews([first, second], rows, new Set());
  assert.equal(merged.id, first.id);
  assert.deepEqual(merged.toolIds, ['c1', 'c2', 'r1']);
  assert.equal(merged.label, '执行了命令并已读取文件');
  assert.equal(executionStatusLabel(merged), '', 'a settled run carries no trailing success sentence');
  assert.equal(executionStatusLabel({ ...merged, failed: 1 }), '1 项失败');
});

test('a stopped automatic goal continuation is a policy stop, never a completion', async () => {
  const { goalContinuationStopLabel } = await import('../src/presentation.mjs');
  const label = goalContinuationStopLabel(2);
  assert.match(label, /自动续跑已停止/);
  assert.match(label, /连续 2 个窗口没有执行工作/);
  assert.match(label, /目标仍未完成/);
  assert.doesNotMatch(label, /已完成|失败|成功/);
  assert.match(goalContinuationStopLabel(undefined), /连续 0 个窗口/);
});

test('only a preview that proves it is partial earns the full-output action', async () => {
  const { outputMayBeTruncated, canViewFullOutput, sanitizeOutputText, toolOutputUnavailableLabel, toolOutputReferenceLabel } = await import('../src/presentation.mjs');
  assert.equal(outputMayBeTruncated({ preview: 'exit 0\nall tests passed' }), false);
  assert.equal(outputMayBeTruncated({ preview: 'long body…' }), true);
  assert.equal(outputMayBeTruncated({ preview: 'prefix…\n[stdout full output: /state/artifacts/a.txt]' }), true);
  assert.equal(outputMayBeTruncated({ preview: '[tool output saved: /state/artifacts/a.txt | sha256:aa | 9 bytes. …]' }), true);
  assert.equal(outputMayBeTruncated({ preview: 'a\n… [1000 bytes (~400 tokens) elided to fit the context] …\nb' }), true);
  assert.equal(canViewFullOutput({ status: 'success' }), true);
  assert.equal(canViewFullOutput({ status: 'failed' }), true);
  assert.equal(canViewFullOutput({ status: 'running' }), false);
  assert.equal(canViewFullOutput({ status: 'cancelled' }), false);
  assert.equal(canViewFullOutput({ status: 'unknown' }), false);
  // Control sequences are stripped; real text and line breaks survive.
  const raw = '\u001b[31mRED\u001b[0m\r\n中文\tTAB\u0000end';
  assert.equal(sanitizeOutputText(raw), 'RED\n中文\tTAB end');
  assert.match(toolOutputUnavailableLabel('not_saved'), /没有保存/);
  assert.match(toolOutputUnavailableLabel('artifact_missing'), /已不存在/);
  assert.match(toolOutputUnavailableLabel('read_failed'), /重试/);
  assert.match(toolOutputReferenceLabel({ label: 'stdout', size_bytes: 2048, available: true }), /stdout · 2\.0 KB/);
  assert.match(toolOutputReferenceLabel({ label: 'stdout', available: false }), /已不可用/);
});

test('the turn delivery view is built only from real tool and terminal facts', async () => {
  const { turnDelivery } = await import('../src/presentation.mjs');
  const state = {
    messages: [
      { id: 'm1', role: 'user', text: 'old', seq: 0 },
      { id: 'm2', role: 'assistant', text: 'ok', seq: 1 },
      { id: 'm3', role: 'user', text: 'new', seq: 10 },
    ],
    tools: [
      { id: 'old', name: 'run_command', status: 'success', exit_code: 0, seq: 2 },
      { id: 'edit', name: 'apply_patch', status: 'success', seq: 11, appliedDiff: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n' },
      { id: 'cmd', name: 'run_command', status: 'failed', exit_code: 1, seq: 12, arguments: '{"command":"cargo test"}' },
      { id: 'read', name: 'read_file', status: 'success', seq: 13 },
    ],
    turnTerminals: [{ status: 'completed_partially_unverified', detail: 'x', requirements: ['req A'], seq: 14 }],
  };
  const delivery = turnDelivery(state);
  assert.equal(delivery.terminal.status, 'completed_partially_unverified');
  assert.equal(delivery.changed.length, 1, 'only this turn\'s confirmed edit counts');
  assert.equal(delivery.changed[0].path, 'a.txt');
  assert.equal(delivery.changed[0].added, 1);
  assert.equal(delivery.changed[0].removed, 1);
  assert.deepEqual(delivery.commands.map(command => [command.id, command.exit_code, command.status]), [['cmd', 1, 'failed']]);
  assert.deepEqual(delivery.requirements, ['req A']);
  assert.equal(delivery.toolCalls, 3);
  // A turn that has not ended carries no invented completion.
  const open = turnDelivery({ messages: [{ id: 'u', role: 'user', text: 'x', seq: 1 }], tools: [], turnTerminals: [] });
  assert.equal(open.terminal, null);
  assert.deepEqual(open.changed, []);
});

test('the product collaboration axis names, encodes and confirms only Runtime values', async () => {
  const { collaborationLabel, validCollaboration, collaborationCommand, collaborationConfirmed } = await import('../src/presentation.mjs');
  assert.deepEqual(['chat', 'plan', 'goal'].map(collaborationLabel), ['对话', '计划', '目标']);
  assert.equal(collaborationLabel(undefined), '对话');
  for (const good of ['chat', 'plan', 'goal']) assert.equal(validCollaboration(good), true);
  for (const bad of ['Chat', 'auto', '', null, undefined, 'orchestrate']) assert.equal(validCollaboration(bad), false);
  assert.deepEqual(collaborationCommand('s1', 'goal'), { type: 'set_product_axes', session_id: 's1', work_profile: 'single', collaboration: 'goal' });
  assert.throws(() => collaborationCommand('', 'goal'));
  assert.throws(() => collaborationCommand('s1', 'auto'));
  // Confirmation is the Runtime snapshot's value, never the requested one.
  assert.equal(collaborationConfirmed({ session: { id: 's1', collaboration: 'plan' } }, 's1', 'plan'), true);
  assert.equal(collaborationConfirmed({ session: { id: 's1', collaboration: 'chat' } }, 's1', 'plan'), false);
  assert.equal(collaborationConfirmed({ session: { id: 's2', collaboration: 'plan' } }, 's1', 'plan'), false);
  // An older runtime omits the field; an interactive session is chat.
  assert.equal(collaborationConfirmed({ session: { id: 's1' } }, 's1', 'chat'), true);
});

test('memory commands keep their real argument vocabulary local until the runtime answers', async () => {
  const { slashIntent } = await import('../src/presentation.mjs');
  const commands = [
    { id: 'memory', enabled: true },
    { id: 'remember', enabled: true, takesArgument: true },
    { id: 'dream', enabled: true, takesArgument: true },
    { id: 'flush', enabled: true },
  ];
  assert.deepEqual(slashIntent('/memory', commands), { kind: 'action', id: 'memory' });
  assert.deepEqual(slashIntent('/remember 使用 pnpm，不要用 npm', commands), { kind: 'action', id: 'remember', argument: '使用 pnpm，不要用 npm' });
  assert.deepEqual(slashIntent('/remember 第一行\n第二行', commands), { kind: 'action', id: 'remember', argument: '第一行\n第二行' });
  assert.equal(slashIntent('/memory extra', commands).kind, 'blocked');
  assert.deepEqual(slashIntent('/dream batch', commands), { kind: 'action', id: 'dream', argument: 'batch' });
  assert.deepEqual(slashIntent('/flush', commands), { kind: 'action', id: 'flush' });
  assert.equal(slashIntent('/flush now', commands).kind, 'blocked');
  assert.equal(slashIntent('/remember', commands).kind, 'action');
  const disabled = [{ id: 'memory', enabled: false, reason: '请先选择或新建会话' }];
  assert.deepEqual(slashIntent('/memory', disabled), { kind: 'blocked', reason: '请先选择或新建会话' });
});

import { readFileSync } from 'node:fs';
import { splitPinnedTasks, togglePinnedIds } from '../src/presentation.mjs';

test('pinned sessions leave their group and keep the saved pin order', () => {
  const tasks = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
  const split = splitPinnedTasks(tasks, ['c', 'missing', 'a', 'a']);
  assert.deepEqual(split.pinned.map(task => task.id), ['c', 'a']);
  assert.deepEqual(split.rest.map(task => task.id), ['b']);
  assert.deepEqual(splitPinnedTasks(tasks, []).pinned, []);
  assert.deepEqual(splitPinnedTasks(tasks, null).rest.map(task => task.id), ['a', 'b', 'c']);
});

test('pinning prepends and unpinning removes every copy', () => {
  assert.deepEqual(togglePinnedIds(['a'], 'b'), ['b', 'a']);
  assert.deepEqual(togglePinnedIds(['b', 'a', 'b'], 'b'), ['a']);
  assert.deepEqual(togglePinnedIds(['a', 'a'], 'b'), ['b', 'a']);
  assert.deepEqual(togglePinnedIds(null, 'b'), ['b']);
});

test('the sidebar renders pinned sessions in a top section instead of their workspace group', () => {
  const source = moduleSource('renderer-sidebar.mjs') ?? '';
  assert.match(source, /splitPinnedTasks\(visible,\s*deps\.settings\.pinnedSessions\)/);
  assert.match(source, /const key = '\(pinned\)'/);
  assert.match(source, /group\.tasks\.filter\(task => !pinnedIds\.has\(task\.id\)\)/);
  assert.match(source, /togglePinnedIds\(deps\.settings\.pinnedSessions,\s*id\)/);
  assert.ok(moduleDepsFor('createSidebarModule')?.includes('settings'),
    'entry must inject settings into the sidebar module');
  assert.doesNotMatch(source, /session-pin-mark/);
});

test('the side question renders its answer as markdown and the home slash menu loads skills', () => {
  const renderer = rendererSource;
  const renderBtw = functionSource('renderBtw') ?? '';
  const slashCandidates = functionSource('slashCandidates') ?? '';
  const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
  const main = readFileSync(new URL('../src/main.cjs', import.meta.url), 'utf8');
  const preload = readFileSync(new URL('../src/preload.cjs', import.meta.url), 'utf8');
  assert.ok(renderBtw && slashCandidates, 'renderBtw and slashCandidates are present');
  assert.match(renderBtw, /renderMarkdown\(body, text\)/);
  assert.match(renderBtw, /el\('p', 'btw-status'/);
  assert.match(css, /\.btw-answer \.markdown strong/);
  assert.match(css, /\.btw-answer \.markdown code/);
  assert.match(slashCandidates, /return slashMenuCandidates\(query, commandCatalog\(\), \{ hasSession: !!deps\.current \}\);/);
  assert.ok(moduleDepsFor('createComposerModule')?.includes('current'),
    'entry must inject the current session into the composer module');
  assert.match(renderer, /deps\.api\.skillCatalog\(/);
  assert.ok(moduleDepsFor('createSkillsModule')?.includes('api'),
    'entry must inject the desktop bridge into the skills module');
  assert.match(functionSource('openCommandMenu') ?? '', /orderCommandGroups\(candidates\)/);
  assert.match(preload, /skillCatalog:selection=>invoke\('desktop:skills',selection\)/);
  assert.match(main, /desktop:skills/);
  assert.match(main, /'skills','list','--json'/);
});

test('a cleared background job leaves the header count', async () => {
  const { backgroundJobBadge } = await import('../src/presentation.mjs');
  const settled = [{ task_id: 'a' }, { task_id: 'b' }];
  assert.deepEqual(backgroundJobBadge([], settled, new Set()), { label: '2 个后台任务', state: 'done' });
  assert.equal(backgroundJobBadge([], settled, new Set(['a', 'b'])), null);
  assert.deepEqual(backgroundJobBadge([{ task_id: 'live' }], settled, new Set(['a', 'b'])), { label: '1 个后台任务运行中', state: 'running' });
  assert.deepEqual(backgroundJobBadge([], settled, new Set(['a'])), { label: '1 个后台任务', state: 'done' });
});

test('a centered popover uses the declared anchor edges', async () => {
  const {popoverPlacement} = await import('../src/ui.mjs');
  assert.equal(popoverPlacement({anchor:{left:400,right:500,top:10,bottom:40},panel:{width:200,height:100},viewport:{width:1000,height:800},align:'center'}).left,350);
});

test('an end-aligned popover stays in the conversation pane and on its trigger', async () => {
  const { popoverPlacement } = await import('../src/ui.mjs');
  // The jobs chip sits just right of the sidebar. A 500px panel end-aligned to
  // the window edge would cover the sidebar; it has to shrink and keep its
  // right edge on the chip.
  const besideSidebar = popoverPlacement({
    anchor: { left: 430, right: 520, top: 36, bottom: 64, width: 90 },
    panel: { width: 500, height: 88 },
    viewport: { width: 1280, height: 820 },
    align: 'end',
    minLeft: 256,
  });
  assert.equal(besideSidebar.left, 256);
  assert.equal(besideSidebar.left + besideSidebar.width, 520);
  assert.ok(besideSidebar.width < 500);
  // Room to the left of the chip: keep the preferred width and the right edge.
  const roomy = popoverPlacement({
    anchor: { left: 900, right: 1000, top: 36, bottom: 64, width: 100 },
    panel: { width: 500, height: 120 },
    viewport: { width: 1280, height: 820 },
    align: 'end',
    minLeft: 248,
  });
  assert.equal(roomy.width, 500);
  assert.equal(roomy.left + roomy.width, 1000);
  assert.ok(roomy.left >= 248);
});

test('the execution-mode control advertises a menu only when it can open one', () => {
  const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
  const controls = functionSource('controls') ?? '';
  assert.ok(controls, 'controls is present');
  assert.match(css, /\.header-mode-slot\s*\{[^}]*-webkit-app-region:\s*no-drag/);
  assert.match(css, /#mode-picker:disabled \.trigger-chevron\s*\{[^}]*display:\s*none/);
  assert.match(controls, /if \(frozen\) modePicker\.removeAttribute\('aria-haspopup'\)/);
  assert.match(controls, /else modePicker\.setAttribute\('aria-haspopup', 'menu'\)/);
});

test('conversation markdown copies the on-screen dialogue and leaves tool evidence out', async () => {
  const { conversationMarkdown } = await import('../src/presentation.mjs');
  const markdown = conversationMarkdown(
    { id: 'sess-1', repository: '/work/app' },
    [
      { role: 'user', text: '修一下对齐' },
      { role: 'assistant', text: '已经对齐。' },
      { role: 'user', kind: 'runtime_notice', text: '目标回顾' },
      { role: 'assistant', text: '   ' },
      { role: 'user', text: '再看一眼' },
      { role: 'assistant', text: '看过了。' },
    ],
  );
  assert.equal(markdown, [
    '# CodeLeveler 对话导出',
    '',
    '- 会话: sess-1',
    '- 项目: /work/app',
    '',
    '## 你',
    '',
    '修一下对齐',
    '',
    '## 助手',
    '',
    '已经对齐。',
    '',
    '---',
    '',
    '## 你',
    '',
    '再看一眼',
    '',
    '## 助手',
    '',
    '看过了。',
    '',
  ].join('\n'));
  assert.equal(markdown.includes('## 工具'), false);
  assert.equal(markdown.includes('目标回顾'), false);
});

test('conversation markdown keeps a compaction summary and refuses an empty transcript', async () => {
  const { conversationMarkdown } = await import('../src/presentation.mjs');
  const summary = conversationMarkdown({ id: 's' }, [
    { role: 'user', kind: 'compaction_summary', text: '对话摘要（已压缩历史）：之前在改预算' },
    { role: 'assistant', text: '继续。' },
  ]);
  assert.match(summary, /## 上下文摘要\n\n之前在改预算/);
  assert.doesNotMatch(summary, /## 你/);
  assert.equal(conversationMarkdown({ id: 's' }, [
    { role: 'user', kind: 'runtime_notice', text: '技能已交付' },
    { role: 'assistant', text: '' },
  ]), null);
  assert.equal(conversationMarkdown(null, []), null);
});

import { planConfirmationText, planApprovalKey } from '../src/presentation.mjs';
test('the plan confirmation body matches the declared steps and changes identity with the plan', () => {
  const plan = { steps: [
    { index: 0, description: 'read the repo', status: 'pending' },
    { index: 1, description: 'run tests', status: 'pending' },
  ] };
  assert.equal(planConfirmationText(plan), '0. read the repo\n1. run tests');
  assert.equal(planConfirmationText({ steps: [] }), '');
  assert.notEqual(
    planApprovalKey(plan),
    planApprovalKey({ steps: [{ index: 0, description: 'different', status: 'pending' }] }),
  );
});

test('sidebar keeps explicitly added projects before their first session without duplicating runtime paths', async () => {
  const { workspaceTaskGroups } = await import('../src/presentation.mjs');
  const tasks = [{ id: 'chat' }, { id: 'a', primary_workspace: '/one/app' }];
  const { loose, spaces } = workspaceTaskGroups(tasks, ['/two/app', '/one/app']);
  assert.deepEqual(loose, [tasks[0]]);
  assert.deepEqual(spaces, [
    { path: '/one/app', name: 'app', tasks: [tasks[1]] },
    { path: '/two/app', name: 'app', tasks: [] },
  ]);
});
