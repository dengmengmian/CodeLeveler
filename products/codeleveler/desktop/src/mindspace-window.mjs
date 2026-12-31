// Independent MindSpace BrowserWindow bootstrap. It talks to the shared
// Runtime Host only through the typed protocol delivered by its narrow
// preload; no SQLite, Vault path or second runtime is accessed here.
import { createKnowledgeSpace } from './knowledge.mjs';
import { createMindspaceWorkspace } from './mindspace/workspace.mjs';
import { localizeRuntimeError } from './mindspace/errors.mjs';
import { appendTechnicalDetail } from './mindspace/error-view.mjs';
import { commandEnvelope } from './state.mjs';
import { connectionUsable } from './connection-state.mjs';
import {
  SETTINGS_KEY, normalizeSettings, parseStoredSettings, readStoredPatch, mergeSettingsPatch,
  resolveThemePreference, applyContentFontVariables, savePreferenceFields,
} from './renderer-preferences.mjs';

const api = window.desktop;
const root = document.documentElement;
root.dataset.platform = api.platform === 'darwin' ? 'darwin' : api.platform === 'win32' ? 'win32' : 'linux';
const host = document.getElementById('mindspace-root');
const defaultFonts = {
  text: getComputedStyle(root).getPropertyValue('--font-text').trim(),
  code: getComputedStyle(root).getPropertyValue('--font-code').trim(),
  terminal: getComputedStyle(root).getPropertyValue('--terminal-font').trim(),
};
const storage = window.localStorage;
let preferences = normalizeSettings(readStoredPatch(storage) ?? {});
let persisted = normalizeSettings(readStoredPatch(storage) ?? {});
const pendingFields = new Set();
let workspace = null;
let uiLanguage = 'zh';

const prefersDark = () => {
  try { return matchMedia('(prefers-color-scheme: dark)').matches; } catch { return false; }
};
function resolvedTheme() {
  return resolveThemePreference(preferences.theme, prefersDark());
}
function applyTheme() {
  root.dataset.theme = resolvedTheme();
  workspace?.onThemeChange?.();
}
function applyContentFont() {
  applyContentFontVariables(root, preferences, defaultFonts);
}
function applyPreferences() {
  applyTheme();
  applyContentFont();
}
// Preferences apply before the async connection probe so the first paint uses
// the shared theme and typography instead of the stylesheet defaults.
applyPreferences();

// Protocol routing key only. This scope has no chat row or active conversation.
const workspaceChannel = 'mindspace:workspace';
let connectionState = { event: 'connection', state: 'connecting', runtime: { state: 'unverified' } };

async function deliver(command) {
  const envelope = commandEnvelope(workspaceChannel, command, 0);
  const result = await api.deliver(envelope);
  if (!result?.ok) {
    const error = new Error(result?.error?.message || 'Runtime 请求失败');
    error.kind = result?.error?.kind;
    throw error;
  }
  return result;
}

async function refreshUiLanguage() {
  try {
    const value = await api.getUiLanguage?.();
    uiLanguage = value?.language === 'en' ? 'en' : 'zh';
  } catch { /* keep the previous locale; the memory page defaults to zh */ }
  workspace?.relocalize?.();
}

const knowledge = createKnowledgeSpace({
  deliver: command => deliver(command),
  sessionId: () => workspaceChannel,
  busy: () => false,
  openPage: () => {},
});

