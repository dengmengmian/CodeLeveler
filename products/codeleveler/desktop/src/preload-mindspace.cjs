const { contextBridge, ipcRenderer } = require('electron');
// Narrow preload for the independent MindSpace BrowserWindow. It cannot open
// files, terminals, browser surfaces, provider config or chat mutations; every
// call is separately authorized and validated in Main.
const invoke = (...args) => ipcRenderer.invoke(...args).catch(error => {
  const message = String(error?.message ?? error);
  const match = /^Error invoking remote method '[^']+': (?:Error: )?([\s\S]*)$/.exec(message);
  throw match ? new Error(match[1]) : error;
});
function subscribe(channel, callback) {
  const listener = (_event, payload) => callback(payload);
  ipcRenderer.on(channel, listener);
  return () => ipcRenderer.removeListener(channel, listener);
}
contextBridge.exposeInMainWorld('desktop', Object.freeze({
  platform: process.platform,
  deliver: envelope => invoke('desktop:mindspace-deliver', envelope),
  chooseDirectory: () => invoke('desktop:mindspace-directory'),
  getOpenSettings: () => invoke('desktop:mindspace-get-settings'),
  getConnection: () => invoke('desktop:mindspace-connection'),
  getUiLanguage: () => invoke('desktop:mindspace-language'),
  reconnect: () => invoke('desktop:mindspace-reconnect'),
  chooseAsset: () => invoke('desktop:mindspace-window-asset'),
  openExternal: url => invoke('desktop:mindspace-open-external', String(url ?? '')),
  copyText: text => invoke('desktop:mindspace-copy-text', String(text ?? '')),
  askQuestion: request => invoke('desktop:mindspace-ask', request),
  openMainWindow: options => invoke('desktop:mindspace-open-main', { settings: options?.settings === true }),
  onEvent: callback => subscribe('desktop:event', callback),
  onOpenSettings: callback => subscribe('desktop:mindspace-settings', callback),
  onQuitInspect: callback => subscribe('desktop:quit-inspect', callback),
  quitInspectResult: payload => ipcRenderer.send('desktop:quit-inspect-result', {
    running: payload?.running === true,
    unsavedDrafts: Number.isInteger(payload?.unsavedDrafts) ? payload.unsavedDrafts : null,
    draftsPersisted: payload?.draftsPersisted === true,
  }),
}));