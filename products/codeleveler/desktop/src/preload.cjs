const { contextBridge, ipcRenderer } = require('electron');
// Main returns a tagged error payload so structured fields survive Electron's
// message-only rejection; reconstruct the typed Error for the page.
function restoreIpcError(info) {
  const error = new Error(String(info?.message ?? ''));
  for (const key of ['kind', 'code', 'state', 'nextStep']) {
    if (info?.[key] !== undefined && info?.[key] !== null) error[key] = info[key];
  }
  return error;
}
// Electron prefixes every rejected invoke with the internal channel name.
// That is transport detail, not product feedback: keep only the Main error.
const invoke = (...args) => ipcRenderer.invoke(...args).then(value => {
  if (value && typeof value === 'object' && Object.hasOwn(value, '__levelerIpcError')) {
    throw restoreIpcError(value.__levelerIpcError);
  }
  return value;
}, error => {
  const message = String(error?.message ?? error);
  const match = /^Error invoking remote method '[^']+': (?:Error: )?([\s\S]*)$/.exec(message);
  throw match ? new Error(match[1]) : error;
});
// contextBridge copies thrown Errors by message only, dropping fields such as
// `code`. connectBotProject resolves Main's failure as plain data so the page
// can restore the typed Error before classifying it.
const asStructuredFailure = error => {
  const info = { message: String(error?.message ?? error) };
  for (const key of ['kind', 'code', 'state', 'nextStep']) {
    if (error?.[key] !== undefined && error?.[key] !== null) info[key] = error[key];
  }
  return { __levelerIpcError: info };
};
// Preserve typed terminal failures across contextBridge. Error instances
// retain only their message there, whereas a rejected plain object keeps code
// and kind (needed for refused creates and reconnects).
const terminalInvoke = (channel, request) => invoke(channel, request).catch(error => {
  throw asStructuredFailure(error).__levelerIpcError;
});
// No generic invoke/send or Electron event is exposed to the page.
contextBridge.exposeInMainWorld('desktop',Object.freeze({
  // Static host fact for platform chrome (traffic-light clearance, vibrancy).
  platform:process.platform,
  listTasks:options=>invoke('desktop:list',options),
  connectBotProject:selection=>invoke('desktop:connect-bot-project',selection).then(value=>value,asStructuredFailure),
  chooseFolder:()=>invoke('desktop:folder'),
  chooseMindspaceAsset:()=>invoke('desktop:mindspace-asset'),
  openMindspace:options=>invoke('desktop:mindspace-open',{settings:options?.settings===true}),
  mindspaceSetSession:sessionId=>invoke('desktop:mindspace-set-session',sessionId),
  lastSession:()=>invoke('desktop:last-session'),
  getManagedWorkspaceBase:()=>invoke('desktop:managed-workspace-base'),
  chooseManagedWorkspaceBase:()=>invoke('desktop:managed-workspace-choose-base'),
  resetManagedWorkspaceBase:()=>invoke('desktop:managed-workspace-reset-base'),
  openManagedWorkspaceBase:()=>invoke('desktop:managed-workspace-open-base'),
  openManagedOutputs:sessionId=>invoke('desktop:managed-workspace-open-outputs',sessionId),
  chooseAttachment:sessionId=>invoke('desktop:attachment',sessionId).then(value=>value,asStructuredFailure),
  pasteAttachment:request=>invoke('desktop:attachment-paste',request).then(value=>value,asStructuredFailure),
  discardUpload:(sessionId,importId)=>invoke('desktop:discard-upload',{sessionId,importId}),
  chooseRecentWorkspace:path=>invoke('desktop:recent-folder',path),
  appInfo:()=>invoke('desktop:app-info'),
  checkUpdate:()=>invoke('desktop:update-check'),
  onQuitInspect:callback=>{const listener=()=>callback();ipcRenderer.on('desktop:quit-inspect',listener);return ()=>ipcRenderer.removeListener('desktop:quit-inspect',listener);},
  quitInspectResult:running=>ipcRenderer.send('desktop:quit-inspect-result',{running:running===true}),
  copyText:text=>invoke('desktop:copy-text',text),
  scanSecrets:content=>invoke('desktop:secret-scan',content),
  createTerminal:request=>terminalInvoke('desktop:terminal-create',request),
  writeTerminal:request=>terminalInvoke('desktop:terminal-write',request),
  resizeTerminal:request=>terminalInvoke('desktop:terminal-resize',request),
  closeTerminal:request=>terminalInvoke('desktop:terminal-close',request),
  observeTerminal:request=>terminalInvoke('desktop:terminal-observe',request),
  userShellInput:request=>invoke('desktop:user-shell-input',request),
  cancelUserShell:request=>invoke('desktop:cancel-user-shell',request),
  filesList:request=>invoke('desktop:files-list',request),
  filesRead:request=>invoke('desktop:files-read',request),
  filesImage:request=>invoke('desktop:files-image',request),
  fetchImage:sha256=>invoke('desktop:fetch-image',{sha256}),
  openExternal:url=>invoke('desktop:open-external',url),
  openConfig:()=>invoke('desktop:open-config'),
  openInAppApps:()=>invoke('desktop:open-in-app-apps'),
  openInApp:request=>invoke('desktop:open-in-app',request),
  createTask:(selection,requestId,model,collaboration)=>invoke('desktop:create-identified',{selection,requestId,model,collaboration}),
  listModels:selection=>invoke('desktop:models',selection),
  skillCatalog:selection=>invoke('desktop:skills',selection),
  providers:request=>invoke('desktop:providers',request),
  saveProvider:request=>invoke('desktop:provider-save',request),
  removeProvider:request=>invoke('desktop:provider-remove',request),
  listProviderModels:request=>invoke('desktop:provider-models',request),
  testProvider:request=>invoke('desktop:provider-test',request),
  setDefaultModel:request=>invoke('desktop:default-model-set',request),
  agentOptions:()=>invoke('desktop:agent-options'),
  saveAgentOptions:request=>invoke('desktop:agent-options-save',request),
  searchSettings:()=>invoke('desktop:search-settings'),
  saveSearch:request=>invoke('desktop:search-save',request),
  thinkingSettings:()=>invoke('desktop:thinking-settings'),
  saveThinkingSettings:request=>invoke('desktop:thinking-settings-save',request),
  budgetSettings:()=>invoke('desktop:budget-settings'),
  saveBudget:request=>invoke('desktop:budget-save',request),
  browserSettings:()=>invoke('desktop:browser-settings'),
  saveBrowserSettings:request=>invoke('desktop:browser-settings-save',request),
  chooseBrowserApp:()=>invoke('desktop:browser-choose-app'),
  addCustomBrowser:request=>invoke('desktop:browser-custom-add',request??{}),
  removeCustomBrowser:request=>invoke('desktop:browser-custom-remove',request),
  startBrowserTest:request=>invoke('desktop:browser-test-start',request),
  browserProfiles:()=>invoke('desktop:browser-profiles'),
  createBrowserProfile:request=>invoke('desktop:browser-profile-create',request),
  updateBrowserProfile:request=>invoke('desktop:browser-profile-update',request),
  removeBrowserProfile:request=>invoke('desktop:browser-profile-remove',request),
  deleteBrowserProfileData:request=>invoke('desktop:browser-profile-delete-data',request),
  openBrowserProfile:request=>invoke('desktop:browser-profile-open',request),
  closeBrowserProfile:request=>invoke('desktop:browser-profile-close',request),
  saveBrowserProfilesSettings:request=>invoke('desktop:browser-profiles-settings',request),
  enableLegacyBrowserProfile:request=>invoke('desktop:browser-profile-enable-legacy',request),
  cancelBrowserTest:request=>invoke('desktop:browser-test-cancel',request),
  storageUsage:()=>invoke('desktop:storage-usage'),
  storageSessions:(params)=>invoke('desktop:storage-sessions',params),
  exportStoredConversation:task=>invoke('desktop:storage-session-export',task),
  cleanSafeStorage:previewId=>invoke('desktop:storage-clean-safe',previewId),
  reloadRuntime:()=>invoke('desktop:runtime-reload'),
  openTask:task=>invoke('desktop:open',task),
  deleteTask:task=>invoke('desktop:delete-session',task),
  snapshot:sessionId=>invoke('desktop:snapshot',sessionId),
  connectionStatus:()=>invoke('desktop:connection-status'),
  reconnect:()=>invoke('desktop:reconnect'),
  runtimeInfo:()=>invoke('desktop:info'),
  deliver:envelope=>invoke('desktop:deliver',envelope),
  sideChat:request=>invoke('desktop:side-chat',request),
  onSideChat:callback=>{const listener=(_event,payload)=>callback(payload);ipcRenderer.on('desktop:side-chat-event',listener);return ()=>ipcRenderer.removeListener('desktop:side-chat-event',listener);},
  bots:request=>invoke('desktop:bots',request),
  botsSubscribe:()=>invoke('desktop:bots-subscribe'),
  botsUnsubscribe:()=>invoke('desktop:bots-unsubscribe'),
  clipboardImage:()=>invoke('desktop:clipboard-image'),
  browserState:()=>invoke('desktop:browser-state'),
  browserCommand:command=>invoke('desktop:browser-command',command),
  browserSurface:surface=>invoke('desktop:browser-surface',surface),
  onBrowserState:callback=>{const listener=(_event,state)=>callback(state);ipcRenderer.on('desktop:browser-event',listener);return ()=>ipcRenderer.removeListener('desktop:browser-event',listener);},
  onMindspaceQuestion:callback=>{
    const listener=(_event,{id,request})=>{
      let ok=false;
      try{ok=callback(request)===true;}
      finally{void invoke('desktop:mindspace-question-applied',id,ok);}
    };
    ipcRenderer.on('desktop:mindspace-question',listener);
    return invoke('desktop:mindspace-question-ready');
  },
  onOpenSettings:callback=>{const listener=()=>callback();ipcRenderer.on('desktop:open-settings',listener);return ()=>ipcRenderer.removeListener('desktop:open-settings',listener);},
  onEvent:callback=>{const listener=(_event,frame)=>callback(frame);ipcRenderer.on('desktop:event',listener);return ()=>ipcRenderer.removeListener('desktop:event',listener);}
}));