workspace = createMindspaceWorkspace({
  deliver,
  channel: workspaceChannel,
  closePage: () => api.openMainWindow?.({}),
  askQuestion: request => api.askQuestion(request),
  openSettings: () => api.openMainWindow?.({ settings: true }),
  openExternal: url => (/^https?:\/\//i.test(String(url)) ? api.openExternal(url) : Promise.resolve()),
  toggleTheme: () => {
    const next = resolvedTheme() === 'dark' ? 'light' : 'dark';
    preferences.theme = next;
    applyTheme();
    try {
      const saved = savePreferenceFields(storage, { theme: next });
      preferences = normalizeSettings(saved);
      persisted = normalizeSettings(saved);
      pendingFields.delete('theme');
    } catch {
      // Kept in memory and retried by the next save; a stale storage event
      // must not discard this window's pending theme change.
      pendingFields.add('theme');
    }
    applyPreferences();
  },
  currentTheme: () => resolvedTheme(),
  connected: () => connectionUsable(connectionState),
  reconnect: () => api.reconnect?.(),
  chooseAsset: () => api.chooseAsset?.(),
  chooseDirectory: () => api.chooseDirectory(),
  knowledge,
  locale: () => uiLanguage,
  storage: window.localStorage,
});
api.onEvent(frame => {
  if (frame?.event === 'connection') {
    connectionState = { ...connectionState, ...frame, runtime: frame.runtime ?? connectionState.runtime };
    workspace.onConnection(frame);
    knowledge.onConnection(frame);
    return;
  }
  // Both projections read the same Runtime stream; each matches its own query
  // ids, and the embedded maintenance view keeps its own R5.1 answers.
  knowledge.consumeEvent(frame);
  workspace.consumeEvent(frame);
  knowledge.onRuntimeEvent(frame);
  if (frame?.event === 'runtime' && frame.data?.type === 'config_reloaded') void refreshUiLanguage();
});
api.onOpenSettings(() => workspace.openStorageSettings());
api.onQuitInspect?.(() => {
  const draftsPersisted = workspace.flushPersisted();
  api.quitInspectResult({ running: false, unsavedDrafts: workspace.unsavedDraftCount(), draftsPersisted });
});
document.addEventListener('keydown', event => {
  if (workspace?.handleKeydown?.(event)) return;
});
window.addEventListener('storage', event => {
  if (!event || (event.key !== SETTINGS_KEY && event.key !== null)) return;
  if (event.storageArea && event.storageArea !== storage) return;
  let incoming;
  let remoteBaseline;
  if (event.key === null || event.newValue === null) {
    incoming = normalizeSettings({});
    remoteBaseline = normalizeSettings({});
  } else {
    const patch = parseStoredSettings(event.newValue);
    if (!patch) return;
    incoming = mergeSettingsPatch(preferences, patch);
    remoteBaseline = mergeSettingsPatch(persisted, patch);
  }
  for (const key of pendingFields) incoming[key] = preferences[key];
  persisted = normalizeSettings(remoteBaseline);
  preferences = normalizeSettings(incoming);
  applyPreferences();
});
const darkMedia = matchMedia('(prefers-color-scheme: dark)');
if (darkMedia?.addEventListener) darkMedia.addEventListener('change', () => {
  if (preferences.theme === 'system') applyTheme();
});
else if (darkMedia?.addListener) darkMedia.addListener(() => {
  if (preferences.theme === 'system') applyTheme();
});
window.addEventListener('beforeunload', event => {
  // Native window close can bypass the application quit inspection.
  if (!workspace.flushPersisted()) {
    event.preventDefault();
    event.returnValue = false;
  }
});

async function initialize() {
  try {
    const status = await api.getConnection();
    if (status && typeof status.state === 'string') connectionState = { ...connectionState, ...status };
  } catch { /* connection updates still arrive through the event stream */ }
  applyPreferences();
  await refreshUiLanguage();
  workspace.open();
  workspace.render(host);
  workspace.onConnection(connectionState);
  if (await api.getOpenSettings()) workspace.openStorageSettings();
}
initialize().catch(error => {
  console.error('MindSpace window initialization failed', error);
  const copy = localizeRuntimeError(error, { context: 'query' });
  const box = document.createElement('div');
  box.style.cssText = 'padding:24px;white-space:pre-wrap;color:var(--error);font:13px var(--font-text);';
  const title = document.createElement('strong');
  title.textContent = 'MindSpace 初始化失败，请重新打开窗口。';
  const detail = document.createElement('p');
  detail.textContent = copy.message;
  box.append(title, detail);
  appendTechnicalDetail(box, copy.detail);
  host.replaceChildren(box);
});
