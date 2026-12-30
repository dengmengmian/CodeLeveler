// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: message.
// Factory with explicit live-binding accessors passed through `deps`.
import { toast } from './ui.mjs';
export function createMessageLinksModule(deps) {
/* ---------------------------------------------------------------- message */

function localFileReference(value) {
  const text = String(value ?? '');
  if (!text || /^[a-z][a-z0-9+.-]*:/i.test(text) || text.startsWith('#') || text.startsWith('/')) return null;
  const match = /^([^#]+?)(?:#L(\d+)(?:-L?(\d+))?)?$/.exec(text);
  if (!match) return null;
  let path;
  try { path = decodeURIComponent(match[1]); } catch { path = match[1]; }
  path = path.replace(/^\.\//, '');
  if (!path || !/\.[A-Za-z0-9]{1,8}$/.test(path)) return null;
  return { path, line: Number(match[2]) || null, lineEnd: Number(match[3]) || Number(match[2]) || null };
}

function openLocalReference(reference) {
  if (!reference) return false;
  if (!deps.sessionFileRoot()) {
    toast('当前会话没有工作区，无法打开文件', { tone: 'info', holdMs: 2600 });
    return true;
  }
  deps.openPreviewForPath(reference.path, reference.path.split(/[\\/]/).filter(Boolean).at(-1), { line: reference.line, lineEnd: reference.lineEnd });
  return true;
}

async function openMessageLink(url) {
  if (openLocalReference(localFileReference(url))) return;
  if (deps.settings.linkOpen === 'system') {
    try { await deps.api.openExternal(url); }
    catch (error) { toast(`无法打开链接：${error.message}`, { tone: 'error', holdMs: 4000 }); }
    return;
  }
  const tab = deps.openRightbarTab('browser');
  if (!tab) return;
  await deps.ensureBrowserTab(tab);
  await deps.browserCommand('navigate', { url }, tab);
  deps.renderRightbar();
}
  return {
    localFileReference,
    openMessageLink,
  };
}