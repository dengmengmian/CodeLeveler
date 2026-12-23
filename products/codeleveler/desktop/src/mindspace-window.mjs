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
let sessionId = null;
let connectionState = { event: 'connection', state: 'connecting', runtime: { state: 'unverified' } };

function applyTheme() {
  root.dataset.theme = resolvedTheme();
  workspace?.onThemeChange?.();
}

async function deliver(command) {
  if (!sessionId) throw new Error('还没有可用的会话；请在 CodeLeveler 主窗口打开或新建会话。');
  const envelope = commandEnvelope(sessionId, command, 0);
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
  sessionId: () => sessionId,
  busy: () => false,
  openPage: () => {},
});

workspace = createMindspaceWorkspace({
  deliver,
  sessionId: () => sessionId,
  closePage: () => api.openMainWindow?.({}),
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
api.onSession?.(payload => {
  const next = typeof payload?.session_id === 'string' && payload.session_id ? payload.session_id : null;
  if (next && next !== sessionId) {
    sessionId = next;
    knowledge.onSessionChanged();
    workspace.onSessionChanged();
  }
});
api.onQuitInspect?.(() => {
  workspace.flushPersisted?.();
  api.quitInspectResult({ running: false, unsavedDrafts: workspace.unsavedDraftCount?.() ?? 0 });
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
window.addEventListener('beforeunload', () => {
  try { workspace.flushPersisted?.(); } catch { /* window teardown cannot retry */ }
});

async function initialize() {
  try {
    const info = await api.getSession();
    if (typeof info?.session_id === 'string' && info.session_id) sessionId = info.session_id;
  } catch { /* render without a session; the live update will follow */ }
  try {
    const status = await api.getConnection();
    if (status && typeof status.state === 'string') connectionState = { ...connectionState, ...status };
  } catch { /* connection updates still arrive through the event stream */ }
  applyTheme();
  workspace.open();
  workspace.render(host);
  workspace.onConnection(connectionState);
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