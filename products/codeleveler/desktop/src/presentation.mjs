/**
 * Interaction requests can precede task metadata. All live surfaces show
 * waiting until the last request is settled, including on snapshot restore.
 * @param {{status?:string,approvals?:unknown[],clarifications?:unknown[],definitionTrust?:unknown[]}} state
 */
export function taskDisplayStatus(state) {
  if (state.approvals?.length || state.clarifications?.length || state.definitionTrust?.length) return 'waiting_user';
  return state.status ?? 'unknown';
}

// Chrome labels project protocol facts without exposing workspace paths.
/** @param {{model?:string,provider?:string}|null|undefined} model @returns {string} */
export function modelLabel(model){return typeof model?.model==='string'?model.model:'';}
/** `0.1s`-style duration, the same shape the terminal paints. @param {number} elapsedMs */
export function thoughtDuration(elapsedMs){if(elapsedMs<100)return '<0.1s';const seconds=elapsedMs/1000;return seconds<10?`${seconds.toFixed(1)}s`:`${Math.round(seconds)}s`;}
/** @param {string|null|undefined} path @returns {string} */
export function workspaceLabel(path){return path?path.split(/[\\/]/).filter(Boolean).at(-1)||path:'No Workspace';}
import * as shared from '../../packages/conversation-presentation/conversation.mjs';

import { maskArgument, safeToolText } from './tool-text.mjs';
import {
  activityClass,
  activityLabel,
  compactToolText as compactTarget,
  isClarificationTool,
  isStandaloneTool,
  toolActivity,
  toolLabel,
  toolPresentationKind,
} from './tool-presentation.mjs';
export { activityClass, activityLabel, approvalPresentation, isStandaloneTool, toolActivity, toolLabel, toolPresentation, toolPresentationKind } from './tool-presentation.mjs';
export { safeToolArguments, safeToolPatch, safeToolText, sanitizeOutputText } from './tool-text.mjs';

/** @typedef {{id?:string,name?:string,arguments?:string|Record<string,unknown>,preview?:string,status?:string,exit_code?:number|null}} ToolProjection */
/** @type {Record<string,Record<string,string>>} */
const actionLabels = {
  computer_observe: {availability:'检查电脑操作权限', apps:'查看应用', windows:'查看应用窗口', tree:'查看窗口控件', screenshot:'获取屏幕截图'},
  computer_act: {open_app:'打开应用', set_window_frame:'调整窗口', invoke_menu:'选择菜单项', activate_app:'切换应用',
    focus_window:'聚焦窗口', click:'点击', type:'输入文本', key:'按下', scroll:'滚动页面', drag:'拖动',
    set_value:'设置控件值', perform_action:'操作控件'},
  computer_record: {start:'开始录屏', status:'查看录屏状态', stop:'结束录屏', cancel:'取消录屏'},
  browser_tab: {navigate:'打开网页', snapshot:'查看页面', screenshot:'获取页面截图', reload:'刷新页面', list_tabs:'查看标签页',
    new_tab:'新建标签页', select_tab:'切换标签页', close_tab:'关闭标签页'},
  browser_act: {click:'点击网页控件', fill:'填写表单', type:'输入文本', press:'按键', select:'选择选项', scroll:'滚动页面'},
  browser_inspect: {console:'查看控制台', page_errors:'查看页面错误', network:'查看网络请求'},
  native_action: {'mail.draft.create':'创建邮件草稿', 'mail.send.open_ui':'打开邮件发送界面', 'mail.send.submit':'提交邮件', 'mail.sent.check':'检查已发送邮件'},
  schedule_inspect: {list:'查看定时任务', show:'查看定时任务详情', runs:'查看运行记录', status:'查看调度状态', doctor:'诊断定时任务'},
  schedule_manage: {create:'创建定时任务', update:'更新定时任务', pause:'暂停定时任务', resume:'恢复定时任务',
    run_now:'立即运行定时任务', cancel:'取消定时任务', remove:'删除定时任务'},
  session_schedule: {create:'创建会话定时任务', list:'查看会话定时任务', pause:'暂停会话定时任务', resume:'恢复会话定时任务', cancel:'取消会话定时任务'},
  task_manage: {create:'创建任务', update:'更新任务', start:'启动任务', set_state:'更新任务状态', complete:'完成任务', cancel:'取消任务', reopen:'重新打开任务'},
  worker_inspect: {list:'查看子任务', get:'查看子任务详情', result:'查看子任务结果', wait:'等待子任务'},
  worker_control: {continue:'继续子任务', cancel:'取消子任务', dismiss:'结束子任务'},
};

/** @param {ToolProjection} tool @returns {Record<string,unknown>|null} */
function toolArgumentObject(tool) {
  try {
    const args = typeof tool.arguments === 'string' ? JSON.parse(tool.arguments) : tool.arguments;
    return args && typeof args === 'object' && !Array.isArray(args) ? args : null;
  } catch { return null; }
}

/** @param {Record<string, unknown>} args */
function commandText(args) {
  if (typeof args.command === 'string') return args.command;
  if (typeof args.cmd === 'string') return args.cmd;
  if (typeof args.program !== 'string') return '';
  return [args.program, ...(Array.isArray(args.args) ? args.args.filter(value => typeof value === 'string').map(maskArgument) : [])].join(' ');
}

/** @param {ToolProjection} tool @returns {string} */
export function toolTarget(tool) {
  const args = toolArgumentObject(tool);
  if (!args) return '';
  if (shared.isCommandTool(tool.name ?? '')) return safeToolText(commandText(args));
  for (const key of ['path','pattern','query','url']) {
    if (typeof args[key] === 'string') return safeToolText(args[key]);
  }
  return safeToolText(commandText(args));
}

/** @param {unknown} value */
function webHost(value) {
  if (typeof value !== 'string') return '';
  try {
    const url = new URL(value);
    return ['https:', 'http:'].includes(url.protocol) ? compactTarget(url.hostname) : '';
  } catch { return ''; }
}

/** @param {Record<string,unknown>} args */
function shortcutLabel(args) {
  if (typeof args.key !== 'string' || !/^(?:[a-z0-9]|F\d{1,2}|Enter|Escape|Tab|Space|Return|Backspace|Delete|Arrow(?:Up|Down|Left|Right))$/i.test(args.key)) return '';
  const modifiers = new Map([['command','⌘'],['control','⌃'],['shift','⇧'],['alt','⌥']]);
  const keys = Array.isArray(args.modifiers) ? args.modifiers : [];
  if (keys.length > 4 || keys.some(key => !modifiers.has(key))) return '';
  return [...keys.map(key => modifiers.get(key)), args.key.length === 1 ? args.key.toUpperCase() : args.key].join(' + ');
}

/** @param {ToolProjection} tool @param {Record<string,unknown>} args */
function actionSummary(tool, args) {
  const name = typeof tool.name === 'string' ? tool.name : '';
  const kind = toolPresentationKind(name);
  const path = compactTarget(args.path);
  if (kind === 'command') return [args.background === true ? '后台执行' : '执行', compactTarget(commandText(args))];
  if (kind === 'read') return path ? ['读取', path] : ['读取文件',''];
  if (kind === 'edit' && path) {
    if (name === 'delete_file') return ['删除',path];
    if (name === 'write' || name === 'write_file') return ['写入',path];
    if (name !== 'move_file') return ['编辑',path];
  }
  if (name === 'move_file' && compactTarget(args.from) && compactTarget(args.to)) return ['移动',compactTarget(args.from) + ' → ' + compactTarget(args.to)];
  if (name === 'capability') {
    const id = typeof args.id === 'string' && /^[a-z][a-z0-9_]{0,63}$/.test(args.id) ? args.id : '';
    if (args.action === 'list') return ['查看可用能力',''];
    if (args.action === 'status') return [id ? '查看 ' + id + ' 能力' : '查看能力状态',''];
    if (args.action === 'enable') return [id ? '启用 ' + id + ' 能力' : '启用能力',''];
  }
  if (name === 'computer_act') {
    if (args.action === 'open_app' && args.app_id === 'com.apple.Terminal') return ['打开终端',''];
    if (args.action === 'open_app' && args.app_id === 'com.apple.Safari') return ['打开 Safari',''];
    if (args.action === 'key') {
      const shortcut = shortcutLabel(args);
      return shortcut ? ['按下',shortcut] : ['按键',''];
    }
  }
  if ((name === 'browser_tab' && args.action === 'navigate') || name === 'browser_navigate') {
    const host = webHost(args.url);
    return host ? ['打开',host] : ['打开网页',''];
  }
  if (name === 'web_fetch') return ['获取网页',webHost(args.url)];
  if (name === 'web_search') return ['搜索网页',''];
  if (name === 'spawn_agent') return ['创建子任务',''];
  if (name === 'load_skill') return ['加载技能',compactTarget(args.name)];
  if (name === 'view_image' || name === 'diagnostics') return [toolLabel(tool),path];
  const action = name === 'browser_inspect' ? args.what : args.action;
  const labels = Object.hasOwn(actionLabels,name) ? actionLabels[name] : null;
  if (labels && typeof action === 'string' && Object.hasOwn(labels,action)) return [labels[action],''];
  // Unknown tools use the same bounded Chinese fallback as toolLabel and the
  // approval card instead of exposing their raw internal identifier.
  return [toolLabel(tool),''];
}

/** Failure is established by the event first. Only decode canonical,
 * tool-specific envelopes emitted by CuaError, recoverable.rs or Goal.
 * @param {ToolProjection} tool @param {Record<string,unknown>} args */
function explainFailure(tool, args) {
  if (contractToolStatus(tool.status ?? '') !== 'failed') return ['', ''];
  const first = typeof tool.preview === 'string' ? tool.preview.split('\n', 1)[0].trimEnd() : '';
  const name = tool.name ?? '';
  if (['computer_act','computer_observe','computer_verify'].includes(name)) {
    if (first.startsWith('permission denied: accessibility (') && first.endsWith(')')) {
      return ['缺少辅助功能权限','请在 macOS「系统设置 → 隐私与安全性 → 辅助功能」中检查相关应用的授权。'];
    }
    if (first.startsWith('permission denied: screen_recording (') && first.endsWith(')')) {
      return ['缺少屏幕录制权限','请在 macOS「系统设置 → 隐私与安全性 → 屏幕录制」中检查相关应用的授权。'];
    }
    return ['电脑操作失败',''];
  }
  if (name === 'update_goal' && /^\[goal_refused:[^\]\r\n]+\]/.test(first)) return [toolFailureReason(tool),''];
  if (['read','read_file','edit','write'].includes(name) && typeof args.path === 'string' &&
      first === 'file not found: `'+args.path+'`.') return ['文件不存在','请检查文件路径。'];
  const kind = toolPresentationKind(name);
  if (kind === 'command') return [Number.isInteger(tool.exit_code) && tool.exit_code !== 0 ? '' : '命令执行失败',''];
  if (kind === 'read') return ['读取失败',''];
  if (kind === 'edit') return ['文件操作失败',''];
  if (kind === 'mcp') return ['服务调用失败',''];
  if (name === 'capability') return ['能力操作失败',''];
  return ['失败',''];
}

// applyToolEvent replaces the touched row and retains unrelated rows by
// identity. Only memoize the bounded display strings, never the input JSON.
/** @type {WeakMap<ToolProjection,Readonly<{label:string,target:string,reason:string,advice:string}>>} */
const summaries = new WeakMap();

/** @param {ToolProjection} tool */
export function toolSummary(tool) {
  const prior = summaries.get(tool);
  if (prior) return prior;
  const args = toolArgumentObject(tool) ?? {};
  const [label,target] = actionSummary(tool, args);
  const [reason,advice] = explainFailure(tool, args);
  const summary = Object.freeze({label,target,reason,advice});
  summaries.set(tool,summary);
  return summary;
}

/** Legacy diagnostic reason, including the Goal gate mapping. Never render
 * unstructured preview text in a collapsed row.
 * @param {ToolProjection} tool @returns {string} */
export function toolFailureReason(tool){
  if(contractToolStatus(tool?.status??'')!=='failed') return '';
  if(['command','run_command','shell_command','bash','shell'].includes(tool?.name??'')) return '';
  const preview=typeof tool.preview==='string'?tool.preview:'';
  // The runtime prefixes rejected goal updates with the gate that refused them.
  const refusal = tool.name === 'update_goal' && /^\[goal_refused:([^\]\r\n]+)\]/.exec(preview);
  if (refusal) {
    switch (refusal[1]) {
      case 'outstanding_children': return '子任务仍在运行';
      case 'user_pause_boundary': return '目标已暂停，等待授权继续';
      case 'invalid_status': return '目标状态无效';
      case 'invalid_verification':
      case 'invalid_requirements': return '提交的验收说明无法解析';
      case 'verification_refused': return '验收证据不成立';
      case 'requirements_refused': return '用户要求的条件尚未全部满足';
      default: return '目标更新被拒绝';
    }
  }
  const line=safeToolText(preview).split(/\r?\n/).map(value=>value.trim()).find(Boolean);
  if(!line) return '';
  const chars=Array.from(line.replace(/\s+/g,' '));
  return chars.length>120?`${chars.slice(0,120).join('')}…`:chars.join('');
}
/** The original question text carried by a clarification tool's arguments.
 * @param {unknown} args @returns {string} */
function clarificationQuestionText(args) {
  if (!args || typeof args !== 'object') return '';
  /** @type {string[]} */
  const lines = [];
  /** @param {unknown} value */
  const add = value => {
    const text = typeof value === 'string' ? value.trim() : '';
    if (text && !lines.includes(text)) lines.push(text);
  };
  add(/** @type {Record<string, unknown>} */ (args).question);
  const questions = Array.isArray(/** @type {Record<string, unknown>} */ (args).questions)
    ? /** @type {unknown[]} */ (/** @type {Record<string, unknown>} */ (args).questions)
    : [];
  for (const item of questions) {
    if (typeof item === 'string') add(item);
    else {
      const entry = /** @type {{question?: unknown, header?: unknown}} */ (item);
      add(entry?.question);
      if (!entry?.question) add(entry?.header);
    }
  }
  return lines.join('\n');
}

