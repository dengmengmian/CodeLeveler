// MindSpace landing view: recent notes, real counts and quick paths into the
// workspace. It never reads SQLite; every number comes from QueryMindSpace.
import { el, iconNode } from '../ui.mjs';
import { formatCount, formatTime } from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

export function renderHomeView(ws, host) {
  const root = el('div', 'ms-home-view');
  host.append(root);
  let destroyed = false;

  function paint() {
    if (destroyed) return;
    root.replaceChildren();
    const status = ws.state.status;
    const active = status?.backend === 'mindspace' && status.initialized;
    if (status && !active) {
      const setup = el('section', 'ms-setup');
      const symbol = el('div', 'ms-setup-mark');
      symbol.append(iconNode('folderTree', { size: 32 }));
      setup.append(symbol, el('h1', undefined, '知识空间'),
        el('p', undefined, '在本地整理笔记与资料，或打开已有的知识空间。'),
        ws.spaceActions());
      const details = el('div', 'ms-setup-status');
      const maintenance = el('button', undefined, '打开备份与切换');
      maintenance.type = 'button';
      maintenance.addEventListener('click', () => ws.openMaintenance('maintenance'));
      details.append(maintenance);
      setup.append(details);
      root.append(setup);
      return;
    }
    root.append(el('h1', 'ms-home-title', '知识首页'));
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
        const create = el('button', 'button primary small', '新建笔记');
        create.type = 'button';
        create.addEventListener('click', () => ws.createNewNote());
        empty.append(create);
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
    for (const [label, value] of [
      ['笔记', counts.nodes],
      ['修订', counts.revisions],
      ['语义关系', counts.relations],
      ['资料', counts.assets],
      ['待确认', pending],
      ['待处理', issues],
    ]) {
      const row = el('div', 'ms-home-stat');
      row.append(el('span', undefined, label), el('b', undefined, formatCount(value)));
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