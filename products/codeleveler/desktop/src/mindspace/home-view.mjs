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
    if (status?.state_path && status.initialization_state !== 'uninitialized') {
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
      setup.append(el('p', 'ms-muted ms-small', '打开后可只读浏览。启用记忆前会检查当前配置，并请你确认切换。'));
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
      const recover = el('button', 'button secondary');
      recover.type = 'button';
      recover.append(iconNode('refresh', { size: 16 }), el('span', undefined, '恢复初始化'));
      recover.addEventListener('click', () => ws.openRecoveryDialog());
      const open = el('button', 'button primary');
      open.type = 'button';
      open.append(iconNode('folderOpen', { size: 16 }), el('span', undefined, '打开已有知识空间'));
      open.addEventListener('click', () => ws.openSpaceDialog(false));
      const fresh = el('button', 'button secondary');
      fresh.type = 'button';
      fresh.append(iconNode('plus', { size: 16 }), el('span', undefined, '换目录创建'));
      fresh.addEventListener('click', () => ws.openSpaceDialog(true, { fresh: true }));
      actions.append(open, fresh, recover);
      setup.append(actions);
    } else {
      setup.append(ws.spaceActions());
    }
    const details = el('div', 'ms-setup-status');
    const retry = el('button', undefined, '重新读取状态');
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
    if (status) {
      const title = status.active_space?.name || '我的知识空间';
      homeHead.append(el('h1', 'ms-home-title', title));
      const counts = status.counts ?? {};
      homeHead.append(el('div', 'ms-home-counts',
        [formatCount(counts.nodes) + ' 篇笔记', formatCount(counts.assets) + ' 份资料',
          formatCount(counts.revisions) + ' 次修订'].join('　·　')));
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
    const recent = status.recent_nodes ?? [];
    const tabs = new Map(ws.state.tabs.filter(tab => tab.type === 'note').map(tab => [tab.key, tab]));
    const visits = [...new Set(ws.state.history.slice(0, ws.state.historyIndex + 1).reverse())]
      .map(key => tabs.get(key)).filter(Boolean);
    const drafts = [...tabs.values()].filter(tab => {
      const note = ws.state.notes[tab.id];
      return note?.dirty || note?.conflict || note?.saveUnknown;
    });
    const listed = new Set();

    function section(title, icon) {
      const block = el('section', 'ms-home-section');
      const heading = el('h2');
      heading.append(iconNode(icon, { size: 15 }), el('span', undefined, title));
      block.append(heading);
      root.append(block);
      return block;
    }
    function noteRow(parent, id, node, label, attention = false) {
      listed.add(id);
      const title = node.title || node.path || '笔记';
      const row = el('button', 'ms-recent-link');
      row.type = 'button';
      row.dataset.nodeId = id;
      row.title = node.path || title;
      const copy = el('span', 'ms-recent-copy');
      copy.append(el('span', 'ms-recent-title', title));
      if (node.path) copy.append(el('span', 'ms-recent-path', node.path));
      row.append(iconNode(attention ? 'compose' : 'fileText', { size: 16 }), copy,
        el('small', attention ? 'ms-home-pending' : '', label));
      row.addEventListener('click', () => ws.openNote(id, { title }));
      parent.append(row);
    }
    const pending = (counts.proposals_pending ?? 0) + (counts.proposals_approved_awaiting_commit ?? 0);
    const issues = (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
    if (drafts.length || (!browsing && (pending || issues))) {
      const attention = section('需要处理', 'inbox');
      for (const tab of drafts) {
        const note = ws.state.notes[tab.id];
        noteRow(attention, tab.id, note.detail?.node ?? tab, ws.noteSaveStatus(note).label, true);
      }
      if (!browsing) for (const [kind, name, count] of [
        ['proposals', '待确认的 AI 建议', pending], ['issues', '待处理事项', issues],
      ]) {
        if (!count) continue;
        const row = el('button', 'ms-home-review');
        row.type = 'button';
        row.append(iconNode(kind === 'proposals' ? 'sparkle' : 'alert', { size: 16 }),
          el('span', undefined, name), el('strong', undefined, formatCount(count)), iconNode('chevronRight', { size: 14 }));
        row.addEventListener('click', () => { ws.setReviewMode(kind); ws.openReviews(); });
        attention.append(row);
      }
    }
    const resume = visits.filter(tab => !listed.has(tab.id)).slice(0, 3);
    if (resume.length) {
      const reading = section('继续阅读', 'history');
      for (const tab of resume) {
        const node = ws.state.notes[tab.id]?.detail?.node ?? recent.find(item => item.node_id === tab.id) ?? tab;
        noteRow(reading, tab.id, node, '');
      }
    }
    const remaining = recent.filter(node => !listed.has(node.node_id));
    if (remaining.length) {
      const modified = section('最近修改', 'clock');
      for (const node of remaining) noteRow(modified, node.node_id, node, formatTime(node.updated_at));
    }
    if (!recent.length && !counts.nodes && !listed.size) {
      const empty = el('div', 'ms-home-empty');
      empty.append(el('h2', undefined, '暂无笔记'));
      if (!browsing) {
        empty.append(el('p', undefined, '写下第一篇笔记，或从已有的文档开始。'));
        for (const [title, icon, action] of [['新建笔记', 'plus', () => ws.createNewNote()],
          ['导入资料', 'upload', () => ws.importAsset()]]) {
          const btn = el('button', 'button ' + (icon === 'plus' ? 'primary' : 'secondary'));
          btn.type = 'button';
          btn.append(iconNode(icon, { size: 15 }), el('span', undefined, title));
          btn.addEventListener('click', action);
          empty.append(btn);
        }
      }
      root.append(empty);
    }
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