const CLARIFICATION_NOT_ANSWERS = new Set([
  'The user saw this question and chose to skip it; proceed using your best judgment.',
  'No user is available to answer in this unattended run — this is NOT a user reply. Continue only if the task can be completed without this information; otherwise finish what is safely possible and state explicitly what is missing instead of guessing.',
  'The user did not respond in time — this is NOT a user reply. Continue only if the task can proceed without the answer; otherwise finish what is safely possible and state explicitly what is missing instead of guessing.',
]);
const CLARIFICATION_ATTACHMENT_ONLY = /^The user answered with \d+ image attachments?; the attached pictures? (?:is|are) their answer\.$/;

/** An answered clarification rendered in the transcript as the person's own
 * reply, keyed by the runtime tool call id. Skips, attachment-only answers,
 * cancellations, failures and tool rows with archived images keep the tool row
 * so their real semantics stay visible. @param {any} tool */
export function clarificationAnswerEntry(tool) {
  if (!isClarificationTool(tool?.name)) return null;
  if (contractToolStatus(tool?.status ?? '') !== 'ok') return null;
  if (Array.isArray(tool.images) && tool.images.length > 0) return null;
  if (tool.imagesError) return null;
  const answer = typeof tool.preview === 'string' ? tool.preview.trim() : '';
  if (!answer) return null;
  const normalized = answer.replace(/\s+/g, ' ');
  if (CLARIFICATION_NOT_ANSWERS.has(normalized) || CLARIFICATION_ATTACHMENT_ONLY.test(normalized)) return null;
  const args = toolArgumentObject(tool);
  const question = clarificationQuestionText(args);
  if (!question) return null;
  let display = answer;
  const questions = Array.isArray(args?.questions) ? args.questions : [];
  if (questions.length === 1 && questions[0] && typeof questions[0] === 'object') {
    const item = questions[0];
    const prefix = item.header || item.question;
    if (typeof prefix === 'string' && prefix && display.startsWith(`${prefix}: `)) {
      display = display.slice(prefix.length + 2);
    }
  }
  return { toolId: tool.id, question, answer: display };
}

/** @param {ToolProjection} tool */
export function browserActivity(tool){return typeof tool.name==='string' && tool.name.startsWith('browser_')?{id:tool.id,label:toolLabel(tool),target:toolTarget(tool),preview:safeToolText(tool.preview),status:tool.status??'unknown'}:null;}
/** @param {{message:string}[]} errors */
export function sourceErrorSummary(errors){
 const counts=new Map();for(const error of errors)counts.set(error.message,(counts.get(error.message)??0)+1);
 return {summary:errors.length?`${errors.length} 个任务来源读取失败（${counts.size} 种错误）`:'',details:[...counts].map(([message,count])=>({message,count}))};
}
/** @param {string|undefined} time @param {number} [now] @returns {string} */
export function relativeActivity(time,now=Date.now()){
 const value=Date.parse(time??'');if(!Number.isFinite(value))return '';const minutes=Math.max(0,Math.floor((now-value)/60000));if(minutes<1)return '刚刚';if(minutes<60)return `${minutes} 分钟前`;const hours=Math.floor(minutes/60);if(hours<24)return `${hours} 小时前`;return `${Math.floor(hours/24)} 天前`;
}
/** Pinned chats leave their group. Order follows the saved ids; unknown and duplicate ids are skipped.
 *  @param {NavigationTask[]} tasks @param {string[]|undefined} pinnedIds
 *  @returns {{pinned:NavigationTask[],rest:NavigationTask[]}} */
export function splitPinnedTasks(tasks,pinnedIds){
 const byId=new Map();
 for(const task of tasks) if(task&&typeof task.id==='string'&&!byId.has(task.id)) byId.set(task.id,task);
 const pinned=[];const seen=new Set();
 for(const id of Array.isArray(pinnedIds)?pinnedIds:[]){
  if(typeof id!=='string'||seen.has(id)) continue;
  const task=byId.get(id);if(!task) continue;
  seen.add(id);pinned.push(task);
 }
 return {pinned,rest:tasks.filter(task=>!task||typeof task.id!=='string'||!seen.has(task.id))};
}
/** A new pin goes to the front of 置顶. Unpinning drops every copy of that id.
 *  @param {string[]|undefined} pinnedIds @param {string} id @returns {string[]} */
export function togglePinnedIds(pinnedIds,id){
 const current=[];const seen=new Set();
 for(const item of Array.isArray(pinnedIds)?pinnedIds:[]){
  if(typeof item!=='string'||seen.has(item)) continue;
  seen.add(item);current.push(item);
 }
 return seen.has(id)?current.filter(item=>item!==id):[id,...current];
}
/** @param {string|undefined} mode @returns {string} */
export function permissionLabel(mode){const labels=/** @type {Record<string,string>} */ ({full_access:'完全访问',assisted:'替我审批',request_approval:'请求批准'});return labels[mode??'']??'权限由 Runtime 决定';}
// ── Product collaboration axis ───────────────────────────────────────────
// `chat | plan | goal` is a durable session fact owned by the Runtime. These
// helpers only name it and build the one typed command that changes it.
const COLLABORATION_LABELS=/** @type {Record<string,string>} */ ({chat:'对话',plan:'计划',goal:'目标'});
/** @param {string|null|undefined} mode @returns {string} */
export function collaborationLabel(mode){return COLLABORATION_LABELS[mode??'']??'对话';}
/** @param {string} mode */
export function validCollaboration(mode){return Object.hasOwn(COLLABORATION_LABELS,mode);}
/** The one command that asks the Runtime to change the session's axis. The
 *  deprecated `work_profile` field is required by the wire type and carries no
 *  product meaning. @param {string} sessionId @param {string} mode */
export function collaborationCommand(sessionId,mode){if(!sessionId||!validCollaboration(mode))throw new Error('无效的执行模式');return {type:'set_product_axes',session_id:sessionId,work_profile:'single',collaboration:mode};}
/** The exact declared plan body the runtime compares a confirmation against.
 * @param {{steps?:{index?:number,description?:string}[]}|null|undefined} plan @returns {string} */
export function planConfirmationText(plan){
  if(!plan?.steps?.length)return '';
  return plan.steps.map((step,index)=>`${step.index ?? index}. ${step.description ?? ''}`).join('\n').trimEnd();
}
/** Stable identity for one declared proposal; a new declaration re-opens the decision.
 * @param {{steps?:{index?:number,description?:string,status?:string}[]}|null|undefined} plan @returns {string} */
export function planApprovalKey(plan){
  return (plan?.steps ?? []).map((step,index)=>`${step.index ?? index}:${step.description ?? ''}:${step.status ?? ''}`).join('|');
}
/** Whether the Runtime's own snapshot confirmed the requested axis. The
 *  renderer must never treat the local choice as success.
 *  @param {{session?:{id?:string,collaboration?:string|undefined}}|null} state
 *  @param {string} sessionId @param {string} mode */
export function collaborationConfirmed(state,sessionId,mode){return state?.session?.id===sessionId&&(state.session.collaboration??'chat')===mode;}
/** The runtime stopped opening empty Goal windows. This is not completion,
 *  failure or budget exhaustion: the goal still owes its work. The count is
 *  the runtime's own structured fact. @param {number} windows */
export function goalContinuationStopLabel(windows){const n=Number.isFinite(windows)&&windows>0?windows:0;return `自动续跑已停止 · 连续 ${n} 个窗口没有执行工作 · 目标仍未完成，可发送消息继续`;}

/** @param {{primary_workspace?:string|null}[]} tasks @param {string} [query] */
export function recentWorkspaces(tasks,query=''){
 const paths=[...new Set(tasks.map(task=>task.primary_workspace).filter(/** @returns {path is string} */ path=>typeof path==='string'&&!!path))];return paths.map(path=>({path,name:workspaceLabel(path)})).filter(workspace=>workspace.name.toLowerCase().includes(query.trim().toLowerCase()));
}
/** @typedef {{id?:string,title?:string,primary_workspace?:string|null,status?:string,last_activity_at?:string,updated_at?:string}} NavigationTask */
/** @template {NavigationTask} T @param {T[]} tasks @param {{status:string,time:string}} filters @param {number} [now] @returns {T[]} */
export function filterTasks(tasks,filters,now=Date.now()){
 const today=new Date(now);today.setHours(0,0,0,0);const since=filters.time==='today'?today.getTime():filters.time==='7d'?now-7*86400000:now-30*86400000;
 return tasks.filter(task=>filters.status==='all'||task.status===filters.status).filter(task=>{if(filters.time==='all')return true;const time=Date.parse(task.last_activity_at??task.updated_at??'');return Number.isFinite(time)&&time>=since&&time<=now;});
}
/** @template {NavigationTask} T @param {T[]} tasks @param {string} query */
export function taskSearchResults(tasks,query){
 const q=query.trim().toLowerCase();const taskMatches=tasks.filter(task=>`${task.title??''} ${task.primary_workspace??''}`.toLowerCase().includes(q)).slice(0,40).map(task=>({type:'task',task}));
 const spaces=recentWorkspaces(tasks,q).slice(0,20).map(workspace=>({type:'workspace',workspace}));return [...taskMatches,...spaces];
}
/** @param {string|null|undefined} sessionId @param {string} name */
export function renameCommand(sessionId,name){if(!sessionId)throw new Error('请先选择任务');name=name.trim();if(!name)throw new Error('请输入标题');if(name.length>256)throw new Error('标题最多 256 个字符');return {type:'rename_session',session_id:sessionId,name};}
/** @param {{id:string,text:string}[]} messages @param {string} query */
export function conversationMatches(messages,query){
 const needle=query.trim();if(!needle)return [];
 const pattern=Array.from(needle).map(char=>'\\^$.*+?()[]{}|'.includes(char)?'\\'+char:char).join('');
 const matcher=new RegExp(pattern,'giu'),matches=[];
 for(const message of messages)for(const match of message.text.matchAll(matcher))matches.push({id:message.id,start:match.index,end:match.index+match[0].length});
 return matches;
}
/** Stamped by the runtime on the user-role message that replaces compacted history. */
export const COMPACTION_SUMMARY_PREFIX = '对话摘要（已压缩历史）';
export const COMPACTION_BREADCRUMB_PREFIX = '[Earlier context was compacted';
/** @param {string} text */
export function isCompactionSummaryText(text){if(typeof text!=='string')return false;const value=text.trimStart();return value.startsWith(COMPACTION_SUMMARY_PREFIX)||value.startsWith(COMPACTION_BREADCRUMB_PREFIX);}
/** @param {string} text */
export function compactionBody(text){if(!isCompactionSummaryText(text))return text;const value=text.trimStart();if(value.startsWith(COMPACTION_BREADCRUMB_PREFIX)){const at=value.indexOf(COMPACTION_SUMMARY_PREFIX);return at>=0?value.slice(at+COMPACTION_SUMMARY_PREFIX.length).replace(/^：\s*/,'').trimStart():value;}return value.slice(COMPACTION_SUMMARY_PREFIX.length).replace(/^：\s*/,'').trimStart();}

/** @param {{role:string,kind?:string,text?:string}} message */
export function messageKind(message){if(message.kind==='runtime_notice')return 'notice';if(message.kind==='compaction_summary'||(message.role==='user'&&isCompactionSummaryText(message.text??'')))return 'summary';return ['user','assistant'].includes(message.role)?message.role:'other';}
/** @param {{role:string,kind?:string}} message */
export function messageRoleLabel(message){if(message.kind==='runtime_notice')return '运行提示';if(message.kind==='compaction_summary')return '上下文摘要';return message.role==='user'?'你':message.role==='assistant'?'CodeLeveler':message.role;}

/**
 * Clipboard markdown of the dialogue already projected on screen.
 * Headings match the terminal `/export` body. Tool evidence stays there:
 * arguments can carry secrets, and this copy has no stdout or artifact paths.
 * Runtime notices are chrome, not dialogue. A compaction summary is included
 * as the body the transcript already shows.
 * @param {{id?: string, repository?: string}|null|undefined} session
 * @param {Array<{role?: string, kind?: string, text?: string}>|null|undefined} messages
 * @returns {string|null}
 */
export function conversationMarkdown(session, messages) {
  const blocks = [];
  for (const message of messages ?? []) {
    const kind = messageKind({ ...message, role: message.role ?? '' });
    if (kind !== 'user' && kind !== 'assistant' && kind !== 'summary') continue;
    const raw = String(message.text ?? '');
    const text = (kind === 'summary' ? compactionBody(raw) : raw).trim();
    if (!text) continue;
    const heading = kind === 'assistant' ? '## 助手' : kind === 'summary' ? '## 上下文摘要' : '## 你';
    blocks.push({ kind, heading, text });
  }
  if (!blocks.length) return null;
  const lines = ['# CodeLeveler 对话导出', ''];
  const id = typeof session?.id === 'string' ? session.id.trim() : '';
  if (id) lines.push(`- 会话: ${id}`);
  const repository = typeof session?.repository === 'string' ? session.repository.trim() : '';
  if (repository) lines.push(`- 项目: ${repository}`);
  if (lines.length > 2) lines.push('');
  let body = '';
  for (const [index, block] of blocks.entries()) {
    if (index > 0 && (block.kind === 'user' || block.kind === 'summary')) body += '---\n\n';
    body += `${block.heading}\n\n${block.text}\n\n`;
  }
  return `${lines.join('\n')}\n${body}`.replace(/\n+$/, '\n');
}

/**
 * Header badge for background jobs. Cleared settled rows are gone: the count
 * uses the same set the list does, so a clear cannot leave a stale number.
 * @param {Array<{task_id?: string}>|null|undefined} live
 * @param {Array<{task_id?: string}>|null|undefined} settled
 * @param {Set<string>|null|undefined} cleared
 * @returns {{label: string, state: 'running'|'done'}|null}
 */
export function backgroundJobBadge(live, settled, cleared) {
  const running = (live ?? []).length;
  const finished = (settled ?? []).filter(job => job.task_id === undefined || !cleared?.has(job.task_id)).length;
  if (!running && !finished) return null;
  if (running) return { label: `${running} 个后台任务运行中`, state: 'running' };
  return { label: `${finished} 个后台任务`, state: 'done' };
}

/** The runtime stop words a Goal recap's machine reason maps to.
 * @type {Record<string, string>} */
