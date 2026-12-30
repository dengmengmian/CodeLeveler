// AI review center: proposals (Diff, evidence, approval state machine projected
// from the runtime) and attention issues. Every decision is a typed command
// bound to the inspected content hash or issue revision; no local approval
// state is invented here.
import { el, confirmDialog, wireTabs } from '../ui.mjs';
import {
  formatTime, issueKindLabel, issueStatusLabel, proposalStateLabel, proposalKindLabel,
  proposalRiskLabel, reviewActionLabel, shortId, toneForStatus, assetLocationLabel,
} from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { sanitizeProposalDiffLines, withoutManagedMetadataLines } from './frontmatter.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

const PROPOSAL_FILTERS = [
  ['pending', '待确认'], ['approved', '已批准待应用'], ['applied', '已应用'],
  ['rejected', '已拒绝'], ['deferred', '已暂缓'], ['conflicted', '冲突'], ['all', '全部'],
];

const ISSUE_FILTERS = [
  ['open', '待处理'], ['deferred', '已暂缓'], ['reassessing', '重新评估中'],
  ['resolved', '已解决'], ['ignored', '已忽略'], ['all', '全部'],
];

function badge(text, tone = 'muted') {
  return el('span', `ms-chip ms-chip-${tone}`, text);
}

function sourceMeta(source) {
  const locator = source?.locator ?? {};
  const loc = assetLocationLabel({
    page_number: locator.page, paragraph_index: locator.paragraph, locator,
  });
  return { locator, loc };
}

function targetName(path, fallback = '提案') {
  const clean = String(path ?? '').split('/').filter(Boolean).pop() || '';
  return clean.replace(/\.md$/i, '') || fallback;
}

function proposalHeading(proposal, target = null) {
  const path = target?.path || proposal?.target_paths?.[0] || '';
  return `${proposalKindLabel(proposal.kind)} · ${targetName(path)}`;
}

function proposalRiskTone(risk) {
  return risk === 'low_auto' ? 'warning' : 'accent';
}

function appendSourceJump(row, source, ws) {
  const { locator } = sourceMeta(source);
  if (typeof locator.asset_id !== 'string' || !locator.asset_id) return;
  const open = el('button', 'button ghost small', '打开原件');
  open.type = 'button';
  open.addEventListener('click', () => ws.openAsset(locator.asset_id, {
    page_number: locator.page, paragraph_index: locator.paragraph, chunk_id: locator.chunk_id,
  }));
  row.append(open);
}

