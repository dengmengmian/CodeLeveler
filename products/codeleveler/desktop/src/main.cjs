const { app, BrowserWindow, WebContentsView, Menu, ipcMain, dialog, protocol, net, session, shell, clipboard, nativeImage, screen }=require('electron');
const { createElectronLifecycle,buildMenuTemplate }=require('./electron-lifecycle.cjs');
// Decide the instance policy before protocol, window or bridge initialization.
// Packaged builds are single-instance per userData directory; a secondary
// launch quits here and Electron asks the primary to restore its main window.
let activateMainWindow=()=>{};
const lifecycle=createElectronLifecycle({app,isPackaged:app.isPackaged,activate:()=>activateMainWindow()});
if(!lifecycle.acquired){
  app.quit();
}else{
const path=require('node:path');
const { pathToFileURL }=require('node:url');
const { randomUUID }=require('node:crypto');
const { existsSync,mkdtempSync,readFileSync,writeFileSync,realpathSync,rmSync,statSync }=require('node:fs');
const { spawn,execFile }=require('node:child_process');
const os=require('node:os');
const { Bridge }=require('./bridge.cjs');
const { validateEnvelope,validateMindspaceEnvelope }=require('./security.cjs');
const { ManualBrowser }=require('./browser.cjs');
const { installedCatalog,resolveTarget,applicationIcon }=require('./open-in-app.cjs');
const { RecentWorkspaceSelection,taskListOptions }=require('./workspace-selection.cjs');
const { AttachmentIngress }=require('./attachment-ingress.cjs');
const { copyText }=require('./clipboard-write.cjs');
const { createQuestionHandoff }=require('./mindspace-question-ipc.cjs');
const questions=createQuestionHandoff(openMainWindow);
const { WorkspaceFiles }=require('./workspace-files.cjs');
const managedWorkspace=require('./managed-workspace.cjs');
const { installTerminalIpc }=require('./terminal-ipc.cjs');
const { installUserShellIpc }=require('./user-shell-ipc.cjs');
const { installSideChat }=require('./side-chat-host.cjs');
const ipcContract=require('./ipc-contract.cjs');
const channelRegistrar=ipcContract.createRegistrar();
let closeTerminals=async()=>{};
let userShellIpc=null;
let sideChat=null;
protocol.registerSchemesAsPrivileged([{scheme:'leveler-desktop',privileges:{standard:true,secure:true,supportFetchAPI:true}}]);
// The source run uses the repository's brand asset for the Dock/window icon;
// a packaged app carries its own icon in the bundle and must ignore this path.
const brandIcon=path.join(__dirname,'../../../../assets/brand/codeleveler-desktop-icon-512.png');
let window,bridge,browser,mindspaceWindow=null;const folders=new Map();
let mindspaceSessionId=null,mindspaceSessionLoaded=false,openMindspaceSettings=false;
let quitApproved=false,quitPromptOpen=false,quitInspection=null;
let selectedSource=null;
let indexReadGeneration=0;
// The session this window last confirmed with a snapshot. Reconnect restores
// this pair by id; it is never used to create anything.
let lastTask=null,restoring=false;
const allowedRoots=new Set();
const sessionRoots=new Map();
const managedSessionRoots=new Map();
const appIcons=new Map();
// The runtime is an explicit input, never a PATH lookup: an installed CLI must
// not silently become this Desktop's execution authority. A packaged build
// carries its matching runtime in Contents/Resources/runtime; a source run
// keeps the historical target/debug default and the LEVELER_BINARY override.
function runtimeBinary(){
  if(process.env.LEVELER_BINARY)return process.env.LEVELER_BINARY;
  if(app.isPackaged)return path.join(process.resourcesPath,'runtime',process.platform==='win32'?'leveler.exe':'leveler');
  return path.resolve(__dirname,'../../../../target/debug',process.platform==='win32'?'leveler.exe':'leveler');
}
function listSkillCatalog(workspace){
  let repo=workspace;
  let temporary=null;
  if(!repo){
    temporary=mkdtempSync(path.join(os.tmpdir(),'leveler-skills-'));
    repo=temporary;
  }
  return new Promise((resolve,reject)=>{
    execFile(runtimeBinary(),['--repo',repo,'skills','list','--json'],{timeout:20000,maxBuffer:8*1024*1024},(error,stdout,stderr)=>{
      if(temporary){try{rmSync(temporary,{recursive:true,force:true});}catch{/* the empty stand-in is disposable */}}
      if(error){reject(new Error(String(stderr||error.message||'无法读取技能').trim().slice(0,400)));return;}
      try{resolve(JSON.parse(stdout));}
      catch{reject(new Error('技能列表不是有效的 JSON'));}
    });
  });
}
function addRoot(value){if(typeof value!=='string'||!value||value.length>4096)return;try{allowedRoots.add(realpathSync(value));}catch{/* a missing root is not an authorized path */}}
function trackSnapshot(snapshot){
  if(typeof snapshot?.id!=='string')return;
  if(typeof snapshot.repository==='string'){
    addRoot(snapshot.repository);
    try{sessionRoots.set(snapshot.id,realpathSync(snapshot.repository));}catch{sessionRoots.delete(snapshot.id);}
  }else{
    // A restored copy in another source may reuse this id without a project.
    // Never let the old repository override its managed or absent workspace.
    sessionRoots.delete(snapshot.id);
  }
  if(typeof snapshot.execution_workspace==='string'){
    managedSessionRoots.set(snapshot.id,snapshot.execution_workspace);
  }else{
    managedSessionRoots.delete(snapshot.id);
  }
}
function managedPreferenceFile(){return path.join(app.getPath('userData'),'managed-workspace.json');}
function getManagedWorkspaceBase(){
  return managedWorkspace.readBase(managedPreferenceFile(),path.join(app.getPath('documents'),'Leveler'));
}
function managedRootFor(sessionId){
  const workspace=managedSessionRoots.get(sessionId);
  return workspace ? managedWorkspace.ownedRoot(workspace,sessionId) : null;
}
let fileRequests=0;
const MAX_FILE_REQUESTS=4;
function withFileSlot(action){
  if(fileRequests>=MAX_FILE_REQUESTS)return Promise.reject(new Error('文件读取繁忙，请稍后重试'));
  fileRequests+=1;
  return Promise.resolve().then(action).finally(()=>{fileRequests-=1;});
}
function workspaceFiles(sessionId){
  if(typeof sessionId!=='string'||!sessionId)throw new Error('Invalid session');
  const root=sessionRoots.get(sessionId)??managedRootFor(sessionId);
  if(!root)throw new Error('当前会话没有可读取的工作区');
  return new WorkspaceFiles({root});
}
async function appIcon(bundle){
  if(appIcons.has(bundle))return appIcons.get(bundle);
  let icon=null;
  try{
    if(process.platform==='darwin')icon=await applicationIcon(bundle);
    else {const image=await app.getFileIcon(bundle,{size:'small'});if(!image.isEmpty())icon=image.toDataURL();}
  }catch(error){
    console.warn('Application icon unavailable:',path.basename(bundle),error.message);
    try{const image=await app.getFileIcon(bundle,{size:'small'});if(!image.isEmpty())icon=image.toDataURL();}
    catch(error){console.warn('System application icon unavailable:',path.basename(bundle),error.message);}
  }
  appIcons.set(bundle,icon);
  return icon;
}
async function pickAttachmentFile(){const result=await dialog.showOpenDialog(window,{title:'添加图片',properties:['openFile'],filters:[{name:'图片',extensions:['png','jpg','jpeg','gif','webp']}]});return result.canceled?null:result.filePaths[0]??null;}
const attachments=new AttachmentIngress({pickFile:pickAttachmentFile,deliver:envelope=>bridge.request('deliver',{envelope})});
function attachmentSession(snapshot){if(selectedSource&&snapshot?.id)attachments.activate({sourceId:selectedSource,sessionId:snapshot.id,vision:snapshot.vision===true});}
const recentWorkspaces=new RecentWorkspaceSelection(folders);
function authorize(event){if(!window || event.sender!==window.webContents || event.senderFrame!==window.webContents.mainFrame || !event.senderFrame.url.startsWith('leveler-desktop://desktop/'))throw new Error('Unauthorized desktop frame');}
// Preserve structured error fields across Electron's message-only rejection.
function ipcFailure(error){const payload={message:error&&typeof error==='object'&&error.message!==undefined?String(error.message):String(error)};if(error&&typeof error==='object'){for(const key of ['kind','code','state','nextStep'])if(error[key]!==undefined&&error[key]!==null)payload[key]=error[key];}return {__levelerIpcError:payload};}
function handle(channel,action){channelRegistrar.register('main',channel);ipcMain.handle(channel,(event,...args)=>{authorize(event);return Promise.resolve().then(()=>action(...args)).catch(ipcFailure);});}
function text(value,label){if(typeof value!=='string'||!value||value.length>4096)throw new Error(`Invalid ${label}`);return value;}
// The renderer owns the live task list; the Host cannot be asked for a cheap
// running-only inspection, so quit asks the page once and treats a missed
// answer as "something may still be running" — the same warning, never a
// silent interrupt.
function authorizeMindspace(event){
  if(!mindspaceWindow||mindspaceWindow.isDestroyed()||!mindspaceWindow.webContents)throw new Error('Unauthorized MindSpace frame');
  if(event.sender!==mindspaceWindow.webContents||event.senderFrame!==mindspaceWindow.webContents.mainFrame||!event.senderFrame.url.startsWith('leveler-desktop://desktop/mindspace.html'))throw new Error('Unauthorized MindSpace frame');
}
function handleMindspace(channel,action){channelRegistrar.register('mindspace',channel);ipcMain.handle(channel,(event,...args)=>{authorizeMindspace(event);return action(...args);});}
const mindspaceSessionFile=()=>path.join(app.getPath('userData'),'mindspace-session.json');
const mindspaceWindowFile=()=>path.join(app.getPath('userData'),'mindspace-window.json');
function loadMindspaceSession(){
  if(!mindspaceSessionLoaded){
    mindspaceSessionLoaded=true;
    try{
      const data=JSON.parse(readFileSync(mindspaceSessionFile(),'utf8'));
      if(typeof data?.session_id==='string'&&data.session_id&&data.session_id.length<=128&&/^[A-Za-z0-9._:-]+$/.test(data.session_id))mindspaceSessionId=data.session_id;
    }catch{/* no remembered session yet */}
  }
  return mindspaceSessionId;
}
function setMindspaceSession(value){
  if(value!==null&&(typeof value!=='string'||!value||value.length>128||!/^[A-Za-z0-9._:-]+$/.test(value)))throw new Error('Invalid MindSpace session');
  mindspaceSessionLoaded=true;
  if(mindspaceSessionId===value)return;
  mindspaceSessionId=value;
  try{writeFileSync(mindspaceSessionFile(),JSON.stringify({session_id:value}),{mode:0o600});}catch{/* session choice is a convenience memory */}
}
function mindspaceWindowAlive(){return !!mindspaceWindow&&!mindspaceWindow.isDestroyed();}
function readMindspaceBounds(){
  try{
    const data=JSON.parse(readFileSync(mindspaceWindowFile(),'utf8'));
    if(!data||!['x','y','width','height'].every(key=>Number.isFinite(data[key])))return null;
    const width=Math.max(960,Math.round(data.width));
    const height=Math.max(600,Math.round(data.height));
    const x=Math.round(data.x);
    const y=Math.round(data.y);
    const work=screen.getPrimaryDisplay().workArea;
    if(x+width<work.x+120||y+height<work.y+120||x>work.x+work.width-120||y>work.y+work.height-120)return null;
    return {x,y,width,height};
  }catch{return null;}
}
function saveMindspaceBounds(){
  if(!mindspaceWindowAlive()||mindspaceWindow.isMinimized()||mindspaceWindow.isFullScreen())return;
  try{writeFileSync(mindspaceWindowFile(),JSON.stringify(mindspaceWindow.getBounds()),{mode:0o600});}catch{/* bounds restore is best-effort */}
}
// The renderer owns the live task list; the Host cannot be asked for a cheap
// running-only inspection, so quit asks each window once and treats a missed
// answer as "something may still be running or unsaved" — the same warning,
// never a silent interrupt or silent draft loss.
function inspectWindowQuit(windowName,contents,parse,fallback){
  ipcContract.assertMainEvent(windowName,'desktop:quit-inspect');
  return new Promise(resolve=>{
    const finish=value=>{const pending=quitInspection;if(!pending)return;quitInspection=null;clearTimeout(pending.timer);ipcMain.removeListener('desktop:quit-inspect-result',pending.listener);resolve(value);};
    const listener=(event,payload)=>{if(event.sender!==contents||event.senderFrame!==contents.mainFrame)return;finish(parse(payload));};
    const timer=setTimeout(()=>finish(fallback),1500);
    quitInspection={finish,listener,timer};
    ipcMain.on('desktop:quit-inspect-result',listener);
    contents.send('desktop:quit-inspect');
  });
}
async function inspectChatQuit(){
  if(!window||window.isDestroyed()||window.webContents.isDestroyed())return false;
  return inspectWindowQuit('main',window.webContents,payload=>payload?.running===true,true);
}
async function inspectMindspaceQuit(){
  if(!mindspaceWindowAlive()||mindspaceWindow.webContents.isDestroyed())return 0;
  return inspectWindowQuit('mindspace',mindspaceWindow.webContents,payload=>{
    if(!Number.isInteger(payload?.unsavedDrafts)||payload.unsavedDrafts<0)return null;
    return payload.unsavedDrafts>0&&payload.draftsPersisted!==true?null:payload.unsavedDrafts;
  },null);
}
async function requestQuit(){
  if(quitApproved||quitPromptOpen)return;
  quitPromptOpen=true;
  let proceed=false;
  try{
    // Quit inspection shares one IPC reply slot, so windows are queried in
    // sequence: the chat's running state first, then MindSpace unsaved drafts.
    const chatRunning=await inspectChatQuit();
    const unsavedDrafts=await inspectMindspaceQuit();
    if(unsavedDrafts===null&&mindspaceWindowAlive()){
      mindspaceWindow.show();
      await dialog.showMessageBox(mindspaceWindow,{type:'warning',title:'CodeLeveler',message:'无法确认知识空间的草稿已保留',detail:'已取消退出。请在知识空间中保存或复制未保存的内容，再重试退出。',buttons:['返回知识空间'],noLink:true});
      return;
    }
    proceed=!(chatRunning||unsavedDrafts>0);
    if(!proceed){
      const owner=(window&&!window.isDestroyed())?window:(mindspaceWindowAlive()?mindspaceWindow:null);
      if(!owner)return;
      const detail=[
        chatRunning?'当前正在运行的任务将会中断':'',
        unsavedDrafts>0?`MindSpace 有 ${unsavedDrafts} 篇笔记含未保存草稿。草稿已暂存到本机，下次打开同一知识空间时可继续编辑。`:'',
      ].filter(Boolean).join('\n');
      const result=await dialog.showMessageBox(owner,{type:'warning',title:'CodeLeveler',message:'退出 CodeLeveler？',detail:detail||'当前正在运行的任务将会中断',buttons:['退出','取消'],defaultId:0,cancelId:1,noLink:true});
      proceed=result.response===0;
    }
  }finally{quitPromptOpen=false;}
  if(!proceed)return;
  quitApproved=true;
  app.quit();
}
function sendFrame(frame){ipcContract.assertMainEvent('main','desktop:event');if(window && !window.isDestroyed())window.webContents.send('desktop:event',frame);}
function sendMindspaceFrame(frame){
  ipcContract.assertMainEvent('mindspace','desktop:event');
  if(mindspaceWindowAlive()&&!mindspaceWindow.webContents.isDestroyed())mindspaceWindow.webContents.send('desktop:event',frame);
}
function rememberTask(snapshot){if(!snapshot||typeof snapshot.id!=='string'||!selectedSource)return;lastTask={source_id:selectedSource,id:snapshot.id};}
// A lost bridge is the only connection that Desktop itself can repair: the
// Runtime Host already revives a dead daemon behind it. Restore the session
// the person was looking at, by the ids a successful snapshot confirmed.
// Never create here — an unconfirmed create must not become a duplicate.
async function restoreSession(){
  if(restoring||!lastTask)return;
  restoring=true;
  const target={...lastTask};
  try{
    sendFrame({event:'connection',state:'restoring',attempt:bridge.attempt});
    const result=await bridge.request('open',{source_id:target.source_id,session_id:target.id});
    if(!lastTask||lastTask.id!==target.id||lastTask.source_id!==target.source_id)return;
    selectedSource=result.source_id;rememberTask(result.session);trackSnapshot(result.session);attachmentSession(result.session);
    sendFrame({event:'restored',data:result});
  }catch(error){
    if(!window||window.isDestroyed())return;
    sendFrame({event:'connection',state:'restore_failed',message:error.message,next_step:error.nextStep});
  }finally{restoring=false;}
}
function ensureBridge(){
  if(bridge)return;
  bridge=new Bridge(runtimeBinary(),{
    onMindspaceState:sendMindspaceFrame,
    onEvent:frame=>{
      if(frame.session_id==='mindspace:workspace'){sendMindspaceFrame(frame);return;}
      userShellIpc?.observe(frame);
      const update=frame.event==='snapshot'?frame.data
        :frame.event==='runtime'&&frame.data?.type==='session_updated'?frame.data.session:null;
      if(update){
        trackSnapshot(update);
        if(frame.session_id===attachments.selected?.sessionId)attachmentSession(update);
      }
      if(frame.event==='snapshot')rememberTask(frame.data);
      attachments.observe(frame);
      sendFrame(frame);
    },
    onState:state=>{sendFrame(state);if(state.state==='connected'&&state.resumed===true&&lastTask)restoreSession();},
  });
}
async function openChatWindow(){
  if(window&&!window.isDestroyed())return window;
  const workArea=screen.getPrimaryDisplay().workAreaSize;
  // Open comfortably inside the screen: at most 1280×820, never more than ~86% of the work area.
  window=new BrowserWindow({width:Math.max(960,Math.min(1280,Math.round(workArea.width*.86))),height:Math.max(640,Math.min(820,Math.round(workArea.height*.86))),center:true,minWidth:520,minHeight:520,title:'CodeLeveler',...(process.platform==='darwin'?{titleBarStyle:'hiddenInset',trafficLightPosition:{x:16,y:26},vibrancy:'sidebar',visualEffectState:'active',backgroundColor:'#00000000'}:{backgroundColor:'#f9fafb',...(!app.isPackaged&&existsSync(brandIcon)?{icon:brandIcon}:{})}),webPreferences:{preload:path.join(__dirname,'preload.cjs'),sandbox:true,contextIsolation:true,nodeIntegration:false,webSecurity:true}});
  browser=new ManualBrowser({window,WebContentsView,session,shell,onState:state=>{ipcContract.assertMainEvent('main','desktop:browser-event');if(window&&!window.isDestroyed())window.webContents.send('desktop:browser-event',state);}});
  window.webContents.setWindowOpenHandler(()=>({action:'deny'}));
  window.webContents.on('will-navigate',event=>event.preventDefault());
  window.webContents.on('will-attach-webview',event=>event.preventDefault());
  window.on('resize',()=>{try{browser?.layout();}catch{/* browser teardown */}});
  window.on('close',event=>{
    // Closing the chat window alone must never close a MindSpace window that
    // is still in use; without a MindSpace window the existing whole-app quit
    // confirmation still applies.
    if(!quitApproved&&!mindspaceWindowAlive()){event.preventDefault();requestQuit();return;}
    try{browser?.destroy();}catch{/* browser already gone */}
  });
  window.on('closed',()=>{questions.close(window);attachments.activate(null);window=null;browser=null;folders.clear();});
  await window.loadURL('leveler-desktop://desktop/index.html');
  return window;
}
async function openMainWindow({settings=false}={}){
  if(window&&!window.isDestroyed()){
    if(window.isMinimized())window.restore();
    window.show();
    window.focus();
  }else{
    await openChatWindow();
  }
  if(settings&&window&&!window.isDestroyed()){ipcContract.assertMainEvent('main','desktop:open-settings');window.webContents.send('desktop:open-settings');}
  return window;
}
activateMainWindow=()=>{void openMainWindow();};
async function openMindspaceWindow(settings=false){
  if(mindspaceWindowAlive()){
    if(mindspaceWindow.isMinimized())mindspaceWindow.restore();
    if(settings){
      if(mindspaceWindow.webContents.isLoading())openMindspaceSettings=true;
      else {ipcContract.assertMainEvent('mindspace','desktop:mindspace-settings');mindspaceWindow.webContents.send('desktop:mindspace-settings');}
    }
    mindspaceWindow.show();
    mindspaceWindow.focus();
    return mindspaceWindow;
  }
  openMindspaceSettings=settings;
  const saved=readMindspaceBounds();
  const work=screen.getPrimaryDisplay().workArea;
  const width=saved?.width??Math.max(1100,Math.min(1600,Math.round(work.width*.9)));
  const height=saved?.height??Math.max(700,Math.min(960,Math.round(work.height*.9)));
  mindspaceWindow=new BrowserWindow({width,height,...(saved?{x:saved.x,y:saved.y}:{center:true}),minWidth:960,minHeight:600,title:'MindSpace — CodeLeveler',...(process.platform==='darwin'?{titleBarStyle:'hiddenInset',trafficLightPosition:{x:16,y:26},vibrancy:'sidebar',visualEffectState:'active',backgroundColor:'#00000000'}:{backgroundColor:'#ffffff',...(!app.isPackaged&&existsSync(brandIcon)?{icon:brandIcon}:{})}),webPreferences:{preload:path.join(__dirname,'preload-mindspace.cjs'),sandbox:true,contextIsolation:true,nodeIntegration:false,webSecurity:true}});
  mindspaceWindow.webContents.setWindowOpenHandler(()=>({action:'deny'}));
  mindspaceWindow.webContents.on('will-navigate',event=>event.preventDefault());
  mindspaceWindow.webContents.on('will-attach-webview',event=>event.preventDefault());
  let boundsTimer=null;
  const scheduleBounds=()=>{if(boundsTimer)clearTimeout(boundsTimer);boundsTimer=setTimeout(()=>{boundsTimer=null;saveMindspaceBounds();},280);};
  mindspaceWindow.on('resize',scheduleBounds);
  mindspaceWindow.on('move',scheduleBounds);
  mindspaceWindow.on('close',()=>{if(boundsTimer){clearTimeout(boundsTimer);boundsTimer=null;}saveMindspaceBounds();});
  mindspaceWindow.on('closed',()=>{mindspaceWindow=null;});
  await mindspaceWindow.loadURL('leveler-desktop://desktop/mindspace.html');
  return mindspaceWindow;
}
app.whenReady().then(async()=>{
  // Install the product menu before the first window exists so a packaged
  // launch never exposes Electron's default View menu (Reload/DevTools).
  const menuTemplate=buildMenuTemplate({isPackaged:app.isPackaged,platform:process.platform,actions:{
    settings:()=>void openMainWindow({settings:true}),
    openMindspace:()=>void openMindspaceWindow(),
    openMain:()=>void openMainWindow(),
  }});
  Menu.setApplicationMenu(Menu.buildFromTemplate(menuTemplate));
  ipcContract.assertRendererSend('main','desktop:quit-inspect-result');
  ipcContract.assertRendererSend('mindspace','desktop:quit-inspect-result');
  if(process.platform==='darwin'&&app.dock&&!app.isPackaged&&existsSync(brandIcon))app.dock.setIcon(nativeImage.createFromPath(brandIcon));
  const assets=new Set(['index.html','bots.mjs','bot-sidebar.mjs','bot-editor.mjs','bot-tasks.mjs','bot-display.mjs','terminal.mjs','terminal-actions.mjs','terminal-command.mjs','terminal-rendering.mjs','terminal-navigation.mjs','user-shell.mjs','renderer.mjs','renderer-preferences.mjs','renderer-app-state.mjs','renderer-sidebar.mjs','renderer-header.mjs','renderer-open-in-app.mjs','renderer-composer-docks.mjs','renderer-goals.mjs','renderer-conversation.mjs','renderer-memory.mjs','renderer-trajectory.mjs','renderer-interactions.mjs','renderer-secret-custody.mjs','renderer-user-shell.mjs','renderer-composer.mjs','renderer-lifecycle.mjs','renderer-attachments.mjs','renderer-message-links.mjs','renderer-find.mjs','renderer-review.mjs','renderer-rightbar.mjs','renderer-tool-output.mjs','renderer-layout.mjs','renderer-settings.mjs','renderer-provider-settings.mjs','renderer-skills.mjs','renderer-entry-pages.mjs','renderer-automation.mjs','renderer-mcp.mjs','renderer-events.mjs','event-registry.mjs','summary.mjs','summary-view.mjs','summary-view.css','workspace.mjs','workspace.css','background-tab.mjs','side-chat.mjs','side-parent.mjs','state.mjs','presentation.mjs','shortcuts.mjs','tool-presentation.mjs','tool-text.mjs','markdown.mjs','trajectory.mjs','telemetry.mjs','transcript-window.mjs','styles.css','command-policy.gen.mjs','icons.mjs','ui.mjs','schedules.mjs','secret-review.mjs','provider-settings.mjs','mcp-settings.mjs','skills-settings.mjs','review.mjs','memory-action.mjs','connection-state.mjs','knowledge.mjs','mindspace.html','mindspace-window.mjs','vendor/codemirror6.mjs','vendor/markdown-deps.mjs','mindspace/store.mjs','mindspace/frontmatter.mjs','mindspace/related.mjs','mindspace/editor-adapter.mjs','mindspace/pdf-reader.mjs','mindspace/note-view.mjs','mindspace/reader-view.mjs','mindspace/graph-view.mjs','mindspace/graph-layout.mjs','mindspace/graph-layout-worker.mjs','mindspace/review-view.mjs','mindspace/home-view.mjs','mindspace/memory-view.mjs','mindspace/maintenance-view.mjs','mindspace/workspace.mjs','mindspace/question.mjs','mindspace/search.mjs','mindspace/errors.mjs','mindspace/error-view.mjs','mindspace/graph-state.mjs','mindspace/links.mjs','code-block.mjs','tokens.css']);
  protocol.handle('leveler-desktop',request=>{const url=new URL(request.url);const name=url.pathname.slice(1);if(url.hostname!=='desktop')return new Response('Not found',{status:404});if(name==='packages/conversation-presentation/conversation.mjs')return net.fetch(pathToFileURL(path.join(__dirname,app.isPackaged?'../../..':'../..',name)).toString());if(name==='node_modules/marked/lib/marked.esm.js')return net.fetch(pathToFileURL(path.join(__dirname,'../node_modules/marked/lib/marked.esm.js')).toString());if(['node_modules/@xterm/xterm/lib/xterm.mjs','node_modules/@xterm/xterm/css/xterm.css','node_modules/@xterm/addon-fit/lib/addon-fit.mjs','node_modules/@xterm/addon-webgl/lib/addon-webgl.mjs','node_modules/@xterm/addon-unicode11/lib/addon-unicode11.mjs','node_modules/@xterm/addon-search/lib/addon-search.mjs'].includes(name))return net.fetch(pathToFileURL(path.join(__dirname,'..',name)).toString());if(['node_modules/pdfjs-dist/build/pdf.mjs','node_modules/pdfjs-dist/build/pdf.worker.mjs'].includes(name))return net.fetch(pathToFileURL(path.join(__dirname,'..',name)).toString());if(/^node_modules\/pdfjs-dist\/(cmaps|standard_fonts|wasm|iccs)\/[A-Za-z0-9._-]+$/.test(name)){const root=path.resolve(__dirname,'../node_modules/pdfjs-dist');const target=path.resolve(__dirname,'..',name);if(!target.startsWith(root+path.sep))return new Response('Not found',{status:404});return net.fetch(pathToFileURL(target).toString());}if(!assets.has(name))return new Response('Not found',{status:404});return net.fetch(pathToFileURL(path.join(__dirname,name)).toString());});
  session.defaultSession.setPermissionRequestHandler((_contents,_permission,callback)=>callback(false));
  session.defaultSession.setPermissionCheckHandler(()=>false);
  handle('desktop:list',options=>{const params=taskListOptions(options);const generation=++indexReadGeneration;return bridge.request('list_tasks',params).then(index=>{const projected=sideChat?sideChat.projectTaskIndex(index):index;recentWorkspaces.update(projected,params.include_archived,generation);return projected;});});
  closeTerminals=installTerminalIpc({handle,bridge:{request:(...args)=>bridge.request(...args)}});
  userShellIpc=installUserShellIpc({handle,bridge:{request:(...args)=>bridge.request(...args)}});
  handle('desktop:info',()=>bridge.request('runtime_info'));
  // The badge matches the TUI: the serving binary's CARGO_PKG_VERSION, not the
  // Electron package version. A missing binary falls back so the badge still
  // has a version string.
  handle('desktop:app-info',()=>new Promise(resolve=>{
    execFile(runtimeBinary(),['--version'],{timeout:8000,maxBuffer:64*1024},(_error,stdout)=>{
      const reported=String(stdout||'').trim().split(/\s+/)[0];
      resolve({version:reported||app.getVersion()});
    });
  }));
  handle('desktop:update-check',()=>new Promise((resolve,reject)=>{
    const binary=runtimeBinary();
    execFile(binary,['update','--check'],{timeout:20000,maxBuffer:1024*1024},(error,stdout)=>{
      const text=String(stdout||'');
      const current=/current:\s*v?([^\s]+)/.exec(text)?.[1];
      const latest=/latest:\s*v?([^\s]+)/.exec(text)?.[1];
      if(current&&latest&&(error===null||error?.code===2))return resolve({current,latest,available:error!==null});
      reject(new Error(error?.killed?'检查更新超时':'检查更新失败'));
    });
  }));
  const searches = new Map();
  handle('desktop:files-list',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid file request');
    if(Object.hasOwn(request,'searchId')){
      const {sessionId,searchId,query}=request;
      if(typeof searchId!=='string'||!/^[a-z0-9-]{1,64}$/i.test(searchId)
        ||Object.keys(request).some(key=>!['sessionId','query','searchId'].includes(key)))throw new Error('Invalid file search');
      const files=workspaceFiles(sessionId);
      const key=JSON.stringify([sessionId,searchId]);
      searches.get(key)?.abort();
      if(query===null)return;
      const controller=new AbortController();
      searches.set(key,controller);
      return withFileSlot(()=>files.search(query,controller.signal)).finally(()=>{
        if(searches.get(key)===controller)searches.delete(key);
      });
    }
    if(Object.keys(request).some(key=>!['sessionId','path'].includes(key)))throw new Error('Invalid file request');
    return withFileSlot(()=>workspaceFiles(request.sessionId).list(request.path??''));
  });
  handle('desktop:files-read',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid file request');
    if(Object.keys(request).some(key=>!['sessionId','path','format'].includes(key))||!([undefined,'pdf'].includes(request.format)))throw new Error('Invalid file request');
    const files=workspaceFiles(request.sessionId);
    return withFileSlot(()=>request.format==='pdf'?files.readPdf(request.path):files.read(request.path));
  });
  handle('desktop:files-image',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid file request');
    if(Object.keys(request).some(key=>!['sessionId','path'].includes(key)))throw new Error('Invalid file request');
    return withFileSlot(()=>workspaceFiles(request.sessionId).readImage(request.path));
  });
  // Resolve one content-addressed image the runtime showed this client (a
  // user attachment or a tool-returned picture). The page names a hash, never
  // a path; the runtime's media store is the only reader, and the renderer
  // decides how to display the returned bytes.
  handle('desktop:fetch-image',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid image request');
    if(Object.keys(request).length!==1||!Object.hasOwn(request,'sha256'))throw new Error('Invalid image request');
    if(typeof request.sha256!=='string'||!/^[a-f0-9]{64}$/.test(request.sha256))throw new Error('Invalid image request');
    return bridge.request('fetch_attachment',{sha256:request.sha256});
  });
  handle('desktop:copy-text',value=>copyText(value,clipboard));
  handle('desktop:open-external',async value=>{const url=new URL(text(value,'url'));if(!['http:','https:'].includes(url.protocol)||url.username||url.password)throw new Error('Invalid external URL');await shell.openExternal(url.href);return {ok:true};});
  handle('desktop:open-config',async()=>{const base=process.env.LEVELER_HOME??path.join(os.homedir(),'.leveler');const file=path.join(base,'config.toml');if(!existsSync(file))throw new Error('配置文件不存在');const error=await shell.openPath(file);if(error)throw new Error(error);return {ok:true};});
  handle('desktop:recent-folder',path=>recentWorkspaces.select(path));
  handle('desktop:attachment',sessionId=>attachments.choose(text(sessionId,'session')));
  // A pasted image carries bytes, not a path. Main bounds and decodes them and
  // only forwards real image content; the Runtime revalidates the payload.
  handle('desktop:attachment-paste',value=>{
    if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Invalid pasted attachment');
    if(Object.keys(value).length!==3||!Object.hasOwn(value,'sessionId')||!Object.hasOwn(value,'name')||!Object.hasOwn(value,'data_base64'))throw new Error('Invalid pasted attachment');
    if(typeof value.name!=='string'||!value.name||value.name.length>1024)throw new Error('Invalid pasted attachment');
    if(typeof value.data_base64!=='string'||!value.data_base64||value.data_base64.length>(20*1024*1024*4)/3+8)throw new Error('Invalid pasted attachment');
    return attachments.importData(text(value.sessionId,'session'),{name:value.name,data_base64:value.data_base64});
  });
  // Windows paste events do not expose an image as a renderer File; Chromium
  // delivers an empty clipboardData. Main is the host clipboard authority, so
  // the renderer asks for the image bytes and uploads them through the same
  // bounded ingress. Null means the clipboard has no image.
  handle('desktop:clipboard-image',async()=>{
    const items=await clipboard.read();
    for(const item of items){
      const type=(item.types??[]).find(candidate=>typeof candidate==='string'&&candidate.startsWith('image/'));
      if(!type)continue;
      const blob=await item.getType(type);
      const bytes=Buffer.from(await blob.arrayBuffer());
      if(!bytes.length||bytes.length>20*1024*1024)throw new Error('剪贴板图片无法读取或超过 20 MiB');
      return {name:`粘贴图片-${Date.now()}.png`,data_base64:bytes.toString('base64')};
    }
    return null;
  });
  handle('desktop:discard-upload',value=>{if(!value||typeof value!=='object'||Array.isArray(value)||Object.keys(value).length!==2||!Object.hasOwn(value,'sessionId')||!Object.hasOwn(value,'importId'))throw new Error('Invalid upload discard');return attachments.discard(text(value.sessionId,'session'),text(value.importId,'import'));});
  handle('desktop:folder',async()=>{const result=await dialog.showOpenDialog(window,{title:'选择 Workspace 文件夹',properties:['openDirectory']});if(result.canceled)return null;const id=randomUUID();folders.set(id,result.filePaths[0]);return {id,path:result.filePaths[0]};});
  handle('desktop:mindspace-asset',async()=>{const result=await dialog.showOpenDialog(window,{title:'导入 MindSpace 资料',properties:['openFile'],filters:[{name:'资料',extensions:['pdf','png','jpg','jpeg','webp','txt','docx']}]});if(result.canceled||!result.filePaths[0])return null;const selected=text(result.filePaths[0],'path');return {path:selected,name:path.basename(selected)};});
  handle('desktop:managed-workspace-base',getManagedWorkspaceBase);
  handle('desktop:managed-workspace-choose-base',async()=>{
    const result=await dialog.showOpenDialog(window,{title:'选择会话工作目录的存放位置',properties:['openDirectory','createDirectory']});
    if(result.canceled||!result.filePaths[0])return null;
    return managedWorkspace.saveBase(managedPreferenceFile(),result.filePaths[0]);
  });
  handle('desktop:managed-workspace-reset-base',()=>{
    rmSync(managedPreferenceFile(),{force:true});
    return getManagedWorkspaceBase();
  });
  handle('desktop:managed-workspace-open-base',async()=>{
    const {path:base}=getManagedWorkspaceBase();
    if(!existsSync(base))throw new Error('会话工作目录的存放位置尚未创建');
    const target=realpathSync(base);
    if(!statSync(target).isDirectory())throw new Error('会话工作目录的存放位置无法访问');
    const error=await shell.openPath(target);
    if(error)throw new Error(error);
    return {ok:true};
  });
  handle('desktop:managed-workspace-open-outputs',async sessionId=>{
    const root=managedRootFor(text(sessionId,'session'));
    if(!root)throw new Error('当前会话还没有输出文件夹');
    const target=managedWorkspace.existingManagedDirectory(path.join(root,'outputs'));
    const error=await shell.openPath(target);
    if(error)throw new Error(error);
    return {ok:true};
  });
  handle('desktop:connect-bot-project',async selection=>{
    let workspace=null;
    if(selection!==null){
      if(typeof selection==='string'){workspace=folders.get(selection);}
      else if(selection&&typeof selection==='object'&&!Array.isArray(selection)
        &&Object.keys(selection).length===1&&Object.hasOwn(selection,'workspace')
        &&typeof selection.workspace==='string'&&selection.workspace.length>0&&selection.workspace.length<=4096){
        try{const resolved=realpathSync(selection.workspace);if(statSync(resolved).isDirectory())workspace=resolved;}catch{/* unavailable project stays unavailable */}
      }
      if(!workspace)throw new Error('请重新选择 Workspace 文件夹');
    }
    const connection=await bridge.request('connect',{workspace});
    selectedSource=connection.source_id;
    attachments.activate(null);
    lastTask=null;
    return {source_id:selectedSource};
  });
  handle('desktop:create-identified',async ({selection,requestId,model,collaboration})=>{
    if(typeof requestId!=='string'||!requestId)throw new Error('identified creation requires request_id');
    const workspace=selection===null?null:folders.get(selection);
    if(selection!==null&&!workspace)throw new Error('请重新选择 Workspace 文件夹');
    const pinned=model??null;
    if(pinned!==null&&(typeof pinned!=='object'||Array.isArray(pinned)||Object.keys(pinned).length!==2
      ||typeof pinned.provider!=='string'||!pinned.provider||pinned.provider.length>256
      ||typeof pinned.model!=='string'||!pinned.model||pinned.model.length>256))throw new Error('Invalid model selection');
    if(collaboration!=null&&!['chat','plan','goal'].includes(collaboration))throw new Error('Invalid collaboration selection');
    const managed=workspace===null?{managed_workspace_base:getManagedWorkspaceBase().path}:{};
    attachments.activate(null);
    const connection=await bridge.request('connect',{workspace});
    selectedSource=connection.source_id;
    const result=await bridge.request('create_identified',{
      goal:'',request_id:requestId,model:pinned,...managed,...(collaboration?{collaboration}:{}),
    });
    addRoot(workspace);
    trackSnapshot(result.session);
    rememberTask(result.session);
    attachmentSession(result.session);
    return {...result,source_id:connection.source_id};
  });
  handle('desktop:open',async task=>{if(!task||typeof task!=='object')throw new Error('Invalid task');attachments.activate(null);let result;try{result=await bridge.request('open',{source_id:text(task.source_id,'source'),session_id:text(task.id,'session')});}catch(error){// A missing workspace is an external state the person can restore; the
    // raw OS error names neither the cause nor the next step.
    if(error?.code==='ENOENT')throw new Error('会话的工作区文件夹不存在或无法访问。请恢复该文件夹后重新打开会话。');
    throw error;}selectedSource=result.source_id;trackSnapshot(result.session);rememberTask(result.session);attachmentSession(result.session);return result;});
  handle('desktop:delete-session',async task=>{
    if(!task||typeof task!=='object'||Array.isArray(task)||Object.keys(task).length!==2||!Object.hasOwn(task,'id')||!Object.hasOwn(task,'source_id'))throw new Error('Invalid task');
    const target={session_id:text(task.id,'session'),source_id:text(task.source_id,'source')};
    try{await bridge.request('delete_session',target);}
    catch(error){
      if(['outcome_unknown','transport'].includes(error.kind))return {status:'unknown'};
      throw error;
    }
    sessionRoots.delete(target.session_id);
    managedSessionRoots.delete(target.session_id);
    if(lastTask?.id===target.session_id&&lastTask.source_id===target.source_id){
      lastTask=null;
      selectedSource=null;
      attachments.activate(null);
    }
    return {status:'deleted'};
  });
  handle('desktop:snapshot',async sessionId=>{const snapshot=await bridge.request('snapshot',{session_id:text(sessionId,'session')});trackSnapshot(snapshot);rememberTask(snapshot);attachmentSession(snapshot);return snapshot;});
  // Session-less, read-only model list for the composer picker. Opening the
  // picker must never create a session.
  handle('desktop:models',async selection=>{let workspace=null;if(selection!==null){if(typeof selection!=='string'||!selection)throw new Error('Invalid workspace selection');workspace=folders.get(selection);if(!workspace)throw new Error('请重新选择 Workspace 文件夹');}return bridge.request('models',{workspace});});
  // The home composer has no session, so it cannot send ListSkills. This reads
  // the same registry `leveler skills list` uses. A chosen workspace is one
  // Main already authorized; with none, an empty directory stands in so the
  // scan still sees user and built-in skills and no foreign project.
  handle('desktop:skills',async selection=>{let workspace=null;if(selection!==null){if(typeof selection!=='string'||!selection)throw new Error('Invalid workspace selection');workspace=folders.get(selection);if(!workspace)throw new Error('请重新选择 Workspace 文件夹');}return listSkillCatalog(workspace);});
  // Provider management is host-side user configuration. The renderer only
  // receives masked facts; a key travels once in the request and is never sent
  // back. The workspace is resolved from state Main already authorized (the
  // open session's tracked root, or a folder the native picker returned).
  const providerRequest=(request,keys)=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid provider request');
    if(Object.keys(request).length!==keys.length||keys.some(key=>!Object.hasOwn(request,key)))throw new Error('Invalid provider request');
    return request;
  };
  const providerWorkspace=request=>{
    providerRequest(request,Object.keys(request));
    if(request.sessionId!==null){
      if(typeof request.sessionId!=='string'||!request.sessionId)throw new Error('Invalid provider request');
      return sessionRoots.get(request.sessionId)??null;
    }
    if(request.selection===null)return null;
    if(typeof request.selection!=='string'||!request.selection)throw new Error('Invalid provider request');
    const workspace=folders.get(request.selection);
    if(!workspace)throw new Error('请重新选择 Workspace 文件夹');
    return workspace;
  };
  const providerContext=['selection','sessionId'];
  const providerObject=(value,{models})=>{
    if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Invalid provider');
    const keys=['id','protocol','base_url','api_key_env','api_key',...(models?['models']:[])];
    if(Object.keys(value).length!==keys.length||keys.some(key=>!Object.hasOwn(value,key)))throw new Error('Invalid provider');
    for(const key of ['id','protocol'])if(typeof value[key]!=='string'||!value[key]||value[key].length>2048)throw new Error('Invalid provider');
    // An edit may omit the base URL ("null = keep the stored one"); the bridge
    // still requires a non-empty endpoint on add.
    if(value.base_url!==null&&(typeof value.base_url!=='string'||value.base_url.length>2048))throw new Error('Invalid provider');
    for(const key of ['api_key_env','api_key'])if(value[key]!==null&&(typeof value[key]!=='string'||value[key].length>16*1024))throw new Error('Invalid provider');
    if(models){
      if(!Array.isArray(value.models)||value.models.length>8)throw new Error('Invalid provider models');
      for(const model of value.models){
        if(!model||typeof model!=='object'||Array.isArray(model)||Object.keys(model).length!==2||!Object.hasOwn(model,'id')||!Object.hasOwn(model,'context_window'))throw new Error('Invalid provider model');
        if(typeof model.id!=='string'||!model.id||model.id.length>128)throw new Error('Invalid provider model');
        if(model.context_window!==null&&(!Number.isSafeInteger(model.context_window)||model.context_window<1024||model.context_window>16777216))throw new Error('Invalid context window');
      }
    }
    return {id:value.id,protocol:value.protocol,base_url:value.base_url,api_key_env:value.api_key_env,api_key:value.api_key,...(models?{models:value.models}:{})};
  };
  handle('desktop:providers',request=>{providerRequest(request,providerContext);return bridge.request('providers',{workspace:providerWorkspace(request)});});
  handle('desktop:provider-save',async request=>{
    providerRequest(request,[...providerContext,'mode','provider']);
    const workspace=providerWorkspace(request);
    const mode=request.mode;
    if(!['add','edit'].includes(mode))throw new Error('Invalid provider mode');
    const provider=providerObject(request.provider,{models:true});
    return bridge.request('provider_save',{workspace,mode,provider});
  });
  handle('desktop:provider-remove',async request=>{
    providerRequest(request,[...providerContext,'id']);
    const workspace=providerWorkspace(request);
    if(typeof request.id!=='string'||!request.id||request.id.length>64)throw new Error('Invalid provider request');
    return bridge.request('provider_remove',{workspace,id:request.id});
  });
  handle('desktop:provider-models',async request=>{
    providerRequest(request,[...providerContext,'id','provider']);
    const workspace=providerWorkspace(request);
    const provider=request.provider===null?null:providerObject(request.provider,{models:false});
    if(provider===null&&(typeof request.id!=='string'||!request.id||request.id.length>64))throw new Error('Invalid provider request');
    if(provider!==null&&request.id!==null)throw new Error('Invalid provider request');
    return bridge.request('provider_models',{workspace,id:request.id,provider});
  });
  handle('desktop:provider-test',async request=>{
    providerRequest(request,[...providerContext,'id','model']);
    const workspace=providerWorkspace(request);
    if(typeof request.id!=='string'||!request.id||request.id.length>64)throw new Error('Invalid provider request');
    const model=request.model??null;
    if(model!==null&&(typeof model!=='object'||Array.isArray(model)||Object.keys(model).length!==2||typeof model.provider!=='string'||typeof model.model!=='string'||!model.model||model.model.length>128))throw new Error('Invalid provider model');
    return bridge.request('provider_test',{workspace,id:request.id,model});
  });
  handle('desktop:default-model-set',async request=>{
    providerRequest(request,[...providerContext,'model']);
    const workspace=providerWorkspace(request);
    const model=request.model;
    if(!model||typeof model!=='object'||Array.isArray(model)||Object.keys(model).length!==2||typeof model.provider!=='string'||!model.provider||model.provider.length>256||typeof model.model!=='string'||!model.model||model.model.length>256)throw new Error('Invalid provider model');
    return bridge.request('default_model_set',{workspace,model:{provider:model.provider,model:model.model}});
  });
  // Search settings are global, so they carry no workspace context. The
  // shape is bounded here and validated again by the bridge and the config
  // parser; a key is forwarded once and never returned.
  const searchDraft=value=>{
    if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Invalid search settings');
    const allowed=['enabled','provider','api_key','clear_api_key','api_key_env','base_url','max_results','timeout_ms'];
    if(Object.keys(value).some(key=>!allowed.includes(key)))throw new Error('Invalid search settings');
    if(typeof value.enabled!=='boolean')throw new Error('Invalid search settings');
    for(const [key,max] of [['provider',64],['api_key',16384],['api_key_env',256],['base_url',2048]])if(value[key]!==undefined&&value[key]!==null&&(typeof value[key]!=='string'||value[key].length>max))throw new Error('Invalid search settings');
    if(value.clear_api_key!==undefined&&typeof value.clear_api_key!=='boolean')throw new Error('Invalid search settings');
    for(const [key,min,max] of [['max_results',1,50],['timeout_ms',1,600000]])if(value[key]!==undefined&&value[key]!==null&&(!Number.isInteger(value[key])||value[key]<min||value[key]>max))throw new Error('Invalid search settings');
    return value;
  };
  // Global live options: delegation, Git attribution and the idle assists.
  // The shape is exactly four booleans; everything else is refused here.
  const agentOptions=value=>{
    if(!value||typeof value!=='object'||Array.isArray(value))throw new Error('Invalid agent options');
    const keys=['delegation','co_author','prompt_suggestions','away_summary'];
    if(Object.keys(value).length!==keys.length||keys.some(key=>!Object.hasOwn(value,key)||typeof value[key]!=='boolean'))throw new Error('Invalid agent options');
    return value;
  };
  handle('desktop:agent-options',()=>bridge.request('agent_options',{}));
  handle('desktop:agent-options-save',request=>bridge.request('agent_options_save',agentOptions(request)));
  handle('desktop:search-settings',()=>bridge.request('search_settings',{}));
  handle('desktop:search-save',request=>bridge.request('search_save',searchDraft(request)));
  // The global Thinking default is a root config key. The renderer sends only
  // a closed vocabulary value or null (meaning "no explicit default").
  handle('desktop:thinking-settings',()=>bridge.request('thinking_settings',{}));
  handle('desktop:thinking-settings-save',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request)||Object.keys(request).length!==1||!Object.hasOwn(request,'level'))throw new Error('Invalid Thinking setting');
    const levels=['auto','off','minimal','low','medium','high','max'];
    if(request.level!==null&&!levels.includes(request.level))throw new Error('Invalid Thinking setting');
    return bridge.request('thinking_settings_save',{level:request.level});
  });
  // Goal resource budget. Main bounds the numeric draft; the host validates
  // ranges and writes the one locked global `[limits]` table. Project
  // overrides are read back, never written from here.
  const budgetNumber=(value,max)=>{
    if(value===null||value===undefined)return null;
    if(!Number.isSafeInteger(value)||value<0||value>max)throw new Error('Invalid budget value');
    return value;
  };
  handle('desktop:budget-settings',()=>bridge.request('budget_settings',{}));
  handle('desktop:budget-save',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid budget settings');
    const keys=['max_model_tokens','max_cost_usd_micros','max_duration_seconds','soft_limit_percent'];
    if(Object.keys(request).some(key=>!keys.includes(key)))throw new Error('Invalid budget settings');
    const draft={
      max_model_tokens:budgetNumber(request.max_model_tokens,1e12),
      max_cost_usd_micros:budgetNumber(request.max_cost_usd_micros,1e12),
      max_duration_seconds:budgetNumber(request.max_duration_seconds,31536000),
      soft_limit_percent:budgetNumber(request.soft_limit_percent,100),
    };
    if(draft.soft_limit_percent!==null&&draft.soft_limit_percent<1)throw new Error('Invalid budget settings');
    return bridge.request('budget_save',draft);
  });
  // The Agent browser selector is a built-in product id, a configured custom
  // id, or a host candidate id (`prefix:hash`). It is never a filesystem path.
  const browserSelector=value=>{
    if(typeof value!=='string')throw new Error('Invalid browser setting');
    const text=value.trim();
    if(!text||text.length>160||/[\x00-\x1f]/.test(text)||text.includes('/')||text.includes('\\')||text.includes('..'))throw new Error('Invalid browser setting');
    return text;
  };
  handle('desktop:browser-settings',()=>bridge.request('browser_settings',{}));
  handle('desktop:browser-settings-save',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser setting');
    const keys=Object.keys(request);
    if(keys.length!==1||!['default','product'].includes(keys[0]))throw new Error('Invalid browser setting');
    const value=request[keys[0]];
    const normalized=value===null?null:browserSelector(value);
    return bridge.request('browser_settings_save',{default:normalized});
  });
  handle('desktop:browser-choose-app',async()=>{
    const result=await dialog.showOpenDialog(window,{title:'选择浏览器应用或可执行文件',properties:['openFile'],buttonLabel:'选择'});
    if(result.canceled||!result.filePaths[0])return null;
    return result.filePaths[0];
  });
  handle('desktop:browser-custom-add',async request=>{
    let chosen=null;
    if(request&&typeof request==='object'&&!Array.isArray(request)&&Object.hasOwn(request,'path')){
      if(typeof request.path!=='string')throw new Error('Invalid browser application');
      chosen=request.path;
    }else if(request===undefined||request===null||(request&&typeof request==='object'&&!Array.isArray(request)&&Object.keys(request).length===0)){
      const result=await dialog.showOpenDialog(window,{title:'选择浏览器应用或可执行文件',properties:['openFile'],buttonLabel:'添加'});
      if(result.canceled||!result.filePaths[0])return null;
      chosen=result.filePaths[0];
    }else{
      throw new Error('Invalid browser application');
    }
    if(typeof chosen!=='string'||!chosen||chosen.length>4096||chosen.includes('\0')||/[\x00-\x1f]/.test(chosen)||!path.isAbsolute(chosen))throw new Error('Invalid browser application path');
    return bridge.request('browser_custom_add',{path:chosen});
  });
  handle('desktop:browser-custom-remove',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request)||Object.keys(request).length!==1||!Object.hasOwn(request,'id'))throw new Error('Invalid custom browser');
    const id=String(request.id??'').trim();
    if(!/^[A-Za-z0-9._-]{1,64}$/.test(id))throw new Error('Invalid custom browser');
    return bridge.request('browser_custom_remove',{id});
  });
  handle('desktop:browser-test-start',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser test');
    const id=String(request.test_id??'').trim();
    if(!/^[A-Za-z0-9_-]{1,80}$/.test(id))throw new Error('Invalid browser test');
    const candidate=browserSelector(request.candidate);
    return bridge.request('browser_test_start',{test_id:id,candidate});
  });
  handle('desktop:browser-test-cancel',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser test');
    const id=String(request.test_id??'').trim();
    if(!/^[A-Za-z0-9_-]{1,80}$/.test(id))throw new Error('Invalid browser test');
    return bridge.request('browser_test_cancel',{test_id:id});
  });
  // Named Agent browser environments (profiles). The renderer only passes
  // stable ids, names and host-issued browser selectors, never paths/pids.
  const browserProfileId=value=>{
    if(typeof value!=='string')throw new Error('Invalid browser environment');
    const text=value.trim();
    if(!/^prof_[a-z0-9]{1,32}$/.test(text))throw new Error('Invalid browser environment');
    return text;
  };
  const browserProfileName=value=>{
    if(typeof value!=='string')throw new Error('Invalid environment name');
    const text=value.trim();
    if(!text||text.length>120||/[\x00-\x1f\x7f]/.test(text))throw new Error('Invalid environment name');
    return text;
  };
  const browserProfileMode=value=>{
    if(typeof value!=='string'||!['headless','headed'].includes(value))throw new Error('Invalid browser mode');
    return value;
  };
  const browserProfileKind=value=>{
    if(typeof value!=='string'||!['persistent','temporary'].includes(value))throw new Error('Invalid environment kind');
    return value;
  };
  const browserProfileSettingsSelector=value=>{
    if(typeof value!=='string')throw new Error('Invalid default environment');
    const text=value.trim();
    if(text==='ephemeral')return text;
    return browserProfileId(text);
  };
  handle('desktop:browser-profiles',()=>bridge.request('browser_profiles',{}));
  handle('desktop:browser-profile-create',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    const name=browserProfileName(request.name);
    const browser=browserSelector(request.browser);
    const mode=browserProfileMode(request.mode??'headless');
    const kind=browserProfileKind(request.kind??'persistent');
    const agent_accessible=request.agent_accessible===undefined?true:Boolean(request.agent_accessible);
    return bridge.request('browser_profile_create',{name,browser,mode,kind,agent_accessible});
  });
  handle('desktop:browser-profile-update',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    const id=browserProfileId(request.id);
    const payload={id};
    if(request.display_name!==undefined)payload.display_name=browserProfileName(request.display_name);
    if(request.preferred_mode!==undefined)payload.preferred_mode=browserProfileMode(request.preferred_mode);
    if(request.agent_accessible!==undefined)payload.agent_accessible=Boolean(request.agent_accessible);
    if(request.browser!==undefined)payload.browser=browserSelector(request.browser);
    if(Object.keys(payload).length===1)throw new Error('No browser environment change');
    return bridge.request('browser_profile_update',payload);
  });
  handle('desktop:browser-profile-remove',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    return bridge.request('browser_profile_remove',{id:browserProfileId(request.id)});
  });
  handle('desktop:browser-profile-delete-data',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    if(request.confirm!==true)throw new Error('Confirmation required');
    return bridge.request('browser_profile_delete_data',{id:browserProfileId(request.id),confirm:true});
  });
  handle('desktop:browser-profile-open',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    const payload={id:browserProfileId(request.id)};
    if(request.mode!==undefined&&request.mode!=='')payload.mode=browserProfileMode(request.mode);
    return bridge.request('browser_profile_open',payload);
  });
  handle('desktop:browser-profile-close',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment');
    return bridge.request('browser_profile_close',{id:browserProfileId(request.id)});
  });
  handle('desktop:browser-profiles-settings',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid browser environment settings');
    const payload={};
    if(request.default_environment!==undefined)payload.default_environment=browserProfileSettingsSelector(request.default_environment);
    if(request.ephemeral_mode!==undefined)payload.ephemeral_mode=browserProfileMode(request.ephemeral_mode);
    if(!Object.keys(payload).length)throw new Error('No browser environment setting');
    return bridge.request('browser_profiles_settings',payload);
  });
  handle('desktop:browser-profile-enable-legacy',request=>{
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('Invalid legacy browser environment');
    const raw=String(request.project_key??'').trim();
    if(!raw||raw.length>160||raw==='.'||raw==='..'||raw.includes('..')||!/^[A-Za-z0-9_.-]+$/.test(raw))throw new Error('Invalid legacy browser environment');
    const browser=browserSelector(request.browser);
    const mode=browserProfileMode(request.mode??'headed');
    const agent_accessible=request.agent_accessible===undefined?true:Boolean(request.agent_accessible);
    const payload={project_key:raw,browser,mode,agent_accessible};
    if(request.name!==undefined)payload.name=browserProfileName(request.name);
    return bridge.request('browser_profile_enable_legacy',payload);
  });
  handle('desktop:storage-usage',()=>bridge.request('storage_usage'));
  handle('desktop:storage-sessions',params=>bridge.request('storage_sessions',params));
  handle('desktop:storage-session-export',async task=>{
    if(!task||typeof task!=='object'||Array.isArray(task)||Object.keys(task).length!==2||!Object.hasOwn(task,'id')||!Object.hasOwn(task,'source_id'))throw new Error('Invalid task');
    const sessionId=text(task.id,'session');
    const sourceId=text(task.source_id,'source');
    const filename=sessionId.replace(/[^a-zA-Z0-9-]/g,'').slice(0,40);
    const selection=await dialog.showSaveDialog(window,{title:'导出对话文本',defaultPath:filename?`leveler-chat-${filename}.md`:'leveler-chat.md',filters:[{name:'Markdown',extensions:['md']}]});
    if(selection.canceled||!selection.filePath)return {status:'cancelled'};
    try{return await bridge.request('storage_export_session',{session_id:sessionId,source_id:sourceId,output_path:selection.filePath});}
    catch(error){if(['outcome_unknown','transport'].includes(error.kind))return {status:'unknown'};throw error;}
  });
  handle('desktop:storage-clean-safe',previewId=>{
    if(typeof previewId!=='string'||!previewId||previewId.length>128)throw new Error('清理预览无效');
    return bridge.request('storage_clean_safe',{preview_id:previewId});
  });
  handle('desktop:runtime-reload',()=>bridge.request('runtime_reload',{}));
  handle('desktop:connection-status',()=>bridge.status());
  handle('desktop:reconnect',()=>bridge.reconnect());
  handle('desktop:open-in-app-apps',async()=>{const apps=installedCatalog();return Promise.all(apps.map(async app=>({...app,icon:await appIcon(app.path)})));});
  handle('desktop:open-in-app',async value=>{
    if(!value||typeof value!=='object'||Array.isArray(value)
      ||Object.keys(value).some(key=>!['path','appId','action','sessionId'].includes(key)))throw new Error('Invalid open request');
    const action=value.action;
    if(!['open','reveal','default'].includes(action))throw new Error('Invalid open action');
    const root=value.sessionId==null?null:managedRootFor(text(value.sessionId,'session'));
    const target=resolveTarget(value.path,root?[root]:[...allowedRoots]);
    if(action==='reveal'&&!statSync(target).isDirectory()){
      shell.showItemInFolder(target);
      return {ok:true};
    }
    if(action!=='open'||value.appId==='finder'){
      const error=await shell.openPath(target);
      if(error)throw new Error(error);
      return {ok:true};
    }
    const appId=text(value.appId,'application');
    const selected=installedCatalog().find(candidate=>candidate.id===appId);
    if(!selected)throw new Error('应用不可用');
    if(process.platform==='darwin'){
      const child=spawn('/usr/bin/open',['-a',selected.path,target],{detached:true,stdio:'ignore'});
      child.unref();
    }else if(selected.id==='explorer'){
      if(statSync(target).isDirectory()){const error=await shell.openPath(target);if(error)throw new Error(error);}
      else shell.showItemInFolder(target);
    }else{
      const child=spawn(selected.path,[target],{detached:true,stdio:'ignore',windowsHide:true});
      child.on('error',()=>{});
      child.unref();
    }
    return {ok:true};
  });
  handle('desktop:bots-subscribe',()=>bridge.request('bots_subscribe',{}));
  handle('desktop:bots-unsubscribe',()=>bridge.request('bots_unsubscribe',{}));
  handle('desktop:bots',request=>bridge.request('bots',request));
  handle('desktop:deliver',envelope=>{validateEnvelope(envelope,(sessionId,ref)=>attachments.authorize(sessionId,ref));if(['submit_message','submit_user_input'].includes(envelope.command.type)&&envelope.command.attachments?.length&&attachments.selected?.vision!==true)throw new Error('当前模型不支持图片，请切换到视觉模型或移除附件');if(envelope.command.type==='run_interactive_shell')userShellIpc?.track(envelope.command_id,envelope.session_id);return bridge.request('deliver',{envelope}).then(()=>({ok:true}),error=>{if(envelope.command.type==='run_interactive_shell'&&error.kind==='rejected')userShellIpc?.untrack(envelope.command_id);return {ok:false,error:{message:error.message,kind:error.kind ?? 'outcome_unknown',...(error.code?{code:error.code}:{})}};});});
  // Read-only credential review: the host runs the same detector the runtime
  // admission uses and returns masks, names and spans — never the value.
  handle('desktop:secret-scan',content=>{if(typeof content!=='string'||content.length>200000)throw new Error('Invalid secret scan request');return bridge.request('secret_scan',{content});});
  handle('desktop:browser-state',()=>browser.state());
  handle('desktop:browser-command',command=>browser.command(command));
  handle('desktop:browser-surface',surface=>browser.surface(surface));
  handle('desktop:mindspace-open',options=>openMindspaceWindow(options?.settings===true).then(()=>({ok:true})));
  handle('desktop:mindspace-set-session',value=>{setMindspaceSession(value);return {ok:true};});
  handle('desktop:last-session',()=>loadMindspaceSession());
  handleMindspace('desktop:mindspace-get-settings',()=>{
    const requested=openMindspaceSettings;
    openMindspaceSettings=false;
    return requested;
  });
  handleMindspace('desktop:mindspace-directory',async()=>{
    const result=await dialog.showOpenDialog(mindspaceWindow,{title:'选择知识空间目录',properties:['openDirectory','createDirectory']});
    return result.canceled ? null : result.filePaths[0] ?? null;
  });
  handleMindspace('desktop:mindspace-connection',()=>bridge.mindspaceStatus());
  handleMindspace('desktop:mindspace-language',async()=>{try{const data=await bridge.request('browser_settings',{});return {language:data?.language==='en'?'en':'zh'};}catch{return {language:'zh'};}});
  handleMindspace('desktop:mindspace-reconnect',()=>bridge.reconnect('mindspace_reconnect'));
  handleMindspace('desktop:mindspace-window-asset',async()=>{const result=await dialog.showOpenDialog(mindspaceWindow,{title:'导入 MindSpace 资料',properties:['openFile'],filters:[{name:'资料',extensions:['pdf','png','jpg','jpeg','webp','txt','docx']}]});if(result.canceled||!result.filePaths[0])return null;const selected=text(result.filePaths[0],'path');return {path:selected,name:path.basename(selected)};});
  handleMindspace('desktop:mindspace-open-external',async value=>{const url=new URL(text(value,'url'));if(!['http:','https:'].includes(url.protocol)||url.username||url.password)throw new Error('Invalid external URL');await shell.openExternal(url.href);return {ok:true};});
  handleMindspace('desktop:mindspace-copy-text',value=>copyText(value,clipboard));
  handleMindspace('desktop:mindspace-ask',request=>questions.ask(request));
  handle('desktop:mindspace-question-ready',()=>questions.ready(window));
  handle('desktop:mindspace-question-applied',(id,ok)=>questions.acknowledge(window,id,ok));
  handleMindspace('desktop:mindspace-open-main',options=>{if(!options||typeof options!=='object'||Array.isArray(options)||Object.keys(options).some(key=>key!=='settings')||typeof options.settings!=='boolean')throw new Error('Invalid window request');return openMainWindow(options).then(()=>({ok:true}));});
  handleMindspace('desktop:mindspace-deliver',envelope=>{
    validateMindspaceEnvelope(envelope);
    return bridge.request('mindspace',{envelope}).then(()=>({ok:true}),error=>({ok:false,error:{message:error.message,kind:error.kind??'outcome_unknown'}}));
  });
  sideChat=installSideChat({
    handle,
    getAuthority:()=>lastTask&&selectedSource&&lastTask.source_id===selectedSource?{sourceId:selectedSource,sessionId:lastTask.id}:{sourceId:null,sessionId:null},
    mainBridge:{request:(...args)=>bridge.request(...args)},
    createBridge:options=>new Bridge(runtimeBinary(),options),
    send:payload=>{ipcContract.assertMainEvent('main','desktop:side-chat-event');if(window&&!window.isDestroyed()&&!window.webContents.isDestroyed())window.webContents.send('desktop:side-chat-event',payload);},
    file:path.join(app.getPath('userData'),'side-chat.json'),
    getManagedWorkspaceBase:()=>getManagedWorkspaceBase().path,
    pickFile:pickAttachmentFile,
  });
  channelRegistrar.assertComplete();
  ensureBridge();
  loadMindspaceSession();
  await openChatWindow();
}).catch(error=>{console.error(error);app.quit();});
app.on('window-all-closed',()=>app.quit());
// Dock / app activation reopens the chat window when only MindSpace (or no
// window) remains alive.
app.on('activate',()=>{
  if(!window||window.isDestroyed())void openMainWindow();
  else {window.show();window.focus();}
});
let quitting=false;
app.on('before-quit',event=>{
  if(!quitApproved){
    if(!window&&!mindspaceWindow){quitApproved=true;}else{event.preventDefault();requestQuit();return;}
  }
  if((bridge||sideChat)&&!quitting){event.preventDefault();quitting=true;Promise.allSettled([closeTerminals(),userShellIpc?.shutdown()??Promise.resolve(),sideChat?.closeAll()??Promise.resolve()]).finally(()=>bridge?.close()).finally(()=>app.quit());}
});
}