const RECAP_STOP_OUTCOMES = {
  incomplete: '本轮未完成',
  blocked: '目标受阻',
  budget_limited: '预算用尽',
  turn_limit_reached: '预算用尽',
  interrupted: '已中断',
  cancelled: '已取消',
  failed: '失败',
  yielded: '本轮结束',
  completed: '已完成',
  answered: '已回答',
};

/** The durable stop reason a recap reports, in the user's words.
 * @param {any} detail @param {any} outcome */
export function recapStopLabel(detail, outcome) {
  // Project the structured stop outcome. The free-form detail is diagnostic
  // data shown verbatim when no structured outcome is present; it is never
  // interpreted with language-specific phrase matching.
  const key = typeof outcome === 'string' ? outcome.trim() : '';
  if (key && RECAP_STOP_OUTCOMES[key]) return RECAP_STOP_OUTCOMES[key];
  const text = typeof detail === 'string' ? detail.trim() : '';
  if (text) return text;
  return key;
}

/** The new recap fields a client renders, with absent/old data tolerated.
 * @param {any} recap */
export function recapDetail(recap) {
  if (!recap || typeof recap !== 'object') return { steps: [], stop: '' };
  /** @type {any[]} */
  const completed = Array.isArray(recap.completed_steps) ? recap.completed_steps : [];
  const steps = completed.filter(step => typeof step === 'string' && step.trim() !== '');
  return { steps, stop: recapStopLabel(recap.stop_detail, recap.stop_outcome) };
}
/** @template {{role:string,kind?:string}} T @param {T[]} messages @returns {T[]} */
export function historyQuestions(messages){return messages.filter(message=>messageKind(message)==='user');}

/** The round's status in the contract vocabulary. @param {{tools:Array<{status:string}>}} round */
export function contractRoundStatus(round){const statuses=round.tools.map(tool=>contractToolStatus(tool.status));if(statuses.includes('running'))return 'running';if(round.tools.length>0&&statuses.every(status=>status==='ok'))return 'ok';if(statuses.includes('failed'))return 'failed';if(statuses.includes('cancelled'))return 'cancelled';return 'unknown';}

/** @param {string} status */
export function planStepLabel(status){const labels=/** @type {Record<string,string>} */({pending:'待执行',running:'进行中',done:'已完成',failed:'失败',skipped:'已跳过',abandoned:'已弃用'});return labels[status]??`未知状态：${status}`;}
/** Delivered/open steps, excluding history the model abandoned.
 *  @template {{status?:string}} T
 *  @param {T[]} steps */
export function planActiveSteps(steps){return steps.filter(step=>step.status!=='abandoned');}

/** One session's latest plan. The Runtime's plan lifecycle describes the task
 * that owned the declaration; only the step statuses prove what was done.
 * @param {{plan?:{state?:string,steps:{status:string,description:string}[]}|null,status?:string}|null} state */
export function conversationPlan(state) {
  const plan = state?.plan;
  if (!plan?.steps.length) return null;
  const status = state?.status ?? '';
  const steps = planActiveSteps(plan.steps);
  const total = steps.length;
  const done = steps.filter(step => step.status === 'done').length;
  let phase = 'active';
  let current = null;
  if (total === 0) phase = 'abandoned';
  else if (done === total) phase = 'completed';
  else if (plan.state === 'interrupted') {
    // The snapshot groups blocked and failed windows under Interrupted.
    // Keep the more precise task terminal without reviving historical work.
    if (status === 'blocked' || status === 'failed') phase = status;
    else phase = steps.some(step => step.status === 'failed') ? 'failed' : 'interrupted';
  } else if (plan.state === 'completed') phase = 'incomplete';
  else if (status === 'running') {
    phase = 'running';
    current = steps.find(step => step.status === 'running')?.description ?? null;
  } else if (['answered', 'completed', 'incomplete'].includes(status)) phase = 'incomplete';
  else if (['interrupted', 'cancelled'].includes(status)) phase = 'interrupted';
  else if (['failed', 'blocked', 'waiting_user'].includes(status)) phase = status;
  return { phase, done, total, current };
}

/**
 * Project the Runtime's current Goal only. A session terminal without an owed
 * identity is historical; a budget level alone never proves the gate stopped it.
 * @param {any} state
 * @param {{connected?:boolean, stop?:string|null, terminal?:{goalId:string,state:string,detail?:string}|null}} [options]
 */
export function goalStatus(state, {connected = true, stop = null, terminal = null} = {}) {
  const session = state?.session;
  const goal = session?.execution_task;
  if (session?.collaboration !== 'goal' || !goal?.goal_id) return null;
  const outcome = session.task_terminal;
  const matchesBudget = state.budget?.scope === goal.goal_id;
  const pending = state.approvals?.length || state.clarifications?.length || state.definitionTrust?.length;
  let phase = 'queued';
  let detail = stop;
  if (!connected || state.status === 'unknown') phase = 'unknown';
  else if (pending && (goal.running || state.status === 'waiting_user')) phase = 'waiting';
  else if (!goal.running && matchesBudget && outcome?.stop === 'budget_exhausted') { phase = 'budget'; detail = outcome.reason; }
  else if (terminal && terminal.goalId === goal.goal_id) { phase = terminal.state; detail = terminal.detail ?? null; }
  else if (goal.running && !goal.user_paused && !stop) phase = 'running';
  else if (matchesBudget && outcome?.outcome === 'failed') { phase = 'failed'; detail = outcome.reason; }
  else if (matchesBudget && outcome?.stop === 'blocked') detail ??= outcome.reason;

  return { goalId: goal.goal_id, objective: goal.objective, phase, detail };
}

/** Terminal events observed while this Goal owns the turn.
 * @param {{type:string, reason?:string, unregistered_task?:boolean, failure?:{summary?:string}, error?:string}} event
 */
export function goalTerminalFromEvent(event) {
  switch (event.type) {
    case 'turn_completed':
    case 'turn_completed_partially_unverified': return {state: 'completed'};
    case 'turn_completed_with_warnings': return event.unregistered_task ? null : {state: 'completed', detail: event.reason};
    case 'task_cancelled':
    case 'turn_cancelled': return {state: 'cancelled'};
    case 'turn_truncated': return {state: 'queued', detail: event.error};
    case 'turn_failed': return {state: 'failed', detail: event.failure?.summary ?? event.error};
    case 'turn_paused':
    case 'turn_blocked': return {state: 'queued', detail: event.reason};
    case 'turn_interrupted': return {state: 'unknown'};
    default: return null;
  }
}
/** @param {{plan?:{steps:unknown[]}|null,diff?:unknown,diffError?:string|null,hasWorkspace?:boolean}} state */
export function availableWorkbenchViews(state){return ['overview',...(state.plan?.steps.length?['plan']:[]),...(state.hasWorkspace!==false&&(state.diff||state.diffError)?['changes']:[])];}

/** @param {number} count @param {number} index @param {string} key */
export function browserTabIndex(count,index,key){if(!count)return -1;if(key==='Home')return 0;if(key==='End')return count-1;if(['ArrowRight','ArrowDown'].includes(key))return (index+1+count)%count;if(['ArrowLeft','ArrowUp'].includes(key))return (index-1+count)%count;return index;}
/** @param {{url:string,title:string,loading:boolean,canGoBack:boolean,canGoForward:boolean}|null} tab */
export function browserChrome(tab){const blank=!tab?.url||tab.url==='about:blank';return {title:blank?'新标签':(tab.title||tab.url),back:!!tab?.canGoBack,forward:!!tab?.canGoForward,reload:!!tab,external:!!tab?.url&&tab.url!=='about:blank',loading:!!tab?.loading};}

/** @param {{x:number,y:number,width:number,height:number}} rect @param {{width:number,height:number}} viewport */
export function browserSurfaceBounds(rect,viewport){const x=Math.ceil(Math.max(0,rect.x)),y=Math.ceil(Math.max(0,rect.y)),right=Math.floor(Math.min(viewport.width,rect.x+rect.width)),bottom=Math.floor(Math.min(viewport.height,rect.y+rect.height));if(right<=x||bottom<=y)return null;return {x,y,width:right-x,height:bottom-y};}

/** @param {{wasOpen:boolean,focusInside:boolean,overlay:boolean}} state */
export function focusWorkbenchEntry(state){return state.overlay&&(!state.wasOpen||!state.focusInside);}
/** @param {{dirty:boolean,rejected:boolean}} state */
export function retainBrowserAddressOnBlur(state){return state.dirty&&state.rejected;}

/** @template {NavigationTask} T @param {T[]} tasks @param {string[]} [projectPaths] @returns {{loose:T[],spaces:{path:string,name:string,tasks:T[]}[]}} */
export function workspaceTaskGroups(tasks,projectPaths=[]){
 /** @type {T[]} */ const loose=[];
 /** @type {Map<string,{path:string,name:string,tasks:T[]}>} */ const spaces=new Map();
 for(const task of tasks){const path=typeof task.primary_workspace==='string'&&task.primary_workspace?task.primary_workspace:null;if(!path){loose.push(task);continue;}let space=spaces.get(path);if(!space){space={path,name:workspaceLabel(path),tasks:[]};spaces.set(path,space);}space.tasks.push(task);}
 for(const path of projectPaths)if(path&&!spaces.has(path))spaces.set(path,{path,name:workspaceLabel(path),tasks:[]});
 return {loose,spaces:[...spaces.values()]};
}

/** @param {{message?:string,code?:string}|string} error */
export function attachmentErrorPresentation(error){
 const message=typeof error==='string'?error:String(error?.message??'');
 const code=error&&typeof error==='object'?error.code:null;
 const label=code==='attachment_not_image'?'这里只能添加图片。普通文件请从工作区文件中引用。':code==='attachment_too_large'?'附件不能超过 20 MiB，请选择较小的文件。':code==='attachment_changed'?'读取期间文件发生变化，请重新选择。':code==='attachment_not_regular'?'请选择可读取的普通文件。':'无法读取或上传附件，请检查文件后重试。';
 return {label,detail:message};
}

/** @param {{connected:boolean,visible:boolean,enabled:boolean,inWorkbench:boolean}[]} candidates @param {boolean} overlay */
export function focusRestoreIndex(candidates,overlay){return candidates.findIndex(candidate=>candidate.connected&&candidate.visible&&candidate.enabled&&(!overlay||candidate.inWorkbench));}

/** @typedef {{id:string,label:string,enabled:boolean,reason?:string,kind?:string,aliases?:string[],takesArgument?:boolean,terminalOnly?:boolean,group?:string}} PaletteCommand */
/** @param {string} text @param {PaletteCommand[]} commands */
export function slashIntent(text, commands) {
  const match = /^\/([A-Za-z0-9._:-]*)(?:\s+([\s\S]*))?$/.exec(text.trim());
  if (!match) return { kind: 'message' };
  const [, name, argument] = match;
  if (name === 'goal') {
    return argument ? { kind: 'goal', content: argument } : { kind: 'blocked', reason: '用法：/goal <目标>' };
  }
  const command = commands.find(item => item.id === name || item.aliases?.includes(name));
  if (!command) {
    // Keep unregistered path-like text on the ordinary message path.
    return /^[a-z-]*$/.test(name)
      ? { kind: 'blocked', reason: '没有匹配的命令，请选择候选或修改输入。' }
      : { kind: 'message' };
  }
  if (!command.enabled) {
    return { kind: 'blocked', reason: command.reason ?? (command.kind === 'skill' ? '此技能当前不可用' : '此命令当前不可用') };
  }
  if (command.kind === 'skill') return { kind: 'skill', id: command.id };
  if (!argument) return { kind: 'action', id: command.id };
  return command.takesArgument
    ? { kind: 'action', id: command.id, argument }
    : { kind: 'blocked', reason: '此命令不接受参数。请选择命令后发送，使用打开的控件完成操作。' };
}
/** @param {string} text @param {PaletteCommand[]} commands */
export function commandCandidates(text,commands){const match=/^\/([A-Za-z0-9._:-]*)$/.exec(text.trim());return match?commands.filter(item=>item.id.startsWith(match[1])||(item.aliases??[]).some(alias=>alias.startsWith(match[1]))):[];}

const HOME_SLASH_IDS = ['file', 'model', 'plan', 'btw', 'skills', 'new', 'settings', 'help'];
const SESSION_SLASH_IDS = ['model', 'thinking', 'plan', 'btw', 'review', 'diff', 'find', 'context', 'usage', 'help'];

/** Bare `/` keeps the short list of product commands and appends skills the
 *  registry says can be invoked. A longer prefix searches the whole catalog,
 *  including a skill that is present but refused. */
/** @param {string} query @param {PaletteCommand[]} commands @param {{hasSession?:boolean}} [options] @returns {PaletteCommand[]} */
export function slashMenuCandidates(query, commands, { hasSession = false } = {}) {
  if (query === '/') {
    const shortlist = new Set(hasSession ? SESSION_SLASH_IDS : HOME_SLASH_IDS);
    const quick = commands.filter(command => (command.enabled || command.id === 'btw') && command.kind !== 'skill' && shortlist.has(command.id));
    const skills = commands.filter(command => command.kind === 'skill' && command.enabled);
    return [...quick, ...skills];
  }
  const name = query.startsWith('/') ? query.slice(1) : '';
  return commandCandidates(query, commands)
    .filter(command => !command.terminalOnly || command.id === name || (command.aliases ?? []).includes(name));
}

// The home menu is shorter than this list. Skills used to follow 会话 and
// 系统, so the whole group sat below the fold and looked unloaded.
const COMMAND_GROUP_ORDER = ['add', 'agent', 'skills', 'view', 'session', 'system'];

/** The leading slash token when it names a command or skill. The rest of the
 *  text stays ordinary. A prefix that is not yet a known name is not a token. */
/** The same product version the TUI prints. `leveler --version` is
 *  `1.0.29 (rev)`; a bare semver is accepted too. Anything else is not a
 *  version label. */
/** @param {string|number|null|undefined} raw @returns {string|null} */
export function productVersionLabel(raw) {
  const match = /^v?(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.]+)?)/.exec(String(raw ?? '').trim());
  return match ? `v${match[1]}` : null;
}

