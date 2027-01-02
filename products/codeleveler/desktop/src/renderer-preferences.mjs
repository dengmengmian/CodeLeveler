// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: preferences.
// Shared desktop preference store: one localStorage key, field-level merge
// across windows, and sanitizers so malformed writes never poison a window.
export const SETTINGS_KEY = 'codeleveler.settings.v1';
export const PREFERENCES_CHANGED_EVENT = 'codeleveler:preferences-changed';
const DEFAULT_SIDEBAR_WORKSPACES = [{ id: 'default', name: '默认分区' }];

export const PREFERENCE_DEFAULTS = Object.freeze({
  theme: 'system', fontSize: 14, codeFontSize: 11, terminalFontSize: 14, terminalGpu: true,
  textFontFamily: '', codeFontFamily: '', terminalFontFamily: '',
  linkOpen: 'side', busySend: 'queue', performance: 'detailed', codingView: true,
  defaultPermission: 'assisted', archivedFilter: 'default', groupMode: 'workspace',
  sortMode: 'updated', manualOrder: { sessions: [], groups: [] },
  pinnedSessions: [], workspacePreferences: {},
  sidebarWorkspaces: DEFAULT_SIDEBAR_WORKSPACES,
  foldedGroups: [],
});

const isPlainObject = value => !!value && typeof value === 'object' && !Array.isArray(value);
const cloneValue = value => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const clampNumber = (value, min, max, fallback) => {
  const number = Number(value);
  if (!Number.isFinite(number)) return fallback;
  return Math.max(min, Math.min(max, number));
};
const fontFamily = value => typeof value === 'string' ? value.slice(0, 200) : '';
const stringOrDefault = (value, fallback) => typeof value === 'string' && value ? value : fallback;

function normalizeSidebarWorkspaces(value) {
  if (!Array.isArray(value) || !value.some(item => item?.id === 'default')
    || !value.every(item => typeof item?.id === 'string' && item.id && typeof item.name === 'string' && item.name)
    || new Set(value.map(item => item.id)).size !== value.length) {
    return DEFAULT_SIDEBAR_WORKSPACES.map(item => ({ ...item }));
  }
  const list = value.map(item => ({ ...item }));
  const home = list.find(item => item.id === 'default');
  const defaultName = DEFAULT_SIDEBAR_WORKSPACES[0].name;
  if (home.name === '默认工作区' && !list.some(item => item.name === defaultName)) {
    home.name = defaultName;
  }
  return list;
}

function normalizeFoldedGroups(value) {
  if (!Array.isArray(value)) return [];
  const unique = [];
  const seen = new Set();
  for (const item of value) {
    if (typeof item !== 'string' || !item || seen.has(item)) continue;
    seen.add(item);
    unique.push(item);
  }
  return unique;
}

/** Sanitize one stored settings object while preserving unknown future keys. */
export function normalizeSettings(input) {
  const stored = isPlainObject(input) ? input : {};
  const baseline = {
    ...PREFERENCE_DEFAULTS,
    manualOrder: { sessions: [], groups: [] },
    pinnedSessions: [],
    workspacePreferences: {},
    sidebarWorkspaces: DEFAULT_SIDEBAR_WORKSPACES.map(item => ({ ...item })),
    foldedGroups: [],
  };
  const merged = { ...baseline, ...cloneValue(stored) };
  merged.theme = ['light', 'dark', 'system'].includes(merged.theme) ? merged.theme : 'system';
  merged.fontSize = clampNumber(merged.fontSize, 10, 22, 14);
  merged.codeFontSize = clampNumber(merged.codeFontSize, 10, 16, 11);
  merged.terminalFontSize = clampNumber(merged.terminalFontSize, 10, 20, 14);
  merged.terminalGpu = merged.terminalGpu !== false;
  merged.textFontFamily = fontFamily(merged.textFontFamily);
  merged.codeFontFamily = fontFamily(merged.codeFontFamily);
  merged.terminalFontFamily = fontFamily(merged.terminalFontFamily);
  merged.linkOpen = ['side', 'system'].includes(merged.linkOpen) ? merged.linkOpen : 'side';
  if (merged.performance === 'off') merged.performance = 'compact';
  if (!['compact', 'detailed'].includes(merged.performance)) merged.performance = 'detailed';
  if (!['queue', 'steer'].includes(merged.busySend)) merged.busySend = 'queue';
  merged.codingView = typeof merged.codingView === 'boolean' ? merged.codingView : true;
  merged.defaultPermission = stringOrDefault(merged.defaultPermission, 'assisted');
  merged.archivedFilter = stringOrDefault(merged.archivedFilter, 'default');
  merged.groupMode = stringOrDefault(merged.groupMode, 'workspace');
  merged.sortMode = stringOrDefault(merged.sortMode, 'updated');
  merged.manualOrder = isPlainObject(merged.manualOrder) ? {
    ...merged.manualOrder,
    sessions: Array.isArray(merged.manualOrder.sessions) ? merged.manualOrder.sessions.slice() : [],
    groups: Array.isArray(merged.manualOrder.groups) ? merged.manualOrder.groups.slice() : [],
  } : { sessions: [], groups: [] };
  merged.pinnedSessions = Array.isArray(merged.pinnedSessions) ? merged.pinnedSessions.slice() : [];
  merged.workspacePreferences = isPlainObject(merged.workspacePreferences) ? { ...merged.workspacePreferences } : {};
  merged.sidebarWorkspaces = normalizeSidebarWorkspaces(merged.sidebarWorkspaces);
  merged.foldedGroups = normalizeFoldedGroups(merged.foldedGroups);
  return merged;
}

