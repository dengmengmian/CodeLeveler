const {SNAPSHOT_VERSIONED_COMMANDS}=require('./command-policy.gen.cjs');
const allowed=new Set(['btw','cancel_btw','recap','restore_checkpoint','acknowledge_crash_window','query_diagnostics','query_memory','read_memory_file','remember_memory','run_memory_dream','flush_memory','toggle_memory','forget_memory','correct_memory_fact','forget_memory_fact','archive_memory','restore_memory','promote_memory','control_memory_dream','reindex_memory','query_budget','query_usage','submit_message','submit_user_input','steer_current_turn','steer_user_input','cancel_current_turn','interrupt_current_turn','cancel_task','cancel_child','query_child_history','submit_child_message','resume_task','approval_decision','answer_clarification','definition_trust_decision','capture_secret','revoke_secret','query_session_history','query_tool_output','request_diff','list_skills','get_skill','query_context','query_observability','select_model','set_permission_profile','set_product_axes','confirm_plan','rename_session','run_goal','set_thinking_level','archive_session','unarchive_session','fork_session','compact_context','cancel_background_task','manage_schedule','manage_mcp','run_review','cancel_review','query_review_report','list_reviews','query_review_scopes','run_user_shell','run_interactive_shell','query_mind_space','list_mind_space_nodes','read_mind_space_node','read_mind_space_revision','search_mind_space','query_mind_space_graph','list_mind_space_proposals','read_mind_space_proposal','decide_mind_space_proposal','commit_mind_space_proposal','list_mind_space_issues','read_mind_space_issue','decide_mind_space_issue','reassess_mind_space_issue','create_mind_space_note','update_mind_space_note','create_mind_space_directory','rename_mind_space_node','move_mind_space_node','rename_mind_space_directory','move_mind_space_directory','delete_mind_space_node','delete_mind_space_directory','restore_mind_space_trash','restore_mind_space_revision','set_mind_space_auto_commit','query_mind_space_health','preview_mind_space_layout_migration','apply_mind_space_layout_migration','reassess_mind_space_proposal','list_mind_space_assets','read_mind_space_asset','search_mind_space_assets','import_mind_space_asset','retry_mind_space_asset','extract_mind_space_asset','forget_mind_space_asset','propose_mind_space_asset','request_mind_space_visual_analysis','consent_mind_space_visual_analysis','cancel_mind_space_visual_analysis','query_mind_space_backups','create_mind_space_backup','verify_mind_space_backup','preview_mind_space_restore','apply_mind_space_restore','query_mind_space_cutover','apply_mind_space_cutover','query_mind_space_usage']);
const decisions=new Set(['approve_once','approve_session','approve_always','deny']);
const {validRef}=require('./attachment-ingress.cjs');
function string(value,max=256){return typeof value==='string'&&value.length>0&&value.length<=max;}
function exactKeys(value,keys){return !!value&&typeof value==='object'&&!Array.isArray(value)&&Object.keys(value).length===keys.length&&keys.every(key=>Object.hasOwn(value,key));}
function nonblank(value){return string(value)&&value.trim().length>0;}
const MAX_SECRET_BYTES=64*1024;
function secretValue(value){return typeof value==='string'&&value.length>0&&value.length<=MAX_SECRET_BYTES;}
function secretRef(value){return typeof value==='string'&&/^sec_[0-9a-f]{32}$/.test(value);}
// A capture carries a value and a placeholder that occupies exactly one span
// of the message. The runtime revalidates and owns custody; this boundary
// rejects malformed shapes before any value can reach the vault.
function validCaptures(content,captures,ack){
  if(typeof ack!=='boolean'||!Array.isArray(captures)||captures.length>16)return false;
  if(ack&&captures.length)return false;
  const seen=new Set();
  for(const capture of captures){
    if(!capture||typeof capture!=='object'||Array.isArray(capture))return false;
    const keys=['placeholder','value',...(Object.hasOwn(capture,'key_hint')?['key_hint']:[])];
    if(!exactKeys(capture,keys)||!string(capture.placeholder,256)||!secretValue(capture.value))return false;
    if(Object.hasOwn(capture,'key_hint')&&!string(capture.key_hint,128))return false;
    if(seen.has(capture.placeholder))return false;
    seen.add(capture.placeholder);
    if(content.split(capture.placeholder).length-1!==1)return false;
  }
  return true;
}
function validSecretInput(command){
  if(typeof command.content!=='string'||command.content.length>100000)return false;
  const captures=command.secret_captures??[];
  const ack=command.plaintext_secret_ack??false;
  if(ack&&!command.content)return false;
  return validCaptures(command.content,captures,ack);
}
// MCP declarations are structured data, never a resolved credential. A
// reference names an environment variable; the runtime resolves it at launch.
// These checks are the IPC shape boundary, not the authority: the runtime
// validates names, URLs, transport exclusivity and references again.
const MCP_ACTIONS=new Set(['list','reload','reconnect','add','update','remove','set_enabled']);
function mcpName(value){return string(value,64)&&/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(value);}
function mcpRef(value){
  return !!value&&typeof value==='object'&&!Array.isArray(value)&&exactKeys(value,['key','source'])
    &&string(value.key,256)&&/^[A-Za-z0-9_][A-Za-z0-9_-]*$/.test(value.key)
    &&string(value.source,256)&&/^[A-Z_][A-Z0-9_]*$/.test(value.source);
}
function mcpRefs(value){return Array.isArray(value)&&value.length<=64&&value.every(mcpRef);}
function mcpUrl(value){
  if(!string(value,2048)||!/^https?:\/\//.test(value)||/\s/.test(value))return false;
  try{
    const url=new URL(value);
    return (url.protocol==='http:'||url.protocol==='https:')&&!url.username&&!url.password&&!url.search;
  }catch{return false;}
}
function mcpSpec(value){
  if(!value||typeof value!=='object'||Array.isArray(value))return false;
  const keys=['name','transport','command','args','env','url','headers','bearer_token_env','enabled'];
  if(Object.keys(value).some(key=>!keys.includes(key)))return false;
  if(!mcpName(value.name)||!['stdio','streamable_http'].includes(value.transport))return false;
  if(value.enabled!==undefined&&typeof value.enabled!=='boolean')return false;
  if(value.args!==undefined&&(!Array.isArray(value.args)||value.args.length>256||value.args.some(arg=>!string(arg,8192))))return false;
  const absent=v=>v===undefined||v===null;
  if(value.transport==='stdio'){
    if(!string(value.command,4096)||!value.command.trim())return false;
    if(!absent(value.url))return false;
    if(value.headers!==undefined&&(!Array.isArray(value.headers)||value.headers.length))return false;
    if(!absent(value.bearer_token_env))return false;
    if(value.env!==undefined&&!mcpRefs(value.env))return false;
  }else{
    if(!mcpUrl(value.url))return false;
    if(!absent(value.command))return false;
    if(value.args!==undefined&&(!Array.isArray(value.args)||value.args.length))return false;
    if(value.env!==undefined&&(!Array.isArray(value.env)||value.env.length))return false;
    if(value.headers!==undefined&&!mcpRefs(value.headers))return false;
    if(!absent(value.bearer_token_env)&&!(string(value.bearer_token_env,256)&&/^[A-Z_][A-Z0-9_]*$/.test(value.bearer_token_env)))return false;
  }
  return true;
}
function validMcpRequest(request){
  if(!request||typeof request!=='object'||Array.isArray(request)||!MCP_ACTIONS.has(request.action))return false;
  if(JSON.stringify(request).length>200000)return false;
  switch(request.action){
    case 'list': case 'reload': return exactKeys(request,['action']);
    case 'reconnect': case 'remove': return exactKeys(request,['action','server'])&&mcpName(request.server);
    case 'set_enabled': return exactKeys(request,['action','server','enabled'])&&mcpName(request.server)&&typeof request.enabled==='boolean';
    case 'add': return exactKeys(request,['action','spec'])&&mcpSpec(request.spec);
    case 'update': return exactKeys(request,['action','original_name','spec'])&&mcpName(request.original_name)&&mcpSpec(request.spec);
  }
  return false;
}
const REVIEW_SCOPE_KINDS=new Set(['auto','current_task','workspace','project','session','commit','branch','paths']);
// The runtime's durable review identity (`review-<uuid>`). The renderer only
// echoes an id it received; the boundary refuses a name of its own choosing.
function reviewId(value){return typeof value==='string'&&value.length>7&&value.length<=128&&value.startsWith('review-')&&/^[A-Za-z0-9._:-]+$/.test(value);}
function reviewRev(value){return typeof value==='string'&&value.trim().length>0&&value.length<=200&&!value.startsWith('-')&&!/[\u0000-\u001f\u007f]/.test(value);}
// The runtime bounds the focus in UTF-8 bytes; counting code units here would
// admit a multi-byte focus the runtime then refuses.
function utf8Bytes(value){let bytes=0;for(const char of String(value??'')){const code=char.codePointAt(0);bytes+=code<=0x7f?1:code<=0x7ff?2:code<=0xffff?3:4;}return bytes;}
// The object a review may name. Shapes mirror the Rust `UiReviewScope` wire
// form; a Desktop client can only review the selected session, so a named
// session id is not representable. Paths stay workspace-relative.
function reviewScope(value){
  if(!value||typeof value!=='object'||Array.isArray(value)||!REVIEW_SCOPE_KINDS.has(value.kind))return false;
  switch(value.kind){
    case 'auto': case 'current_task': case 'workspace': case 'project': return exactKeys(value,['kind']);
    case 'session': return exactKeys(value,['kind'])||(exactKeys(value,['kind','session_id'])&&value.session_id===null);
    case 'commit': return exactKeys(value,['kind','rev'])&&reviewRev(value.rev);
    case 'branch': return exactKeys(value,['kind','base'])&&reviewRev(value.base);
    case 'paths': {
      if(!exactKeys(value,['kind','paths'])||!Array.isArray(value.paths)||value.paths.length<1||value.paths.length>50)return false;
      return value.paths.every(path=>typeof path==='string'&&path.length>0&&path.length<=500&&!path.startsWith('/')&&!path.startsWith('\\')&&!path.includes('\0')&&!path.split('/').includes('..'));
    }
  }
  return false;
}
// Cross-session memory. The runtime projects two scopes; a file is addressed
// by the scope-relative `/` spelling its listing produced. The store re-checks
// the path, the byte bound and the BLAKE3 digest, so this boundary only refuses
// shapes a listing could never contain.
const MEMORY_SCOPES=new Set(['global','workspace']);
function memoryScope(value){return MEMORY_SCOPES.has(value);}
function memoryPath(value){
  return typeof value==='string'&&value.length>0&&value.length<=1024
    &&!value.startsWith('/')&&!value.includes('\\')&&!/[\u0000-\u001f\u007f]/.test(value)
    &&value.split('/').every(part=>part.length>0&&part!=='.'&&part!=='..');
}
// A forget carries the exact 64-hex digest of the previewed bytes. The store
// refuses a changed file; a malformed digest could never bind to one.
function memoryHash(value){return typeof value==='string'&&/^[0-9a-fA-F]{64}$/.test(value);}
// A fact line (or its replacement) is one line of user text inside a memory
// note; the store locates whole lines and refuses newlines.
const MEMORY_FACT_BYTES=8*1024;
function memoryFact(value){
  return typeof value==='string'&&value.trim().length>0&&utf8Bytes(value)<=MEMORY_FACT_BYTES
    &&!/[\n\r\u0000]/.test(value);
}
// A promotion target directory is a relative Vault directory like the default
// `03-Knowledge`; the runtime validates the layout again.
function memoryDirectory(value){
  return typeof value==='string'&&value.length>0&&value.length<=512
    &&!value.startsWith('/')&&!value.includes('\\')&&!/[\u0000-\u001f\u007f]/.test(value)
    &&value.split('/').every(part=>part.length>0&&part!=='.'&&part!=='..');
}
function memoryPromotePaths(value){
  return Array.isArray(value)&&value.length>0&&value.length<=32&&value.every(memoryPath);
}
function memoryPromotion(command){
  return memoryPromotePaths(command.paths)
    &&nonblank(command.title)&&[...command.title].length<=200&&!/[\u0000-\u001f\u007f]/.test(command.title)
    &&typeof command.content==='string'&&command.content.trim().length>0&&utf8Bytes(command.content)<=64*1024
    &&(command.directory===undefined||command.directory===null||memoryDirectory(command.directory));
}
const MEMORY_DREAM_ACTIONS=new Set(['status','pause','resume','cancel']);
function memoryQuery(command,keys,sessionId){
  return exactKeys(command,keys)&&nonblank(command.session_id)&&command.session_id===sessionId
    &&string(command.query_id,256)&&command.query_id.trim().length>0;
}
// MindSpace Knowledge Space commands. These are typed, bounded requests over
// the selected session's stream; the Rust bridge and Runtime still re-check
// identities, hashes, authorization, CAS and filesystem boundaries.
const MINDSPACE_ID=/^[A-Za-z0-9_.-]{1,128}$/;
const MINDSPACE_HASH=/^[0-9a-f]{64}$/;
const MINDSPACE_PROPOSAL_ACTIONS=new Set(['approve','reject','defer','resume']);
const MINDSPACE_ISSUE_ACTIONS=new Set(['resolve','defer','ignore','reopen']);
function msId(value){return typeof value==='string'&&MINDSPACE_ID.test(value);}
function msHash(value){return typeof value==='string'&&MINDSPACE_HASH.test(value);}
function msOptional(command,key,check){
  if(!Object.hasOwn(command,key)||command[key]===undefined||command[key]===null)return true;
  return check(command[key]);
}
function msKeys(command,required,optional=[]){
  return Object.keys(command).every(key=>required.includes(key)||optional.includes(key))
    && required.every(key=>Object.hasOwn(command,key)&&command[key]!==undefined);
}
function msQueryId(command){return string(command.query_id,256)&&command.query_id.trim().length>0;}
function msBase(command,required,optional=[]){
  return msKeys(command,['type','session_id','query_id',...required],['space_id',...optional])
    && nonblank(command.session_id)&&msQueryId(command)
    && msOptional(command,'space_id',msId);
}
function msNoSpaceBase(command,required,optional=[]){
  return msKeys(command,['type','session_id','query_id',...required],optional)
    && nonblank(command.session_id)&&msQueryId(command);
}
function msFilter(value){return string(value,32)&&/^[a-z0-9_]+$/.test(value);}
function msDirectory(value){return string(value,512)&&!/[\u0000-\u001f\u007f]/.test(value);}
function msFilename(value){return typeof value==='string'&&value.trim().length>0&&[...value].length<=80&&utf8Bytes(value)<=512&&!/[\u0000-\u001f\u007f]/.test(value);}
function msReason(value){return typeof value==='string'&&[...value].length<=2000;}
function msAssetPath(value){return typeof value==='string'&&value.trim().length>0&&value.length<=4096&&utf8Bytes(value)<=4096&&!/[\u0000-\u001f\u007f]/.test(value)&&/^(\/|[A-Za-z]:[\\/])/.test(value);}
function msAssetId(value){return typeof value==='string'&&msId(value);}
function msVisualTaskId(value){return typeof value==='string'&&/^vst_[0-9a-z]{26}$/.test(value);}
function msBackupId(value){return typeof value==='string'&&/^[A-Za-z0-9_-]{1,96}$/.test(value);}
function msTimestamp(value){return typeof value==='string'&&value.length<=64&&!/[\u0000-\u001f\u007f]/.test(value)&&!Number.isNaN(Date.parse(value));}
function msVisualPages(value){
  if(!Array.isArray(value)||value.length<1||value.length>200)return false;
  const seen=new Set();
  for(const page of value){if(!Number.isInteger(page)||page<1||page>2000||seen.has(page))return false;seen.add(page);}
  return true;
}
function msVisualPageRange(value){
  if(!value||typeof value!=='object'||Array.isArray(value)||!exactKeys(value,['start','end']))return false;
  return Number.isInteger(value.start)&&Number.isInteger(value.end)&&value.start>=1&&value.end>=value.start&&value.end<=2000&&(value.end-value.start+1)<=200;
}
function msPage(command,required,optional){
  return msBase(command,required,['limit','offset',...(optional??[])])
    && msOptional(command,'limit',value=>Number.isInteger(value)&&value>=1&&value<=200)
    && msOptional(command,'offset',value=>Number.isInteger(value)&&value>=0&&value<=1000000);
}
function validMindspaceCommand(command){
  const keys=Object.keys(command);
  switch(command.type){
    case 'configure_mind_space':
      return msNoSpaceBase(command,['create','name','vault_path','state_path'])
        && typeof command.create==='boolean' && typeof command.name==='string'
        && (!command.create || nonblank(command.name)) && [...command.name].length<=128
        && !/[\u0000-\u001f\u007f]/.test(command.name)
        && msAssetPath(command.vault_path) && msAssetPath(command.state_path);
    case 'query_mind_space':
      return msBase(command,[],[]);
    case 'list_mind_space_nodes':
      return msPage(command,[],['directory'])
        && msOptional(command,'directory',msDirectory);
    case 'read_mind_space_node':
      return msBase(command,['node_id'],['max_content_bytes','links_offset'])
        && msOptional(command,'links_offset',value=>Number.isInteger(value)&&value>=0&&value<=0xffffffff)
        && msId(command.node_id)
        && msOptional(command,'max_content_bytes',value=>Number.isInteger(value)&&value>=1&&value<=256*1024);
    case 'read_mind_space_revision':
      return msBase(command,['node_id','revision_id'],[])
        && msId(command.node_id)&&msId(command.revision_id);
    case 'search_mind_space':
      return msPage(command,['query'],[])&&typeof command.query==='string'
        &&command.query.trim().length>0&&[...command.query].length<=200
        &&msOptional(command,'limit',value=>Number.isInteger(value)&&value>=1&&value<=100);
    case 'query_mind_space_graph':
      return msBase(command,[],['max_nodes','max_edges'])
        && msOptional(command,'max_nodes',value=>Number.isInteger(value)&&value>=1&&value<=2000)
        && msOptional(command,'max_edges',value=>Number.isInteger(value)&&value>=1&&value<=6000);
    case 'list_mind_space_proposals':
      return msPage(command,[],['state'])
        && msOptional(command,'state',msFilter);
    case 'read_mind_space_proposal':
      return msBase(command,['proposal_id'],[])&&msId(command.proposal_id);
    case 'decide_mind_space_proposal':
      return msBase(command,['proposal_id','action','expected_content_hash'],['reason'])
        && msId(command.proposal_id)
        && MINDSPACE_PROPOSAL_ACTIONS.has(command.action)
        && msHash(command.expected_content_hash)
        && msOptional(command,'reason',msReason);
    case 'commit_mind_space_proposal':
      return msBase(command,['proposal_id','expected_content_hash'],[])
        && msId(command.proposal_id)&&msHash(command.expected_content_hash);
    case 'list_mind_space_issues':
      return msPage(command,[],['status','kind'])
        && msOptional(command,'status',msFilter)
        && msOptional(command,'kind',msFilter);
    case 'read_mind_space_issue':
      return msBase(command,['issue_id'],[])&&msId(command.issue_id);
    case 'decide_mind_space_issue':
      return msBase(command,['issue_id','issue_revision','action'],['reason'])
        && msId(command.issue_id)
        && Number.isSafeInteger(command.issue_revision)&&command.issue_revision>0
        && MINDSPACE_ISSUE_ACTIONS.has(command.action)
        && msOptional(command,'reason',msReason);
    case 'reassess_mind_space_issue':
      return msBase(command,['issue_id','issue_revision'],[])
        && msId(command.issue_id)
        && Number.isSafeInteger(command.issue_revision)&&command.issue_revision>0;
    case 'create_mind_space_note':
      return msBase(command,['title','content'],['directory','filename'])
        && msOptional(command,'directory',msDirectory)
        && msOptional(command,'filename',msFilename)
        && typeof command.title==='string'&&command.title.trim().length>0
        && [...command.title].length<=200
        && typeof command.content==='string'&&command.content.trim().length>0
        && utf8Bytes(command.content)<=256*1024;
    case 'update_mind_space_note':
      return msBase(command,['node_id','content','expected_content_hash','expected_revision_id'],[])
        && msId(command.node_id)
        && typeof command.content==='string'&&command.content.trim().length>0
        && utf8Bytes(command.content)<=256*1024
        && msHash(command.expected_content_hash)&&msId(command.expected_revision_id);
    case 'create_mind_space_directory':
      return msBase(command,['name'],['parent'])
        && msOptional(command,'parent',msDirectory)
        && typeof command.name==='string'&&command.name.trim().length>0
        && utf8Bytes(command.name)<=128&&!/[\0/\\]/.test(command.name);
    case 'rename_mind_space_node':
      return msBase(command,['node_id','new_name'],['expected_content_hash','expected_revision_id'])
        && msId(command.node_id)
        && typeof command.new_name==='string'&&command.new_name.trim().length>0
        && utf8Bytes(command.new_name)<=256&&!/[\0/\\]/.test(command.new_name)
        && msOptional(command,'expected_content_hash',msHash)
        && msOptional(command,'expected_revision_id',msId);
    case 'move_mind_space_node':
      return msBase(command,['node_id','target_directory'],['expected_content_hash','expected_revision_id'])
        && msId(command.node_id)&&msDirectory(command.target_directory)
        && msOptional(command,'expected_content_hash',msHash)
        && msOptional(command,'expected_revision_id',msId);
    case 'rename_mind_space_directory':
      return msBase(command,['directory','new_name'],[])
        && msDirectory(command.directory)
        && typeof command.new_name==='string'&&command.new_name.trim().length>0
        && utf8Bytes(command.new_name)<=128&&!/[\0/\\]/.test(command.new_name);
    case 'move_mind_space_directory':
      return msBase(command,['directory','target_parent'],[])
        && msDirectory(command.directory)&&msDirectory(command.target_parent);
    case 'delete_mind_space_node':
      return msBase(command,['node_id'],['expected_content_hash','expected_revision_id'])
        && msId(command.node_id)
        && msOptional(command,'expected_content_hash',msHash)
        && msOptional(command,'expected_revision_id',msId);
    case 'delete_mind_space_directory':
      return msBase(command,['directory'],[])&&msDirectory(command.directory);
    case 'restore_mind_space_trash':
      return msBase(command,['trash_id'],[])&&msId(command.trash_id)&&command.trash_id.startsWith('op_');
    case 'restore_mind_space_revision':
      return msBase(command,['node_id','revision_id','expected_content_hash','expected_revision_id'],[])
        && msId(command.node_id)&&msId(command.revision_id)
        && msHash(command.expected_content_hash)&&msId(command.expected_revision_id);
    case 'set_mind_space_auto_commit':
      return msBase(command,['enabled'],[])&&typeof command.enabled==='boolean';
    case 'query_mind_space_health':
      return msBase(command,[],[]);
    case 'preview_mind_space_layout_migration':
      return msBase(command,[],[]);
    case 'apply_mind_space_layout_migration':
      return msBase(command,['expected_plan_hash'],[])&&msHash(command.expected_plan_hash);
    case 'reassess_mind_space_proposal':
      return msBase(command,['proposal_id','expected_content_hash'],[])
        && msId(command.proposal_id)&&msHash(command.expected_content_hash);
    case 'list_mind_space_assets':
      return msPage(command,[],['parse_status'])
        && msOptional(command,'parse_status',msFilter);
    case 'read_mind_space_asset':
      return msBase(command,['asset_id'],['max_original_bytes','max_chunks'])
        && msAssetId(command.asset_id)
        && msOptional(command,'max_original_bytes',value=>Number.isInteger(value)&&value>=0&&value<=8*1024*1024)
        && msOptional(command,'max_chunks',value=>Number.isInteger(value)&&value>=1&&value<=200);
    case 'search_mind_space_assets':
      return msPage(command,['query'],[])
        && typeof command.query==='string'&&command.query.trim().length>0
        &&[...command.query].length<=200
        &&msOptional(command,'limit',value=>Number.isInteger(value)&&value>=1&&value<=100);
    case 'import_mind_space_asset':
      return msBase(command,['path'],['reference_only'])
        && msAssetPath(command.path)
        && msOptional(command,'reference_only',value=>typeof value==='boolean');
    case 'retry_mind_space_asset':
      return msBase(command,['asset_id'],[])&&msAssetId(command.asset_id);
    case 'extract_mind_space_asset':
      return msBase(command,['asset_id'],[])&&msAssetId(command.asset_id);
    case 'forget_mind_space_asset':
      return msBase(command,['asset_id','expected_content_hash'],['remove_original'])
        && msAssetId(command.asset_id)&&msHash(command.expected_content_hash)
        && msOptional(command,'remove_original',value=>typeof value==='boolean');
    case 'propose_mind_space_asset':
      return msBase(command,['asset_id'],['focus'])
        && msAssetId(command.asset_id)
        && msOptional(command,'focus',value=>typeof value==='string'&&[...value].length<=200&&!/[\u0000-\u001f\u007f]/.test(value));
    case 'request_mind_space_visual_analysis':
      return msBase(command,['asset_id','expected_content_hash','kind'],['pages','page_range','all_pages','model','question','consent','reanalyze','allow_unknown_remote_retry','operation_id'])
        && msAssetId(command.asset_id)
        && msHash(command.expected_content_hash)
        && ['ocr','understand'].includes(command.kind)
        && msOptional(command,'pages',msVisualPages)
        && msOptional(command,'page_range',msVisualPageRange)
        && msOptional(command,'all_pages',value=>typeof value==='boolean')
        && msOptional(command,'model',value=>typeof value==='string'&&value.length>0&&value.length<=128&&!/[\u0000-\u001f\u007f]/.test(value)&&value.includes('/'))
        && msOptional(command,'question',value=>typeof value==='string'&&[...value].length<=500&&!/[\u0000-\u001f\u007f]/.test(value))
        && msOptional(command,'consent',value=>typeof value==='boolean')
        && msOptional(command,'reanalyze',value=>typeof value==='boolean')
        && msOptional(command,'allow_unknown_remote_retry',value=>typeof value==='boolean')
        && msOptional(command,'operation_id',value=>typeof value==='string'&&/^[A-Za-z0-9_.-]{1,128}$/.test(value));
    case 'consent_mind_space_visual_analysis':
      return msBase(command,['asset_id','task_id','expected_content_hash'],[])
        && msAssetId(command.asset_id)
        && msVisualTaskId(command.task_id)
        && msHash(command.expected_content_hash);
    case 'cancel_mind_space_visual_analysis':
      return msBase(command,['asset_id'],['task_id'])
        && msAssetId(command.asset_id)
        && msOptional(command,'task_id',msVisualTaskId);
    case 'query_mind_space_backups':
      return msBase(command,[],[]);
    case 'create_mind_space_backup':
      return msBase(command,[],[]);
    case 'verify_mind_space_backup':
      return msBase(command,['backup_id'],[])&&msBackupId(command.backup_id);
    case 'preview_mind_space_restore':
    case 'apply_mind_space_restore':
      return msBase(command,['backup_id'],['replace_existing','allow_forget_revival'])
        && msBackupId(command.backup_id)
        && msOptional(command,'replace_existing',value=>typeof value==='boolean')
        && msOptional(command,'allow_forget_revival',value=>typeof value==='boolean');
    case 'query_mind_space_cutover':
    case 'apply_mind_space_cutover':
      return msNoSpaceBase(command,['direction'],[])
        && ['to_mind_space','to_legacy'].includes(command.direction);
    case 'query_mind_space_usage':
      return msNoSpaceBase(command,[],['since','until'])
        && msOptional(command,'since',msTimestamp)
        && msOptional(command,'until',msTimestamp);
    // Memory management from the MindSpace window uses the same typed memory
    // commands as the chat overlay. Shapes are bounded here; scope, hash,
    // authorization and storage stay with the runtime.
    case 'query_memory':
      return msNoSpaceBase(command,[],[]);
    case 'read_memory_file':
      return msNoSpaceBase(command,['scope','path'],[])
        && memoryScope(command.scope) && memoryPath(command.path);
    case 'remember_memory':
      return msNoSpaceBase(command,['content'],[])
        && typeof command.content==='string' && command.content.trim().length>0
        && utf8Bytes(command.content)<=64*1024;
    case 'run_memory_dream':
      return msNoSpaceBase(command,['batch'],[]) && typeof command.batch==='boolean';
    case 'flush_memory':
      return msNoSpaceBase(command,[],[]);
    case 'toggle_memory':
      return msNoSpaceBase(command,['enabled'],[]) && typeof command.enabled==='boolean';
    case 'forget_memory':
      return msNoSpaceBase(command,['scope','path','content_hash'],[])
        && memoryScope(command.scope) && memoryPath(command.path) && memoryHash(command.content_hash);
    case 'correct_memory_fact':
      return msNoSpaceBase(command,['path','fact','new_fact'],[])
        && memoryPath(command.path) && memoryFact(command.fact) && memoryFact(command.new_fact);
    case 'forget_memory_fact':
      return msNoSpaceBase(command,['scope','path','content_hash','fact'],[])
        && memoryScope(command.scope) && memoryPath(command.path)
        && memoryHash(command.content_hash) && memoryFact(command.fact);
    case 'archive_memory':
    case 'restore_memory':
      return msNoSpaceBase(command,['path'],[]) && memoryPath(command.path);
    case 'promote_memory':
      return msNoSpaceBase(command,['paths','title','content'],['directory']) && memoryPromotion(command);
    case 'control_memory_dream':
      return msNoSpaceBase(command,['action'],[]) && MEMORY_DREAM_ACTIONS.has(command.action);
    case 'reindex_memory':
      return msNoSpaceBase(command,[],[]);
    default:
      return false;
  }
}
function validateEnvelope(envelope,authorizeAttachment){
  if(!envelope||!string(envelope.command_id)||!string(envelope.session_id)||typeof envelope.issued_at!=='string'||!Number.isFinite(Date.parse(envelope.issued_at)))throw new Error('Invalid command envelope');
  const command=envelope.command;
  if(!command||!allowed.has(command.type))throw new Error('Unsupported Desktop command');
  if(command.type.startsWith('query_mind_space')||command.type.startsWith('list_mind_space')||command.type.startsWith('read_mind_space')||command.type.startsWith('search_mind_space')||command.type.startsWith('decide_mind_space')||command.type.startsWith('commit_mind_space')||command.type.startsWith('reassess_mind_space')||command.type.startsWith('create_mind_space')||command.type.startsWith('update_mind_space')||command.type.startsWith('restore_mind_space')||command.type.startsWith('set_mind_space')||command.type.startsWith('preview_mind_space')||command.type.startsWith('apply_mind_space')||command.type.startsWith('import_mind_space')||command.type.startsWith('retry_mind_space')||command.type.startsWith('extract_mind_space')||command.type.startsWith('forget_mind_space')||command.type.startsWith('propose_mind_space')||command.type.startsWith('request_mind_space_visual')||command.type.startsWith('consent_mind_space_visual')||command.type.startsWith('cancel_mind_space_visual')||command.type.startsWith('verify_mind_space')){
    if(!validMindspaceCommand(command)||command.session_id!==envelope.session_id)throw new Error('Invalid MindSpace command');
  }
  if(SNAPSHOT_VERSIONED_COMMANDS.includes(command.type)?(!Number.isSafeInteger(envelope.expected_version)||envelope.expected_version<0):envelope.expected_version!==null)throw new Error('Invalid snapshot version');
  if(command.session_id && command.session_id!==envelope.session_id)throw new Error('Session mismatch');
  if(['submit_message','steer_current_turn'].includes(command.type)&&((!string(command.content,100000)&&!(command.content===''&&Array.isArray(command.attachments)&&command.attachments.length>0))||command.session_id!==envelope.session_id))throw new Error('Invalid message');
  if(command.type==='submit_message'&&Object.keys(command).some(key=>!['type','session_id','content','attachments'].includes(key)))throw new Error('Invalid message fields');
  if(['cancel_child','query_child_history','submit_child_message'].includes(command.type)){
    const keys=command.type==='cancel_child'?['type','session_id','child_id']
      :command.type==='query_child_history'?['type','session_id','child_id','query_id']
      :['type','session_id','child_id','content'];
    if(Object.keys(command).some(key=>!keys.includes(key)))throw new Error('Invalid child command fields');
    if(!string(command.child_id,256)||/[\u0000-\u001f\u007f]/.test(command.child_id))throw new Error('Invalid child id');
    if(command.type==='query_child_history'&&command.query_id!==undefined&&!string(command.query_id,256))throw new Error('Invalid query id');
    if(command.type==='submit_child_message'&&(!string(command.content,100000)||!command.content.trim()))throw new Error('Invalid child message');
  }
  // A steer is a message too: pictures are part of the same append, so the
  // boundary validates them exactly like a normal message instead of letting
  // the runtime discover an unregistered ref.
  if(command.type==='steer_current_turn'){
    if(Object.keys(command).some(key=>!['type','session_id','content','attachments','message_id'].includes(key)))throw new Error('Invalid message fields');
    if(!string(command.content,100000))throw new Error('Invalid message');
    if(!command.content&&!(Array.isArray(command.attachments)&&command.attachments.length>0))throw new Error('Invalid message');
    if(command.message_id!==undefined&&!string(command.message_id,256))throw new Error('Invalid message id');
  }
  if(['submit_message','steer_current_turn'].includes(command.type)&&command.attachments!==undefined){
    if(Array.isArray(command.attachments)&&command.attachments.some(ref=>ref?.kind!=='image'))throw new Error('普通文件已上传，但当前 Runtime 不支持将其内容发送给模型；请移除附件后发送文字');
    if(!Array.isArray(command.attachments)||command.attachments.length>16||command.attachments.some(ref=>!validRef(ref)||!authorizeAttachment?.(envelope.session_id,ref)))throw new Error('Invalid or unregistered attachment');
    if(new Set(command.attachments.map(ref=>ref.id)).size!==command.attachments.length)throw new Error('Duplicate attachment');
  }
  if(['cancel_task','resume_task'].includes(command.type)){
    const keys=command.type==='resume_task'?['type','session_id','content']:['type','session_id'];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id)throw new Error('Invalid task command');
    if(command.type==='resume_task'&&!string(command.content,100000))throw new Error('Invalid continuation');
  }
  if(command.type==='cancel_current_turn'&&command.session_id!==envelope.session_id)throw new Error('Invalid cancellation');
  if(command.type==='interrupt_current_turn'
    &&(!exactKeys(command,['type','session_id','start_next'])
      ||!nonblank(command.session_id)
      ||command.session_id!==envelope.session_id
      ||typeof command.start_next!=='boolean'))throw new Error('Invalid interruption');
  // An explicit goal turn is a typed Runtime command. Its objective is user
  // text, bounded here; `require_new_turn` is the only optional field and is
  // a boolean, never inferred from prose.
  if(command.type==='run_goal'){
    const keys=Object.keys(command);
    if(!keys.includes('type')||!keys.includes('session_id')||!keys.includes('content')
      ||keys.some(key=>!['type','session_id','content','attachments','require_new_turn'].includes(key))
      ||!string(command.content,100000)||!command.content.trim()
      ||(command.require_new_turn!==undefined&&typeof command.require_new_turn!=='boolean'))throw new Error('Invalid goal command');
    if(command.attachments!==undefined&&(!Array.isArray(command.attachments)||command.attachments.length>16||command.attachments.some(ref=>ref?.kind!=='image'||!validRef(ref)||!authorizeAttachment?.(envelope.session_id,ref))))throw new Error('Invalid or unregistered attachment');
  }
  // Thinking is a session setting with a closed vocabulary; the Runtime maps
  // the level to the model's declared capability.
  if(command.type==='set_thinking_level'){
    const levels=['auto','off','minimal','low','medium','high','max'];
    if(!exactKeys(command,['type','session_id','level'])
      ||(command.level!==null&&!levels.includes(command.level)))throw new Error('Invalid thinking level');
  }
  if(command.type==='cancel_background_task'&&(!exactKeys(command,['type','session_id','task_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!nonblank(command.task_id)))throw new Error('Invalid background task cancellation');
  // The epoch budget is a read-only query with the same correlation shape as
  // the other read answers: one session and one query id, nothing else.
  if(command.type==='query_budget'&&!memoryQuery(command,['type','session_id','query_id'],envelope.session_id))throw new Error('Invalid budget query');
  if(command.type==='query_usage'&&(!memoryQuery(command,['type','session_id','query_id','scope','utc_offset_minutes'],envelope.session_id)
      ||command.scope!=='session'||command.utc_offset_minutes!==0))throw new Error('Invalid session usage query');
  if(command.type==='approval_decision'&&(!exactKeys(command,['type','request_id','decision','session_id'])||!string(command.request_id)||!decisions.has(command.decision)||!nonblank(command.session_id)||command.session_id!==envelope.session_id))throw new Error('Invalid approval decision');
  // A user shell is the person's own direct execution (`!command`), never a
  // model message. The renderer names the selected session and the exact
  // command; the Runtime re-validates admission, cwd, sandbox and the one
  // foreground execution slot.
  if(command.type==='run_user_shell'){
    if(!exactKeys(command,['type','session_id','command'])||!nonblank(command.session_id)
      ||command.session_id!==envelope.session_id
      ||typeof command.command!=='string'||!command.command.trim()||command.command.length>65536)throw new Error('Invalid user shell command');
  }
  if(command.type==='run_interactive_shell'){
    if(!exactKeys(command,['type','session_id','command','cols','rows'])||!nonblank(command.session_id)
      ||command.session_id!==envelope.session_id
      ||typeof command.command!=='string'||!command.command.trim()||command.command.length>65536
      ||![command.cols,command.rows].every(value=>Number.isInteger(value)&&value>=1&&value<=1000))throw new Error('Invalid interactive user shell command');
  }
  if(command.type==='definition_trust_decision'){
    // A trust answer is bound to the exact waiter and the session that owns
    // it. The Runtime refuses a mismatched answer; the IPC boundary refuses
    // to build one in the first place.
    if(!exactKeys(command,['type','request_id','decision','session_id'])||!nonblank(command.request_id)||command.request_id.length>256||!['allow_once','trust_current_version','deny'].includes(command.decision)||!nonblank(command.session_id)||command.session_id!==envelope.session_id)throw new Error('Invalid definition trust decision');
  }
  if(command.type==='submit_user_input'){
    // Captures ride beside the message; the runtime is the authority that
    // takes custody and replaces placeholders. A plaintext acknowledgement is
    // a different decision and never travels with captures.
    if(!exactKeys(command,['type','session_id','content','attachments','secret_captures','plaintext_secret_ack'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!validSecretInput(command))throw new Error('Invalid secret submission');
    if(!Array.isArray(command.attachments)||command.attachments.length>16||command.attachments.some(ref=>ref?.kind!=='image'||!validRef(ref)||!authorizeAttachment?.(envelope.session_id,ref)))throw new Error('Invalid or unregistered attachment');
    if(!command.content&&!command.attachments.length)throw new Error('Empty secret submission');
  }
  if(command.type==='steer_user_input'){
    const keys=['type','session_id','content','secret_captures','plaintext_secret_ack',...(Object.hasOwn(command,'attachments')?['attachments']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!command.content||!validSecretInput(command))throw new Error('Invalid secret steer');
    if(command.attachments!==undefined&&(!Array.isArray(command.attachments)||command.attachments.length>16||command.attachments.some(ref=>ref?.kind!=='image'||!validRef(ref)||!authorizeAttachment?.(envelope.session_id,ref))))throw new Error('Invalid or unregistered attachment');
  }
  if(command.type==='capture_secret'){
    const keys=['type','session_id','request_id','value',...(Object.hasOwn(command,'key_hint')?['key_hint']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!string(command.request_id,256)||!secretValue(command.value)||(Object.hasOwn(command,'key_hint')&&!string(command.key_hint,128)))throw new Error('Invalid secret capture');
  }
  if(command.type==='revoke_secret'){
    if(!exactKeys(command,['type','session_id','secret_ref'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!secretRef(command.secret_ref))throw new Error('Invalid secret revoke');
  }
  if(command.type==='answer_clarification'){
    if(Object.keys(command).some(key=>!['type','request_id','answer','attachments','session_id'].includes(key))||!string(command.request_id,256)||typeof command.answer!=='string'||command.answer.length>100000)throw new Error('Invalid clarification');
    if(command.attachments!==undefined&&(!Array.isArray(command.attachments)||command.attachments.length>16||command.attachments.some(ref=>ref?.kind!=='image'||!validRef(ref)||!authorizeAttachment?.(envelope.session_id,ref))))throw new Error('Invalid or unregistered attachment');
    // An empty answer with no attachments is the explicit skip, the same
    // contract the TUI's Esc sends; the runtime settles it as `skipped`.
    // An answer made only of pictures is still a real answer.
  }
  if(command.type==='query_session_history'&&command.session_id!==envelope.session_id)throw new Error('Invalid history query');
  if(command.type==='query_tool_output'){
    // The renderer names a call, a part index and a byte window — never a
    // path. The Runtime resolves the stored result and serves only its own
    // artifact store, so this boundary only has to keep the request well
    // formed and bounded.
    const keys=['type','session_id','query_id','call_id','offset','max_bytes',...(Object.hasOwn(command,'index')?['index']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!string(command.query_id,256)||!nonblank(command.call_id)||command.call_id.length>256||!/^[A-Za-z0-9_.:-]+$/.test(command.call_id)||!Number.isSafeInteger(command.offset)||command.offset<0||command.offset>1073741824||!Number.isInteger(command.max_bytes)||command.max_bytes<1||command.max_bytes>262144)throw new Error('Invalid tool output query');
    if(Object.hasOwn(command,'index')&&(!Number.isInteger(command.index)||command.index<0||command.index>1024))throw new Error('Invalid tool output part');
  }
  if(['list_skills','get_skill','query_context','query_observability'].includes(command.type)){
    const keys=['type','session_id','query_id',...(command.type==='get_skill'?['name']:[]),...(command.type==='query_observability'?['center_seq','before','after']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!nonblank(command.query_id))throw new Error('Invalid settings query');
    // A Skill name is a directory identity, not prose: one bounded path
    // component. The Runtime still resolves it against its own registry; the
    // IPC boundary only refuses a shape it could never address.
    if(command.type==='get_skill'&&(typeof command.name!=='string'||!command.name||command.name.length>64||command.name.startsWith('.')||!/^[A-Za-z0-9._-]+$/.test(command.name)))throw new Error('Invalid skill name');
    if(command.type==='query_observability'&&(!(command.center_seq===null||(Number.isSafeInteger(command.center_seq)&&command.center_seq>=0))||![command.before,command.after].every(value=>Number.isInteger(value)&&value>=0&&value<=100)))throw new Error('Invalid observability window');
  }
  if(command.type==='manage_schedule'){
    if(!exactKeys(command,['type','requester_session_id','query_id','request'])||!nonblank(command.requester_session_id)||command.requester_session_id!==envelope.session_id||!string(command.query_id,256)||!command.request||typeof command.request!=='object'||Array.isArray(command.request)||!string(command.request.action,32)||JSON.stringify(command.request).length>200000)throw new Error('Invalid schedule command');
  }
  if(command.type==='manage_mcp'){
    // The runtime is the sole MCP authority. The renderer names the selected
    // session and a structured request; it never supplies a resolved secret or
    // a file path. A request for another session is not representable.
    if(!exactKeys(command,['type','requester_session_id','query_id','request'])||!nonblank(command.requester_session_id)||command.requester_session_id!==envelope.session_id||!string(command.query_id,256)||!validMcpRequest(command.request))throw new Error('Invalid MCP management request');
  }
  if(command.type==='run_review'){
    // Review is an explicit, read-only investigation. The renderer names one
    // object the selected session can already see plus the words the person
    // typed; it never names another session, a path outside the workspace or
    // a resolved credential. The Rust bridge and the runtime revalidate the
    // same facts before anything starts.
    const keys=['type','session_id','focus','scope',...(Object.hasOwn(command,'model')?['model']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||typeof command.focus!=='string'||utf8Bytes(command.focus)>8*1024||!reviewScope(command.scope))throw new Error('Invalid review request');
    if(Object.hasOwn(command,'model')&&(!exactKeys(command.model,['provider','model'])||!nonblank(command.model.provider)||command.model.provider.length>256||!nonblank(command.model.model)||command.model.model.length>256))throw new Error('Invalid review model');
  }
  if(command.type==='cancel_review'){
    if(!exactKeys(command,['type','session_id','review_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!reviewId(command.review_id))throw new Error('Invalid review cancellation');
  }
  if(command.type==='query_review_report'){
    if(!exactKeys(command,['type','session_id','review_id','query_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!reviewId(command.review_id)||!string(command.query_id,256))throw new Error('Invalid review report query');
  }
  if(command.type==='list_reviews'||command.type==='query_review_scopes'){
    if(!exactKeys(command,['type','session_id','query_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!string(command.query_id,256))throw new Error('Invalid review history query');
  }
  if(command.type==='request_diff'&&(!exactKeys(command,Object.hasOwn(command,'query_id')?['type','session_id','query_id']:['type','session_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||(Object.hasOwn(command,'query_id')&&!nonblank(command.query_id))))throw new Error('Invalid diff query');
  if(command.type==='set_permission_profile'){
    const keys=['type','session_id','mode',...(Object.hasOwn(command,'contract')?['contract']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!['full_access','assisted','request_approval'].includes(command.mode))throw new Error('Invalid permission selection');
    if(Object.hasOwn(command,'contract')&&command.contract!=='v2')throw new Error('Invalid permission contract');
  }
  if(command.type==='btw'){
    if(!exactKeys(command,['type','session_id','question'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!nonblank(command.question)||utf8Bytes(command.question)>64*1024)throw new Error('Invalid side question');
  }
  if(['cancel_btw','recap','acknowledge_crash_window'].includes(command.type)&&(!exactKeys(command,['type','session_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id))throw new Error('Invalid session command');
  if(command.type==='restore_checkpoint'&&(!exactKeys(command,['type','session_id','checkpoint_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!nonblank(command.checkpoint_id)||command.checkpoint_id.length>256))throw new Error('Invalid checkpoint restore');
  if(command.type==='query_diagnostics'){
    const keys=['type','requester_session_id','query_id',...(Object.hasOwn(command,'locale')?['locale']:[])];
    if(!exactKeys(command,keys)||!nonblank(command.requester_session_id)||command.requester_session_id!==envelope.session_id||!string(command.query_id,256)||(Object.hasOwn(command,'locale')&&!['zh','en'].includes(command.locale)))throw new Error('Invalid diagnostics query');
  }
  // Cross-session memory: reads project durable state, writes are the
  // runtime's typed management commands. Only the selected session's stream
  // carries the answer, so a command for another session is not representable.
  if(command.type==='query_memory'||command.type==='flush_memory'){
    if(!memoryQuery(command,['type','session_id','query_id'],envelope.session_id))throw new Error('Invalid memory query');
  }
  if(command.type==='read_memory_file'){
    if(!memoryQuery(command,['type','session_id','query_id','scope','path'],envelope.session_id)||!memoryScope(command.scope)||!memoryPath(command.path))throw new Error('Invalid memory file read');
  }
  if(command.type==='remember_memory'){
    if(!memoryQuery(command,['type','session_id','query_id','content'],envelope.session_id)||typeof command.content!=='string'||!command.content.trim()||utf8Bytes(command.content)>64*1024)throw new Error('Invalid memory note');
  }
  if(command.type==='run_memory_dream'){
    if(!memoryQuery(command,['type','session_id','query_id','batch'],envelope.session_id)||typeof command.batch!=='boolean')throw new Error('Invalid memory dream');
  }
  if(command.type==='toggle_memory'){
    if(!memoryQuery(command,['type','session_id','query_id','enabled'],envelope.session_id)||typeof command.enabled!=='boolean')throw new Error('Invalid memory toggle');
  }
  if(command.type==='forget_memory'){
    if(!memoryQuery(command,['type','session_id','query_id','scope','path','content_hash'],envelope.session_id)||!memoryScope(command.scope)||!memoryPath(command.path)||!memoryHash(command.content_hash))throw new Error('Invalid memory forget');
  }
  if(command.type==='correct_memory_fact'){
    if(!memoryQuery(command,['type','session_id','query_id','path','fact','new_fact'],envelope.session_id)||!memoryPath(command.path)||!memoryFact(command.fact)||!memoryFact(command.new_fact))throw new Error('Invalid memory fact correction');
  }
  if(command.type==='forget_memory_fact'){
    if(!memoryQuery(command,['type','session_id','query_id','scope','path','content_hash','fact'],envelope.session_id)||!memoryScope(command.scope)||!memoryPath(command.path)||!memoryHash(command.content_hash)||!memoryFact(command.fact))throw new Error('Invalid memory fact forget');
  }
  if(command.type==='archive_memory'||command.type==='restore_memory'){
    if(!memoryQuery(command,['type','session_id','query_id','path'],envelope.session_id)||!memoryPath(command.path))throw new Error('Invalid memory lifecycle action');
  }
  if(command.type==='promote_memory'){
    const required=['type','session_id','query_id','paths','title','content'];
    const keys=Object.keys(command);
    if(!nonblank(command.session_id)||command.session_id!==envelope.session_id||!string(command.query_id,256)||!command.query_id.trim()
      ||!required.every(key=>Object.hasOwn(command,key))||keys.some(key=>!required.includes(key)&&key!=='directory')
      ||!memoryPromotion(command))throw new Error('Invalid memory promotion');
  }
  if(command.type==='control_memory_dream'){
    if(!memoryQuery(command,['type','session_id','query_id','action'],envelope.session_id)||!MEMORY_DREAM_ACTIONS.has(command.action))throw new Error('Invalid memory dream control');
  }
  if(command.type==='reindex_memory'){
    if(!memoryQuery(command,['type','session_id','query_id'],envelope.session_id))throw new Error('Invalid memory reindex');
  }
  // The product mode is a durable session fact written by the Runtime. The
  // renderer never states whether the switch succeeded — only which of the
  // three representable axes it is asking for. The deprecated `work_profile`
  // is accepted because the wire command requires it; it carries no authority.
  if(command.type==='set_product_axes'&&(!exactKeys(command,['type','session_id','work_profile','collaboration'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||!string(command.work_profile,64)||!['chat','plan','goal'].includes(command.collaboration)))throw new Error('Invalid collaboration selection');
  if(command.type==='confirm_plan'&&(!exactKeys(command,['type','session_id','content'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id||typeof command.content!=='string'||command.content.length>100000||!command.content.trim()))throw new Error('Invalid plan confirmation');
  if(['fork_session','compact_context'].includes(command.type)&&(!exactKeys(command,['type','session_id'])||!nonblank(command.session_id)||command.session_id!==envelope.session_id))throw new Error('Invalid session command');
  if(command.type==='compact_context'&&envelope.expected_version!==null)throw new Error('Invalid compaction envelope');
  if(['select_model','rename_session','archive_session','unarchive_session'].includes(command.type)){
    // Desktop acts on the selected session; the Rust bridge independently
    // binds the envelope to its current owner before delivering the command.
    const keys=command.type==='select_model'?['type','session_id','model']:command.type==='rename_session'?['type','session_id','name']:['type','session_id'];
    if(!exactKeys(command,keys)||!nonblank(command.session_id)||command.session_id!==envelope.session_id)throw new Error('Invalid session command');
    if(command.type==='rename_session'&&!nonblank(command.name))throw new Error('Invalid session name');
    if(command.type==='select_model'&&(!exactKeys(command.model,['provider','model'])||!nonblank(command.model.provider)||!nonblank(command.model.model)))throw new Error('Invalid model selection');
  }
}
// The MindSpace window has its own narrow IPC boundary: only typed MindSpace
// commands on the dedicated knowledge channel may cross it.
function validateMindspaceEnvelope(envelope){
  if(envelope?.session_id!=='mindspace:workspace')throw new Error('Invalid MindSpace channel');
  if(!envelope||!string(envelope.command_id)||!string(envelope.session_id)||typeof envelope.issued_at!=='string'||!Number.isFinite(Date.parse(envelope.issued_at)))throw new Error('Invalid command envelope');
  const command=envelope.command;
  if(!command||typeof command.type!=='string'||!validMindspaceCommand(command))throw new Error('Unsupported MindSpace command');
  if(command.session_id!==envelope.session_id)throw new Error('Session mismatch');
  if(envelope.expected_version!==null&&envelope.expected_version!==undefined)throw new Error('Invalid snapshot version');
}
module.exports={validateEnvelope,validateMindspaceEnvelope};