/** @param {string|undefined} text @param {PaletteCommand[]} commands @returns {{before:string,token:string,after:string,enabled:boolean}|null} */
export function composerCommandSpan(text, commands) {
  const before = String(text ?? '').match(/^\s*/)?.[0] ?? '';
  const body = String(text ?? '').slice(before.length);
  const match = /^\/([A-Za-z0-9._:-]+)/.exec(body);
  if (!match) return null;
  const name = match[1];
  const command = commands.find(item => item.id === name || (item.aliases ?? []).includes(name));
  if (!command) return null;
  return { before, token: match[0], after: body.slice(match[0].length), enabled: !!command.enabled };
}

/** Edit commands for a right-click on the conversation composer.
 *  Cut and copy need a selection. Select-all needs text. Undo, redo and paste
 *  stay enabled: the editing host no-ops on an empty stack or clipboard, and
 *  the clipboard cannot be read just to paint the menu. */
/** @param {{value?:string,selectionStart?:number|null,selectionEnd?:number|null}|null|undefined} field */
export function composerEditMenu(field) {
  const value = String(field?.value ?? '');
  const start = Number(field?.selectionStart);
  const end = Number(field?.selectionEnd);
  const selected = Number.isFinite(start) && Number.isFinite(end) && end > start;
  /** @param {string} command @param {string} label @param {string} icon @param {boolean} [disabled] @returns {{command:string,label:string,icon:string,disabled:boolean}} */
  const item = (command, label, icon, disabled = false) => ({ command, label, icon, disabled });
  return [
    item('undo', '撤销', 'undo'),
    item('redo', '重做', 'redo'),
    { divider: true },
    item('cut', '剪切', 'scissors', !selected),
    item('copy', '复制', 'copy', !selected),
    item('paste', '粘贴', 'clipboard'),
    { divider: true },
    item('selectAll', '全选', 'selectAll', value.length === 0),
  ];
}

/** @param {PaletteCommand[]} commands @returns {PaletteCommand[]} */
export function orderCommandGroups(commands) {
  /** @type {Record<string, PaletteCommand[]>} */
  const grouped = {};
  for (const command of commands) {
    const key = command.group ?? '';
    (grouped[key] ??= []).push(command);
  }
  const known = COMMAND_GROUP_ORDER.filter(key => grouped[key]);
  const rest = Object.keys(grouped).filter(key => !COMMAND_GROUP_ORDER.includes(key));
  return [...known, ...rest].flatMap(key => grouped[key]);
}

/** Only the exact `/btw` token in the main composer opens the side chat.
 *  A pasted or typed `/btw <question>` stays the inline command. */
/** @param {string|undefined|null} text @returns {boolean} */
export function btwEntryInput(text) {
  return String(text ?? '').trim() === '/btw';
}

/** @param {{composing:boolean,modalOpen:boolean,settingsOpen:boolean}} state @param {()=>void} open */
export function activateSettingsShortcut(state,open){if(state.composing||state.modalOpen||state.settingsOpen)return false;open();return true;}

// ── Execution Presentation Contract v1 ────────────────────────────────
// The Desktop projection of the execution presentation contract v1. Pure
// functions only: the renderer paints what they return, and the conformance
// test reads the same ones (test/executionPresentation.test.mjs). Nothing here
// guesses a boundary — the round is the runtime's `model_step`, the batch is an
// observed overlap, and Final vs Progress is decided by event order.

/** Tool lifecycle -> the contract's frozen vocabulary. @param {string} status */
export function contractToolStatus(status){
 switch(status){case 'running':case 'run':return 'running';case 'success':case 'done':return 'ok';case 'failed':case 'fail':return 'failed';case 'cancelled':return 'cancelled';default:return 'unknown';}
}
/** @param {boolean} ok @param {string|null|undefined} stop @param {string|null|undefined} taskOutcome */
export function toolStatusFromOutcome(ok,stop,taskOutcome){
 if(taskOutcome){
  if(taskOutcome==='completed'||taskOutcome==='running')return 'success';
  if(taskOutcome==='failed')return 'failed';
  if(taskOutcome==='cancelled')return 'cancelled';
  return 'unknown';
 }
 if(stop==='confirmed')return 'cancelled';if(stop==='unconfirmed')return 'unknown';return ok===true?'success':ok===false?'failed':'unknown';
}

/** Whether the runtime stated this call as substantive work.
 *
 * The classification belongs to the runtime, which stamps `answer_effect` on
 * every tool call it projects (`leveler_tools::acts_on_answer` is its one
 * owner). Desktop reads the fact; it must never re-derive it from the tool
 * name, which is what made `FinalAnswer` a second truth source.
 * @param {ExecutionToolRow} tool */
export function actsOnAnswer(tool){return (tool?.answerEffect??'work')==='work';}

/**
 * Failure and output presentation rules live once, in
 * `products/codeleveler/packages/conversation-presentation/conversation.mjs`, because the Web client
 * and this renderer must name the same failure line. The reference
 * implementation (the terminal's `shell_failure_line`) is the authority.
 */
export const isRuntimeNote = shared.isRuntimeNote;
export const commandOutputBody = shared.commandOutputBody;
export const failureReason = shared.failureLine;
export const displayPreview = shared.displayPreview;
export const isCommandTool = shared.isCommandTool;

// ── Full tool output ─────────────────────────────────────────────────────
// The tool card shows the runtime's bounded preview. The full recorded result
// lives in the session transcript; only ask for it when the preview itself
// proves it is not the whole story. A short complete result gets no button.
/** @param {{preview?:string|null}} tool */
export function outputMayBeTruncated(tool){
 const preview=String(displayPreview(/** @type {any} */ (tool))??'');
 if(!preview)return false;
 if(preview.endsWith('…'))return true;
 if(preview.includes('[tool output saved:'))return true;
 if(/\[(?:stdout|stderr) full output: [^\]\n]+\]/.test(preview))return true;
 return preview.includes('elided to fit the context');
}
/** A terminal-state tool can have a recorded result; a running one cannot yet.
 *  @param {{status?:string}} tool */
export function canViewFullOutput(tool){
 return !['running','run'].includes(String(tool?.status??''))
  && !['cancelled','unknown'].includes(contractToolStatus(tool?.status??''));
}
/** The typed reason a recorded result cannot be served.
 *  @param {string|null|undefined} reason */
export function toolOutputUnavailableLabel(reason){
 switch(reason){
  case 'not_saved':return 'Runtime 没有保存这次调用的完整结果（可能仍在运行、历史已被压缩，或来自不保存工具结果的旧版本）。';
  case 'artifact_missing':return '这次调用引用的完整输出文件已不存在（可能被存储配额清理）；模型当时看到的预览仍然保留。';
  case 'unknown_part':return '请求的输出片段不存在。';
  case 'read_failed':return '读取已保存的输出失败，请重试。';
  default:return '完整输出当前不可用。';
 }
}
/** The complete-artifact chip label for one reference.
 *  @param {{label?:string,size_bytes?:number,available?:boolean}} reference */
export function toolOutputReferenceLabel(reference){
 const label=reference?.label??'完整输出';
 const size=Number(reference?.size_bytes??0);
 const sizeText=size>0?(size>=1024*1024?` · ${(size/1024/1024).toFixed(1)} MB`:` · ${(size/1024).toFixed(1)} KB`):'';
 return reference?.available===false?`${label} · 已不可用`:`${label}${sizeText}`;
}

/** Conversation presentation rules, from the same shared module. */
export const groupExploration = shared.groupExploration;
export const explorationLabel = shared.explorationLabel;
export const isExplorationTool = shared.isExplorationTool;
export const isEditTool = shared.isEditTool;
export const foldedThoughts = shared.foldedThoughts;
export const confirmedDiffs = shared.confirmedDiffs;
export const confirmedDiffOf = shared.confirmedDiff;
export const turnBlocks = shared.turnBlocks;
export const diffCounts = shared.diffCounts;
export const diffLines = shared.diffLines;

/** @typedef {{id:string,name:string,status:string,arguments?:string,preview?:string|null,appliedDiff?:string|null,exit_code?:number|null,seq?:number,parallel?:boolean,modelStep?:number|null,batch?:number|null,answerEffect?:string,callId?:string,turnScope?:number,task_id?:string}} ExecutionToolRow */
/** @typedef {{modelStep:number|null,tools:ExecutionToolRow[],status:string,allOk:boolean,batches:string[][]}} ExecutionRoundView */

/** @param {ExecutionRoundView} round @param {ExecutionToolRow} tool */
function startsNewRound(round,tool){
 if(round.modelStep!==null&&tool.modelStep!=null)return round.modelStep!==tool.modelStep;
 if(round.tools.some(item=>item.status==='running'))return false;
 const previous=round.tools[round.tools.length-1];
 if(!previous)return false;
 return activityClass(previous.name)!==activityClass(tool.name);
}
/** @param {ExecutionToolRow[]} tools @returns {ExecutionRoundView[]} */
export function groupExecutionRounds(tools){
 /** @type {ExecutionRoundView[]} */ const rounds=[];
 for(const tool of tools){
  const last=rounds[rounds.length-1];
  if(last&&!startsNewRound(last,tool)){last.tools.push(tool);continue;}
  rounds.push({modelStep:tool.modelStep??null,tools:[tool],status:'running',allOk:false,batches:[]});
 }
 for(const round of rounds){
  round.status=roundStatus(round.tools);
  round.allOk=round.tools.length>0&&round.tools.every(tool=>contractToolStatus(tool.status)==='ok');
  round.batches=roundBatches(round.tools);
 }
 return rounds;
}
/** @param {ExecutionToolRow[]} tools */
function roundStatus(tools){
 if(tools.some(tool=>contractToolStatus(tool.status)==='running'))return 'running';
 if(tools.length>0&&tools.every(tool=>contractToolStatus(tool.status)==='ok'))return 'ok';
 if(tools.some(tool=>contractToolStatus(tool.status)==='failed'))return 'failed';
 if(tools.some(tool=>contractToolStatus(tool.status)==='cancelled'))return 'cancelled';
 return 'unknown';
}
/** @param {ExecutionToolRow[]} tools */
function roundBatches(tools){
 /** @type {number[]} */ const order=[];
 /** @type {string[][]} */ const batches=[];
 for(const tool of tools){
  if(tool.batch==null)continue;
  const index=order.indexOf(tool.batch);
  if(index>=0){batches[index].push(tool.id);continue;}
  order.push(tool.batch);batches.push([tool.id]);
 }
 return batches;
}
/** Truthful one-line head; claims all-success only when every call succeeded. @param {ExecutionRoundView} round */
export function roundHeadline(round){
 const total=round.tools.length;
 switch(round.status){
  case 'running':return `执行中 · ${total} 项`;
  case 'ok':return round.allOk?`完成 ${total} 项`:`${total} 项已结束`;
  case 'failed':return `完成 ${total} 项 · ${round.tools.filter(tool=>contractToolStatus(tool.status)==='failed').length} 项失败`;
  case 'cancelled':return `已停止 · ${total} 项`;
  default:return `结果未知 · ${total} 项`;
 }
}
/** @param {ExecutionRoundView} round */
export function roundGlyph(round){switch(round.status){case 'running':return '●';case 'ok':return '✓';case 'failed':return '✗';case 'cancelled':return '■';default:return '◇';}}

/** @typedef {{id?:string,role:string,text:string,kind?:string,noticeKind?:string,btw?:string,seq?:number,anchor?:string,from?:string|number|null,to?:string|number|null,summary?:string|null,time?:string,eventIdentity?:string|null}} ProjectionMessage */

/**
 * Arrival order for one tool row. A live call carries the runtime stream's own
 * stamp; a replayed one does not, so it takes its position from the message it
 * was anchored to — the same anchor the renderer inserts the row after.
 * @param {any} tool @param {ProjectionMessage[]} messages @param {number} index
 */
/** @param {any} tool @param {ProjectionMessage[]} messages @param {number} index @param {Map<string,number>|null} [anchorIndexMap] */
function toolOrder(tool,messages,index,anchorIndexMap=null){
 if(typeof tool.seq==='number')return tool.seq;
 const anchor=typeof tool.anchor==='string'?tool.anchor:null;
 const anchorIndex=anchor?(anchorIndexMap?anchorIndexMap.get(anchor)??-1:messages.findIndex(message=>message.id===anchor)):-1;
 const base=anchorIndex>=0?(messages[anchorIndex].seq??anchorIndex):(messages.length?messages.length-1:-1);
 return base+0.5+index*0.001;
}

/**
 * Project one turn's messages and tool rows onto the contract's items.
 * @param {ProjectionMessage[]} messages @param {ExecutionToolRow[]} tools @param {boolean} turnEnded
 */
/**
 * @param {ProjectionMessage[]} messages @param {ExecutionToolRow[]} tools
 * @param {boolean} turnEnded @param {string|null} [deliveredText]
 */
