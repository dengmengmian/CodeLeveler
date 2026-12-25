// MindSpace landing view: recent notes, real counts and quick paths into the
// workspace. It never reads SQLite; every number comes from QueryMindSpace.
import { el, iconNode } from '../ui.mjs';
import { formatCount, formatTime } from './store.mjs';
import { localizeRuntimeError, initializationStateCopy } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

export function renderHomeView(ws, host) {
  const root = el('div', 'ms-home-view');
  host.append(root);
  let destroyed = false;

  function pathSummary(status) {
    const list = el('dl', 'ms-found-paths');
    if (status?.vault_path) {
      list.append(el('dt', undefined, '笔记与资料目录'), el('dd', undefined, status.vault_path));
    }
    if (status?.state_path) {
      list.append(el('dt', undefined, '状态目录'), el('dd', undefined, status.state_path));
    }
    return list;
  }

  function paintInactiveStatus(status) {
    const state = status.initialization_state;
    const copy = initializationStateCopy(status);
    if (state === 'initialized_disabled') {
      const setup = el('section', 'ms-setup ms-found-space');
      const symbol = el('div', 'ms-setup-mark');
      symbol.append(iconNode('folderTree', { size: 32 }));
      const name = status.active_space?.name || status.spaces?.find(space => space.space_id === status.selected_space_id)?.name || '我的知识空间';
      setup.append(
        symbol,
        el('h1', undefined, copy.title),
        el('p', 'ms-found-name', name),
        el('p', undefined, copy.desc),
      );
      if (status.vault_path || status.state_path) setup.append(pathSummary(status));
      const actions = el('div', 'ms-row ms-found-actions');
      const open = el('button', 'button primary');
      open.type = 'button';
      open.append(iconNode('folderOpen', { size: 16 }), el('span', undefined, '打开知识空间'));
      open.addEventListener('click', () => ws.openDisabledSpace());
      const enable = el('button', 'button secondary');
      enable.type = 'button';
      enable.append(iconNode('checkCircle', { size: 16 }), el('span', undefined, '启用记忆'));
      enable.addEventListener('click', () => ws.openEnableMemory());
      actions.append(open, enable);
      setup.append(actions);
      setup.append(el('p', 'ms-muted ms-small', '打开知识空间只进行只读浏览，不会改变当前记忆后端；启用记忆会进入正式切换预检与确认流程。'));
      const details = el('div', 'ms-setup-status');
      const maintenance = el('button', undefined, '打开备份与切换');
      maintenance.type = 'button';
      maintenance.addEventListener('click', () => ws.openMaintenance('maintenance'));
      details.append(maintenance);
      setup.append(details);
      root.append(setup);
      return;
    }
    const incomplete = state === 'initialization_incomplete';
    const invalid = state === 'invalid_or_inaccessible';
    const setup = el('section', `ms-setup${incomplete ? ' ms-setup-recovery' : ''}${invalid ? ' ms-setup-error' : ''}`);
    const symbol = el('div', 'ms-setup-mark');
    symbol.append(iconNode(incomplete ? 'alert' : invalid ? 'alert' : 'folderTree', { size: 32 }));
    setup.append(
      symbol,
      el('h1', undefined, copy.title),
    );
    if (invalid) {
      setup.append(el('p', undefined, '知识空间状态暂时无法读取。请检查目录权限或选择有效的知识空间。'));
      const message = el('p', 'ms-error-line');
      message.setAttribute('role', 'alert');
      message.textContent = copy.desc;
      setup.append(message);
    } else {
      setup.append(el('p', undefined, copy.desc));
    }
    if (status.vault_path || status.state_path) setup.append(pathSummary(status));
    if (incomplete) {
      const actions = el('div', 'ms-row ms-found-actions');
      const recover = el('button', 'button primary');
      recover.type = 'button';
      recover.append(iconNode('refresh', { size: 16 }), el('span', undefined, '恢复初始化'));
      recover.addEventListener('click', () => ws.openRecoveryDialog());
      const open = el('button', 'button secondary');
      open.type = 'button';
      open.append(iconNode('folderOpen', { size: 16 }), el('span', undefined, '打开已有知识空间'));
      open.addEventListener('click', () => ws.openSpaceDialog(false));
      actions.append(recover, open);
      setup.append(actions);
    } else {
      setup.append(ws.spaceActions());
    }
    const details = el('div', 'ms-setup-status');
    const retry = el('button', 'button secondary small', '重新读取状态');
    retry.type = 'button';
    retry.addEventListener('click', () => ws.reloadStatus(true));
    details.append(retry);
    const maintenance = el('button', undefined, '打开备份与切换');
    maintenance.type = 'button';
    maintenance.addEventListener('click', () => ws.openMaintenance('maintenance'));
    details.append(maintenance);
    setup.append(details);
    root.append(setup);
  }

  function paint() {
    if (destroyed) return;
    root.replaceChildren();
    const status = ws.state.status;
    const browsing = ws.statusBrowsing?.() ?? false;
    const readable = ws.statusReadable?.() ?? (status?.backend === 'mindspace' && status.initialized);
    if (status && !readable) {
      paintInactiveStatus(status);
      return;
    }
    const homeHead = el('div', 'ms-home-head');
    homeHead.append(el('h1', 'ms-home-title', '知识首页'));
    if (status) {
      const quick = el('div', 'ms-home-quick');
      const qNote = el('button', 'button primary small');
      qNote.type = 'button';
      qNote.append(iconNode('plus', { size: 13 }), el('span', undefined, '新建笔记'));
      qNote.addEventListener('click', () => ws.createNewNote());
      const qAsset = el('button', 'button secondary small');
      qAsset.type = 'button';
      qAsset.append(iconNode('upload', { size: 13 }), el('span', undefined, '导入资料'));
      qAsset.addEventListener('click', () => ws.importAsset?.());
      const qGraph = el('button', 'button secondary small');
      qGraph.type = 'button';
      qGraph.append(iconNode('network', { size: 13 }), el('span', undefined, '知识图谱'));
      qGraph.addEventListener('click', () => ws.openGraph('global'));
      quick.append(qNote, qAsset, qGraph);
      homeHead.append(quick);
    }
    root.append(homeHead);
    if (!status) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, ws.state.statusError ? '知识空间状态不可用' : '正在读取知识空间…'));
      if (ws.state.statusError) {
        const copy = localizeRuntimeError(ws.state.statusError, { context: 'query' });
        box.append(el('p', undefined, copy.message));
        appendTechnicalDetail(box, copy.detail);
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => ws.reloadStatus(true));
        box.append(retry);
      }
      root.append(box);
      return;
    }
    if (browsing) {
      const banner = el('div', 'ms-banner ms-banner-warning ms-browse-banner');
      banner.append(el('span', 'ms-banner-text', '当前为只读浏览：知识空间尚未启用为当前记忆后端。'));
      const enable = el('button', 'button primary small', '启用记忆');
      enable.type = 'button';
      enable.addEventListener('click', () => ws.openEnableMemory());
      banner.append(enable);
      root.append(banner);
    }
    if (status.error) {
      const copy = localizeRuntimeError(status.error, { context: 'query' });
      const banner = el('div', 'ms-banner ms-banner-warning');
      banner.append(el('span', 'ms-banner-text', `知识空间状态提示：${copy.message}。`));
      appendTechnicalDetail(banner, copy.detail);
      root.append(banner);
    }

    const counts = status.counts ?? {};
    const recentCard = el('section', 'ms-home-card');
    recentCard.append(el('h3', undefined, '最近使用'));
    const recent = status.recent_nodes ?? [];
    if (!recent.length) {
      if ((counts.nodes ?? 0) === 0 && (counts.assets ?? 0) === 0) {
        const empty = el('div', 'ms-inline-empty');
        empty.append(el('p', undefined, '暂无笔记'));
        if (!browsing) {
          const create = el('button', 'button primary small', '新建笔记');
          create.type = 'button';
          create.addEventListener('click', () => ws.createNewNote());
          empty.append(create);
        }
        recentCard.append(empty);
      } else {
        recentCard.append(el('p', 'ms-muted ms-small', '暂无最近打开的笔记'));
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
    const overview = el('section', 'ms-home-card ms-home-overview');
    overview.append(el('h3', undefined, '概览'));
    const pending = (counts.proposals_pending ?? 0) + (counts.proposals_approved_awaiting_commit ?? 0);
    const issues = (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
    for (const [label, value, hint, onClick] of [
      ['笔记', counts.nodes, '查看全部笔记目录', () => ws.showExplorerTab?.('dirs')],
      ['版本修订', counts.revisions, '所有笔记累计保存的版本总数（每次新建或保存都会记一次修订）', () => recent[0] ? ws.openNote(recent[0].node_id) : ws.showExplorerTab?.('dirs')],
      ['语义关系', counts.relations, '打开知识图谱查看语义关系与双向链接', () => ws.openGraph('global')],
      ['资料', counts.assets, '查看已导入的 PDF / 图片 / 文档资料', () => ws.showExplorerTab?.('assets')],
      ['待确认提案', pending, '打开 AI 提案审批队列', () => { ws.setReviewMode?.('proposals'); ws.openReviews(); }],
      ['待处理事项', issues, '打开待处理事项队列', () => { ws.setReviewMode?.('issues'); ws.openReviews(); }],
    ]) {
      const row = el('button', 'ms-home-stat ms-home-stat-btn');
      row.type = 'button';
      row.title = hint;
      row.append(el('span', undefined, label), el('span', 'ms-home-stat-right', formatCount(value)));
      row.lastChild.append(el('span', 'ms-home-stat-arrow', '›'));
      row.addEventListener('click', onClick);
      overview.append(row);
    }
    const layout = el('div', 'ms-home-layout');
    layout.append(recentCard, overview);
    root.append(layout);
    if (status.activity?.watcher_last_error) {
      const banner = el('div', 'ms-banner ms-banner-warning');
      banner.append(el('span', 'ms-banner-text', '文件监视：文件监听暂时异常，外部修改可能延迟同步。'));
      appendTechnicalDetail(banner, status.activity.watcher_last_error);
      root.append(banner);
    }
  }

  paint();
  return { destroy() { destroyed = true; }, refresh() { paint(); } };
}
