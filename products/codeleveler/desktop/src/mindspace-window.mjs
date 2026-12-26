// Independent MindSpace BrowserWindow bootstrap. It talks to the shared
// Runtime Host only through the typed protocol delivered by its narrow
// preload; no SQLite, Vault path or second runtime is accessed here.
import { createKnowledgeSpace } from './knowledge.mjs';
import { createMindspaceWorkspace } from './mindspace/workspace.mjs';
import { localizeRuntimeError } from './mindspace/errors.mjs';
import { appendTechnicalDetail } from './mindspace/error-view.mjs';
import { commandEnvelope } from './state.mjs';
import { connectionUsable } from './connection-state.mjs';

const api = window.desktop;
const root = document.documentElement;
root.dataset.platform = api.platform === 'darwin' ? 'darwin' : api.platform === 'win32' ? 'win32' : 'linux';
const host = document.getElementById('mindspace-root');
const SETTINGS_KEY = 'codeleveler.settings.v1';

function storedSettings() {
  try {
    const parsed = JSON.parse(localStorage.getItem(SETTINGS_KEY) || '{}');
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}
function resolvedTheme() {
  const theme = storedSettings().theme;
  if (theme === 'dark' || theme === 'light') return theme;
  return matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

let workspace = null;
// Protocol routing key only. This scope has no chat row or active conversation.
const workspaceChannel = 'mindspace:workspace';
let connectionState = { event: 'connection', state: 'connecting', runtime: { state: 'unverified' } };

function applyTheme() {
  root.dataset.theme = resolvedTheme();
  workspace?.onThemeChange?.();
}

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
    const settings = storedSettings();
    settings.theme = next;
    try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* preference not persisted */ }
    applyTheme();
  },
  currentTheme: () => resolvedTheme(),
  connected: () => connectionUsable(connectionState),
  reconnect: () => api.reconnect?.(),
  chooseAsset: () => api.chooseAsset?.(),
  chooseDirectory: () => api.chooseDirectory(),
  knowledge,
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
  if (event.key === SETTINGS_KEY) applyTheme();
});
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
  if (!storedSettings().theme || storedSettings().theme === 'system') applyTheme();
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
  applyTheme();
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