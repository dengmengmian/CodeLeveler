// Secondary maintenance/settings entry inside the MindSpace workspace. It
// reuses the R5.1 projection page (usage, backup/verify, restore preflight,
// cutover, health, auto-commit, layout migration) instead of reimplementing
// its authority-bound flows.
import { el, iconNode } from '../ui.mjs';

export const MAINTENANCE_TABS = [
  ['usage', 'Token 与成本'],
  ['maintenance', '备份与切换'],
  ['settings', '健康与设置'],
];

export function renderMaintenanceView(ws, host, activeTab) {
  const root = el('div', 'ms-maintenance-view');
  host.append(root);
  let destroyed = false;
  let knowledgeHost = null;

  function paint() {
    if (destroyed) return;
    root.replaceChildren();
    const status = ws.state.status;
    const active = status?.backend === 'mindspace' && status.initialized;
    const tabs = active ? MAINTENANCE_TABS : MAINTENANCE_TABS.filter(([id]) => id !== 'settings');
    if (!tabs.some(([id]) => id === activeTab)) activeTab = 'maintenance';
    const head = el('div', 'ms-maintenance-head');
    const copy = el('div');
    copy.append(el('h1', 'ms-doc-title', '设置与维护'));
    const actions = el('div', 'ms-row');
    const settings = el('button', 'button secondary small');
    settings.type = 'button';
    settings.append(iconNode('settings', { size: 14 }), el('span', undefined, 'CodeLeveler 设置'));
    settings.addEventListener('click', () => ws.openSettings('general'));
    actions.append(settings);
    copy.append(actions);
    head.append(copy);
    root.append(head);

    const nav = el('div', 'ms-segmented ms-maintenance-tabs');
    nav.setAttribute('role', 'tablist');
    nav.setAttribute('aria-label', '维护分类');
    for (const [id, label] of tabs) {
      const button = el('button', activeTab === id ? 'active' : '', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(activeTab === id));
      button.addEventListener('click', () => {
        if (activeTab === id) return;
        ws.setMaintenanceTab(id);
      });
      nav.append(button);
    }
    root.append(nav);
    if (!ws.sessionId()) {
      root.append(el('div', 'ms-state', '请先打开一个会话：维护查询通过该会话所属的运行时读取。'));
      return;
    }
    if (!ws.knowledge?.embed) {
      root.append(el('div', 'ms-state ms-error', '维护投影模块不可用。'));
      return;
    }
    knowledgeHost = el('div', 'ms-maintenance-host');
    root.append(knowledgeHost);
    ws.knowledge.embed(knowledgeHost, activeTab, tabs);
  }

  paint();
  return { destroy() { destroyed = true; knowledgeHost = null; }, refresh() { paint(); } };
}