export function projectTurn(messages,tools,turnEnded,deliveredText=null){
 /** @type {Array<{seq:number,message?:ProjectionMessage,tool?:ExecutionToolRow}>} */ const entries=[];
 let start=0;
 for(let i=messages.length-1;i>=0;i-=1){if(messageKind(messages[i])==='user'){start=i;break;}}
 const turnMessages=start>0?messages.slice(start):messages;
 const rawStartSeq=start>0?messages[start]?.seq:undefined;
 const startSeq=typeof rawStartSeq==='number'?rawStartSeq:null;
 /** @type {Set<string>|null} */ let turnMsgIds=null;
 /** @type {Map<string,number>|null} */ let anchorIndexMap=null;
 turnMessages.forEach((message,index)=>entries.push({seq:message.seq??index,message}));
 for(let index=0;index<tools.length;index+=1){
  const tool=tools[index];
  if(typeof tool.seq==='number'){
   if(startSeq!==null&&tool.seq<startSeq)continue;
   entries.push({seq:tool.seq,tool});
   continue;
  }
  if(startSeq!==null){
   if(!turnMsgIds)turnMsgIds=new Set(turnMessages.map(message=>message.id).filter(/** @returns {value is string} */value=>typeof value==='string'&&value.length>0));
   const anchor=/** @type {{anchor?:string}} */(tool).anchor;
   if(anchor&&!turnMsgIds.has(anchor))continue;
  }
  if(!anchorIndexMap){
   anchorIndexMap=new Map();
   for(let i=0;i<messages.length;i+=1){const id=messages[i]?.id;if(typeof id==='string'&&id&&!anchorIndexMap.has(id))anchorIndexMap.set(id,i);}
  }
  entries.push({seq:toolOrder(tool,messages,index,anchorIndexMap),tool});
 }
 entries.sort((a,b)=>a.seq-b.seq);
 /** @type {any[]} */ const nodes=[];
 for(const entry of entries){
  if(entry.message){
   const message=entry.message;
   if(message.btw!==undefined)continue;
   // Only the model's public assistant content is AssistantText. A user line,
   // a runtime notice and a compaction summary are not assistant prose.
   const kind=messageKind(message);
   if(kind!=='assistant')continue;
   if(!message.text.trim())continue;
   nodes.push({kind:'assistant',text:message.text,message,demoted:false,seq:entry.seq});
   continue;
  }
  const tool=entry.tool;
  if(!tool)continue;
  if(actsOnAnswer(tool)){for(const node of nodes){if(node.kind==='assistant')node.demoted=true;}}
  const last=nodes[nodes.length-1];
  if(last&&last.kind==='round'&&!startsNewRound(last.round,tool)){last.round.tools.push(tool);}
  else nodes.push({kind:'round',seq:entry.seq,round:{modelStep:tool.modelStep??null,tools:[tool],status:'running',allOk:false,batches:[]}});
 }
 // Exactly one assistant block is the answer. The runtime's published
 // delivery names it when available (exact trimmed equality); otherwise the
 // last block after the final tool is the only candidate. Earlier prose is
 // narration, never a second final answer.
 const candidates=nodes.filter(node=>node.kind==='assistant'&&!node.demoted);
 let finalNode=candidates.length?candidates[candidates.length-1]:null;
 if(deliveredText!=null){
  const wanted=String(deliveredText).trim();
  const named=[...candidates].reverse().find(node=>node.text.trim()===wanted);
  if(named)finalNode=named;
 }
 /** @type {any[]} */ const items=[];
 for(const node of nodes){
  if(node.kind==='assistant'){items.push({seq:node.seq,kind:turnEnded&&node===finalNode?'final_answer':'assistant_text',text:node.text,message:node.message});continue;}
  node.round.status=roundStatus(node.round.tools);
  node.round.allOk=node.round.tools.length>0&&node.round.tools.every(/** @param {ExecutionToolRow} row */ row=>contractToolStatus(row.status)==='ok');
  node.round.batches=roundBatches(node.round.tools);
  items.push({seq:node.seq,kind:'execution_round',round:node.round});
 }
 return items;
}
/**
 * The turn's committed answer, or null when it ended without one.
 * @param {ProjectionMessage[]} messages @param {ExecutionToolRow[]} tools
 */
export function committedFinalAnswer(messages,tools,deliveredText=null){
 let answer=null;
 for(const item of projectTurn(messages,tools,true,deliveredText))if(item.kind==='final_answer')answer=item.text;
 return answer;
}
/**
 * The turn terminal, keeping Contract §I9: a Completed/Answered turn with no
 * committed answer reads no_final_answer instead of a green completion.
 * @param {string} type @param {ProjectionMessage[]} messages @param {ExecutionToolRow[]} tools
 */
export function turnTerminalFromEvent(type,messages,tools,deliveredText=null){
 if(type==='turn_completed'||type==='turn_answered'){
  return committedFinalAnswer(messages,tools,deliveredText)===null?'no_final_answer':(type==='turn_answered'?'answered':'completed');
 }
 if(type==='turn_completed_partially_unverified')return committedFinalAnswer(messages,tools,deliveredText)===null?'no_final_answer':'completed_partially_unverified';
 if(type==='turn_completed_with_warnings')return 'completed_with_warnings';
 if(type==='turn_truncated')return 'truncated';
 if(type==='turn_incomplete')return 'incomplete';
 if(type==='turn_paused')return 'paused';
 if(type==='turn_blocked')return 'blocked';
 if(type==='turn_failed')return 'failed';
 if(type==='turn_cancelled'||type==='task_cancelled')return 'cancelled';
 if(type==='turn_interrupted')return 'interrupted';
 return null;
}

/** A stopped turn may retain prose without a delivered answer.
 * @param {string|null} status */
export function turnAllowsAnswer(status) {
  return status !== null && !['no_final_answer', 'truncated', 'incomplete', 'failed', 'cancelled', 'interrupted'].includes(status);
}

export { explorationEntries } from '../../packages/conversation-presentation/conversation.mjs';


/** @param {{time?:unknown,created_at?:unknown}} message */
export function messageTime(message) {
  const value = message.time ?? message.created_at;
  if (typeof value !== 'string' || !value.trim()) return null;
  const date = new Date(value);
  return Number.isFinite(date.getTime()) && date.getTime() > 0 ? date.toISOString() : null;
}

// ── Conversation presentation ─────────────────────────────────────────────
// The ONE projection the Desktop renderer paints and the tests read. It keeps
// the runtime's arrival order: a turn is the user line, everything that
// arrived after it, and its terminal receipt. Narration stays where it was
// written; execution groups are siblings of it, never a parent of it.

/** @typedef {{id?:string,execution_workspace?:string|null,repository?:string|null}} DiffSession */

/** @param {DiffSession|undefined} session */
export function sessionWorkspaceRoot(session) {
  return session?.execution_workspace ?? session?.repository ?? '';
}

/** A path that may be presented as a file the runtime actually changed.
 * @param {string|null|undefined} path @returns {boolean} */
export function validDiffPath(path) {
  return typeof path === 'string' && path.length > 0
    && !path.startsWith('/')
    && !/^[a-z][a-z0-9+.-]*:/i.test(path)
    && !/[\\\x00-\x1f]/.test(path)
    && !path.split('/').includes('..');
}

/**
 * The real files inside one confirmed patch. Header markers are not changes,
 * and a section whose path cannot be opened is left out instead of guessed.
 * @param {string} patch @param {DiffSession} [session]
 * @returns {Array<{path:string,added:number,removed:number,patch:string}>}
 */
export function diffFiles(patch, session) {
  /** @type {Array<{path:string,added:number,removed:number,patch:string}>} */
  const files = [];
  if (typeof patch !== 'string' || patch === '') return files;
  for (const section of patch.split(/(?=^--- )/m)) {
    const match = /^\+\+\+ (?:b\/)?([^\t\n]+)(?:\t[^\n]*)?$/m.exec(section);
    let path = match?.[1];
    // A deletion has no destination. Resolve its source through the same
    // session-root and traversal checks as every other patch.
    if (path === '/dev/null') {
      if (!/^@@ -[1-9]\d*(?:,\d+)? \+0,0 @@/m.test(section) || diffCounts(section)[0]) continue;
      path = /^--- (?:a\/)?([^\t\n]+)(?:\t[^\n]*)?$/m.exec(section)?.[1];
    }
    // The host can emit "+++ b//workspace/file". Only strip a complete
    // session-root prefix. The patch remains historical evidence verbatim.
    if (path?.startsWith('/')) {
      const root = sessionWorkspaceRoot(session);
      if (typeof root !== 'string' || !/^\/[^/]/.test(root)) continue;
      const prefix = root.endsWith('/') ? root : root + '/';
      if (!path.startsWith(prefix) || path.split('/').includes('..')) continue;
      path = path.slice(prefix.length);
      if (path.split('/').some(part => !part || part === '.')) continue;
    }
    if (!path || !validDiffPath(path)) continue;
    const [added, removed] = diffCounts(section);
    const previous = files.find(file => file.path === path);
    if (previous) {
      previous.added += added;
      previous.removed += removed;
      previous.patch += section;
    } else {
      files.push({ path, added, removed, patch: section });
    }
  }
  return files;
}

/**
 * The confirmed files a set of tool calls produced, merged by path. The
 * runtime's `applied_diff` is the only source: a successful tool that
 * confirmed no change contributes nothing.
 * @param {string[]} toolIds
 * @param {ExecutionToolRow[]} tools @param {DiffSession} [session]
 */
export function confirmedChangeFiles(toolIds, tools, session) {
  const wanted = new Set(toolIds ?? []);
  /** @type {Array<{path:string,added:number,removed:number,patch:string}>} */
  const files = [];
  for (const tool of tools ?? []) {
    if (!wanted.has(tool.id)) continue;
    const patch = confirmedDiffOf(/** @type {any} */ (tool));
    if (!patch) continue;
    for (const file of diffFiles(patch, session)) {
      const previous = files.find(item => item.path === file.path);
      if (previous) {
        previous.added += file.added;
        previous.removed += file.removed;
        previous.patch += file.patch;
      } else files.push(file);
    }
  }
  return files;
}

