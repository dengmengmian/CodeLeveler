// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: open in app.
// Factory with explicit live-binding accessors passed through `deps`.
import { el, iconNode, iconButton, toast, openMenu } from './ui.mjs';
export function createOpenInAppModule(deps) {
/* ---------------------------------------------------------- open in app */

function ensureOpenInApps() {
  if (deps.openInAppState.loading || deps.openInAppState.apps) return;
  deps.openInAppState.loading = true;
  deps.openInAppState.preferred ??= deps.savedOpenApp();
  deps.api.openInAppApps().then(apps => {
    deps.openInAppState = { ...deps.openInAppState, apps: Array.isArray(apps) ? apps : [], loading: false, error: null };
  }, error => {
    deps.openInAppState = { ...deps.openInAppState, apps: [], loading: false, error: error?.message ?? '无法获取应用列表' };
  }).finally(() => {
    renderOpenInAppControls();
    deps.renderConversation();
    if (deps.rightbarOpen) deps.renderRightbar();
  });
}

function appLeading(app) {
  if (app?.icon) {
    const image = el('img', 'open-app-icon');
    image.src = app.icon;
    image.alt = '';
    image.width = 16;
    image.height = 16;
    return image;
  }
  return iconNode('external', { size: 14 });
}

async function openInApp(path, appId, { action = 'open', remember = false } = {}) {
  if (!path || (!appId && action !== 'default') || deps.openInAppState.busy) return;
  deps.openInAppState.busy = true;
  renderOpenInAppControls();
  deps.renderConversation();
  if (deps.rightbarOpen) deps.renderRightbar();
  try {
    await deps.api.openInApp({ path, appId, action, sessionId: deps.current?.session.id ?? null });
    if (action === 'open' && remember) {
      deps.openInAppState.preferred = appId;
      deps.rememberOpenApp(appId);
    }
    renderOpenInAppControls();
    if (deps.rightbarOpen) deps.renderRightbar();
  } catch (error) {
    toast(action === 'reveal' ? '无法显示文件位置，请重试' : '打开失败，请重试', { tone: 'warning', holdMs: 3200 });
  } finally {
    deps.openInAppState.busy = false;
    renderOpenInAppControls();
    deps.renderConversation();
    if (deps.rightbarOpen) deps.renderRightbar();
  }
}

function openInAppMenu(anchor, path, kind) {
  ensureOpenInApps();
  const apps = deps.openInAppState.apps ?? [];
  const preferred = apps.find(app => app.id === deps.openInAppState.preferred)?.id ?? apps[0]?.id ?? null;
  const items = [];
  if (deps.openInAppState.loading) items.push({ label: '正在读取应用…', disabled: true });
  else if (deps.openInAppState.error) items.push({ label: '无法获取应用列表', disabled: true, title: deps.openInAppState.error });
  else {
    for (const app of apps) {
      items.push({
        label: app.id === preferred ? `${app.name}（默认）` : app.name,
        image: app.icon ?? undefined,
        checked: app.id === preferred,
        onSelect: () => openInApp(path, app.id, { remember: kind === 'directory' }),
      });
    }
    if (kind === 'file') {
      items.push({ divider: true });
      items.push({ label: '使用系统默认应用', icon: 'external', onSelect: () => openInApp(path, null, { action: 'default' }) });
      items.push({ label: '显示文件位置', icon: 'folder', onSelect: () => openInApp(path, apps[0]?.id ?? 'finder', { action: 'reveal' }) });
    }
  }
  openMenu({ anchor, items, align: 'end', width: 220 });
}

function absoluteOpenPath(value) {
  if (!value) return null;
  if (value.startsWith('/') || value.startsWith('\\\\') || /^[A-Za-z]:[\\/]/.test(value)) return value;
  const root = deps.sessionFileRoot();
  if (!root) return null;
  const separator = root.includes('\\') ? '\\' : '/';
  return `${root.replace(/[\\/]+$/, '')}${separator}${value.replace(/^[\\/]+/, '')}`;
}

function renderOpenInAppInto(host, value, kind) {
  if (!host) return;
  const path = absoluteOpenPath(value);
  if (!path) { host.hidden = true; host.replaceChildren(); return; }
  if (kind === 'file' && deps.current?.session.execution_workspace && deps.api.platform !== 'darwin') {
    host.hidden = false;
    const button = iconButton('external', '使用系统默认应用', { className: 'open-app-primary' });
    button.disabled = deps.openInAppState.busy;
    button.addEventListener('click', () => openInApp(path, null, { action: 'default' }));
    host.replaceChildren(button);
    return;
  }
  ensureOpenInApps();
  host.hidden = false;
  host.replaceChildren();
  const apps = deps.openInAppState.apps;
  if (!deps.openInAppState.loading && apps && apps.length === 0) { host.hidden = true; return; }
  const preferred = apps?.find(app => app.id === deps.openInAppState.preferred) ?? apps?.[0] ?? null;
  const primary = el('button', 'open-app-primary');
  primary.type = 'button';
  primary.disabled = deps.openInAppState.loading || !!deps.openInAppState.busy || !preferred;
  primary.setAttribute('aria-label', preferred ? `用 ${preferred.name} 打开` : '正在读取应用');
  primary.dataset.tooltip = preferred ? `用 ${preferred.name} 打开` : '正在读取应用';
  if (deps.openInAppState.busy) primary.append(el('span', 'open-app-spinner'));
  else if (deps.openInAppState.loading) primary.classList.add('loading');
  else primary.append(preferred ? appLeading(preferred) : iconNode('external', { size: 14 }));
  primary.addEventListener('click', () => {
    if (preferred) openInApp(path, preferred.id, { remember: kind === 'directory' });
  });
  host.append(primary);
  if ((apps?.length ?? 0) > 1 || kind === 'file') {
    const more = el('button', 'open-app-more');
    more.type = 'button';
    more.setAttribute('aria-label', '更多打开方式');
    more.setAttribute('aria-haspopup', 'menu');
    more.dataset.tooltip = '更多打开方式';
    more.append(iconNode('chevronDown', { size: 10 }));
    more.disabled = deps.openInAppState.loading || !!deps.openInAppState.busy;
    more.addEventListener('click', () => openInAppMenu(more, path, kind));
    host.append(more);
  }
}

function renderOpenInAppControls() {
  const host = deps.$('open-in-app');
  if (deps.agentDrilldown) { host.hidden = true; host.replaceChildren(); return; }
  renderFileDirectoryControl(host, deps.current?.session);
}

function renderFileDirectoryControl(host, session) {
  if (!session?.execution_workspace) {
    renderOpenInAppInto(host, session?.repository, 'directory');
    return;
  }
  host.hidden = false;
  const button = iconButton('folderOpen', '打开输出文件夹', {
    className: 'open-app-primary',
    tooltip: '打开输出文件夹',
  });
  button.addEventListener('click', () => deps.action(() => deps.api.openManagedOutputs(session.id), {
    clearGlobal: false,
    onError: message => toast(message, { tone: 'error' }),
  }));
  host.replaceChildren(button);
}
  return {
    openInApp,
    renderOpenInAppInto,
    renderOpenInAppControls,
    renderFileDirectoryControl,
  };
}