// MindSpace landing view: recent notes, real counts and quick paths into the
// workspace. It never reads SQLite; every number comes from QueryMindSpace.
import { el, iconNode } from '../ui.mjs';
import { formatCount, formatTime, nodeTypeLabel } from './store.mjs';

export function renderHomeView(ws, host) {
  const root = el('div', 'ms-home-view');
  host.append(root);
  let destroyed = false;

  function paint() {
    if (destroyed) return;
    root.replaceChildren();
    const status = ws.state.status;
    const active = status?.backend === 'mindspace' && status.initialized;
    const space = status?.active_space ?? status?.spaces?.find(item => item.space_id === status?.selected_space_id);
    root.append(el('div', 'ms-eyebrow', `MINDSPACE / ${space?.name ?? status?.backend ?? 'KNOWLEDGE'}`));
    root.append(el('h1', 'ms-home-title', '知识首页'));
    root.append(el('p', 'ms-home-desc', '你的笔记、原始资料、OCR 证据与 AI 提案在同一条受控知识链路里。中间阅读与编辑始终优先，左右面板按需展开。'));

    if (!ws.sessionId()) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, '先打开一个会话'), el('p', undefined, 'MindSpace 通过当前会话所属的运行时读取与写入你的知识空间。请先在 CodeLeveler 打开或新建一个会话，再进入知识空间。'));
      const back = el('button', 'button secondary small', '返回会话');
      back.type = 'button';
      back.addEventListener('click', () => ws.closePage());
      box.append(back);
      root.append(box);
      return;
    }
    if (!status) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, ws.state.statusError ? '知识空间状态不可用' : '正在读取知识空间…'), el('p', undefined, ws.state.statusError || '等待运行时回答 Status 查询。'));
      if (ws.state.statusError) {
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => ws.reloadStatus(true));
        box.append(retry);
      }
      root.append(box);
      return;
    }
    if (!active) {
      const box = el('section', 'ms-backend-card');
      box.append(el('div', 'ms-eyebrow', status.backend === 'legacy_memory' ? 'LEGACY MEMORY' : status.backend === 'disabled' ? 'MINDSPACE DISABLED' : 'MINDSPACE UNINITIALIZED'));
      box.append(el('h2', undefined, status.backend === 'legacy_memory' ? '当前使用 Legacy Memory 后端' : status.backend === 'disabled' ? '知识空间当前已禁用' : 'MindSpace 尚未初始化'));
      box.append(el('p', 'ms-muted', status.reason || (status.backend === 'legacy_memory' ? 'Legacy Memory 仍在服务当前会话；切换到 MindSpace 前可先检查预检、备份与回滚路径。' : '你仍可查看 Token 成本、备份与后端切换预检，并在准备好后启用 MindSpace。')));
      if (status.vault_path) box.append(el('p', 'ms-mono ms-small', `Vault: ${status.vault_path}`));
      const actions = el('div', 'ms-row');
      const maintenance = el('button', 'button primary small', '打开备份与切换');
      maintenance.type = 'button';
      maintenance.addEventListener('click', () => ws.openMaintenance('maintenance'));
      const usage = el('button', 'button secondary small', '查看 Token 与成本');
      usage.type = 'button';
      usage.addEventListener('click', () => ws.openMaintenance('usage'));
      const settings = el('button', 'button ghost small', 'CodeLeveler 设置');
      settings.type = 'button';
      settings.addEventListener('click', () => ws.openSettings('general'));
      actions.append(maintenance, usage, settings);
      box.append(actions);
      root.append(box);
      return;
    }
    if (status.error) root.append(el('div', 'ms-banner ms-banner-warning', status.error));

    const counts = status.counts ?? {};
    const grid = el('div', 'ms-home-grid');
    const recentCard = el('section', 'ms-home-card');
    recentCard.append(el('h3', undefined, '最近使用'));
    const recent = status.recent_nodes ?? [];
    if (!recent.length) {
      if ((counts.nodes ?? 0) === 0 && (counts.assets ?? 0) === 0) {
        const empty = el('div', 'ms-inline-empty');
        empty.append(el('p', undefined, 'Vault 为空。创建第一篇 Markdown 笔记，或从 04-Resources 导入一份真实资料。'));
        const create = el('button', 'button primary small', '新建笔记');
        create.type = 'button';
        create.addEventListener('click', () => ws.openNewNoteDialog());
        empty.append(create);
        recentCard.append(empty);
      } else {
        recentCard.append(el('p', 'ms-muted ms-small', '还没有最近打开的笔记。从左侧文件目录展开分类开始浏览。'));
      }
    }
    for (const node of recent.slice(0, 8)) {
      const row = el('button', 'ms-recent-link');
      row.type = 'button';
      row.dataset.nodeId = node.node_id;
      row.append(iconNode('fileText', { size: 15 }));
      const copy = el('span', 'ms-recent-copy');
      copy.append(el('span', 'ms-recent-title', node.title || node.path));
      copy.append(el('span', 'ms-recent-path', node.path));
      row.append(copy);
      row.append(el('small', undefined, formatTime(node.updated_at)));
      row.addEventListener('click', () => ws.openNote(node.node_id));
      recentCard.append(row);
    }
    if (Array.isArray(status.directories) && status.directories.length && (counts.nodes ?? 0) > 0) {
      const hint = el('p', 'ms-muted ms-small', `目录 ${status.directories.length} 个 · 笔记 ${formatCount(counts.nodes)} 篇 · 资料 ${formatCount(counts.assets)} 份`);
      recentCard.append(hint);
    }
    grid.append(recentCard);

    const overview = el('section', 'ms-home-card');
    overview.append(el('h3', undefined, '知识概览'));
    const stats = [
      ['笔记节点', counts.nodes, () => ws.openHome()],
      ['修订版本', counts.revisions, null],
      ['语义关系', counts.relations, () => ws.openGraph('global')],
      ['资料', counts.assets, () => ws.focusExplorer()],
    ];
    for (const [label, value, handler] of stats) {
      const row = el(handler ? 'button' : 'div', 'ms-home-stat');
      if (handler) { row.type = 'button'; row.addEventListener('click', handler); }
      row.append(el('span', undefined, label), el('b', undefined, formatCount(value)));
      overview.append(row);
    }
    const pending = counts.proposals_pending ?? 0;
    const approved = counts.proposals_approved_awaiting_commit ?? 0;
    const issues = (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
    const reviewRow = el('button', 'ms-home-stat ms-home-stat-action');
    reviewRow.type = 'button';
    reviewRow.append(el('span', undefined, '待确认建议'), el('b', undefined, `${formatCount(pending + approved + issues)}`));
    reviewRow.addEventListener('click', () => ws.openReviews());
    overview.append(reviewRow);
    if (pending || approved || issues) {
      overview.append(el('p', 'ms-muted ms-small', `待确认提案 ${pending} · 已批准待应用 ${approved} · 待处理事项 ${issues}。审核提醒不会打断编辑。`));
    }
    const quick = el('div', 'ms-home-actions');
    const addQuick = (label, iconName, className, handler) => {
      const button = el('button', `button ${className} small`);
      button.type = 'button';
      button.append(iconNode(iconName, { size: 14 }), el('span', undefined, label));
      button.addEventListener('click', handler);
      quick.append(button);
    };
    addQuick('新建笔记', 'plus', 'primary', () => ws.openNewNoteDialog());
    addQuick('导入资料', 'upload', 'secondary', () => ws.importAsset(false));
    addQuick('知识图谱', 'network', 'secondary', () => ws.openGraph('global'));
    addQuick('待确认建议', 'inbox', 'secondary', () => ws.openReviews());
    addQuick('设置与维护', 'settings', 'ghost', () => ws.openMaintenance('maintenance'));
    overview.append(quick);

    const metaCard = el('section', 'ms-home-card ms-home-meta');
    metaCard.append(el('h3', undefined, '后端与位置'));
    metaCard.append(el('p', 'ms-muted ms-small', `后端 ${status.backend} · ${status.vault_layout || 'MKP'} · 流程语言 ${status.output_language || '-'}`));
    if (status.vault_path) metaCard.append(el('p', 'ms-mono ms-small', `Vault: ${status.vault_path}`));
    if (status.state_path) metaCard.append(el('p', 'ms-mono ms-small', `State: ${status.state_path}`));
    if (status.activity?.watcher_running) metaCard.append(el('p', 'ms-muted ms-small', '文件 Watcher 运行中 · 外部编辑会被监视（不会覆盖人工文件）'));
    if (status.activity?.watcher_last_error) metaCard.append(el('div', 'ms-banner ms-banner-warning', `Watcher: ${status.activity.watcher_last_error}`));
    grid.append(overview, metaCard);
    root.append(grid);

    const types = [...new Set(recent.map(node => node.node_type).filter(Boolean))];
    if (types.length) root.append(el('p', 'ms-muted ms-small', `最近节点类型：${types.map(nodeTypeLabel).join('、')}`));
  }

  paint();
  return { destroy() { destroyed = true; }, refresh() { paint(); } };
}