/** Parse one JSON string from storage. Malformed or non-object data is null. */
export function parseStoredSettings(raw) {
  if (typeof raw !== 'string' || raw.trim() === '') return null;
  try {
    const parsed = JSON.parse(raw);
    return isPlainObject(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function readStoredState(storage) {
  let raw;
  try { raw = storage?.getItem?.(SETTINGS_KEY); }
  catch { return { status: 'unavailable' }; }
  if (raw === null || raw === undefined) return { status: 'missing' };
  const patch = parseStoredSettings(raw);
  return patch ? { status: 'ok', patch } : { status: 'invalid' };
}

export function readStoredPatch(storage) {
  const state = readStoredState(storage);
  return state.status === 'ok' ? state.patch : null;
}

export function readStoredSettings(storage) {
  const patch = readStoredPatch(storage);
  return patch ? normalizeSettings(patch) : null;
}

/** Apply only the fields present in a valid stored patch onto current settings. */
export function mergeSettingsPatch(current, patch) {
  const base = normalizeSettings(current);
  if (!isPlainObject(patch)) return base;
  const sanitized = normalizeSettings({ ...base, ...patch });
  const merged = cloneValue(base);
  for (const key of Object.keys(patch)) {
    if (Object.hasOwn(sanitized, key)) merged[key] = cloneValue(sanitized[key]);
  }
  return merged;
}

/**
 * Persist a small per-field patch without replacing fields another window
 * changed. Invalid stored JSON is replaced by a valid merged object.
 */
export function savePreferenceFields(storage, fields) {
  const current = readStoredSettings(storage) ?? normalizeSettings({});
  const merged = normalizeSettings({ ...current, ...(isPlainObject(fields) ? fields : {}) });
  storage.setItem(SETTINGS_KEY, JSON.stringify(merged));
  return merged;
}

export function resolveThemePreference(theme, prefersDark) {
  if (theme === 'light' || theme === 'dark') return theme;
  return prefersDark ? 'dark' : 'light';
}

export function contentFontVariables(settings, defaultFonts = {}) {
  const source = normalizeSettings(settings);
  const size = Number(source.fontSize) || 14;
  const family = (value, fallback) => value?.trim() ? `${value.trim()}, ${fallback}` : fallback;
  return {
    '--content-font-size': `${size}px`,
    '--content-font-delta': `${size - 14}px`,
    '--code-font-size': `${Number(source.codeFontSize) || 11}px`,
    '--terminal-gpu': source.terminalGpu ? '1' : '0',
    '--terminal-font-size': `${Number(source.terminalFontSize) || 14}px`,
    '--font-text': family(source.textFontFamily, defaultFonts.text),
    '--font-code': family(source.codeFontFamily, defaultFonts.code),
    '--terminal-font': family(source.terminalFontFamily, defaultFonts.terminal),
  };
}

export function applyContentFontVariables(root, settings, defaultFonts = {}) {
  if (!root?.style?.setProperty) return;
  for (const [name, value] of Object.entries(contentFontVariables(settings, defaultFonts))) {
    root.style.setProperty(name, value);
  }
}

function identical(a, b) {
  if (a === b) return true;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((value, index) => identical(value, b[index]));
  }
  if (isPlainObject(a) && isPlainObject(b)) {
    const aKeys = Object.keys(a);
    if (aKeys.length !== Object.keys(b).length) return false;
    return aKeys.every(key => Object.hasOwn(b, key) && identical(a[key], b[key]));
  }
  return false;
}

export function createPreferencesModule(deps) {
/* ------------------------------------------------------------ preferences */

const root = deps.root ?? null;
const defaultFonts = deps.defaultFonts ?? {};
const storage = globalThis.localStorage;
const hostWindow = globalThis.window ?? null;
const media = typeof globalThis.matchMedia === 'function' ? globalThis.matchMedia('(prefers-color-scheme: dark)') : null;
const prefersDark = () => {
  try { return media ? media.matches === true : false; } catch { return false; }
};
const initialRaw = readStoredPatch(storage);
let settings = normalizeSettings(initialRaw ?? {});
let persisted = cloneValue(normalizeSettings(initialRaw ?? {}));
const foldedGroups = new Set(Array.isArray(settings.foldedGroups) ? settings.foldedGroups : []);
const pendingFields = new Set();

function applyTheme() {
  if (!root) return;
  try { root.dataset.theme = resolveThemePreference(settings.theme, prefersDark()); } catch { /* no document root */ }
}
function applyContentFont() { applyContentFontVariables(root, settings, defaultFonts); }
function applyPreferences() { applyTheme(); applyContentFont(); }
// The first paint reads the shared key before any caller renders.
applyPreferences();

function snapshotLocal() {
  return cloneValue(normalizeSettings({ ...settings, foldedGroups: [...foldedGroups] }));
}
function assignSettings(next) {
  const normalized = normalizeSettings(next);
  for (const key of Object.keys(settings)) {
    if (!Object.hasOwn(normalized, key)) delete settings[key];
  }
  for (const key of Object.keys(normalized)) settings[key] = normalized[key];
  foldedGroups.clear();
  for (const value of normalized.foldedGroups) foldedGroups.add(value);
}
function changedKeys(local, baseline) {
  const keys = new Set([...Object.keys(local), ...Object.keys(baseline)]);
  return [...keys].filter(key => !identical(local[key], baseline[key]));
}
function notifySaveFailure() {
  // Failure is recoverable: settings stay in memory and pendingFields makes
  // the next save retry the unpersisted fields without clobbering other windows.
  import('./ui.mjs')
    .then(({ toast }) => toast('无法保存桌面偏好，修改仅在本次运行中生效', { tone: 'warning' }))
    .catch(() => { /* optional UI module */ });
}
function notifyPreferencesChanged() {
  if (!hostWindow || typeof hostWindow.dispatchEvent !== 'function') return;
  try {
    const event = typeof globalThis.CustomEvent === 'function'
      ? new globalThis.CustomEvent(PREFERENCES_CHANGED_EVENT)
      : typeof globalThis.Event === 'function'
        ? new globalThis.Event(PREFERENCES_CHANGED_EVENT)
        : { type: PREFERENCES_CHANGED_EVENT };
    hostWindow.dispatchEvent(event);
  } catch { /* open views subscribe optionally */ }
}

function saveSettings() {
  const local = snapshotLocal();
  // Invalid caller mutations are normalized before they reach storage or CSS.
  assignSettings(local);
  const changed = changedKeys(local, persisted);
  for (const key of pendingFields) {
    if (!changed.includes(key)) changed.push(key);
  }
  const storedState = readStoredState(storage);
  const base = storedState.status === 'missing'
    ? cloneValue(normalizeSettings({}))
    : storedState.status === 'ok'
      ? cloneValue(normalizeSettings({ ...persisted, ...storedState.patch }))
      : cloneValue(persisted);
  const merged = cloneValue(base);
  for (const key of changed) merged[key] = cloneValue(local[key]);
  let saved = false;
  try {
    storage.setItem(SETTINGS_KEY, JSON.stringify(merged));
    saved = true;
  } catch {
    for (const key of changed) pendingFields.add(key);
    notifySaveFailure();
  }
  if (saved) {
    const normalized = normalizeSettings(merged);
    persisted = cloneValue(normalized);
    pendingFields.clear();
    assignSettings(normalized);
  }
  applyPreferences();
  notifyPreferencesChanged();
  return saved;
}

function onStorage(event) {
  if (!event) return;
  if (event.key !== SETTINGS_KEY && event.key !== null) return;
  if (event.storageArea && event.storageArea !== storage) return;
  // Storage events can arrive out of order, so the payload may describe an
  // older write (or a deletion that a newer write already replaced). Always
  // reconcile against the value currently in storage.
  const storedState = readStoredState(storage);
  if (storedState.status === 'unavailable' || storedState.status === 'invalid') return;
  const currentLocal = snapshotLocal();
  const localDirty = new Set([...changedKeys(currentLocal, persisted), ...pendingFields]);
  let incoming;
  let remoteBaseline;
  if (storedState.status === 'missing') {
    incoming = normalizeSettings({});
    remoteBaseline = normalizeSettings({});
  } else {
    incoming = mergeSettingsPatch(currentLocal, storedState.patch);
    remoteBaseline = mergeSettingsPatch(persisted, storedState.patch);
  }
  for (const key of localDirty) incoming[key] = cloneValue(currentLocal[key]);
  persisted = cloneValue(remoteBaseline);
  assignSettings(incoming);
  applyPreferences();
  notifyPreferencesChanged();
}

if (hostWindow?.addEventListener) hostWindow.addEventListener('storage', onStorage);
const onSystemThemeChange = () => { if (settings.theme === 'system') applyTheme(); };
if (media?.addEventListener) media.addEventListener('change', onSystemThemeChange);
else if (media?.addListener) media.addListener(onSystemThemeChange);

const OPEN_APP_KEY = 'codeleveler.open-in-app.v1';
function savedOpenApp() {
  try { return localStorage.getItem(OPEN_APP_KEY) || null; } catch { return null; }
}
function rememberOpenApp(appId) {
  try { localStorage.setItem(OPEN_APP_KEY, appId); } catch { /* optional */ }
}

return {
  get settings() { return settings; },
  get foldedGroups() { return foldedGroups; },
  saveSettings,
  savedOpenApp,
  rememberOpenApp,
  applyTheme,
  applyContentFont,
};
}