/** @param {number|null|undefined} ms */
export function elapsedLabel(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms <= 0) return '';
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${Math.max(1, seconds)} 秒`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return rest ? `${minutes} 分 ${rest} 秒` : `${minutes} 分`;
}

/** @type {Record<string,string[]>} */
const RECEIPT_LABELS = {
  answered: ['✓', '回答结束'],
  completed: ['✓', '任务已完成'],
  completed_partially_unverified: ['·', '已完成 · 部分未验证'],
  completed_with_warnings: ['⚠', '已完成，但有警告'],
  truncated: ['⚠', '模型输出未完成'],
  incomplete: ['⚠', '未完成'],
  no_final_answer: ['⚠', '执行已结束，但未提交最终回答'],
  paused: ['◐', '已暂停'],
  blocked: ['⚠', '目标受阻'],
  failed: ['✗', '失败'],
  cancelled: ['⊘', '已取消'],
  interrupted: ['⊘', '已中断'],
};
/** @type {Record<string,string>} */
const RECEIPT_TONES = {
  answered: 'success', completed: 'success',
  completed_with_warnings: 'warning', truncated: 'warning',
  incomplete: 'warning', no_final_answer: 'warning',
  paused: 'muted', blocked: 'warning',
  failed: 'error', cancelled: 'muted', interrupted: 'muted',
};

// Keep the shared turn cancellation fact intact. The task can continue
// after TurnCancelled; only TaskCancelled cancels the task itself.
/** @param {{status?:string,eventType?:string}} terminal */
function receiptStatus(terminal) {
  return terminal.eventType === 'turn_cancelled' ? 'interrupted' : terminal.status ?? 'unknown';
}

/** The terminal status as the conversation's own receipt vocabulary.
 * @param {string} status */
export function receiptMarker(status) {
  const [glyph, label] = RECEIPT_LABELS[status] ?? ['·', `未知状态：${status}`];
  return { glyph, label, tone: RECEIPT_TONES[status] ?? 'muted' };
}

// The Runtime's fixed warning for a Goal that finished without executable
// verification. Only this exact template is localized for display; every other
// detail stays verbatim, and the text never decides a status or tone.
const EXECUTABLE_VERIFICATION_WARNING = /^goal completed without executable verification \(([\s\S]+)\); insufficient evidence$/;

/** @param {string|null|undefined} status @param {unknown} detail @returns {unknown} */
function displayTerminalDetail(status, detail) {
  if (status !== 'completed_with_warnings' || typeof detail !== 'string') return detail ?? null;
  const match = EXECUTABLE_VERIFICATION_WARNING.exec(detail);
  return match ? `目标已完成，但未做可执行验证（${match[1]}）；证据不足` : detail;
}

/** @param {{endedHm?:string|null,elapsedMs?:number|null,rounds?:number,toolCalls?:number,detail?:string|null}} terminal */
export function receiptStats(terminal) {
  return [
    terminal.endedHm || '',
    elapsedLabel(terminal.elapsedMs),
    (terminal.rounds ?? 0) > 0 ? `${terminal.rounds} 轮` : '',
    (terminal.toolCalls ?? 0) > 0 ? `${terminal.toolCalls} 次工具调用` : '',
  ].filter(Boolean);
}

/** The tool rows that belong to the newest turn.
 *
 * A turn starts at the newest user line in the conversation. Tool rows carry
 * the runtime's own arrival order (`seq`); a row without one cannot be placed
 * and is kept rather than silently dropped from the delivery view.
 * @param {ProjectionMessage[]} messages @param {ExecutionToolRow[]} tools */
export function latestTurnToolIds(messages, tools) {
  let start = null;
  for (let index = (messages?.length ?? 0) - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (messageKind(message) !== 'user') continue;
    start = typeof message.seq === 'number' ? message.seq : index;
    break;
  }
  return (tools ?? [])
    .filter(tool => start === null || typeof tool.seq !== 'number' || tool.seq >= start)
    .map(tool => tool.id);
}

/**
 * The newest turn's real delivery facts, from Runtime data only:
 * - the turn terminal (or null when it has not ended),
 * - files a tool confirmed it changed (`applied_diff`),
 * - commands that actually ran and their exit codes,
 * - the requirements the Runtime itself reported as unverified.
 *
 * It deliberately carries no success judgement: a status label comes from the
 * terminal, and an exit code is an exit code, not a verification verdict.
 * @param {{session?:DiffSession,messages?:ProjectionMessage[],tools?:ExecutionToolRow[],turnTerminals?:Array<{status?:string,detail?:string|null,requirements?:string[]}>}} state
 */
export function turnDelivery(state) {
  const messages = state?.messages ?? [];
  const tools = state?.tools ?? [];
  const ids = latestTurnToolIds(messages, tools);
  const wanted = new Set(ids);
  const scoped = tools.filter(tool => wanted.has(tool.id));
  const terminal = (state?.turnTerminals ?? []).at(-1) ?? null;
  const status = terminal ? receiptStatus(terminal) : null;
  return {
    terminal: terminal && { ...terminal, status, detail: displayTerminalDetail(status, terminal.detail) },
    changed: confirmedChangeFiles(ids, tools, state?.session),
    confirmedToolIds: scoped.filter(tool => confirmedDiffOf(/** @type {any} */ (tool))).map(tool => tool.id),
    commands: scoped.filter(tool => isCommandTool(tool.name)).map(tool => ({
      id: tool.id,
      label: toolTarget(/** @type {any} */ (tool)) || tool.name || '命令',
      status: contractToolStatus(tool.status),
      exit_code: Number.isInteger(tool.exit_code) ? tool.exit_code : null,
    })),
    requirements: Array.isArray(terminal?.requirements) ? terminal.requirements : [],
    toolCalls: scoped.length,
  };
}

/** @param {ExecutionToolRow[]} tools @param {string} id */
function toolOfId(tools, id) { return tools.find(tool => tool.id === id); }

/** @param {ExecutionToolRow[]} tools */
function statusCounts(tools) {
  const statuses = tools.map(tool => contractToolStatus(tool.status));
  return {
    running: statuses.includes('running'),
    failed: statuses.filter(status => status === 'failed').length,
    cancelled: statuses.filter(status => status === 'cancelled').length,
    unknown: statuses.filter(status => status === 'unknown').length,
    ok: statuses.length > 0 && statuses.every(status => status === 'ok'),
  };
}

/** @param {ExecutionToolRow} tool @param {Set<string>} approvalIds */
function isRunningTool(tool, approvalIds) {
  return contractToolStatus(tool.status) === 'running' && !approvalIds.has(String(tool.callId ?? tool.id));
}

/** Command progress has no call ID. Only attach it to a unique running command
 * when the host's progress label agrees with its recorded command argument.
 * @param {ExecutionToolRow[]} tools @param {Set<string>} approvalIds @param {unknown} label */
export function commandProgressToolId(tools, approvalIds, label) {
  if (typeof label !== 'string' || label.trim() === '') return null;
  const runningCommands = tools.filter(tool => isCommandTool(tool.name) && isRunningTool(tool, approvalIds));
  if (runningCommands.length !== 1) return null;
  const [tool] = runningCommands;
  const args = toolArgumentObject(/** @type {ToolProjection} */ (tool));
  const command = args?.command ?? args?.cmd;
  return typeof command === 'string' && command.trim() === label.trim() ? tool.id : null;
}

/** @param {ExecutionToolRow[]} tools */
function groupedExploration(tools) {
  const receipt = groupExploration(/** @type {any[]} */ (tools))[0];
  return receipt && receipt.members.length === tools.length ? receipt : null;
}

/** @param {ExecutionToolRow[]} tools */
function isCommandGroup(tools) {
  return tools.length > 0 && tools.every(tool => isCommandTool(tool.name));
}

/**
 * Compose a closed run's title from its top three activity categories, with
 * the same join rule as the reference process header.
 * @param {ExecutionToolRow[]} members
 */
export function processActivityLabel(members) {
  /** @type {Map<string,{count:number,first:number}>} */
  const ranked = new Map();
  for (const [index, tool] of members.entries()) {
    const kind = toolActivity(tool.name);
    const entry = ranked.get(kind);
    if (entry) entry.count += 1; else ranked.set(kind, { count: 1, first: index });
  }
  const kinds = [...ranked].sort((a, b) => b[1].count - a[1].count || a[1].first - b[1].first).map(([kind]) => kind);
  const labels = kinds.slice(0, 3).map(kind => activityLabel(kind));
  const first = labels[0] ?? activityLabel('thinking');
  const continuation = (/** @type {string} */ label) => label.charAt(0).toLowerCase() + label.slice(1);
  const second = labels[1];
  if (second === undefined) return first;
  if (labels.length === 2) {
    const shared = first.startsWith('已') && second.startsWith('已');
    return `${first}并${continuation(shared ? second.slice(1) : second)}`;
  }
  const title = [first, ...labels.slice(1).map(continuation)].join('，');
  return kinds.length > 3 ? `${title}等` : title;
}

/**
 * One view over a set of tool rows. Kept separate from block extraction so a
 * run split across model steps can be re-projected as one continuous group.
 * @param {ExecutionToolRow[]} members
 * @param {Set<string>} approvalIds @param {DiffSession} [session]
 */
function viewForMembers(members, approvalIds, session) {
  const counts = statusCounts(members);
  const waitingTool = members.find(tool => contractToolStatus(tool.status) === 'running' && approvalIds.has(String(tool.callId ?? tool.id)));
  const runningTools = members.filter(tool => isRunningTool(tool, approvalIds));
  const runningTool = runningTools.find(tool => isCommandTool(tool.name)) ?? runningTools[0];
  const status = counts.running ? 'running'
    : counts.failed ? 'failed'
      : counts.cancelled ? 'cancelled'
        : counts.unknown ? 'unknown' : 'ok';
  const editTools = members.filter(tool => isEditTool(tool.name) && !!confirmedDiffOf(/** @type {any} */ (tool)));
  const files = confirmedChangeFiles(editTools.map(tool => tool.id), members, session);
  const editGroup = files.length > 0;
  const allExploration = members.length > 0 && members.every(tool => isExplorationTool(tool.name));
  const exploration = allExploration && members.length >= 2 && !counts.failed ? groupedExploration(members) : null;
  const variant = editGroup ? 'edit'
    : exploration ? 'exploration'
      : members.length === 1 ? 'tool' : 'tools';
  /** @type {any} */
  const view = {
    id: members[0]?.id ?? 'empty',
    variant,
    tools: members.map(tool => tool.id),
    toolIds: members.map(tool => tool.id),
    rounds: [...new Set(members.map(tool => tool.modelStep ?? null))],
    status,
    running: runningTools.length > 0,
    runningCount: runningTools.length,
    failed: counts.failed,
    cancelled: counts.cancelled,
    unknown: counts.unknown,
    waiting: !!waitingTool,
    commandGroup: isCommandGroup(members),
    collapsed: true,
    liveToolId: runningTool?.id ?? null,
    liveCallId: runningTool?.callId ?? runningTool?.id ?? null,
    liveAction: '',
    failure: '',
    label: '',
  };
  if (exploration) {
    view.exploration = exploration;
    view.label = exploration.label;
  }
  if (editGroup) {
    const otherOperations = members.length - editTools.length;
    view.files = files;
    view.editTools = editTools.map(tool => tool.id);
    view.added = files.reduce((sum, file) => sum + file.added, 0);
    view.removed = files.reduce((sum, file) => sum + file.removed, 0);
    view.label = files.length
      ? `修改 ${files.length} 个文件 · +${view.added} / -${view.removed}`
      : `修改文件 · ${members.length} 项`;
    if (otherOperations > 0) view.label += ` · 另有 ${otherOperations} 项`;
  }
  if (!editGroup && !exploration && members.length > 1) {
    // Do not imply a failed operation took effect, or infer an action from a
    // substring of an untrusted dynamic tool name.
    view.label = counts.ok && members.every(tool => toolActivity(tool.name) !== 'tools')
      ? processActivityLabel(members) : `共 ${members.length} 项操作`;
  }
  if (variant === 'tool') {
    const tool = members[0];
    view.label = toolLabel(/** @type {any} */ (tool));
  }
  const featuredTool = runningTool ?? waitingTool;
  if (featuredTool) {
    const tool = /** @type {ToolProjection} */ (featuredTool);
    const {label: action, target} = toolSummary(tool);
    const label = runningTool ? '正在' + action : action;
    if (!editGroup) view.label = label;
    view.liveAction = editGroup ? `${label} ${target}`.trim() : target;
  }
  const failedTool = members.find(tool => contractToolStatus(tool.status) === 'failed');
  if (failedTool) view.failure = toolSummary(/** @type {ToolProjection} */ (failedTool)).reason || '失败';
  return view;
}

/**
 * The view one execution block presents. `kind` decides the shape the renderer
 * uses; `label` is the collapsed summary the reader sees.
 * @param {{kind:'round'|'receipt',round?:ExecutionRoundView,receipt?:any}} block
 * @param {ExecutionToolRow[]} tools
 * @param {Set<string>} approvalIds
 */
export function executionView(block, tools, approvalIds) {
  /** @type {ExecutionToolRow[]} */
  const members = block.kind === 'receipt'
    ? /** @type {ExecutionToolRow[]} */ (block.receipt.members
      .map(/** @param {{id:string}} member */ member => toolOfId(tools, member.id))
      .filter(Boolean))
    : (block.round?.tools ?? []);
  return viewForMembers(members, approvalIds);
}

/**
 * Consecutive blocks of one turn are one process, not one header per model
 * step: the reference paints a single collapsed row for the whole run.
 * @param {ReturnType<typeof executionView>[]} views
 * @param {ExecutionToolRow[]} tools
 * @param {Set<string>} approvalIds
 */
export function mergeExecutionViews(views, tools, approvalIds) {
  if (views.length === 0) return null;
  if (views.length === 1) return views[0];
  const ids = [...new Set(views.flatMap(view => view.tools))];
  const members = /** @type {ExecutionToolRow[]} */ (ids.map(id => toolOfId(tools, id)).filter(Boolean));
  if (members.length === 0) return views[0];
  const merged = viewForMembers(members, approvalIds);
  // The first block owns the stable identity so an open group survives the
  // next step arriving.
  merged.id = views[0].id;
  merged.rounds = [...new Set(views.flatMap(view => view.rounds ?? []))];
  return merged;
}

/** @param {ReturnType<typeof executionView>} view */
export function executionStatusParts(view) {
  const unit = view.commandGroup ? '条' : '项';
  const parts = [];
  if (view.waiting) parts.push({ kind: 'waiting', label: '等待审批' });
  if (view.runningCount > 0) parts.push({ kind: 'running-count', label: `${view.runningCount} ${unit}运行中` });
  if (view.failed > 0) parts.push({ kind: 'failure', label: `${view.failed} ${unit}失败` });
  if (view.cancelled > 0) parts.push({ kind: 'stop', label: `${view.cancelled} ${unit}已停止` });
  if (view.unknown > 0) parts.push({ kind: 'unknown', label: `${view.unknown} ${unit}结果未知` });
  return parts;
}

/** The status words appended to a collapsed execution summary.
 * @param {ReturnType<typeof executionView>} view */
export function executionStatusLabel(view) {
  return executionStatusParts(view).map(part => part.label).join(' · ');
}

/** @type {Record<string, string>} */
const FAILURE_TITLES = {
  network: '无法连接模型服务',
  timeout: '模型请求超时',
  authentication: '模型认证失败',
  rate_limit: '模型请求受限',
  provider: '模型服务不可用',
  invalid_request: '模型请求被拒绝',
  local_configuration: '模型配置不可用',
  tool: '工具执行失败',
  runtime: '运行时错误',
  permission: '权限不足',
  cancelled: '本轮已取消',
  internal: '内部错误',
};

/** @type {Record<string, string>} */
const FAILURE_GUIDANCE = {
  network: '检查网络或代理连接后重新连接；也可以切换其他模型。',
  timeout: '请重新连接网络或切换模型后再试。',
  authentication: '请检查模型凭据或 Provider 配置是否有效，也可以切换其他可用模型。',
  rate_limit: '请稍后重试，或切换到未限流的模型。',
  provider: '请稍后重试或切换其他模型。',
  invalid_request: '请调整输入或切换其他模型。',
  local_configuration: '请检查模型配置或切换模型。',
  tool: '请展开脱敏详情确认原因。',
  runtime: '请重新连接，如仍失败请展开脱敏详情。',
  permission: '请检查授权设置。',
  cancelled: '可重新输入内容继续。',
  internal: '请展开脱敏详情。',
};

const RECONNECT_CATEGORIES = new Set(['network', 'timeout', 'runtime', 'internal']);
const SWITCH_MODEL_CATEGORIES = new Set([
  'network', 'timeout', 'authentication', 'rate_limit', 'provider', 'invalid_request', 'local_configuration',
]);
const SAFE_RETRY_CATEGORIES = new Set(['network', 'timeout', 'rate_limit', 'provider']);

/**
 * @typedef {object} FailureCardState
 * @property {{id?: string} | null} [session]
 * @property {Array<{id?: string, live?: boolean}>} [turnErrors]
 * @property {Array<{role?: string, seq?: number}>} [messages]
 * @property {Array<{seq?: number}>} [tools]
 * @property {Array<{seq?: number}>} [turnTerminals]
 */

/** Whether a failure row may still act on the current turn. A replay
 * (`live:false`), another session, or a card superseded by a newer message,
 * tool or terminal is historical and must not touch the current task.
 * @param {any} error @param {FailureCardState} [state]
 */
export function failureCardIsCurrent(error, state) {
  if (!error || error.live !== true) return false;
  const sessionId = state?.session?.id;
  if (typeof error.sessionId === 'string' && error.sessionId && sessionId !== error.sessionId) return false;
  /** @type {Array<{id?: string, live?: boolean}>} */
  const errors = Array.isArray(state?.turnErrors) ? state.turnErrors : [];
  if (!errors.length) return false;
  if (errors[errors.length - 1]?.id !== error.id) return false;
  if (!errors.some(item => item && item.id === error.id && item.live === true)) return false;
  const seq = typeof error.seq === 'number' ? error.seq : null;
  if (seq === null) return true;
  if ((state?.messages ?? []).some(message => typeof message?.seq === 'number' && message.seq > seq
    && (message.role === 'user' || message.role === 'assistant'))) return false;
  if ((state?.tools ?? []).some(tool => typeof tool?.seq === 'number' && tool.seq > seq)) return false;
  // The failed turn's own terminal can be numbered seq + 0.5 when a live event
  // carries no explicit stamp; only a truly later terminal supersedes the card.
  if ((state?.turnTerminals ?? []).some(terminal => typeof terminal?.seq === 'number' && terminal.seq > seq + 0.5)) return false;
  return true;
}

/** Decide what a retry click may do to the composer draft without touching
 * the DOM. A stale/historical card is ignored, a non-empty draft is never
 * overwritten, and the restored text is only ever a draft for user confirmation.
 * @param {any} error @param {any} state @param {{draft?: string|null}} [options]
 * @returns {{action:'restore',text:string}|{action:'blocked',reason:string}|{action:'ignore'}}
 */
export function failureRetryDraft(error, state, { draft = '' } = {}) {
  if (!failureCardIsCurrent(error, state)) return { action: 'ignore' };
  const text = typeof error?.retry?.prompt === 'string' ? error.retry.prompt : '';
  if (!text.trim()) return { action: 'ignore' };
  if (String(draft ?? '').trim() !== '') return { action: 'blocked', reason: 'draft-not-empty' };
  return { action: 'restore', text };
}

/** A failed turn can safely offer retry only from structured delivery facts:
 * the request was provably not sent and retrying is safe, and no side-effecting
 * tool already ran in that turn. Tool calls themselves are never replayed.
 * @param {any} error @param {{tools?: any[]}} [context] */
function safeFailureRetry(error, context = {}) {
  const delivery = error?.delivery && typeof error.delivery === 'object' ? error.delivery : null;
  if (error?.retryability !== 'safe') return false;
  if (delivery?.kind !== 'not_sent') return false;
  if (!SAFE_RETRY_CATEGORIES.has(error?.category)) return false;
  const tools = Array.isArray(context.tools) ? context.tools : [];
  if (tools.some(tool => tool && (tool.status === 'running' || tool.status === 'unknown'
    || tool.answerEffect !== 'bookkeeping'))) return false;
  return true;
}

/** @param {any} error @param {{sessionId?: string|null, prompt?: string|null, tools?: any[]}} [options] */
function turnErrorCopy(error, { sessionId = null, prompt = null, tools = [] } = {}) {
  const reason = safeToolText(error?.text ?? '').trim();
  const line = reason.split('\n', 1)[0].trim();
  const characters = Array.from(line);
  const summary = characters.length > 160 ? `${characters.slice(0, 160).join('')}…` : line;
  const diagnostic = safeToolText(error?.detail ?? '').trim();
  const detail = [
    reason !== summary ? reason : '',
    diagnostic !== reason && diagnostic !== summary ? diagnostic : '',
  ].filter(Boolean).join('\n\n');
  const text = summary;
  const category = typeof error?.category === 'string' && error.category ? error.category : null;
  const retryability = typeof error?.retryability === 'string' && error.retryability ? error.retryability : null;
  const delivery = error?.delivery && typeof error.delivery === 'object' && typeof error.delivery.kind === 'string'
    ? { ...error.delivery } : null;
  const deliveryKind = delivery?.kind ?? null;
  const structured = !!(category || retryability || deliveryKind);
  const promptText = typeof prompt === 'string' && prompt.trim() !== '' ? prompt : null;
  const uncertain = deliveryKind === 'unknown' || retryability === 'unknown';
  const title = uncertain ? '本轮结果未知'
    : category && FAILURE_TITLES[category] ? FAILURE_TITLES[category]
      : deliveryKind === 'not_sent' ? '请求未发送'
        : '本轮执行失败';
  const guidance = uncertain
    ? '请求可能已经到达模型服务，结果未知；请先确认实际状态，不要盲目重发或重放工具。'
    : category ? FAILURE_GUIDANCE[category] ?? '请展开脱敏详情后处理。'
      : structured ? '请展开脱敏详情后处理。' : null;
  /** @type {string[]} */
  const actions = [];
  /** @type {{prompt: string}|null} */
  let retry = null;
  if (structured && error?.live === true) {
    if (category && RECONNECT_CATEGORIES.has(category)) actions.push('reconnect');
    if (category && SWITCH_MODEL_CATEGORIES.has(category)) actions.push('switch-model');
    if (promptText && safeFailureRetry({ ...error, category, retryability, delivery }, { tools })) {
      actions.push('retry');
      retry = { prompt: promptText };
    }
  }
  return {
    ...error,
    text,
    detail: detail || null,
    category,
    retryability,
    delivery,
    sessionId: typeof sessionId === 'string' && sessionId ? sessionId : error?.sessionId ?? null,
    title,
    guidance,
    actions,
    retry,
  };
}

/** Fold only after all independent entries have their final stream position.
 * @param {any[]} items @param {Set<string>} approvalIds @param {DiffSession} [session] */
function conversationRuns(items, approvalIds, session) {
  /** @type {any[]} */
  const result = [];
  /** @type {ExecutionToolRow[]} */
  let run = [];
  /** @param {ExecutionToolRow[]} members */
  const emit = members => result.push({
    kind: 'execution', seq: members[0].seq, execution: viewForMembers(members, approvalIds, session),
  });
  const flush = () => {
    // Preserve the existing two-call command, exploration and Diff receipts.
    if (run.length === 2 && !isCommandGroup(run) && !run.every(t => isExplorationTool(t.name))
        && !run.some(t => isEditTool(t.name) && confirmedDiffOf(/** @type {any} */ (t)))) {
      for (const tool of run) emit([tool]);
    } else if (run.length) emit(run);
    run = [];
  };
  for (const item of items) {
    if (item.kind !== 'tool') {
      flush();
      result.push(item);
      continue;
    }
    const tool = item.tool;
    const previous = run.at(-1);
    const standalone = isStandaloneTool(tool.name)
      || (tool.status === 'running' && approvalIds.has(String(tool.callId ?? tool.id)));
    if (standalone || (previous && (previous.task_id !== tool.task_id || previous.turnScope !== tool.turnScope))) flush();
    if (standalone) emit([tool]);
    else run.push(tool);
  }
  flush();
  return result;
}

/**
 * Project one session onto the conversation's painted items, in arrival order.
 *
 * This is the production projection: `renderer.mjs` iterates exactly this
 * array. Classification (final vs narration, edit vs tools, receipt status)
 * happens here, never in the renderer.
 *
 * @param {{session?:DiffSession & {foreign_origin?:object|null},messages?:ProjectionMessage[],tools?:ExecutionToolRow[],thoughts?:any[],reviews?:any[],reasoning?:string,turnTerminals?:any[],turnStarts?:number[],turnErrors?:any[],approvals?:any[],streamingMessageId?:string|null,status?:string,deliveryText?:string|null,deliverySeq?:number|null,reopenedStreamNotice?:any}} state
 */
export function conversationItems(state) {
  /** @param {{seq?:number}|null|undefined} entry @param {number} index @returns {number} */
  const seqOf = (entry, index) => typeof entry?.seq === 'number' ? entry.seq : index;
  const messages = (state.messages ?? [])
    .map((message, index) => ({ ...message, seq: seqOf(message, index) }))
    .filter(message => message.btw === undefined)
    .sort((a, b) => a.seq - b.seq);
  const tools = (state.tools ?? [])
    .map((tool, index) => ({ ...tool, seq: seqOf(tool, index) }))
    .sort((a, b) => a.seq - b.seq);
  const terminals = (state.turnTerminals ?? [])
    .map((terminal, index) => ({ ...terminal, seq: seqOf(terminal, index) }))
    .sort((a, b) => a.seq - b.seq);
  // Review cards are their own durable entries. They keep the log position the
  // runtime gave them and are never folded into a turn's execution rows.
  const reviews = (state.reviews ?? [])
    .map((review, index) => ({ ...review, seq: seqOf(review, index) }))
    .sort((a, b) => a.seq - b.seq);
  const approvalIds = new Set((state.approvals ?? []).map(request => String(request.call_id ?? '')));
  const userSeqs = messages.filter(message => messageKind(message) === 'user').map(message => message.seq);
  const clarificationAnswers = new Map();
  for (const tool of tools) {
    const entry = clarificationAnswerEntry(tool);
    if (entry) clarificationAnswers.set(tool.id, entry);
  }
  const segments = [];
  let start = -Infinity;
  // A durable turn may have no user message. Retain the existing user
  // boundaries as well, including steers and sessions without turn markers.
  const starts = new Set([...userSeqs, ...(state.turnStarts ?? [])]);
  for (const seq of [...starts].sort((a, b) => a - b)) {
    segments.push({ start, end: seq });
    start = seq;
  }
  segments.push({ start, end: Infinity });
  /** @type {any[]} */
  const items = [];
  const liveThought = (state.reasoning ?? '').trim();
  for (const [segmentIndex, segment] of segments.entries()) {
    /** @param {{seq:number}} entry */
    const inSegment = entry => entry.seq >= segment.start && entry.seq < segment.end;
    const turnMessages = messages.filter(inSegment);
    const turnTools = tools.filter(inSegment);
    const displayTools = turnTools.filter(tool => !clarificationAnswers.has(tool.id));
    const turnFilePaths = [...new Set(confirmedChangeFiles(turnTools.map(tool => tool.id), turnTools, state.session).map(file => file.path))];
    const terminalRecord = terminals.filter(inSegment).at(-1) ?? null;
    const terminalStatus = terminalRecord?.status ?? null;
    const endedWithAnswer = turnAllowsAnswer(terminalStatus);
    const segmentDelivery = state.deliveryText != null
      && typeof state.deliverySeq === 'number'
      && state.deliverySeq >= segment.start && state.deliverySeq < segment.end
      ? state.deliveryText : null;
    const projected = projectTurn(turnMessages, displayTools, endedWithAnswer, segmentDelivery);
    for (const item of projected) {
      if (item.kind === 'execution_round') {
        for (const tool of item.round.tools) items.push({kind:'tool', seq:tool.seq, tool});
        continue;
      }
      const message = item.message;
      items.push({
        kind: item.kind === 'final_answer' ? 'final' : 'narration',
        seq: item.seq,
        message,
        streaming: state.streamingMessageId === message?.id,
        text: item.text,
        filePaths: turnFilePaths,
      });
    }
    for (const message of turnMessages) {
      const kind = messageKind(message);
      if (kind === 'user') items.push({ kind: 'user', seq: message.seq, message });
      else if (kind === 'notice') {
        if (message.noticeKind === 'compaction') {
          // A runtime compaction is a lightweight marker, not a dialogue row:
          // keep its original from/to meaning, optional summary and wall time.
          items.push({
            kind: 'compaction',
            seq: message.seq,
            message,
            text: message.text,
            from: message.from ?? null,
            to: message.to ?? null,
            summary: typeof message.summary === 'string' && message.summary ? message.summary : null,
            time: messageTime(message),
            label: '上下文压缩',
          });
          continue;
        }
        // The imported-session briefing is the one durable standalone
        // runtime-authored user-role message in the history protocol.
        const label = message.noticeKind === 'goal_recap' ? '目标回顾'
          : message.noticeKind === 'skill_delivery' ? '技能'
            : !message.noticeKind && state.session?.foreign_origin ? '导入说明' : null;
        if (label) items.push({ kind: 'notice', seq: message.seq, message, text: message.text, label });
      }
      else if (kind === 'summary') items.push({ kind: 'summary', seq: message.seq, message, text: compactionBody(message.text) });
    }
    for (const tool of turnTools) {
      const answer = clarificationAnswers.get(tool.id);
      if (answer) items.push({ kind: 'clarification_answer', seq: tool.seq, ...answer });
    }
    for (const thought of foldedThoughts(state.thoughts ?? [])) {
      if (!inSegment(thought)) continue;
      // The runtime's reasoning stays in the model's record and in Trajectory;
      // a settled Thought paints no conversation row (the TUI's own rule).
      items.push({ kind: 'thought', seq: thought.seq, thought, visible: false });
    }
    // A review is not a turn: its card sits where the runtime recorded it and
    // carries its own status, regardless of the turn around it.
    for (const review of reviews) {
      if (inSegment(review)) items.push({ kind: 'review', seq: review.seq, review });
    }
    const turnErrors = (state.turnErrors ?? []).filter(error => inSegment({ seq: seqOf(error, 0) }));
    for (const error of turnErrors) {
      const promptMessage = turnMessages.find(message => messageKind(message) === 'user'
        && (error.anchor == null || message.id === error.anchor))
        ?? [...turnMessages].reverse().find(message => messageKind(message) === 'user');
      const copy = turnErrorCopy(error, {
        sessionId: state.session?.id ?? null,
        prompt: promptMessage?.text ?? null,
        tools: turnTools,
      });
      // A card superseded by a newer turn, or from another session, keeps its
      // historical explanation but loses every operation that could touch the
      // current task.
      if (copy.actions.length && !failureCardIsCurrent(copy, state)) {
        copy.actions = [];
        copy.retry = null;
      }
      items.push({ kind: 'turn_error', seq: seqOf(error, 0), error: copy });
    }
    if (terminalRecord) {
      let status = receiptStatus(terminalRecord);
      const hasFinal = items.some(item => item.kind === 'final'
        && item.seq >= segment.start && item.seq < segment.end);
      if (['answered', 'completed'].includes(status) && !hasFinal) status = 'no_final_answer';
      const answer = items.filter(item => item.kind === 'final' && item.seq >= segment.start && item.seq < segment.end).at(-1);
      if (answer) answer.terminal = terminalRecord;
      if (status === 'no_final_answer') {
        for (const item of items) {
          if (item.kind === 'final' && item.seq >= segment.start && item.seq < segment.end) item.kind = 'narration';
        }
      }
      const receiptSeq = Number.isFinite(segment.end) ? segment.end - 0.5 : Number.MAX_SAFE_INTEGER - 3;
      const hasInlineFailure = status === 'failed' && turnErrors.length > 0;
      if (!terminalRecord.derived) items.push({
        kind: 'turn_receipt',
        seq: receiptSeq,
        terminal: {
          ...receiptMarker(status),
          status,
          hidden: hasInlineFailure,
          // The failure row owns its reason. A blocked or paused window has
          // no separate approval until the runtime actually owns a waiter.
          detail: hasInlineFailure || status === 'blocked' || status === 'paused'
            ? null : displayTerminalDetail(status, terminalRecord.detail ?? null),
        },
      });
    }
    if (segmentIndex === segments.length - 1 && state.reopenedStreamNotice) {
      // Only a possible gap: the durable log ended inside a running stream.
      // The copy never asserts a loss and no action starts a run.
      items.push({
        kind: 'reopen_hint',
        seq: Number.MAX_SAFE_INTEGER - 4,
        messageId: state.reopenedStreamNotice.messageId ?? null,
        label: '重开提示',
        text: '会话仍在运行，重开时可能缺少尚未写入记录的流式片段；后续输出到达后会继续补齐。',
      });
    }
    if (segmentIndex === segments.length - 1 && liveThought !== '') {
      items.push({ kind: 'live_thought', seq: Number.MAX_SAFE_INTEGER - 2, text: liveThought, trailing: true });
    }
  }
  return conversationRuns(items.sort((a, b) => a.seq - b.seq), approvalIds, state.session);
}

/**
 * A durable start bounds the process even if a previous turn lost
 * its terminal. Only a terminal closes the process. A user steer can
 * arrive in the middle, and a receipt's display position is synthetic.
 * @param {{session?:{id?:string},turnTerminals?:any[],turnStarts?:number[]}} state
 * @param {ReturnType<typeof conversationItems>} items
 * @returns {Map<any, {key:string, label:string, failed:number, finalId:string}>}
 */
export function turnProcesses(state, items) {
  const processes = new Map();
  let cursor = 0;
  let boundary = 0;
  const starts = state.turnStarts ?? [];
  for (const terminal of state.turnTerminals ?? []) {
    if (!Number.isFinite(terminal.seq)) continue;
    while (boundary < starts.length && starts[boundary] <= terminal.seq) boundary++;
    while (boundary && cursor < items.length && items[cursor].seq < starts[boundary - 1]) cursor++;
    const start = cursor;
    while (cursor < items.length && items[cursor].seq <= terminal.seq) cursor++;
    if (terminal.derived || !['answered', 'completed', 'completed_with_warnings', 'completed_partially_unverified'].includes(terminal.status)) continue;
    const turn = items.slice(start, cursor);
    const finalId = turn.find(item => item.kind === 'final' && item.terminal?.seq === terminal.seq)?.message?.id;
    if (!finalId || turn.some(item => item.streaming || item.execution?.running || item.execution?.waiting
        || item.execution?.unknown || item.execution?.cancelled)) continue;
    const members = turn.filter(item => item.kind === 'narration' || item.kind === 'execution');
    if (!members.length) continue;
    const elapsed = elapsedLabel(terminal.elapsedMs);
    const process = {
      key: JSON.stringify([state.session?.id, finalId]),
      label: elapsed ? `用时 ${elapsed}` : '执行过程',
      failed: members.reduce((sum, item) => sum + (item.execution?.failed ?? 0), 0),
      finalId,
    };
    for (const member of members) processes.set(member, process);
  }
  return processes;
}

/** A side question belongs to one main session id + source. The desktop
 *  right-dock tab only persists this ownership identity, never its transcript.
 *  @param {string} sessionId
 *  @param {unknown} source
 *  @returns {{sessionId: string, source: string} | null} */
export function sideQuestionOwner(sessionId, source) {
  if (typeof sessionId !== 'string' || !sessionId) return null;
  return { sessionId, source: source == null ? '' : String(source) };
}

/**
 * Project a child's persisted history entries onto the same fact shape the
 * main conversation paints: messages for bubbles/Markdown, tool rows for
 * folding. Derived turn boundaries only classify the closing answer; the
 * renderer suppresses receipt rows for child context.
 * @param {{history?: any[], childId: string}} state
 * @param {{session: any, children?: any[]}} parent
 */
export function childConversationState(state, parent) {
  const entries = (state.history ?? []).filter(entry => entry && typeof entry === 'object');
  const messages = [];
  const tools = [];
  const turnTerminals = [];
  /** @type {Array<{tool: any, callId: string | null}>} */
  let pendingTools = [];
  const base = `child:${parent.session.id}:${state.childId}`;
  /** @param {any} entry @returns {string | null} */
  const callIdOf = entry => {
    const value = entry?.call_id ?? entry?.tool_call_id;
    return typeof value === 'string' && value ? value : null;
  };
  for (let index = 0; index < entries.length; index += 1) {
    const entry = entries[index];
    const seq = Number.isFinite(entry.ordinal) ? entry.ordinal : index;
    const role = entry.role ?? 'assistant';
    if (role === 'user') {
      pendingTools = [];
      messages.push({ id: `${base}:m:${seq}`, role: 'user', text: String(entry.text ?? ''), seq });
    } else if (role === 'assistant' && entry.tool_name) {
      const tool = {
        id: `${base}:t:${seq}`,
        name: entry.tool_name,
        arguments: String(entry.text ?? ''),
        preview: '',
        status: 'unknown',
        seq,
      };
      tools.push(tool);
      pendingTools.push({ tool, callId: callIdOf(entry) });
    } else if (role === 'tool') {
      const callId = callIdOf(entry);
      const toolName = typeof entry.tool_name === 'string' && entry.tool_name ? entry.tool_name : null;
      let matchIndex = -1;
      if (callId) {
        const matches = pendingTools
          .map((pending, position) => pending.callId === callId ? position : -1)
          .filter(position => position >= 0);
        if (matches.length === 1) matchIndex = matches[0];
      } else if (toolName) {
        const matches = pendingTools
          .map((pending, position) => pending.tool.name === toolName ? position : -1)
          .filter(position => position >= 0);
        if (matches.length === 1) matchIndex = matches[0];
      } else if (pendingTools.length === 1) {
        matchIndex = 0;
      }
      if (matchIndex >= 0) {
        const target = pendingTools[matchIndex].tool;
        target.preview = String(entry.text ?? '');
        target.status = entry.is_error ? 'failed' : 'success';
        pendingTools.splice(matchIndex, 1);
      } else {
        tools.push({
          id: `${base}:t:${seq}`,
          name: entry.tool_name || 'tool',
          arguments: '',
          preview: String(entry.text ?? ''),
          status: entry.is_error ? 'failed' : 'success',
          seq,
        });
      }
    } else if (role === 'assistant') {
      pendingTools = [];
      messages.push({ id: `${base}:m:${seq}`, role: 'assistant', text: String(entry.text ?? ''), seq });
    }
  }
  const child = (Array.isArray(parent?.children) ? parent.children : [])
    .find((/** @type {any} */ item) => item && item.id === state.childId) ?? null;
  const settled = child?.done === true || child?.state === 'settled';
  const status = settled
    ? (child.ok === false ? 'failed' : 'completed')
    : child?.state === 'interrupted' ? 'interrupted'
      : child ? 'running' : 'unknown';
  let lastUserSeq = null;
  for (const message of messages) {
    if (message.role === 'user' && (lastUserSeq === null || message.seq > lastUserSeq)) {
      lastUserSeq = message.seq;
    }
  }
  if (settled && lastUserSeq !== null) {
    let maxSeq = lastUserSeq;
    for (const message of messages) {
      if (message.seq >= lastUserSeq && message.seq > maxSeq) maxSeq = message.seq;
    }
    for (const tool of tools) {
      if (tool.seq >= lastUserSeq && tool.seq > maxSeq) maxSeq = tool.seq;
    }
    turnTerminals.push({
      seq: maxSeq + 0.5,
      status,
      derived: true,
    });
  }
  return {
    session: parent.session,
    messages,
    tools,
    turnTerminals,
    approvals: [],
    thoughts: [],
    reviews: [],
    turnErrors: [],
    reasoning: '',
    status,
    streamingMessageId: null,
    lastTerminal: null,
    activity: '',
    activityElapsedMs: null,
    deliveryText: null,
    deliverySeq: null,
    plan: null,
    diff: null,
    children: [],
    backgroundTasks: [],
    settledBackgroundTasks: [],
  };
}

/** @param {any} message @returns {{id: string, text: string} | null} */
export function sideQuestionQuote(message) {
  if (!message || typeof message !== 'object') return null;
  const id = message.id == null ? '' : String(message.id);
  const text = message.text == null ? '' : String(message.text);
  if (!id && !text) return null;
  return { id, text };
}

/** Build the independent split-view record consumed by sideChats.view.
 *  The record never carries a draft or transcript; the child iframe owns it.
 *  @param {string} id
 *  @param {{sessionId: string, source: string} | null} owner
 *  @param {{title?: string, quote?: string, sideId?: string}} [options]
 *  @returns {{id: string, parentId: string, sourceId: string, title: string, quote: string, sideId?: string} | null} */
export function sideQuestionRecord(id, owner, { title = '侧边聊天', quote = '', sideId } = {}) {
  if (typeof id !== 'string' || !id || !owner?.sessionId) return null;
  /** @type {{id: string, parentId: string, sourceId: string, title: string, quote: string, sideId?: string}} */
  const record = {
    id,
    parentId: String(owner.sessionId),
    sourceId: owner.source == null ? '' : String(owner.source),
    title: typeof title === 'string' && title ? title : '侧边聊天',
    quote: typeof quote === 'string' ? quote : '',
  };
  if (typeof sideId === 'string' && sideId) record.sideId = sideId;
  return record;
}

/** @param {any} tab @param {{sessionId: string, source: string} | null} owner */
export function sideQuestionMatches(tab, owner) {
  if (!tab || typeof tab !== 'object') return false;
  if (tab.kind !== undefined && tab.kind !== 'side-question') return true;
  if (!owner) return false;
  const sessionId = tab.ownerSessionId ?? tab.parentId;
  const source = tab.ownerSource ?? tab.sourceId ?? '';
  return sessionId === owner.sessionId && String(source) === owner.source;
}

/** Project a right-dock tab onto the side-chat record consumed by
 *  sideChats.view. Transient draft/body text never crosses this seam.
 *  @param {any} tab @param {string} [quote]
 *  @returns {{id: string, parentId: string, sourceId: string, sideId?: string, title: string, quote?: string} | null} */
export function sideQuestionChatTab(tab, quote) {
  if (!tab || typeof tab !== 'object' || typeof tab.id !== 'string' || !tab.id) return null;
  const parentId = tab.ownerSessionId ?? tab.parentId;
  if (typeof parentId !== 'string' || !parentId) return null;
  /** @type {{id: string, parentId: string, sourceId: string, title: string, sideId?: string, quote?: string}} */
  const record = {
    id: tab.id,
    parentId,
    sourceId: String(tab.ownerSource ?? tab.sourceId ?? ''),
    title: typeof tab.title === 'string' && tab.title ? tab.title : '侧边聊天',
  };
  if (typeof tab.sideId === 'string' && tab.sideId) record.sideId = tab.sideId;
  const quoteText = typeof quote === 'string'
    ? quote
    : typeof tab.quote === 'string' ? tab.quote : tab.quote?.text ?? '';
  if (typeof quoteText === 'string' && quoteText) record.quote = quoteText;
  return record;
}

/** Reuse an already open side-question tab for the same owner, preferring the
 *  requested id when it still matches.
 *  @param {any[] | Record<string, any>} tabs
 *  @param {{sessionId: string, source: string} | null} owner
 *  @param {string | null} [preferredId] */
export function sideQuestionExistingTab(tabs, owner, preferredId = null) {
  const list = Array.isArray(tabs) ? tabs : Object.values(tabs ?? {});
  const matches = list.filter(tab => tab && tab.kind === 'side-question' && sideQuestionMatches(tab, owner));
  return matches.find(tab => tab.id === preferredId) ?? matches[0] ?? null;
}

/** Find an already open side-question tab for a history item, scoped to the
 *  current owner so another main session can never be reused.
 *  @param {any[] | Record<string, any>} tabs
 *  @param {{sideId: string}} item
 *  @param {{sessionId: string, source: string} | null} owner */
export function sideQuestionFindTab(tabs, item, owner) {
  const list = Array.isArray(tabs) ? tabs : Object.values(tabs ?? {});
  const sideId = typeof item?.sideId === 'string' ? item.sideId : '';
  if (!sideId || !owner) return null;
  return list.find(tab => tab
    && tab.kind === 'side-question'
    && tab.sideId === sideId
    && sideQuestionMatches(tab, owner)) ?? null;
}

/** Only identity fields reach the saved right-dock layout: no draft, body or
 *  quote transcript. @param {any} tab */
export function sideQuestionPersistableTab(tab) {
  /** @type {Record<string, any>} */
  const record = {
    id: tab.id,
    kind: 'side-question',
    title: typeof tab.title === 'string' && tab.title ? tab.title : '侧边聊天',
    ownerSessionId: String(tab.ownerSessionId ?? tab.parentId ?? ''),
    ownerSource: String(tab.ownerSource ?? tab.sourceId ?? ''),
  };
  if (typeof tab.sideId === 'string' && tab.sideId) record.sideId = tab.sideId;
  return record;
}

/** Only history rows belonging to the selected main source are reopenable.
 *  @param {any} item
 *  @param {any} owner
 *  @returns {{sideId: string, title: string, sessionId: string, sourceId: string} | null} */
export function sideQuestionHistoryEntry(item, owner) {
  if (!item || typeof item !== 'object') return null;
  const sideId = typeof item.sideId === 'string' ? item.sideId : '';
  if (!sideId) return null;
  const sourceId = item.sourceId == null ? '' : String(item.sourceId);
  if (owner && sourceId && sourceId !== owner.source) return null;
  return {
    sideId,
    title: typeof item.title === 'string' && item.title ? item.title : '侧边聊天',
    sessionId: typeof item.sessionId === 'string' ? item.sessionId : '',
    sourceId,
  };
}

/** Owner-scoped history, newest first, deduped by sideId. The first entry is
 *  the most recent conversation a reopen should restore.
 *  @param {any[]} items
 *  @param {any} owner
 *  @returns {Array<{sideId: string, title: string, sessionId: string, sourceId: string}>} */
export function sideQuestionHistory(items, owner) {
  if (!Array.isArray(items)) return [];
  const seen = new Set();
  const entries = [];
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const entry = sideQuestionHistoryEntry(items[index], owner);
    if (!entry || seen.has(entry.sideId)) continue;
    seen.add(entry.sideId);
    entries.push(entry);
  }
  return entries;
}

/** Forwarded content carries its origin so the main transcript stays traceable.
 *  @param {any} tab @param {any} text @returns {string} */
export function sideQuestionParentText(tab, text) {
  const title = typeof tab?.title === 'string' && tab.title.trim() ? tab.title.trim() : '侧边聊天';
  return `来自侧边聊天 · ${title}\n\n${String(text ?? '')}`;
}

/** Build the main-session command for a forwarded side-chat message. Owner
 *  mismatch yields null; a running turn receives a steer, an idle session a
 *  normal submit, and both carry the side-chat origin.
 *  @param {any} tab @param {any} owner @param {any} content @param {boolean} running
 *  @returns {{type: string, session_id: string, content: string} | null} */
export function sideQuestionParentAction(tab, owner, content, running) {
  if (!owner || !tab || tab.parentId !== owner.sessionId || (tab.sourceId ?? '') !== owner.source) return null;
  const text = String(content ?? '');
  return running
    ? { type: 'steer_current_turn', session_id: owner.sessionId, content: sideQuestionParentText(tab, text) }
    : { type: 'submit_message', session_id: owner.sessionId, content: sideQuestionParentText(tab, text) };
}
