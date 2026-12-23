// AI review center: proposals (Diff, evidence, approval state machine projected
// from the runtime) and attention issues. Every decision is a typed command
// bound to the inspected content hash or issue revision; no local approval
// state is invented here.
import { el, confirmDialog } from '../ui.mjs';
import {
  formatTime, issueKindLabel, issueStatusLabel, proposalStateLabel, shortId,
  toneForStatus, assetLocationLabel,
} from './store.mjs';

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
      button.addEventListener('click', () => {
        if (state.mode === id) return;
        ws.setReviewMode(id);
      });
      tabs.append(button);
    }
    listPane.append(tabs);
    const filters = el('div', 'ms-review-filters');
    filters.setAttribute('role', 'tablist');
    for (const [id, label] of mode === 'proposals' ? PROPOSAL_FILTERS : ISSUE_FILTERS) {
      const active = mode === 'proposals' ? state.filter === id : state.issuesFilter === id;
      const button = el('button', active ? 'active' : '', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(active));
      button.addEventListener('click', () => {
        if (mode === 'proposals') ws.setProposalFilter(id);
        else ws.setIssueFilter(id);
      });
      filters.append(button);
    }
    listPane.append(filters);

    if (mode === 'proposals') renderProposalList(listPane, mainPane);
    else renderIssueList(listPane, mainPane);
  }

  function renderProposalList(listPane, mainPane) {
    const list = el('div', 'ms-review-rows');
    if (state.proposalsLoading && !state.proposals.length) list.append(el('div', 'ms-state ms-loading', '正在读取提案…'));
    if (state.proposalsError) list.append(el('div', 'ms-state ms-error', state.proposalsError));
    if (!state.proposalsLoading && !state.proposals.length && !state.proposalsError) {
      list.append(el('div', 'ms-empty-small', `“${PROPOSAL_FILTERS.find(([id]) => id === state.filter)?.[1] ?? state.filter}”下没有提案。`));
    }
    for (const proposal of state.proposals ?? []) {
      const selected = proposal.proposal_id === state.selectedProposalId;
      const row = el('button', `ms-review-row${selected ? ' active' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      row.dataset.proposalId = proposal.proposal_id;
      const top = el('div', 'ms-review-row-top');
      top.append(
        badge(proposalStateLabel(proposal.state), toneForStatus(proposal.state)),
        proposal.has_conflict ? badge('冲突', 'error') : null,
      );
      row.append(top);
      row.append(el('strong', 'ms-review-row-title', `${proposal.kind} · ${proposal.risk}`));
      row.append(el('span', 'ms-review-row-path', (proposal.target_paths ?? []).join(', ') || proposal.proposal_id));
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
    if (state.proposalError) pane.append(el('div', 'ms-banner ms-banner-error', state.proposalError));
    const detail = state.proposalDetail;
    if (!detail) {
      pane.append(el('div', 'ms-empty-small', '选择左侧提案查看差异、证据与审批操作。'));
      return pane;
    }
    const proposal = detail.proposal;
    const header = el('div', 'ms-review-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('div', 'ms-eyebrow', 'PROPOSAL REVIEW'));
    titleWrap.append(el('h1', undefined, `${proposal.kind} · ${proposal.proposal_id}`));
    const meta = el('div', 'ms-meta-row');
    meta.append(
      badge(proposalStateLabel(proposal.state), toneForStatus(proposal.state)),
      badge(`风险 ${proposal.risk}`, proposal.risk === 'low_auto' ? 'warning' : 'accent'),
      el('span', 'ms-mono', shortId(proposal.content_hash)),
    );
    titleWrap.append(meta);
    header.append(titleWrap);
    const refresh = el('button', 'button ghost small', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => ws.selectProposal(proposal.proposal_id, true));
    header.append(refresh);
    pane.append(header);
    if (proposal.state === 'approved' && proposal.risk === 'low_auto') {
      pane.append(el('p', 'ms-muted ms-small', '该 low_auto 提案已被策略确定性批准，但应用仍是独立提交步骤；只有显式开启低风险自动提交后，宿主才会自动提交符合条件的 Inbox 新建提案。'));
    }

    const info = el('div', 'ms-info-grid');
    for (const [label, value] of [
      ['目标文件', (proposal.target_paths ?? []).join(', ') || '-'],
      ['目标节点', (proposal.target_node_ids ?? []).join(', ') || '-'],
      ['来源 Actor', proposal.actor || '-'],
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
    pane.append(info);
    if (detail.decision) {
      pane.append(el('div', 'ms-panel-note', `决定：${detail.decision.action} · ${detail.decision.actor_principal} · ${formatTime(detail.decision.decided_at)}${detail.decision.reason ? ` · ${detail.decision.reason}` : ''}`));
    }
    if (detail.commit) {
      pane.append(el('div', 'ms-panel-note', `提交：尝试 ${detail.commit.attempt} · Intent ${detail.commit.intent_id || '-'} · 应用时间 ${formatTime(detail.commit.applied_at)}${detail.commit.conflict ? ` · 冲突 ${JSON.stringify(detail.commit.conflict)}` : ''}`));
    }
    if (proposal.last_error) pane.append(el('div', 'ms-banner ms-banner-warning', `最近错误/冲突：${proposal.last_error}`));

    const target = detail.target;
    if (target) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '目标预览与内容 Diff'));
      const targetMeta = el('div', 'ms-meta-row');
      targetMeta.append(
        badge(target.change_kind, 'accent'),
        el('span', 'ms-mono', target.path || '-'),
        el('span', 'ms-muted ms-small', `当前${target.current_exists ? '存在' : '不存在'} · 当前哈希 ${shortId(target.current_content_hash)} · 基线哈希 ${shortId(target.base_content_hash)}`),
      );
      section.append(targetMeta);
      if (target.conflict_reason) section.append(el('div', 'ms-banner ms-banner-warning', `冲突原因：${target.conflict_reason}`));
      if (target.diff_truncated || target.preview_truncated) section.append(el('div', 'ms-banner ms-banner-warning', '预览或差异已截断；以下仅显示有界内容。'));
      if (target.diff?.length) {
        const diff = el('div', 'ms-diff');
        for (const line of target.diff) {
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
      } else {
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
        pre.textContent = content;
        details.append(summary, pre);
        previews.append(details);
      }
      if (previews.childElementCount) section.append(previews);
      pane.append(section);
    }

    const evidence = el('section', 'ms-review-section');
    evidence.append(el('h3', undefined, '原始事实与证据（Observation）'));
    if (!detail.evidence?.length) evidence.append(el('p', 'ms-muted ms-small', '此提案没有证据观察。'));
    for (const observation of detail.evidence ?? []) {
      const box = el('div', 'ms-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'ms-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`证据等级 ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'ok' : 'warning'),
        el('span', 'ms-mono', shortId(observation.observation_id)),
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
        sourceRow.append(el('span', 'ms-muted ms-small', `来源 ${shortId(source.source_id)} · ${source.kind} · ${source.status}${loc ? ` · ${loc}` : ''}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
        if (!row.querySelector('button')) appendSourceJump(sourceRow, source, ws);
        box.append(sourceRow);
      }
      evidence.append(box);
    }
    evidence.append(el('p', 'ms-muted ms-small', '以上是 Capture 落盘的原始观察；文件路径、风险与 Diff 由宿主确定性校验，不依赖模型对事实的声明。'));
    pane.append(evidence);

    if (detail.attention_issue_ids?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '关联待处理事项'));
      for (const issueId of detail.attention_issue_ids) {
        const button = el('button', 'ms-link-button', issueId);
        button.type = 'button';
        button.addEventListener('click', () => ws.openIssue(issueId));
        section.append(button);
      }
      pane.append(section);
    }

    pane.append(renderProposalActions(detail));

    if (detail.events?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '审批与提交历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'ms-event-row');
        row.append(
          el('span', 'ms-mono', formatTime(event.at)),
          badge(event.action, 'muted'),
          el('span', 'ms-muted ms-small', `${event.actor || '-'}${event.detail ? ` · ${JSON.stringify(event.detail)}` : ''}`),
        );
        section.append(row);
      }
      pane.append(section);
    }
    return pane;
  }

  function renderProposalActions(detail) {
    const proposal = detail.proposal;
    const actions = el('div', 'ms-action-row');
    const busy = Boolean(ws.state.action);
    const add = (label, className, handler) => {
      const button = el('button', `button ${className} small`, label);
      button.type = 'button';
      button.disabled = busy;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    if (detail.target?.node_id) {
      add('打开目标笔记', 'secondary', () => ws.openNote(detail.target.node_id, { title: detail.target.path || '笔记' }));
    }
    if (proposal.state === 'pending') {
      add('批准', 'primary', () => ws.decideProposal(proposal, 'approve', '批准提案'));
      add('拒绝', 'secondary', () => ws.decideProposal(proposal, 'reject', '拒绝提案'));
      add('暂缓', 'secondary', () => ws.decideProposal(proposal, 'defer', '暂缓提案'));
    } else if (proposal.state === 'approved') {
      add('提交应用', 'primary', () => ws.commitProposal(proposal));
    } else if (proposal.state === 'deferred') {
      add('恢复', 'primary', () => ws.decideProposal(proposal, 'resume', '恢复提案'));
      add('拒绝', 'secondary', () => ws.decideProposal(proposal, 'reject', '拒绝提案'));
    } else if (proposal.state === 'conflicted') {
      add('放弃建议（拒绝）', 'secondary ms-danger-text', () => {
        confirmDialog({
          title: '放弃冲突提案',
          body: '将把该提案标记为已拒绝，并记录当前证据的抑制关系；不会修改 Vault 中的人工版本。',
          confirm: '放弃建议', cancel: '取消', danger: true,
        }).then(ok => { if (ok) ws.decideProposal(proposal, 'reject', '放弃冲突提案'); });
      });
      const keep = el('button', 'button ghost small', '保留人工版本');
      keep.type = 'button';
      keep.title = '不对 Vault 执行任何操作；之后仍可重新评估来源证据。';
      keep.addEventListener('click', () => ws.setBanner('info', '已保留当前人工版本，未覆盖任何内容。冲突提案仍保留供后续审阅。'));
      actions.append(keep);
      const recreate = el('button', 'button primary small', state.proposalReassessPending === proposal.proposal_id ? '重新评估中…' : '基于最新内容重新创建受控提案');
      recreate.type = 'button';
      recreate.disabled = busy || state.proposalReassessPending === proposal.proposal_id;
      recreate.title = '用该提案的原始证据在最新内容上重新运行 Organizer；新提案仍需审批，不会自动覆盖人工版本。';
      recreate.addEventListener('click', () => {
        confirmDialog({
          title: '基于最新内容重新创建受控提案',
          body: '宿主会读取该提案持久化的原始证据，在当前 Vault 最新内容上重新运行 Organizer。新提案进入常规审批流程；旧冲突提案不会覆盖任何人工内容。',
          confirm: '重新评估', cancel: '取消',
        }).then(ok => { if (ok) ws.reassessProposal(proposal); });
      });
      actions.append(recreate);
    } else if (proposal.state === 'applied') {
      actions.append(el('span', 'ms-muted ms-small', `已应用 · 修订 ${(detail.commit?.revision_ids ?? []).join(', ') || '-'}`));
    }
    return actions;
  }

  function renderIssueList(listPane, mainPane) {
    const list = el('div', 'ms-review-rows');
    if (state.issuesLoading && !state.issues.length) list.append(el('div', 'ms-state ms-loading', '正在读取待处理事项…'));
    if (state.issuesError) list.append(el('div', 'ms-state ms-error', state.issuesError));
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
      row.append(el('strong', 'ms-review-row-title', issue.reason || '（无原因说明）'));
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
    if (state.issueError) pane.append(el('div', 'ms-banner ms-banner-error', state.issueError));
    const detail = state.issueDetail;
    if (!detail) {
      pane.append(el('div', 'ms-empty-small', '选择左侧待处理事项查看原因、涉及知识与证据。'));
      return pane;
    }
    const issue = detail.issue;
    const header = el('div', 'ms-review-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('div', 'ms-eyebrow', 'ATTENTION'));
    titleWrap.append(el('h1', undefined, `${issueKindLabel(issue.kind)} · ${issue.issue_id}`));
    const meta = el('div', 'ms-meta-row');
    meta.append(
      badge(issueStatusLabel(issue.status), toneForStatus(issue.status)),
      el('span', 'ms-muted ms-small', `修订 ${issue.revision} · 首次 ${formatTime(issue.created_at)} · 更新 ${formatTime(issue.updated_at)}`),
    );
    titleWrap.append(meta);
    header.append(titleWrap);
    const refresh = el('button', 'button ghost small', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => ws.selectIssue(issue.issue_id, true));
    header.append(refresh);
    pane.append(header);
    if (issue.reason) pane.append(el('div', 'ms-panel-note', `原因：${issue.reason}`));
    if (detail.node) {
      const row = el('div', 'ms-linked-node');
      row.append(el('span', 'ms-muted ms-small', '涉及知识：'), el('strong', undefined, detail.node.title || detail.node.path));
      const open = el('button', 'button ghost small', '打开笔记');
      open.type = 'button';
      open.addEventListener('click', () => ws.openNote(detail.node.node_id));
      row.append(open);
      pane.append(row);
    }
    const evidence = el('section', 'ms-review-section');
    evidence.append(el('h3', undefined, '涉及证据（原始 Observation）'));
    if (!detail.observations?.length) evidence.append(el('p', 'ms-muted ms-small', '证据观察已不可用或已被遗忘。'));
    for (const observation of detail.observations ?? []) {
      const box = el('div', 'ms-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'ms-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`证据等级 ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'ok' : 'warning'),
        el('span', 'ms-mono', shortId(observation.observation_id)),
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
        box.append(el('div', 'ms-muted ms-small', `来源 ${shortId(source.source_id)} · ${source.kind} · ${source.status}${loc ? ` · ${loc}` : ''}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
      }
      evidence.append(box);
    }
    pane.append(evidence);

    if (detail.reassessment_proposal_ids?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '重新评估产生的提案'));
      for (const proposalId of detail.reassessment_proposal_ids) {
        const button = el('button', 'ms-link-button', proposalId);
        button.type = 'button';
        button.addEventListener('click', () => ws.openProposal(proposalId));
        section.append(button);
      }
      pane.append(section);
    }

    if (detail.events?.length) {
      const section = el('section', 'ms-review-section');
      section.append(el('h3', undefined, '审计历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'ms-event-row');
        row.append(
          el('span', 'ms-mono', formatTime(event.at)),
          badge(event.action, 'muted'),
          el('span', 'ms-muted ms-small', `${event.actor || '-'}${event.detail ? ` · ${JSON.stringify(event.detail)}` : ''}`),
        );
        section.append(row);
      }
      pane.append(section);
    }

    const actions = el('div', 'ms-action-row');
    const busy = Boolean(ws.state.action) || issue.status === 'reassessing';
    const add = (label, className, handler, disabled = false) => {
      const button = el('button', `button ${className} small`, label);
      button.type = 'button';
      button.disabled = busy || disabled;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    if (issue.status === 'reassessing') {
      actions.append(el('span', 'ms-muted ms-small', '正在重新评估中；结果将在完成后显示，不依赖本地内存。'));
    } else {
      if (issue.status !== 'resolved') add('标记已解决', 'primary', () => ws.decideIssue(issue, 'resolve', '解决待处理事项'));
      if (issue.status !== 'deferred') add('暂缓', 'secondary', () => ws.decideIssue(issue, 'defer', '暂缓待处理事项'));
      if (issue.status !== 'ignored') add('忽略', 'secondary', () => ws.decideIssue(issue, 'ignore', '忽略待处理事项'));
      if (['resolved', 'ignored', 'deferred'].includes(issue.status)) add('重新打开', 'secondary', () => ws.decideIssue(issue, 'reopen', '重新打开待处理事项'));
      add('重新评估', 'secondary', () => ws.reassessIssue(issue));
    }
    pane.append(actions);
    return pane;
  }

  paint();
  return { destroy() { destroyed = true; }, refresh() { paint(); } };
}