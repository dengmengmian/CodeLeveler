// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: preferences.
// Factory with explicit live-binding accessors passed through `deps`.
import { toast } from './ui.mjs';
export function createPreferencesModule(deps) {
/* ------------------------------------------------------------ preferences */

const SETTINGS_KEY = 'codeleveler.settings.v1';
const settings = loadSettings();
const foldedGroups = new Set(Array.isArray(settings.foldedGroups) ? settings.foldedGroups : []);

function loadSettings() {
  const defaults = {
    theme: 'system', fontSize: 14, codeFontSize: 11, terminalFontSize: 13,
    textFontFamily: '', codeFontFamily: '', terminalFontFamily: '',
    linkOpen: 'side', busySend: 'queue', performance: 'detailed', codingView: true,
    defaultPermission: 'assisted', archivedFilter: 'default', groupMode: 'workspace',
    sortMode: 'updated', manualOrder: { sessions: [], groups: [] },
    pinnedSessions: [], workspacePreferences: {},
    sidebarWorkspaces: [{ id: 'default', name: '默认分区' }],
  };
  try {
    const stored = JSON.parse(localStorage.getItem(SETTINGS_KEY) || '{}');
    const merged = { ...defaults, ...(stored && typeof stored === 'object' ? stored : {}) };
    if (merged.performance === 'off') merged.performance = 'compact';
    if (!['compact', 'detailed'].includes(merged.performance)) merged.performance = 'detailed';
    if (!['queue', 'steer'].includes(merged.busySend)) merged.busySend = 'queue';
    if (!Array.isArray(merged.pinnedSessions)) merged.pinnedSessions = [];
    if (!merged.workspacePreferences || typeof merged.workspacePreferences !== 'object' || Array.isArray(merged.workspacePreferences)) {
      merged.workspacePreferences = {};
    }
    if (!Array.isArray(merged.sidebarWorkspaces) || !merged.sidebarWorkspaces.some(item => item?.id === 'default')
      || !merged.sidebarWorkspaces.every(item => typeof item?.id === 'string' && item.id && typeof item.name === 'string' && item.name)
      || new Set(merged.sidebarWorkspaces.map(item => item.id)).size !== merged.sidebarWorkspaces.length) {
      merged.sidebarWorkspaces = defaults.sidebarWorkspaces;
    }
    const home = merged.sidebarWorkspaces.find(item => item.id === 'default');
    const defaultName = defaults.sidebarWorkspaces[0].name;
    if (home.name === '默认工作区' && !merged.sidebarWorkspaces.some(item => item.name === defaultName)) {
      home.name = defaultName;
    }
    merged.fontSize = Math.max(10, Math.min(22, Number(merged.fontSize) || 14));
    merged.codeFontSize = Math.max(10, Math.min(16, Number(merged.codeFontSize) || 11));
    merged.terminalFontSize = Math.max(10, Math.min(20, Number(merged.terminalFontSize) || 13));
    return merged;
  } catch { return defaults; }
}
function saveSettings() {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify({ ...settings, foldedGroups: [...foldedGroups] })); }
  catch { toast('无法保存桌面偏好，修改仅在本次运行中生效', { tone: 'warning' }); }
}
const OPEN_APP_KEY = 'codeleveler.open-in-app.v1';
function savedOpenApp() {
  try { return localStorage.getItem(OPEN_APP_KEY) || null; } catch { return null; }
}
function rememberOpenApp(appId) {
  try { localStorage.setItem(OPEN_APP_KEY, appId); } catch { /* optional */ }
}
function resolvedTheme() {
  return settings.theme === 'system'
    ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')
    : settings.theme;
}
function applyTheme() { deps.root.dataset.theme = resolvedTheme(); }
window.addEventListener('storage', event => {
  if (event.key !== SETTINGS_KEY) return;
  try {
    const stored = JSON.parse(event.newValue || '{}');
    if (['light', 'dark', 'system'].includes(stored?.theme)) { settings.theme = stored.theme; applyTheme(); }
  } catch { /* ignore a malformed external preference write */ }
});
function applyContentFont() {
  const size = Number(settings.fontSize) || 14;
  deps.root.style.setProperty('--content-font-size', `${size}px`);
  deps.root.style.setProperty('--content-font-delta', `${size - 14}px`);
  deps.root.style.setProperty('--code-font-size', `${Number(settings.codeFontSize) || 11}px`);
  deps.root.style.setProperty('--terminal-font-size', `${Number(settings.terminalFontSize) || 13}px`);
  const family = (value, fallback) => value?.trim() ? `${value.trim()}, ${fallback}` : fallback;
  deps.root.style.setProperty('--font-text', family(settings.textFontFamily, deps.defaultFonts.text));
  deps.root.style.setProperty('--font-code', family(settings.codeFontFamily, deps.defaultFonts.code));
  deps.root.style.setProperty('--terminal-font', family(settings.terminalFontFamily, deps.defaultFonts.terminal));
}
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
  if (settings.theme === 'system') applyTheme();
});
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