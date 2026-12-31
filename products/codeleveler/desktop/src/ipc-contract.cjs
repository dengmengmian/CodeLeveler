// Single source of truth for the Electron IPC surface.
//
// Both sandboxed preloads stay self-contained (they cannot require local
// modules), so electron-contract.test.mjs parses their exposed methods and
// compares them with ENTRIES below. Main uses createRegistrar() so every
// registered handler must be declared here, and assertComplete() so a
// declared renderer invoke channel can never be left without a handler.
//
// Each entry describes one method exposed on window.desktop:
//   window     'main' | 'mindspace'
//   method     property name on window.desktop
//   channel    Electron channel name, or null for a static value
//   direction  'renderer->main' | 'main->renderer'
//   transport  'invoke' | 'send' | 'event' | 'static'
//   invokes    extra renderer->main invoke channels used by an event helper
const MAIN = 'main';
const MINDSPACE = 'mindspace';
const RENDERER_TO_MAIN = 'renderer->main';
const MAIN_TO_RENDERER = 'main->renderer';
const INVOKE = 'invoke';
const SEND = 'send';
const EVENT = 'event';
const STATIC = 'static';

const entry = (window, method, channel, direction, transport, extra = {}) =>
  Object.freeze({ window, method, channel, direction, transport, ...extra });