export function renderReviewView(ws, host) {
  const state = ws.state.reviews;
  const root = el('div', 'ms-review-view');
  host.append(root);
  let destroyed = false;

  function paint() {
    if (destroyed) return;
    root.replaceChildren();
    if (ws.statusActive && !ws.statusActive() && ws.state.status) {
      const box = el('div', 'ms-state');
      box.append(el('strong', undefined, 'AI 审核中心需要 MindSpace 后端'), el('p', undefined, '当前后端不提供提案与待处理事项投影。可到设置与维护检查切换预检。'));
      const go = el('button', 'button secondary small', '备份与切换');
      go.type = 'button';
      go.addEventListener('click', () => ws.openMaintenance('maintenance'));
      box.append(go);
      root.append(box);
      return;
    }
    const mode = state.mode;
    const wrap = el('div', `ms-review-layout${mode === 'issues' ? ' ms-review-issues' : ''}`);
    const listPane = el('aside', 'ms-review-list');
    const mainPane = el('div', 'ms-review-main');
    wrap.append(listPane, mainPane);
    root.append(wrap);

    const tabs = el('div', 'ms-segmented ms-review-mode');
    tabs.setAttribute('role', 'tablist');
    tabs.setAttribute('aria-label', '审核类型');
    for (const [id, label] of [['proposals', 'AI 提案'], ['issues', '待处理事项']]) {
      const count = id === 'proposals' ? state.proposals.length : state.issues.length;
      const button = el('button', mode === id ? 'active' : '', `${label}${count ? ` ${count}` : ''}`);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(mode === id));
      button.dataset.tab = id;
      button.addEventListener('click', () => {
        if (state.mode === id) return;
        ws.setReviewMode(id);
      });
      tabs.append(button);
    }
    wireTabs(tabs);
    listPane.append(tabs);
    const filters = el('div', 'ms-review-filters');
    const filterSelect = el('select', 'ms-select ms-select-small');
    filterSelect.setAttribute('aria-label', mode === 'proposals' ? '筛选提案状态' : '筛选待处理状态');
    for (const [id, label] of mode === 'proposals' ? PROPOSAL_FILTERS : ISSUE_FILTERS) {
      const option = el('option', undefined, label);
      option.value = id;
      if ((mode === 'proposals' ? state.filter : state.issuesFilter) === id) option.selected = true;
      filterSelect.append(option);
    }
    filterSelect.addEventListener('change', () => {
      if (mode === 'proposals') ws.setProposalFilter(filterSelect.value);
      else ws.setIssueFilter(filterSelect.value);
    });
    filters.append(filterSelect);
    listPane.append(filters);

    if (mode === 'proposals') renderProposalList(listPane, mainPane);
    else renderIssueList(listPane, mainPane);
  }

  function renderProposalList(listPane, mainPane) {
    const list = el('div', 'ms-review-rows');
    if (state.proposalsLoading && !state.proposals.length) list.append(el('div', 'ms-state ms-loading', '正在读取提案…'));
    if (state.proposalsError) {
      const copy = localizeRuntimeError(state.proposalsError, { context: 'review' });
      const box = el('div', 'ms-state ms-error');
      box.append(el('p', undefined, copy.message));
      appendTechnicalDetail(box, copy.detail);
      list.append(box);
    }
    if (!state.proposalsLoading && !state.proposals.length && !state.proposalsError) {
      const box = el('div', 'ms-empty-guide');
      box.append(
        el('strong', undefined, `“${PROPOSAL_FILTERS.find(([id]) => id === state.filter)?.[1] ?? state.filter}”下暂无提案`),
        el('p', 'ms-muted ms-small', '在 CodeLeveler 主窗口与 AI 对话，或导入本地 PDF/图片资料后，AI 会将提炼出的新笔记与修订建议送到这里，由你审阅确认后再写入空间。'),
      );
      const btns = el('div', 'ms-row');
      const goChat = el('button', 'button primary small', '去主窗口对话');
      goChat.type = 'button';
      goChat.addEventListener('click', () => ws.openMainWindow?.());
      const goImport = el('button', 'button secondary small', '导入资料');
      goImport.type = 'button';
      goImport.addEventListener('click', () => ws.importAsset?.());
      btns.append(goChat, goImport);
      box.append(btns);
      list.append(box);
    }
    for (const proposal of state.proposals ?? []) {
      const selected = proposal.proposal_id === state.selectedProposalId;
      const row = el('button', `ms-review-row${selected ? ' active' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      row.dataset.proposalId = proposal.proposal_id;
      const top = el('div', 'ms-review-row-top');
      top.append(badge(proposalStateLabel(proposal.state), toneForStatus(proposal.state)));
      if (proposal.has_conflict) top.append(badge('冲突', 'error'));
      row.append(top);
      row.dataset.kind = proposal.kind;
      row.append(el('strong', 'ms-review-row-title', proposalHeading(proposal)));
      row.append(el('span', 'ms-review-row-path', proposal.target_paths?.[0] || proposal.proposal_id));
      row.append(el('span', 'ms-muted ms-small', `证据 ${proposal.evidence_observation_ids?.length ?? 0} · ${formatTime(proposal.updated_at)}`));
      row.addEventListener('click', () => ws.selectProposal(proposal.proposal_id));
      list.append(row);
    }
    listPane.append(list);
    mainPane.append(renderProposalDetail());
  }

  function renderProposalDetail() {
    const pane = el('div', 'ms-review-detail');
    if (state.proposalLoading && !state.proposalDetail) {
      pane.append(el('div', 'ms-state ms-loading', '正在读取提案详情…'));
      return pane;
    }
    if (state.proposalError) {
      const copy = localizeRuntimeError(state.proposalError, { context: 'review' });
      const banner = el('div', 'ms-banner ms-banner-error');
      banner.append(el('span', 'ms-banner-text', copy.message));
      appendTechnicalDetail(banner, copy.detail);
      pane.append(banner);
    }
    const detail = state.proposalDetail;
    if (!detail) {
      pane.append(el('div', 'ms-empty-small', '选择左侧提案查看差异、证据与审批操作。'));
      return pane;
    }
    const proposal = detail.proposal;
    const body = el('div', 'ms-review-detail-body');
    const header = el('div', 'ms-review-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('h1', undefined, proposalHeading(proposal, detail.target)));
    const meta = el('div', 'ms-meta-row');
    meta.append(
      badge(proposalStateLabel(proposal.state), toneForStatus(proposal.state)),
      badge(proposalRiskLabel(proposal.risk), proposalRiskTone(proposal.risk)),
    );
    titleWrap.append(meta);
    header.append(titleWrap);
    body.append(header);
    if (proposal.state === 'approved' && proposal.risk === 'low_auto') {
      body.append(el('p', 'ms-muted ms-small', '已由策略批准，仍需提交应用。'));
    }

    const tech = el('details', 'ms-review-tech');
    tech.append(el('summary', undefined, '技术信息'));
    const info = el('div', 'ms-info-grid');
    for (const [label, value] of [
      ['目标文件', (proposal.target_paths ?? []).join(', ') || '-'],
      ['目标节点', (proposal.target_node_ids ?? []).join(', ') || '-'],
      ['发起者', proposal.actor || '-'],
      ['模型', proposal.model || '-'],
      ['操作 ID', detail.operation_id || '-'],
      ['创建时间', formatTime(proposal.created_at)],
      ['更新时间', formatTime(proposal.updated_at)],
      ['内容哈希', proposal.content_hash],
    ]) {
      const cell = el('div', 'ms-info-cell');
      cell.append(el('span', 'ms-info-label', label), el('span', 'ms-info-value', String(value)));
      info.append(cell);
    }
    tech.append(info);
    body.append(tech);
    if (detail.decision) {
      body.append(el('div', 'ms-panel-note', `决定：${reviewActionLabel(detail.decision.action)} · ${formatTime(detail.decision.decided_at)}${detail.decision.reason ? ` · ${detail.decision.reason}` : ''}`));
    }
    if (detail.commit) {
      const applied = detail.commit.applied_at ? formatTime(detail.commit.applied_at) : '待应用';
      body.append(el('div', 'ms-panel-note', `提交：${detail.commit.conflict ? '冲突' : (detail.commit.applied_at ? '已应用' : '处理中')} · ${applied}`));
    }
    if (proposal.last_error) {
      const banner = el('div', 'ms-banner ms-banner-warning');
      const message = proposal.has_conflict || proposal.state === 'conflicted'
        ? '该提案因内容变化存在冲突，未覆盖任何一方；可重新评估或保留人工版本。'
        : '该提案最近一次处理未成功，可重新评估或稍后重试。';
      banner.append(el('span', 'ms-banner-text', message));
      appendTechnicalDetail(banner, proposal.last_error);
      body.append(banner);
    }

    const target = detail.target;
    if (target) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '变更差异'));
      const targetMeta = el('div', 'ms-meta-row');
      targetMeta.append(
        badge(proposalKindLabel(target.change_kind), 'accent'),
        el('span', 'ms-mono', target.path || '-'),
      );
      if (!target.current_exists) targetMeta.append(badge('目标尚不存在', 'muted'));
      section.append(targetMeta);
      if (target.conflict_reason) {
        const banner = el('div', 'ms-banner ms-banner-warning');
        banner.append(el('span', 'ms-banner-text', '冲突原因：目标内容与提案基线不一致，已阻止覆盖。'));
        appendTechnicalDetail(banner, target.conflict_reason);
        section.append(banner);
      }
      if (target.diff_truncated || target.preview_truncated) section.append(el('div', 'ms-banner ms-banner-warning', '预览或差异已截断；以下仅显示有界内容。'));
      const visibleDiff = sanitizeProposalDiffLines(target.diff ?? [], {
        baseContent: target.base_content ?? null,
        candidateContent: target.candidate_content ?? null,
      });
      if (visibleDiff.length) {
        const diff = el('div', 'ms-diff');
        for (const line of visibleDiff) {
          const row = el('div', `ms-diff-line ms-diff-${line.kind === 'add' ? 'add' : line.kind === 'remove' ? 'remove' : line.kind === 'truncated' ? 'truncated' : 'context'}`);
          const marker = line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : line.kind === 'truncated' ? '…' : ' ';
          row.append(
            el('span', 'ms-diff-num', `${line.old_line ?? ''}`.padStart(4, ' ')),
            el('span', 'ms-diff-num', `${line.new_line ?? ''}`.padStart(4, ' ')),
            el('span', 'ms-diff-marker', marker),
            el('span', 'ms-diff-text', line.text),
          );
          diff.append(row);
        }
        section.append(diff);
      } else if (!target.diff?.length || visibleDiff.length === 0) {
        section.append(el('p', 'ms-muted ms-small', '此提案没有可显示的 Markdown 行差异。'));
      }
      const previews = el('div', 'ms-preview-grid');
      for (const [label, content] of [
        ['基线版本', target.base_content],
        ['当前 Vault 版本', target.current_content],
        ['提案候选版本', target.candidate_content],
      ]) {
        if (content == null) continue;
        const details = el('details', 'ms-preview-box');
        const summary = el('summary', undefined, label);
        const pre = el('pre', 'ms-raw small');
        pre.textContent = withoutManagedMetadataLines(content);
        details.append(summary, pre);
        previews.append(details);
      }
      if (previews.childElementCount) section.append(previews);
      body.append(section);
    }

    const evidence = el('section', 'ms-review-section');
    evidence.append(el('h3', undefined, '证据'));
    if (!detail.evidence?.length) evidence.append(el('p', 'ms-muted ms-small', '暂无证据'));
    for (const observation of detail.evidence ?? []) {
      const box = el('div', 'ms-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'ms-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`证据等级 ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'ok' : 'warning'),
      );
      if (source) appendSourceJump(row, source, ws);
      box.append(row);
      box.append(el('div', 'ms-evidence-statement', observation.statement));
      if (observation.body) {
        const pre = el('pre', 'ms-raw small');
        pre.textContent = observation.body;
        box.append(pre);
      }
      if (source) {
        const { loc } = sourceMeta(source);
        const sourceRow = el('div', 'ms-meta-row');
        sourceRow.append(el('span', 'ms-muted ms-small', `${source.kind} · ${loc || '原件'}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
        if (!row.querySelector('button')) appendSourceJump(sourceRow, source, ws);
        box.append(sourceRow);
      }
      evidence.append(box);
    }
    body.append(evidence);

    if (detail.attention_issue_ids?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '关联待处理事项'));
      for (const issueId of detail.attention_issue_ids) {
        const button = el('button', 'ms-link-button', issueId);
        button.type = 'button';
        button.addEventListener('click', () => ws.openIssue(issueId));
        section.append(button);
      }
      body.append(section);
    }

    if (detail.events?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'ms-event-row');
        const reason = event.detail && typeof event.detail === 'object' && typeof event.detail.reason === 'string' ? event.detail.reason : '';
        row.append(
          el('span', 'ms-muted ms-small', formatTime(event.at)),
          badge(reviewActionLabel(event.action), 'muted'),
          el('span', 'ms-muted ms-small', `${event.actor || '-'}${reason ? ` · ${reason}` : ''}`),
        );
        section.append(row);
      }
      body.append(section);
    }
    pane.append(body, renderProposalActions(detail));
    return pane;
  }

  function renderProposalActions(detail) {
    const proposal = detail.proposal;
    const actions = el('div', 'ms-action-row ms-review-actions');
    const busy = Boolean(ws.state.action);
    const add = (label, className, handler, action = '') => {
      const button = el('button', `button ${className} small`, label);
      button.type = 'button';
      button.disabled = busy;
      if (action) button.dataset.action = action;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    if (detail.target?.node_id) {
      add('打开目标笔记', 'secondary', () => ws.openNote(detail.target.node_id, { title: detail.target.path || '笔记' }), 'open-target');
    }
    if (proposal.state === 'pending') {
      add('拒绝', 'secondary', () => ws.decideProposal(proposal, 'reject', '拒绝提案'), 'reject');
      add('暂缓', 'secondary', () => ws.decideProposal(proposal, 'defer', '暂缓提案'), 'defer');
      add('批准', 'primary', () => ws.decideProposal(proposal, 'approve', '批准提案'), 'approve');
    } else if (proposal.state === 'approved') {
      add('提交应用', 'primary', () => ws.commitProposal(proposal), 'commit');
    } else if (proposal.state === 'deferred') {
      add('拒绝', 'secondary', () => ws.decideProposal(proposal, 'reject', '拒绝提案'), 'reject');
      add('恢复', 'primary', () => ws.decideProposal(proposal, 'resume', '恢复提案'), 'resume');
    } else if (proposal.state === 'conflicted') {
      add('拒绝', 'secondary ms-danger-text', () => {
        confirmDialog({
          title: '拒绝冲突提案',
          body: '将把该提案标记为已拒绝；不会修改 Vault 中的人工版本。',
          confirm: '拒绝', cancel: '取消', danger: true,
        }).then(ok => { if (ok) ws.decideProposal(proposal, 'reject', '拒绝冲突提案'); });
      }, 'reject');
      const keep = el('button', 'button ghost small', '保留人工版本');
      keep.type = 'button';
      keep.dataset.action = 'keep-manual';
      keep.title = '不对 Vault 执行任何操作；之后仍可重新评估来源证据。';
      keep.addEventListener('click', () => ws.setBanner('info', '已保留当前人工版本，未覆盖任何内容。'));
      actions.append(keep);
      const reassessPending = state.proposalReassessPending === proposal.proposal_id;
      const recreate = el('button', 'button primary small', reassessPending ? '重新评估中…' : '重新评估');
      recreate.type = 'button';
      recreate.dataset.action = 'reassess';
      recreate.disabled = busy || reassessPending;
      recreate.title = '基于原始证据在最新内容上重新生成提案，仍需审批';
      recreate.addEventListener('click', () => {
        confirmDialog({
          title: '基于最新内容重新创建受控提案',
          body: '宿主会读取该提案持久化的原始证据，在当前 Vault 最新内容上重新运行 Organizer。新提案进入常规审批流程；旧冲突提案不会覆盖任何人工内容。',
          confirm: '重新评估', cancel: '取消',
        }).then(ok => { if (ok) ws.reassessProposal(proposal); });
      });
      actions.append(recreate);
    } else if (proposal.state === 'applied') {
      actions.append(el('span', 'ms-muted ms-small', '已应用'));
    }
    return actions;
  }

  function renderIssueList(listPane, mainPane) {
    const list = el('div', 'ms-review-rows');
    if (state.issuesLoading && !state.issues.length) list.append(el('div', 'ms-state ms-loading', '正在读取待处理事项…'));
    if (state.issuesError) {
      const copy = localizeRuntimeError(state.issuesError, { context: 'review' });
      const box = el('div', 'ms-state ms-error');
      box.append(el('p', undefined, copy.message));
      appendTechnicalDetail(box, copy.detail);
      list.append(box);
    }
    if (!state.issuesLoading && !state.issues.length && !state.issuesError) {
      list.append(el('div', 'ms-empty-small', `“${ISSUE_FILTERS.find(([id]) => id === state.issuesFilter)?.[1] ?? state.issuesFilter}”下没有待处理事项。`));
    }
    for (const issue of state.issues ?? []) {
      const selected = issue.issue_id === state.selectedIssueId;
      const row = el('button', `ms-review-row${selected ? ' active' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      row.dataset.issueId = issue.issue_id;
      const top = el('div', 'ms-review-row-top');
      top.append(badge(issueStatusLabel(issue.status), toneForStatus(issue.status)), badge(issueKindLabel(issue.kind), issue.kind === 'conflict' ? 'error' : 'warning'));
      row.append(top);
      row.append(el('strong', 'ms-review-row-title', issue.reason || '待处理事项'));
      if (issue.node_path) row.append(el('span', 'ms-review-row-path', issue.node_path));
      row.append(el('span', 'ms-muted ms-small', `证据 ${issue.observation_count} · 来源 ${issue.source_count} · ${formatTime(issue.updated_at)}`));
      row.addEventListener('click', () => ws.selectIssue(issue.issue_id));
      list.append(row);
    }
    listPane.append(list);
    mainPane.append(renderIssueDetail());
  }

  function renderIssueDetail() {
    const pane = el('div', 'ms-review-detail');
    if (state.issueLoading && !state.issueDetail) {
      pane.append(el('div', 'ms-state ms-loading', '正在读取待处理详情…'));
      return pane;
    }
    if (state.issueError) {
      const copy = localizeRuntimeError(state.issueError, { context: 'review' });
      const banner = el('div', 'ms-banner ms-banner-error');
      banner.append(el('span', 'ms-banner-text', copy.message));
      appendTechnicalDetail(banner, copy.detail);
      pane.append(banner);
    }
    const detail = state.issueDetail;
    if (!detail) {
      pane.append(el('div', 'ms-empty-small', '选择左侧待处理事项查看原因、涉及知识与证据。'));
      return pane;
    }
    const issue = detail.issue;
    const body = el('div', 'ms-review-detail-body');
    const header = el('div', 'ms-review-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('h1', undefined, `${issueKindLabel(issue.kind)}${detail.node ? ` · ${detail.node.title || detail.node.path}` : ''}`));
    const meta = el('div', 'ms-meta-row');
    meta.append(
      badge(issueStatusLabel(issue.status), toneForStatus(issue.status)),
      el('span', 'ms-muted ms-small', `更新于 ${formatTime(issue.updated_at)}`),
    );
    titleWrap.append(meta);
    header.append(titleWrap);
    body.append(header);
    const tech = el('details', 'ms-review-tech');
    tech.append(el('summary', undefined, '技术信息'));
    const info = el('div', 'ms-info-grid');
    for (const [label, value] of [
      ['事项 ID', issue.issue_id],
      ['修订', String(issue.revision)],
      ['首次发现', formatTime(issue.created_at)],
      ['最近更新', formatTime(issue.updated_at)],
    ]) {
      const cell = el('div', 'ms-info-cell');
      cell.append(el('span', 'ms-info-label', label), el('span', 'ms-info-value', String(value)));
      info.append(cell);
    }
    tech.append(info);
    body.append(tech);
    if (issue.reason) body.append(el('div', 'ms-panel-note', issue.reason));
    if (detail.node) {
      const row = el('div', 'ms-linked-node');
      row.append(el('span', 'ms-muted ms-small', '涉及知识：'), el('strong', undefined, detail.node.title || detail.node.path));
      const open = el('button', 'button ghost small', '打开笔记');
      open.type = 'button';
      open.addEventListener('click', () => ws.openNote(detail.node.node_id));
      row.append(open);
      body.append(row);
    }
    const evidence = el('section', 'ms-review-section');
    evidence.append(el('h3', undefined, '证据'));
    if (!detail.observations?.length) evidence.append(el('p', 'ms-muted ms-small', '证据已不可用或已被遗忘'));
    for (const observation of detail.observations ?? []) {
      const box = el('div', 'ms-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'ms-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`证据等级 ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'ok' : 'warning'),
      );
      if (source) appendSourceJump(row, source, ws);
      box.append(row);
      box.append(el('div', 'ms-evidence-statement', observation.statement));
      if (observation.body) {
        const pre = el('pre', 'ms-raw small');
        pre.textContent = observation.body;
        box.append(pre);
      }
      if (source) {
        const { loc } = sourceMeta(source);
        box.append(el('div', 'ms-muted ms-small', `${source.kind} · ${loc || '原件'}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
      }
      evidence.append(box);
    }
    body.append(evidence);

    if (detail.reassessment_proposal_ids?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '重新评估产生的提案'));
      for (const proposalId of detail.reassessment_proposal_ids) {
        const button = el('button', 'ms-link-button', proposalId);
        button.type = 'button';
        button.addEventListener('click', () => ws.openProposal(proposalId));
        section.append(button);
      }
      body.append(section);
    }

    if (detail.events?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'ms-event-row');
        const reason = event.detail && typeof event.detail === 'object' && typeof event.detail.reason === 'string' ? event.detail.reason : '';
        row.append(
          el('span', 'ms-muted ms-small', formatTime(event.at)),
          badge(reviewActionLabel(event.action), 'muted'),
          el('span', 'ms-muted ms-small', `${event.actor || '-'}${reason ? ` · ${reason}` : ''}`),
        );
        section.append(row);
      }
      body.append(section);
    }

    const actions = el('div', 'ms-action-row ms-review-actions');
    const busy = Boolean(ws.state.action) || issue.status === 'reassessing';
    const add = (label, className, handler, disabled = false, action = '') => {
      const button = el('button', `button ${className} small`, label);
      button.type = 'button';
      button.disabled = busy || disabled;
      if (action) button.dataset.action = action;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    if (issue.status === 'reassessing') {
      actions.append(el('span', 'ms-muted ms-small', '正在重新评估…'));
    } else {
      if (issue.status !== 'deferred') add('暂缓', 'secondary', () => ws.decideIssue(issue, 'defer', '暂缓待处理事项'), false, 'defer');
      if (issue.status !== 'ignored') add('忽略', 'secondary', () => ws.decideIssue(issue, 'ignore', '忽略待处理事项'), false, 'ignore');
      if (['resolved', 'ignored', 'deferred'].includes(issue.status)) add('重新打开', 'secondary', () => ws.decideIssue(issue, 'reopen', '重新打开待处理事项'), false, 'reopen');
      add('重新评估', 'secondary', () => ws.reassessIssue(issue), false, 'reassess');
      if (issue.status !== 'resolved') add('关闭', 'primary', () => ws.decideIssue(issue, 'resolve', '关闭待处理事项'), false, 'resolve');
    }
    pane.append(body, actions);
    return pane;
  }

  paint();
  return { destroy() { destroyed = true; }, refresh() { paint(); } };
}