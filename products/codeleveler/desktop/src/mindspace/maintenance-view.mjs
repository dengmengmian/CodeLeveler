// Secondary maintenance/settings entry inside the MindSpace workspace. It
// reuses the R5.1 projection page (usage, backup/verify, restore preflight,
// cutover, health, auto-commit, layout migration) instead of reimplementing
// its authority-bound flows.
import { el, iconNode, wireTabs } from '../ui.mjs';

export const MAINTENANCE_TABS = [
  ['storage', '存储路径'],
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
      button.dataset.tab = id;
      button.addEventListener('click', () => {
        if (activeTab === id) return;
        ws.setMaintenanceTab(id);
      });
      nav.append(button);
    }
    wireTabs(nav);
    root.append(nav);
    if (activeTab === 'storage') {
      if (!status) {
        root.append(el('div', 'ms-state', ws.state.statusError || '正在读取存储路径…'));
        return;
      }
      const section = el('section', 'ms-storage');
      section.append(el('h2', undefined, active ? status.active_space?.name || '当前知识空间' : '建议存储位置'));
      const paths = el('dl');
      paths.append(el('dt', undefined, '笔记与资料目录'), el('dd', undefined, status.vault_path || '未设置'),
        el('dt', undefined, '状态目录'), el('dd', undefined, status.state_path || '未设置'));
      section.append(paths, el('p', undefined, '选择另一组目录即可切换空间。原目录中的数据会保留在原处。'), ws.spaceActions());
      root.append(section);
      return;
    }
    if (!ws.knowledge?.embed) {
      root.append(el('div', 'ms-state ms-error', '维护投影模块不可用。'));
      return;
    }
    knowledgeHost = el('div', 'ms-maintenance-host');
    root.append(knowledgeHost);
    ws.knowledge.embed(knowledgeHost, activeTab, tabs.filter(([id]) => id !== 'storage'));
  }

  paint();
  return { destroy() { destroyed = true; knowledgeHost = null; }, refresh() { paint(); } };
}