const ENTRIES = Object.freeze([
  // Main chat window. Its invoke set is disjoint from MindSpace; only the
  // shared frame/quit channels below are declared for both windows.
  entry(MAIN, 'platform', null, MAIN_TO_RENDERER, STATIC),
  entry(MAIN, 'listTasks', 'desktop:list', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'connectBotProject', 'desktop:connect-bot-project', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseFolder', 'desktop:folder', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseMindspaceAsset', 'desktop:mindspace-asset', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openMindspace', 'desktop:mindspace-open', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'mindspaceSetSession', 'desktop:mindspace-set-session', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'lastSession', 'desktop:last-session', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'getManagedWorkspaceBase', 'desktop:managed-workspace-base', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseManagedWorkspaceBase', 'desktop:managed-workspace-choose-base', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'resetManagedWorkspaceBase', 'desktop:managed-workspace-reset-base', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openManagedWorkspaceBase', 'desktop:managed-workspace-open-base', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openManagedOutputs', 'desktop:managed-workspace-open-outputs', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseAttachment', 'desktop:attachment', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'pasteAttachment', 'desktop:attachment-paste', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'discardUpload', 'desktop:discard-upload', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseRecentWorkspace', 'desktop:recent-folder', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'appInfo', 'desktop:app-info', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'checkUpdate', 'desktop:update-check', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'onQuitInspect', 'desktop:quit-inspect', MAIN_TO_RENDERER, EVENT),
  entry(MAIN, 'quitInspectResult', 'desktop:quit-inspect-result', RENDERER_TO_MAIN, SEND),
  entry(MAIN, 'copyText', 'desktop:copy-text', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'scanSecrets', 'desktop:secret-scan', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'createTerminal', 'desktop:terminal-create', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'writeTerminal', 'desktop:terminal-write', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'resizeTerminal', 'desktop:terminal-resize', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'closeTerminal', 'desktop:terminal-close', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'observeTerminal', 'desktop:terminal-observe', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'userShellInput', 'desktop:user-shell-input', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'cancelUserShell', 'desktop:cancel-user-shell', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'filesList', 'desktop:files-list', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'filesRead', 'desktop:files-read', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'filesImage', 'desktop:files-image', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'fetchImage', 'desktop:fetch-image', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openExternal', 'desktop:open-external', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openConfig', 'desktop:open-config', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openInAppApps', 'desktop:open-in-app-apps', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openInApp', 'desktop:open-in-app', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'createTask', 'desktop:create-identified', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'listModels', 'desktop:models', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'skillCatalog', 'desktop:skills', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'providers', 'desktop:providers', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveProvider', 'desktop:provider-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'removeProvider', 'desktop:provider-remove', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'listProviderModels', 'desktop:provider-models', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'testProvider', 'desktop:provider-test', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'setDefaultModel', 'desktop:default-model-set', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'agentOptions', 'desktop:agent-options', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveAgentOptions', 'desktop:agent-options-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'searchSettings', 'desktop:search-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveSearch', 'desktop:search-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'thinkingSettings', 'desktop:thinking-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveThinkingSettings', 'desktop:thinking-settings-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'budgetSettings', 'desktop:budget-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveBudget', 'desktop:budget-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'browserSettings', 'desktop:browser-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveBrowserSettings', 'desktop:browser-settings-save', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'chooseBrowserApp', 'desktop:browser-choose-app', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'addCustomBrowser', 'desktop:browser-custom-add', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'removeCustomBrowser', 'desktop:browser-custom-remove', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'startBrowserTest', 'desktop:browser-test-start', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'browserProfiles', 'desktop:browser-profiles', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'createBrowserProfile', 'desktop:browser-profile-create', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'updateBrowserProfile', 'desktop:browser-profile-update', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'removeBrowserProfile', 'desktop:browser-profile-remove', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'deleteBrowserProfileData', 'desktop:browser-profile-delete-data', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openBrowserProfile', 'desktop:browser-profile-open', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'closeBrowserProfile', 'desktop:browser-profile-close', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'saveBrowserProfilesSettings', 'desktop:browser-profiles-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'enableLegacyBrowserProfile', 'desktop:browser-profile-enable-legacy', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'cancelBrowserTest', 'desktop:browser-test-cancel', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'storageUsage', 'desktop:storage-usage', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'storageSessions', 'desktop:storage-sessions', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'exportStoredConversation', 'desktop:storage-session-export', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'cleanSafeStorage', 'desktop:storage-clean-safe', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'reloadRuntime', 'desktop:runtime-reload', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'openTask', 'desktop:open', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'deleteTask', 'desktop:delete-session', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'snapshot', 'desktop:snapshot', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'connectionStatus', 'desktop:connection-status', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'reconnect', 'desktop:reconnect', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'runtimeInfo', 'desktop:info', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'deliver', 'desktop:deliver', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'sideChat', 'desktop:side-chat', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'onSideChat', 'desktop:side-chat-event', MAIN_TO_RENDERER, EVENT),
  entry(MAIN, 'bots', 'desktop:bots', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'botsSubscribe', 'desktop:bots-subscribe', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'botsUnsubscribe', 'desktop:bots-unsubscribe', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'clipboardImage', 'desktop:clipboard-image', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'browserState', 'desktop:browser-state', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'browserCommand', 'desktop:browser-command', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'browserSurface', 'desktop:browser-surface', RENDERER_TO_MAIN, INVOKE),
  entry(MAIN, 'onBrowserState', 'desktop:browser-event', MAIN_TO_RENDERER, EVENT),
  entry(MAIN, 'onMindspaceQuestion', 'desktop:mindspace-question', MAIN_TO_RENDERER, EVENT, Object.freeze({
    invokes: Object.freeze(['desktop:mindspace-question-applied', 'desktop:mindspace-question-ready']),
  })),
  entry(MAIN, 'onOpenSettings', 'desktop:open-settings', MAIN_TO_RENDERER, EVENT),
  entry(MAIN, 'onEvent', 'desktop:event', MAIN_TO_RENDERER, EVENT),

  // MindSpace window: narrow surface, every channel authorized separately in
  // Main by authorizeMindspace and validated per handler.
  entry(MINDSPACE, 'platform', null, MAIN_TO_RENDERER, STATIC),
  entry(MINDSPACE, 'deliver', 'desktop:mindspace-deliver', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'chooseDirectory', 'desktop:mindspace-directory', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'getOpenSettings', 'desktop:mindspace-get-settings', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'getConnection', 'desktop:mindspace-connection', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'getUiLanguage', 'desktop:mindspace-language', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'reconnect', 'desktop:mindspace-reconnect', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'chooseAsset', 'desktop:mindspace-window-asset', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'openExternal', 'desktop:mindspace-open-external', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'copyText', 'desktop:mindspace-copy-text', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'askQuestion', 'desktop:mindspace-ask', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'openMainWindow', 'desktop:mindspace-open-main', RENDERER_TO_MAIN, INVOKE),
  entry(MINDSPACE, 'onEvent', 'desktop:event', MAIN_TO_RENDERER, EVENT),
  entry(MINDSPACE, 'onOpenSettings', 'desktop:mindspace-settings', MAIN_TO_RENDERER, EVENT),
  entry(MINDSPACE, 'onQuitInspect', 'desktop:quit-inspect', MAIN_TO_RENDERER, EVENT),
  entry(MINDSPACE, 'quitInspectResult', 'desktop:quit-inspect-result', RENDERER_TO_MAIN, SEND),
]);

const WINDOW_NAMES = Object.freeze([MAIN, MINDSPACE]);

function entriesFor(windowName) {
  if (!WINDOW_NAMES.includes(windowName)) throw new Error(`Unknown IPC window: ${windowName}`);
  return ENTRIES.filter(item => item.window === windowName);
}

// Renderer -> Main channels that must be registered with ipcMain.handle.
function invokeChannels(windowName) {
  const channels = new Set();
  for (const item of entriesFor(windowName)) {
    if (item.transport === INVOKE) channels.add(item.channel);
    for (const extra of item.invokes ?? []) channels.add(extra);
  }
  return channels;
}

// Renderer -> Main one-way channels (ipcRenderer.send / ipcMain.on).
function sendChannels(windowName) {
  const channels = new Set();
  for (const item of entriesFor(windowName)) {
    if (item.transport === SEND) channels.add(item.channel);
  }
  return channels;
}

// Main -> Renderer events sent to this window.
function eventChannels(windowName) {
  const channels = new Set();
  for (const item of entriesFor(windowName)) {
    if (item.transport === EVENT) channels.add(item.channel);
  }
  return channels;
}

function createRegistrar() {
  const registered = new Map(WINDOW_NAMES.map(name => [name, new Set()]));
  return {
    register(windowName, channel) {
      const allowed = invokeChannels(windowName);
      if (!allowed.has(channel)) throw new Error(`IPC channel is not declared for ${windowName}: ${channel}`);
      const set = registered.get(windowName);
      if (set.has(channel)) throw new Error(`Duplicate IPC handler: ${channel}`);
      set.add(channel);
    },
    registered(windowName) {
      return [...registered.get(windowName)];
    },
    assertComplete() {
      for (const windowName of WINDOW_NAMES) {
        const missing = [...invokeChannels(windowName)].filter(channel => !registered.get(windowName).has(channel));
        if (missing.length) throw new Error(`Missing IPC handler for ${windowName}: ${missing.join(', ')}`);
      }
      return true;
    },
  };
}

function assertRendererSend(windowName, channel) {
  if (!sendChannels(windowName).has(channel)) throw new Error(`IPC send channel is not declared for ${windowName}: ${channel}`);
  return channel;
}

function assertMainEvent(windowName, channel) {
  if (!eventChannels(windowName).has(channel)) throw new Error(`IPC event channel is not declared for ${windowName}: ${channel}`);
  return channel;
}

module.exports = {
  MAIN,
  MINDSPACE,
  ENTRIES,
  entriesFor,
  invokeChannels,
  sendChannels,
  eventChannels,
  createRegistrar,
  assertRendererSend,
  assertMainEvent,
};
