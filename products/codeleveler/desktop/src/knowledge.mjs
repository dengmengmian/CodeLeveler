// Knowledge Space (MindSpace) entry page for the Desktop renderer.
//
// The page is a projection over the typed runtime protocol: every read is a
// correlated query answered by the runtime, and every action is a typed command
// whose settled result arrives as a runtime event. The page never reads
// state.sqlite or writes Vault files directly.
import { el, iconButton, toast, confirmDialog, openDialog, closeDialog, wireTabs } from './ui.mjs';
import { renderMarkdown } from './markdown.mjs';
import { sanitizeProposalDiffLines, withoutManagedMetadataLines } from './mindspace/frontmatter.mjs';
import {
  availabilityLabel, describeActionFailure, describeActionResult, localizeRuntimeError, parseStatusLabel, parseStatusNotice,
  visionUnavailableCopy, visualErrorCopy,
} from './mindspace/errors.mjs';
import { appendTechnicalDetail, recordDiagnostic } from './mindspace/error-view.mjs';

function errorLine(raw, context = 'maintenance') {
  const copy = localizeRuntimeError(raw, { context });
  const box = el('div', 'knowledge-error');
  box.append(el('span', undefined, copy.message));
  appendTechnicalDetail(box, copy.detail);
  return box;
}

function transportActionBanner(label, error, suffix = '请刷新状态后确认。') {
  const friendly = localizeRuntimeError(error, { context: 'action' });
  let text;
  if (error?.kind === 'not_sent') {
    text = `操作“${label}”：连接已中断，操作未发送；请重新连接后再试。`;
  } else if (error?.kind === 'outcome_unknown') {
    text = `操作“${label}”未确认：${friendly.message}`;
  } else if (error?.kind === 'closed') {
    text = `操作“${label}”未完成：应用正在关闭。`;
  } else if (friendly.code) {
    text = `操作“${label}”未完成：${friendly.message}`;
  } else {
    text = `操作“${label}”未完成，结果尚未确认；${suffix}`;
  }
  return { tone: 'error', text, detail: friendly.detail };
}

const NODE_LIMIT = 200;
const PROPOSAL_LIMIT = 100;
const ISSUE_LIMIT = 100;
const GRAPH_NODES = 120;
const GRAPH_EDGES = 240;
const POLL_MS = 4000;
const ACTION_TIMEOUT_MS = 30000;
const QUERY_TIMEOUT_MS = 15000;

const TABS = [
  ['overview', '总览'],
  ['notes', '笔记'],
  ['resources', '资料'],
  ['approvals', '审批中心'],
  ['attention', '待处理'],
  ['graph', '知识图谱'],
  ['usage', 'Token 与成本'],
  ['maintenance', '备份与切换'],
  ['settings', '设置与健康'],
];

const LANE_LABELS = {
  round: 'Agent 主任务',
  memory_capture: 'Capture 记忆捕获',
  memory_dream: 'Dream / Organizer 整理',
  mindspace_visual: 'Vision / OCR 理解',
  mindspace_asset_proposal: '资料证据提案',
  compaction: '上下文压缩',
  prompt_suggestion: '提示建议',
  away_summary: '离开摘要',
  semantic_recap: '语义回顾',
  side_question: '旁问',
  advisory: '建议',
};

const CUTOVER_TARGET_LABELS = {
  mindspace: 'MindSpace',
  legacy_memory: 'Legacy Memory',
  disabled: '已禁用',
};

const USAGE_RANGES = [
  ['today', '今天'],
  ['7d', '最近 7 天'],
  ['30d', '最近 30 天'],
  ['all', '全部'],
];

function formatBytes(value) {
  const bytes = Number(value ?? 0);
  if (!Number.isFinite(bytes)) return '-';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatCount(value) {
  const number = Number(value ?? 0);
  if (!Number.isFinite(number)) return '-';
  return number.toLocaleString('zh-CN');
}

function formatCostMicros(micros, pricedRequests, requests) {
  if (micros == null) {
    return Number(requests ?? 0) > 0 ? '未知（未配置定价或未计价）' : '—';
  }
  const usd = Number(micros) / 1_000_000;
  const text = `约 $${usd.toFixed(usd >= 1 ? 2 : 4)}（${formatCount(micros)} micro-USD）`;
  return Number(pricedRequests ?? 0) < Number(requests ?? 0) && Number(requests ?? 0) > 0
    ? `${text}，仅含已计价 ${formatCount(pricedRequests)}/${formatCount(requests)} 次请求`
    : text;
}

function usageRangeWindow(range) {
  if (range === 'all') return {};
  const daysAgo = range === 'today' ? 0 : range === '30d' ? 29 : 6;
  const now = new Date();
  const since = new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysAgo, 0, 0, 0, 0);
  const until = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 0, 0, 0, 0);
  return { since: since.toISOString(), until: until.toISOString() };
}

const PROPOSAL_FILTERS = [
  ['pending', '待确认'],
  ['approved', '已批准待应用'],
  ['applied', '已应用'],
  ['rejected', '已拒绝'],
  ['deferred', '已暂缓'],
  ['conflicted', '冲突'],
  ['all', '全部'],
];

const ISSUE_FILTERS = [
  ['open', '待处理'],
  ['deferred', '已暂缓'],
  ['reassessing', '重新评估中'],
  ['resolved', '已解决'],
  ['ignored', '已忽略'],
  ['all', '全部'],
];

function localDateKey() {
  const now = new Date();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${now.getFullYear()}-${month}-${day}`;
}

function formatTime(value) {
  if (!value) return '-';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return String(value);
  return date.toLocaleString();
}

function formatUnix(seconds) {
  if (!seconds) return '-';
  return new Date(seconds * 1000).toLocaleString();
}

function shortId(value) {
  return value ? String(value) : '-';
}

function toneForStatus(status) {
  if (['applied', 'resolved', 'active', 'ok'].includes(status)) return 'success';
  if (['conflicted', 'failed', 'error', 'rejected'].includes(status)) return 'error';
  if (['pending', 'open', 'reassessing', 'approved', 'deferred'].includes(status)) return 'warning';
  return 'muted';
}

export function createKnowledgeSpace(ctx) {
  const state = emptyState();
  let host = null;
  let embeddedTabs = null;
  let pollTimer = null;
  let repaintQueued = false;
  let newNoteDialog = null;
  let newNoteError = null;
  const queryTimers = new Map();

  function emptyState() {
    return {
      open: false,
      sessionFor: null,
      tab: 'overview',
      selectedSpaceId: null,
      status: null,
      statusQuery: null,
      statusLoading: false,
      statusError: null,
      badgeStatus: null,
      badgeQuery: null,
      lastBadgeAt: 0,
      nodes: [],
      nodeTotal: 0,
      nodesQuery: null,
      nodesLoading: false,
      nodesLoaded: false,
      nodesError: null,
      directory: null,
      searchText: '',
      searchResults: null,
      searchQuery: null,
      searchLoading: false,
      searchError: null,
      selectedNodeId: null,
      nodeDetail: null,
      nodeQuery: null,
      nodeLoading: false,
      nodeError: null,
      viewerMode: 'preview',
      editing: false,
      editDraft: '',
      editBaseHash: null,
      editBaseRevision: null,
      editDirty: false,
      conflict: null,
      revisionDetail: null,
      revisionQuery: null,
      revisionLoading: false,
      revisionError: null,
      propFilter: 'pending',
      proposals: [],
      proposalsTotal: 0,
      proposalsQuery: null,
      proposalsLoading: false,
      proposalsLoaded: false,
      proposalsError: null,
      selectedProposalId: null,
      proposalDetail: null,
      proposalQuery: null,
      proposalLoading: false,
      proposalError: null,
      issueFilter: 'open',
      issues: [],
      issuesTotal: 0,
      issuesQuery: null,
      issuesLoading: false,
      issuesLoaded: false,
      issuesError: null,
      selectedIssueId: null,
      issueDetail: null,
      issueQuery: null,
      issueLoading: false,
      issueError: null,
      graph: null,
      graphQuery: null,
      graphLoading: false,
      graphError: null,
      graphType: 'all',
      graphSelected: null,
      assets: [],
      assetsTotal: 0,
      assetsLoaded: false,
      assetsLoading: false,
      assetsError: null,
      assetsQuery: null,
      assetSearchText: '',
      assetSearchResults: null,
      assetSearchQuery: null,
      assetSearchLoading: false,
      assetSearchError: null,
      selectedAssetId: null,
      assetDetail: null,
      assetQuery: null,
      assetLoading: false,
      assetError: null,
      assetFocus: null,
      assetProposalFocus: '',
      assetProposalPending: null,
      assetVisualModel: null,
      assetVisualPages: '',
      assetVisualQuestion: '',
      assetVisualPendingTask: null,
      health: null,
      healthQuery: null,
      healthLoading: false,
      healthError: null,
      layoutPlan: null,
      layoutQuery: null,
      layoutLoading: false,
      layoutError: null,
      actionPending: null,
      proposalReassessPending: null,
      banner: null,
      // R5.1 maintenance: backups, restore, cutover and provider usage.
      backups: [],
      backupsLoaded: false,
      backupsLoading: false,
      backupsError: null,
      backupsQuery: null,
      backupVerify: null,
      backupVerifyQuery: null,
      restoreBackupId: null,
      restoreReplace: false,
      restoreAllowForget: false,
      restorePreflight: null,
      restoreQuery: null,
      restoreLoading: false,
      restoreError: null,
      restoreOutcome: null,
      cutoverView: null,
      cutoverQuery: null,
      cutoverLoading: false,
      cutoverError: null,
      cutoverOutcome: null,
      cutoverNeedsRefresh: false,
      maintenancePending: null,
      usage: null,
      usageQuery: null,
      usageLoading: false,
      usageError: null,
      usageRange: '7d',
    };
  }

  function sessionId() {
    return ctx.sessionId?.() ?? null;
  }

  function spaceField() {
    return state.selectedSpaceId ? { space_id: state.selectedSpaceId } : {};
  }

  function trackQuery(id, onTimeout, ms = QUERY_TIMEOUT_MS) {
    const timer = setTimeout(() => {
      queryTimers.delete(id);
      onTimeout?.();
      repaint();
    }, ms);
    queryTimers.set(id, { timer, onTimeout });
  }

  function finishQuery(id) {
    const entry = queryTimers.get(id);
    if (!entry) return false;
    clearTimeout(entry.timer);
    queryTimers.delete(id);
    return true;
  }

  function clearQueryTimers() {
    for (const { timer } of queryTimers.values()) clearTimeout(timer);
    queryTimers.clear();
  }

  function sendQuery(command, onTimeout) {
    const sid = sessionId();
    if (!sid) return null;
    const queryId = crypto.randomUUID();
    trackQuery(queryId, onTimeout);
    ctx.deliver({ ...command, session_id: sid, query_id: queryId }).catch(error => {
      if (!finishQuery(queryId)) return;
      onTimeout?.(error?.message);
      repaint();
    });
    return queryId;
  }

  function sendAction(command, label, onResult) {
    if (state.actionPending) {
      toast('上一个操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    const sid = sessionId();
    if (!sid) {
      toast('请先打开一个会话。', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    const queryId = crypto.randomUUID();
    const pending = {
      queryId,
      label,
      commandType: command.type,
      referenceOnly: command.reference_only === true,
      onResult,
      timer: setTimeout(() => {
        if (state.actionPending?.queryId !== queryId) return;
        state.actionPending = null;
        state.banner = {
          tone: 'warning',
          text: `操作“${label}”的结果未知：未在限定时间内收到运行时答复。已刷新权威状态；请确认后手动重试，系统不会自动重放该操作。`,
        };
        refreshStatus();
        repaint();
      }, ACTION_TIMEOUT_MS),
    };
    state.actionPending = pending;
    state.banner = null;
    repaint();
    ctx.deliver({ ...command, session_id: sid, query_id: queryId }).catch(error => {
      if (state.actionPending?.queryId !== queryId) return;
      clearTimeout(pending.timer);
      state.actionPending = null;
      state.banner = transportActionBanner(label, error, '已刷新权威状态，请确认后再操作。');
      refreshStatus();
      refreshTab();
      repaint();
    });
    return true;
  }

  // ------------------------------------------------------------- queries

  function refreshStatus() {
    if (!sessionId()) return;
    if (state.statusQuery) return;
    state.statusLoading = !state.status;
    const queryId = sendQuery(
      { type: 'query_mind_space', ...spaceField() },
      error => {
        state.statusQuery = null;
        state.statusLoading = false;
        state.statusError = error ?? '未收到知识空间状态（结果未知）';
      },
    );
    state.statusQuery = queryId;
  }

  function refreshBadgeStatus() {
    const sid = sessionId();
    if (!sid || state.badgeQuery || state.statusQuery) return;
    const now = Date.now();
    if (now - state.lastBadgeAt < 2500) return;
    state.lastBadgeAt = now;
    const queryId = sendQuery(
      { type: 'query_mind_space' },
      () => {
        state.badgeQuery = null;
      },
    );
    state.badgeQuery = queryId;
  }

  function refreshNodes() {
    if (!sessionId() || state.nodesQuery) return;
    if (state.searchText.trim()) {
      refreshSearch();
      return;
    }
    state.nodesLoading = true;
    state.nodesError = null;
    const queryId = sendQuery(
      {
        type: 'list_mind_space_nodes',
        ...spaceField(),
        directory: state.directory ?? undefined,
        limit: NODE_LIMIT,
        offset: 0,
      },
      error => {
        state.nodesQuery = null;
        state.nodesLoading = false;
        state.nodesError = error ?? '未收到笔记列表（结果未知）';
      },
    );
    state.nodesQuery = queryId;
  }

  function refreshSearch() {
    const query = state.searchText.trim();
    if (!query) {
      state.searchResults = null;
      state.searchLoading = false;
      state.searchError = null;
      refreshNodes();
      return;
    }
    if (!sessionId() || state.searchQuery) return;
    state.searchLoading = true;
    state.searchError = null;
    const queryId = sendQuery(
      { type: 'search_mind_space', ...spaceField(), query, limit: 50, offset: 0 },
      error => {
        state.searchQuery = null;
        state.searchLoading = false;
        state.searchError = error ?? '未收到搜索结果（结果未知）';
      },
    );
    state.searchQuery = queryId;
  }

  function readNode(nodeId) {
    if (!sessionId() || !nodeId) return;
    if (state.nodeQuery) {
      // A newer selection supersedes the old read; drop the old correlation.
      finishQuery(state.nodeQuery);
      state.nodeQuery = null;
    }
    state.selectedNodeId = nodeId;
    state.nodeLoading = true;
    state.nodeError = null;
    state.revisionDetail = null;
    state.revisionError = null;
    const queryId = sendQuery(
      { type: 'read_mind_space_node', ...spaceField(), node_id: nodeId },
      error => {
        state.nodeQuery = null;
        state.nodeLoading = false;
        state.nodeError = error ?? '未收到笔记内容（结果未知）';
      },
    );
    state.nodeQuery = queryId;
  }

  function readRevision(revisionId) {
    if (!sessionId() || !state.selectedNodeId || !revisionId) return;
    state.revisionLoading = true;
    state.revisionError = null;
    state.revisionDetail = null;
    const queryId = sendQuery(
      {
        type: 'read_mind_space_revision',
        ...spaceField(),
        node_id: state.selectedNodeId,
        revision_id: revisionId,
      },
      error => {
        state.revisionQuery = null;
        state.revisionLoading = false;
        state.revisionError = error ?? '未收到历史版本（结果未知）';
      },
    );
    state.revisionQuery = queryId;
  }

  function refreshProposals() {
    if (!sessionId() || state.proposalsQuery) return;
    state.proposalsLoading = true;
    state.proposalsError = null;
    const queryId = sendQuery(
      {
        type: 'list_mind_space_proposals',
        ...spaceField(),
        state: state.propFilter === 'all' ? undefined : state.propFilter,
        limit: PROPOSAL_LIMIT,
        offset: 0,
      },
      error => {
        state.proposalsQuery = null;
        state.proposalsLoading = false;
        state.proposalsError = error ?? '未收到提案列表（结果未知）';
      },
    );
    state.proposalsQuery = queryId;
  }

  function readProposal(proposalId) {
    if (!sessionId() || !proposalId) return;
    if (state.proposalQuery) {
      finishQuery(state.proposalQuery);
      state.proposalQuery = null;
    }
    state.selectedProposalId = proposalId;
    state.proposalLoading = true;
    state.proposalError = null;
    const queryId = sendQuery(
      { type: 'read_mind_space_proposal', ...spaceField(), proposal_id: proposalId },
      error => {
        state.proposalQuery = null;
        state.proposalLoading = false;
        state.proposalError = error ?? '未收到提案详情（结果未知）';
      },
    );
    state.proposalQuery = queryId;
  }

  function refreshIssues() {
    if (!sessionId() || state.issuesQuery) return;
    state.issuesLoading = true;
    state.issuesError = null;
    const queryId = sendQuery(
      {
        type: 'list_mind_space_issues',
        ...spaceField(),
        status: state.issueFilter === 'all' ? undefined : state.issueFilter,
        limit: ISSUE_LIMIT,
        offset: 0,
      },
      error => {
        state.issuesQuery = null;
        state.issuesLoading = false;
        state.issuesError = error ?? '未收到待处理列表（结果未知）';
      },
    );
    state.issuesQuery = queryId;
  }

  function readIssue(issueId) {
    if (!sessionId() || !issueId) return;
    if (state.issueQuery) {
      finishQuery(state.issueQuery);
      state.issueQuery = null;
    }
    state.selectedIssueId = issueId;
    state.issueLoading = true;
    state.issueError = null;
    const queryId = sendQuery(
      { type: 'read_mind_space_issue', ...spaceField(), issue_id: issueId },
      error => {
        state.issueQuery = null;
        state.issueLoading = false;
        state.issueError = error ?? '未收到待处理详情（结果未知）';
      },
    );
    state.issueQuery = queryId;
  }

  function refreshAssets() {
    if (!sessionId() || state.assetsQuery) return;
    state.assetsLoading = true;
    state.assetsError = null;
    const queryId = sendQuery(
      { type: 'list_mind_space_assets', ...spaceField(), limit: 100, offset: 0 },
      error => {
        state.assetsQuery = null;
        state.assetsLoading = false;
        state.assetsError = error ?? '未收到资料列表（结果未知）';
      },
    );
    state.assetsQuery = queryId;
  }

  function refreshAssetSearch() {
    const query = state.assetSearchText.trim();
    if (!query) {
      state.assetSearchResults = null;
      state.assetSearchLoading = false;
      state.assetSearchError = null;
      refreshAssets();
      return;
    }
    if (!sessionId() || state.assetSearchQuery) return;
    state.assetSearchLoading = true;
    state.assetSearchError = null;
    const queryId = sendQuery(
      { type: 'search_mind_space_assets', ...spaceField(), query, limit: 50, offset: 0 },
      error => {
        state.assetSearchQuery = null;
        state.assetSearchLoading = false;
        state.assetSearchError = error ?? '未收到资料搜索结果（结果未知）';
      },
    );
    state.assetSearchQuery = queryId;
  }

  function readAsset(assetId, focus = undefined) {
    if (!sessionId() || !assetId || state.assetQuery) return;
    if (focus !== undefined) state.assetFocus = focus;
    state.assetLoading = true;
    state.assetError = null;
    const queryId = sendQuery(
      {
        type: 'read_mind_space_asset',
        ...spaceField(),
        asset_id: assetId,
        max_original_bytes: 8 * 1024 * 1024,
        max_chunks: 100,
      },
      error => {
        state.assetQuery = null;
        state.assetLoading = false;
        state.assetError = error ?? '未收到资料详情（结果未知）';
      },
    );
    state.assetQuery = queryId;
  }

  function openAsset(assetId, focus = null) {
    if (!assetId) return;
    state.tab = 'resources';
    state.selectedAssetId = assetId;
    state.assetDetail = null;
    state.assetError = null;
    state.assetFocus = focus;
    state.assetQuery = null;
    state.assetVisualModel = null;
    state.assetVisualPages = '';
    state.assetVisualQuestion = '';
    state.assetVisualPendingTask = null;
    readAsset(assetId);
    refreshAssets();
    if (state.open) repaint(true);
  }

  function refreshGraph() {
    if (!sessionId() || state.graphQuery) return;
    state.graphLoading = true;
    state.graphError = null;
    const queryId = sendQuery(
      {
        type: 'query_mind_space_graph',
        ...spaceField(),
        max_nodes: GRAPH_NODES,
        max_edges: GRAPH_EDGES,
      },
      error => {
        state.graphQuery = null;
        state.graphLoading = false;
        state.graphError = error ?? '未收到知识图谱（结果未知）';
      },
    );
    state.graphQuery = queryId;
  }

  function refreshHealth() {
    if (!sessionId() || state.healthQuery) return;
    state.healthLoading = true;
    state.healthError = null;
    const queryId = sendQuery(
      { type: 'query_mind_space_health', ...spaceField() },
      error => {
        state.healthQuery = null;
        state.healthLoading = false;
        state.healthError = error ?? '未收到健康体检（结果未知）';
      },
    );
    state.healthQuery = queryId;
  }

  function refreshLayoutPlan() {
    if (!sessionId() || state.layoutQuery) return;
    state.layoutLoading = true;
    state.layoutError = null;
    const queryId = sendQuery(
      { type: 'preview_mind_space_layout_migration', ...spaceField() },
      error => {
        state.layoutQuery = null;
        state.layoutLoading = false;
        state.layoutError = error ?? '未收到布局迁移预检（结果未知）';
      },
    );
    state.layoutQuery = queryId;
  }

  // ------------------------------------------------------------- maintenance & usage

  function settleMaintenance(kind, queryId, outcome, error, label, onSettled) {
    const pending = state.maintenancePending;
    if (!pending || pending.queryId !== queryId || pending.kind !== kind) return false;
    clearTimeout(pending.timer);
    state.maintenancePending = null;
    if (error || !outcome) {
      if (error) recordDiagnostic('maintenance', `${label}: ${String(error)}`);
      state.banner = {
        tone: 'error',
        text: `${label}未完成，请刷新状态后重试。`,
        detail: String(error ?? 'missing result'),
      };
    } else {
      state.banner = { tone: 'success', text: `${label}完成` };
    }
    try { onSettled?.(outcome, error ?? null); } catch { /* presentation must not break settlement */ }
    refreshStatus();
    if (kind !== 'cutover') refreshTab();
    repaint(true);
    return true;
  }

  function runMaintenance(command, label, kind, onSettled, timeoutMs = 120000) {
    if (state.maintenancePending) {
      toast('上一个维护操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    const sid = sessionId();
    if (!sid) return false;
    const queryId = crypto.randomUUID();
    const timer = setTimeout(() => {
      if (state.maintenancePending?.queryId !== queryId) return;
      state.maintenancePending = null;
      state.banner = {
        tone: 'warning',
        text: `操作“${label}”的结果未知：未在限定时间内收到运行时答复。请刷新权威状态确认；系统不会自动重放该操作。`,
      };
      refreshStatus();
      refreshTab();
      repaint(true);
    }, timeoutMs);
    state.maintenancePending = { queryId, label, kind, timer, onSettled };
    state.banner = null;
    repaint(true);
    ctx.deliver({ ...command, session_id: sid, query_id: queryId }).catch(error => {
      if (state.maintenancePending?.queryId !== queryId) return;
      clearTimeout(timer);
      state.maintenancePending = null;
      state.banner = transportActionBanner(label, error);
      refreshStatus();
      refreshTab();
      repaint(true);
    });
    return true;
  }

  function refreshBackups() {
    if (!sessionId() || state.backupsQuery) return;
    state.backupsLoading = true;
    state.backupsError = null;
    state.backupsQuery = sendQuery(
      { type: 'query_mind_space_backups', ...spaceField() },
      error => {
        state.backupsQuery = null;
        state.backupsLoading = false;
        state.backupsError = error ?? '未收到备份列表（结果未知）';
        repaint(true);
      },
    );
  }

  function createBackup() {
    runMaintenance(
      { type: 'create_mind_space_backup', ...spaceField() },
      '创建备份',
      'backup_create',
      result => {
        state.backupVerify = null;
        if (result) {
          state.banner = {
            tone: 'success',
            text: `备份已创建：${result.backup_id}（${formatCount(result.file_count)} 个文件，${formatBytes(result.total_bytes)}）`,
          };
        }
      },
    );
  }

  function verifyBackup(backupId) {
    if (!sessionId() || state.backupVerifyQuery) return;
    state.backupVerify = { backup_id: backupId, loading: true };
    state.backupVerifyQuery = sendQuery(
      { type: 'verify_mind_space_backup', backup_id: backupId, ...spaceField() },
      error => {
        state.backupVerifyQuery = null;
        state.backupVerify = { backup_id: backupId, loading: false, error: error ?? '未收到校验结果（结果未知）' };
        repaint(true);
      },
    );
  }

  function previewRestore(backupId, options = {}) {
    if (!sessionId()) return;
    if (options.replace !== undefined) state.restoreReplace = options.replace;
    if (options.allowForget !== undefined) state.restoreAllowForget = options.allowForget;
    if (state.restoreQuery) {
      finishQuery(state.restoreQuery);
      state.restoreQuery = null;
    }
    state.restoreBackupId = backupId;
    state.restoreLoading = true;
    state.restoreError = null;
    state.restorePreflight = null;
    state.restoreOutcome = null;
    const queryId = crypto.randomUUID();
    trackQuery(queryId, error => {
      state.restoreQuery = null;
      state.restoreLoading = false;
      state.restoreError = error ?? '未收到恢复预检（结果未知）';
      repaint(true);
    });
    state.restoreQuery = queryId;
    ctx.deliver({
      type: 'preview_mind_space_restore',
      session_id: sessionId(),
      query_id: queryId,
      backup_id: backupId,
      replace_existing: state.restoreReplace,
      allow_forget_revival: state.restoreAllowForget,
      ...spaceField(),
    }).catch(error => {
      if (state.restoreQuery !== queryId) return;
      finishQuery(queryId);
      state.restoreQuery = null;
      state.restoreLoading = false;
      state.restoreError = error?.message ?? '发送恢复预检失败（结果未知）';
      repaint(true);
    });
  }

  function applyRestore() {
    const preflight = state.restorePreflight;
    if (!preflight || !preflight.ok || !preflight.backup_id) return;
    if (state.maintenancePending) {
      toast('上一个维护操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return;
    }
    const risks = preflight.forget_revival_risks ?? [];
    const lines = [
      `将使用备份 ${preflight.backup_id} 恢复 Space ${preflight.space_id}。`,
      `目标 Vault：${preflight.target_vault_path}`,
      `目标 State：${preflight.target_state_path}`,
      preflight.target_vault_nonempty || preflight.target_state_present
        ? '现有 Vault/State 会被移位保留（displaced），不会直接删除；请确认可在恢复后人工核对。'
        : '当前目标目录为空，无需移位。',
      risks.length
        ? `警告：恢复会重新引入 ${risks.length} 个已遗忘（Forget）条目；仅在显式勾选允许时继续。`
        : '恢复不会绕过 Forget 记录。',
      '恢复完成后会重建派生索引；长任务期间请勿关闭应用。',
    ];
    confirmDialog({
      title: '确认恢复 MindSpace 备份',
      body: lines.join('\n'),
      confirm: '确认恢复',
      cancel: '取消',
      danger: true,
    }).then(ok => {
      if (!ok) return;
      runMaintenance(
        {
          type: 'apply_mind_space_restore',
          backup_id: preflight.backup_id,
          replace_existing: state.restoreReplace,
          allow_forget_revival: state.restoreAllowForget,
          ...spaceField(),
        },
        '恢复备份',
        'restore',
        (outcome, error) => {
          if (outcome) state.restoreOutcome = { ...outcome, error: null };
          else state.restoreOutcome = { error: error ?? '恢复失败' };
          state.restorePreflight = null;
          state.restoreLoading = false;
        },
        300000,
      );
    });
  }

  function currentCutoverDirection() {
    return state.status?.backend === 'mindspace' ? 'to_legacy' : 'to_mind_space';
  }

  function refreshCutover() {
    if (!sessionId() || state.cutoverQuery) return;
    state.cutoverLoading = true;
    state.cutoverError = null;
    const queryId = sendQuery(
      { type: 'query_mind_space_cutover', direction: currentCutoverDirection() },
      error => {
        state.cutoverQuery = null;
        state.cutoverLoading = false;
        state.cutoverError = error ?? '未收到后端切换预检（结果未知）';
        repaint(true);
      },
    );
    state.cutoverQuery = queryId;
  }

  function applyCutover() {
    const view = state.cutoverView;
    if (!view || !view.preflight?.ok) return;
    if (state.maintenancePending) {
      toast('上一个维护操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return;
    }
    const direction = view.preflight.direction ?? currentCutoverDirection();
    const enabling = direction === 'to_mind_space';
    const preflight = view.preflight;
    const lines = [
      enabling
        ? '将启用 MindSpace 作为当前知识后端（[mindspace].enabled = true）。'
        : '将回滚到 Legacy Memory 后端（[mindspace].enabled = false）。',
      `当前后端：${CUTOVER_TARGET_LABELS[preflight.current_backend] ?? preflight.current_backend} → 目标后端：${CUTOVER_TARGET_LABELS[preflight.requested_backend] ?? preflight.requested_backend}`,
      `Legacy Memory 数据目录保留：${preflight.legacy_memory_dir}（存在：${preflight.legacy_memory_present ? '是' : '否'}）`,
      '只修改 [mindspace].enabled 开关；不迁移、不删除任一后端的数据。MindSpace Vault/State 与 Legacy 数据都会保留。',
      enabling
        ? '启用后新的会话会使用 MindSpace 进行 Capture/Dream/Recall；可随时回滚。'
        : '回滚后新的会话恢复使用 Legacy Memory；MindSpace 数据保持不变，可再次启用。',
      '请在操作前确认没有正在运行的对话轮次。',
    ];
    confirmDialog({
      title: enabling ? '启用 MindSpace 后端' : '回滚到 Legacy Memory',
      body: lines.join('\n'),
      confirm: enabling ? '启用 MindSpace' : '回滚到 Legacy Memory',
      cancel: '取消',
      danger: !enabling,
    }).then(ok => {
      if (!ok) return;
      runMaintenance(
        { type: 'apply_mind_space_cutover', direction },
        enabling ? '启用 MindSpace' : '回滚到 Legacy Memory',
        'cutover',
        (outcome, error) => {
          state.cutoverOutcome = outcome ? { ...outcome, error: null } : { error: error ?? '切换失败' };
          state.cutoverNeedsRefresh = true;
        },
      );
    });
  }

  function refreshUsage() {
    if (!sessionId() || state.usageQuery) return;
    state.usageLoading = true;
    state.usageError = null;
    const window = usageRangeWindow(state.usageRange);
    const command = { type: 'query_mind_space_usage' };
    if (window.since) command.since = window.since;
    if (window.until) command.until = window.until;
    state.usageQuery = sendQuery(command, error => {
      state.usageQuery = null;
      state.usageLoading = false;
      state.usageError = error ?? '未收到用量统计（结果未知）';
      repaint(true);
    });
  }

  function refreshTab() {
    switch (state.tab) {
      case 'overview':
        refreshStatus();
        break;
      case 'notes':
        refreshNodes();
        if (state.selectedNodeId) readNode(state.selectedNodeId);
        break;
      case 'resources':
        if (state.assetSearchText.trim()) refreshAssetSearch();
        else refreshAssets();
        if (state.selectedAssetId) readAsset(state.selectedAssetId);
        break;
      case 'approvals':
        refreshProposals();
        if (state.selectedProposalId) readProposal(state.selectedProposalId);
        break;
      case 'attention':
        refreshIssues();
        if (state.selectedIssueId) readIssue(state.selectedIssueId);
        break;
      case 'graph':
        refreshGraph();
        break;
      case 'usage':
        refreshUsage();
        break;
      case 'maintenance':
        refreshBackups();
        if (!state.cutoverNeedsRefresh) refreshCutover();
        break;
      case 'settings':
        refreshHealth();
        refreshLayoutPlan();
        break;
      default:
        break;
    }
  }

  function refreshAll() {
    if (!sessionId()) {
      repaint();
      return;
    }
    refreshStatus();
    refreshNodes();
    refreshTab();
    repaint();
  }

  // ------------------------------------------------------------- lifecycle

  function open() {
    state.open = true;
    if (state.sessionFor !== sessionId()) {
      resetForSession();
    }
    if (state.banner === null) state.banner = null;
    refreshAll();
    if (!pollTimer) {
      pollTimer = setInterval(poll, POLL_MS);
    }
  }

  function close() {
    state.open = false;
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    closeNewNoteDialog();
  }

  function resetForSession() {
    clearQueryTimers();
    if (state.maintenancePending) {
      clearTimeout(state.maintenancePending.timer);
      state.maintenancePending = null;
    }
    const keepOpen = state.open;
    Object.assign(state, emptyState());
    state.open = keepOpen;
    state.sessionFor = sessionId();
    closeNewNoteDialog();
  }

  function poll() {
    if (!state.open || document.hidden || !sessionId()) return;
    if (state.actionPending || state.maintenancePending) return;
    if (state.statusQuery || state.statusLoading) return;
    const typing = document.activeElement && host?.contains(document.activeElement)
      && ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement.tagName);
    if (typing) return;
    refreshStatus();
    // Refresh list data on a slower cadence through the active tab.
    if (!state.nodesLoading && !state.proposalsLoading && !state.issuesLoading
      && !state.graphLoading && !state.statusQuery) {
      if (state.tab === 'approvals') refreshProposals();
      else if (state.tab === 'attention') refreshIssues();
      else if (state.tab === 'graph') refreshGraph();
      else if (state.tab === 'notes' && !state.editing) refreshNodes();
      else if (state.tab === 'resources' && !state.assetLoading) {
        if (state.assetSearchText.trim()) refreshAssetSearch();
        else refreshAssets();
      }
    }
  }

  function scheduleRepaint() {
    if (!state.open || repaintQueued) return;
    repaintQueued = true;
    setTimeout(() => {
      repaintQueued = false;
      repaint();
    }, 0);
  }

  function repaint(force = false) {
    if (!state.open || !host) return;
    if (!force && document.activeElement && host.contains(document.activeElement)
      && ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement.tagName)) {
      return;
    }
    renderPage();
  }

  // ------------------------------------------------------------- event stream

  function consumeEvent(frame) {
    if (frame?.event !== 'runtime') return false;
    const type = String(frame.data?.type ?? '');
    if (!type.startsWith('mind_space_')) return false;
    if (frame.session_id !== sessionId()) return true;
    const data = frame.data;
    if (type === 'mind_space_loaded') {
      const matched = finishQuery(data.query_id);
      if (!matched && data.query_id !== state.statusQuery && data.query_id !== state.badgeQuery) {
        return true;
      }
      if (data.query_id === state.badgeQuery) {
        state.badgeQuery = null;
        state.badgeStatus = data.status ?? null;
        updateBadge(data.status);
        maybeRemind(data.status);
        return true;
      }
      if (data.query_id !== state.statusQuery && matched === false) return true;
      state.statusQuery = null;
      state.statusLoading = false;
      state.status = data.status ?? null;
      state.statusError = data.status?.error ?? null;
      if (state.status && !state.selectedSpaceId) {
        state.selectedSpaceId = state.status.selected_space_id || state.status.active_space_id || null;
      }
      if (state.status && !state.badgeStatus) {
        state.badgeStatus = state.status;
        updateBadge(state.status);
      }
      const active = state.status?.backend === 'mindspace' && state.status?.initialized;
      let switched = false;
      if (!active && !['maintenance', 'usage'].includes(state.tab)) {
        state.tab = 'maintenance';
        switched = true;
      }
      if (state.open) {
        if (state.cutoverNeedsRefresh) {
          state.cutoverNeedsRefresh = false;
          refreshCutover();
        } else if (switched || !['overview', 'usage', 'maintenance'].includes(state.tab)) {
          // The overview renders from the status that just arrived; re-running
          // it here would issue another status query on every answer.
          refreshTab();
        }
        scheduleRepaint();
      }
      return true;
    }
    finishQuery(data.query_id);
    switch (type) {
      case 'mind_space_nodes_loaded':
        if (data.query_id !== state.nodesQuery) return true;
        state.nodesQuery = null;
        state.nodesLoading = false;
        state.nodesLoaded = true;
        if (data.error || !data.page) {
          state.nodesError = data.error ?? '笔记列表不可用';
        } else {
          state.nodes = data.page.items ?? [];
          state.nodeTotal = data.page.total ?? state.nodes.length;
          state.nodesError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_search_loaded':
        if (data.query_id !== state.searchQuery) return true;
        state.searchQuery = null;
        state.searchLoading = false;
        if (data.error || !data.page) {
          state.searchError = data.error ?? '搜索不可用';
          state.searchResults = null;
        } else {
          state.searchResults = data.page.items ?? [];
          state.searchError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_node_loaded':
        if (data.query_id !== state.nodeQuery) return true;
        state.nodeQuery = null;
        state.nodeLoading = false;
        if (data.error || !data.node) {
          state.nodeError = data.error ?? '笔记不可用';
          state.nodeDetail = null;
        } else {
          const previousNodeId = state.nodeDetail?.node?.node_id;
          state.nodeDetail = data.node;
          state.nodeError = null;
          if (previousNodeId !== data.node.node?.node_id && previousNodeId !== data.node.node?.node_id) {
            // Selection changed: reset edit state to the newly read bytes.
          }
          if (!state.editing) {
            state.editDraft = '';
            state.editDirty = false;
          }
        }
        scheduleRepaint();
        break;
      case 'mind_space_revision_loaded':
        if (data.query_id !== state.revisionQuery) return true;
        state.revisionQuery = null;
        state.revisionLoading = false;
        if (data.error || !data.revision) {
          state.revisionError = data.error ?? '历史版本不可用';
          state.revisionDetail = null;
        } else {
          state.revisionDetail = data.revision;
          state.revisionError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_graph_loaded':
        if (data.query_id !== state.graphQuery) return true;
        state.graphQuery = null;
        state.graphLoading = false;
        if (data.error || !data.graph) {
          state.graphError = data.error ?? '知识图谱不可用';
          state.graph = null;
        } else {
          state.graph = data.graph;
          state.graphError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_proposals_loaded':
        if (data.query_id !== state.proposalsQuery) return true;
        state.proposalsQuery = null;
        state.proposalsLoading = false;
        state.proposalsLoaded = true;
        if (data.error || !data.page) {
          state.proposalsError = data.error ?? '提案列表不可用';
        } else {
          state.proposals = data.page.items ?? [];
          state.proposalsTotal = data.page.total ?? state.proposals.length;
          state.proposalsError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_proposal_loaded':
        if (data.query_id !== state.proposalQuery) return true;
        state.proposalQuery = null;
        state.proposalLoading = false;
        if (data.error || !data.proposal) {
          state.proposalError = data.error ?? '提案详情不可用';
          state.proposalDetail = null;
        } else {
          state.proposalDetail = data.proposal;
          state.proposalError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_issues_loaded':
        if (data.query_id !== state.issuesQuery) return true;
        state.issuesQuery = null;
        state.issuesLoading = false;
        state.issuesLoaded = true;
        if (data.error || !data.page) {
          state.issuesError = data.error ?? '待处理列表不可用';
        } else {
          state.issues = data.page.items ?? [];
          state.issuesTotal = data.page.total ?? state.issues.length;
          state.issuesError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_issue_loaded':
        if (data.query_id !== state.issueQuery) return true;
        state.issueQuery = null;
        state.issueLoading = false;
        if (data.error || !data.issue) {
          state.issueError = data.error ?? '待处理详情不可用';
          state.issueDetail = null;
        } else {
          state.issueDetail = data.issue;
          state.issueError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_health_loaded':
        if (data.query_id !== state.healthQuery) return true;
        state.healthQuery = null;
        state.healthLoading = false;
        if (data.error || !data.health) {
          state.healthError = data.error ?? '健康体检不可用';
          state.health = null;
        } else {
          state.health = data.health;
          state.healthError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_layout_plan_loaded':
        if (data.query_id !== state.layoutQuery) return true;
        state.layoutQuery = null;
        state.layoutLoading = false;
        if (data.error || !data.plan) {
          state.layoutError = data.error ?? '布局预检不可用';
          state.layoutPlan = null;
        } else {
          state.layoutPlan = data.plan;
          state.layoutError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_action_finished':
        handleActionFinished(data);
        break;
      case 'mind_space_issue_reassessment_finished': {
        const summary = describeActionResult('事项重新评估', data.result ?? {});
        state.banner = { tone: summary.tone, text: summary.message, detail: summary.detail };
        refreshStatus();
        refreshIssues();
        if (state.selectedIssueId === data.issue_id) readIssue(data.issue_id);
        scheduleRepaint();
        break;
      }
      case 'mind_space_proposal_reassessment_finished': {
        state.proposalReassessPending = null;
        const summary = describeActionResult('提案重新评估', data.result ?? {});
        state.banner = { tone: summary.tone, text: summary.message, detail: summary.detail };
        refreshStatus();
        refreshProposals();
        if (state.selectedProposalId) readProposal(state.selectedProposalId);
        scheduleRepaint();
        break;
      }
      case 'mind_space_assets_loaded':
        if (data.query_id !== state.assetsQuery) return true;
        state.assetsQuery = null;
        state.assetsLoading = false;
        state.assetsLoaded = true;
        if (data.error || !data.page) {
          state.assetsError = data.error ?? '资料列表不可用';
        } else {
          state.assets = data.page.items ?? [];
          state.assetsTotal = data.page.total ?? state.assets.length;
          state.assetsError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_asset_loaded':
        if (data.query_id !== state.assetQuery) return true;
        state.assetQuery = null;
        state.assetLoading = false;
        if (data.error || !data.asset) {
          state.assetError = data.error ?? '资料详情不可用';
          state.assetDetail = null;
        } else {
          state.assetDetail = data.asset;
          state.assetError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_asset_search_loaded':
        if (data.query_id !== state.assetSearchQuery) return true;
        state.assetSearchQuery = null;
        state.assetSearchLoading = false;
        if (data.error || !data.page) {
          state.assetSearchError = data.error ?? '资料搜索不可用';
          state.assetSearchResults = null;
        } else {
          state.assetSearchResults = data.page.items ?? [];
          state.assetSearchError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_asset_proposal_finished': {
        if (state.assetProposalPending === data.asset_id) state.assetProposalPending = null;
        const summary = describeActionResult('资料知识提案', data.result ?? {});
        state.banner = { tone: summary.tone, text: summary.message, detail: summary.detail };
        refreshStatus();
        refreshProposals();
        refreshAssets();
        if (state.selectedAssetId === data.asset_id) readAsset(data.asset_id);
        scheduleRepaint();
        break;
      }
      case 'mind_space_visual_analysis_updated':
        handleVisualAnalysisUpdate(data);
        break;
      case 'mind_space_backups_loaded':
        if (data.query_id !== state.backupsQuery) return true;
        state.backupsQuery = null;
        state.backupsLoading = false;
        state.backupsLoaded = true;
        if (data.error || !data.list) {
          state.backupsError = data.error ?? '备份列表不可用';
        } else {
          state.backups = data.list.backups ?? [];
          state.backupsError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_backup_finished':
        if (state.maintenancePending?.kind === 'backup_create'
          && state.maintenancePending.queryId === data.query_id) {
          if (!settleMaintenance('backup_create', data.query_id, data.result, data.error, '创建备份', result => {
            state.backupVerify = null;
            if (result) {
              state.banner = {
                tone: 'success',
                text: `备份已创建：${result.backup_id}（${formatCount(result.file_count)} 个文件，${formatBytes(result.total_bytes)}）`,
              };
            }
          })) return true;
        }
        break;
      case 'mind_space_backup_verify_finished':
        if (data.query_id !== state.backupVerifyQuery) return true;
        state.backupVerifyQuery = null;
        if (data.error || !data.report) {
          state.backupVerify = {
            backup_id: state.backupVerify?.backup_id ?? '',
            loading: false,
            error: data.error ?? '校验失败（未返回报告）',
          };
        } else {
          state.backupVerify = { backup_id: data.report.backup_id, loading: false, report: data.report };
        }
        scheduleRepaint();
        break;
      case 'mind_space_restore_preflight_loaded':
        if (data.query_id !== state.restoreQuery) return true;
        state.restoreQuery = null;
        state.restoreLoading = false;
        if (data.error || !data.preflight) {
          state.restoreError = data.error ?? '恢复预检不可用';
          state.restorePreflight = null;
        } else {
          state.restorePreflight = data.preflight;
          state.restoreError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_restore_finished':
        if (state.maintenancePending?.kind === 'restore'
          && state.maintenancePending.queryId === data.query_id) {
          if (!settleMaintenance('restore', data.query_id, data.outcome, data.error, '恢复备份', (outcome, error) => {
            state.restoreOutcome = outcome ? { ...outcome, error: null } : { error: error ?? '恢复失败' };
            state.restorePreflight = null;
            state.restoreLoading = false;
            state.backupVerify = null;
          })) return true;
        }
        break;
      case 'mind_space_cutover_loaded':
        if (data.query_id !== state.cutoverQuery) return true;
        state.cutoverQuery = null;
        state.cutoverLoading = false;
        if (data.error || !data.view) {
          state.cutoverError = data.error ?? '后端切换预检不可用';
          state.cutoverView = null;
        } else {
          state.cutoverView = data.view;
          state.cutoverError = null;
        }
        scheduleRepaint();
        break;
      case 'mind_space_cutover_finished':
        if (state.maintenancePending?.kind === 'cutover'
          && state.maintenancePending.queryId === data.query_id) {
          if (!settleMaintenance('cutover', data.query_id, data.outcome, data.error, state.maintenancePending.label, (outcome, error) => {
            state.cutoverOutcome = outcome ? { ...outcome, error: null } : { error: error ?? '切换失败' };
            state.cutoverNeedsRefresh = true;
          })) return true;
        }
        break;
      case 'mind_space_usage_loaded':
        if (data.query_id !== state.usageQuery) return true;
        state.usageQuery = null;
        state.usageLoading = false;
        if (data.error || !data.usage) {
          state.usageError = data.error ?? '用量统计不可用';
          state.usage = null;
        } else {
          state.usage = data.usage;
          state.usageError = null;
        }
        scheduleRepaint();
        break;
      default:
        break;
    }
    return true;
  }

  function handleActionFinished(data) {
    const pending = state.actionPending;
    if (!pending || pending.queryId !== data.query_id) return;
    clearTimeout(pending.timer);
    const result = data.result ?? { ok: false, status: 'failed', message: '缺少结果' };
    state.actionPending = null;
    const summary = describeActionResult(pending.label, result);
    state.banner = { tone: summary.tone, text: summary.message, detail: summary.detail };
    try {
      pending.onResult?.(result);
    } catch {
      // A presentation callback must not break state settlement.
    }
    refreshStatus();
    if (result.asset_id) refreshAssets();
    refreshTab();
    repaint(true);
  }

  function onTurnSettled() {
    if (!sessionId()) return;
    refreshBadgeStatus();
  }

  function onSessionChanged() {
    if (state.sessionFor !== sessionId()) {
      const wasOpen = state.open;
      resetForSession();
      if (wasOpen) refreshAll();
    }
    refreshBadgeStatus();
  }

  function onConnection(frame) {
    if (state.open && sessionId()) {
      refreshStatus();
      refreshTab();
    }
    if (frame?.state === 'connected') refreshBadgeStatus();
  }

  function onRuntimeEvent(frame) {
    if (frame?.event === 'runtime' && frame.session_id === sessionId()) {
      if (state.open) {
        // Terminal events can change pending counts; let the next poll settle.
      } else {
        refreshBadgeStatus();
      }
    }
  }

  function updateBadge(status) {
    const badge = document.getElementById('nav-knowledge-count');
    if (!badge) return;
    const counts = status?.counts;
    if (!counts || status.backend !== 'mindspace' || !status.initialized) {
      badge.hidden = true;
      badge.textContent = '';
      return;
    }
    const pending = counts.proposals_pending ?? 0;
    const issues = (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
    const total = pending + issues;
    badge.hidden = total <= 0;
    badge.textContent = total > 99 ? '99+' : String(total);
    badge.title = `待确认提案 ${pending} · 待处理事项 ${issues}`;
    const button = document.getElementById('nav-knowledge');
    if (button) {
      button.dataset.tooltip = total > 0 ? `知识空间 · ${total} 项待确认` : '知识空间';
    }
  }

  function maybeRemind(status) {
    if (state.open || !status || status.backend !== 'mindspace' || !status.initialized) return;
    const counts = status.counts ?? {};
    const pending = counts.proposals_pending ?? 0;
    const issues = (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
    const total = pending + issues;
    if (total <= 0) return;
    let busy = false;
    try { busy = Boolean(ctx.busy?.()); } catch { busy = false; }
    if (busy) return;
    const today = localDateKey();
    try {
      if (localStorage.getItem('clKnowledgeReminderDay') === today) return;
      localStorage.setItem('clKnowledgeReminderDay', today);
    } catch { /* private mode: treat as not persisted, still bounded to this page */ }
    toast(`知识空间有 ${total} 项待确认事项（${pending} 提案 · ${issues} 待处理）`, {
      tone: 'info',
      holdMs: 6000,
      action: { label: '打开知识空间', onClick: () => ctx.openPage?.('knowledge') },
    });
  }

  // ------------------------------------------------------------- rendering

  function render(container) {
    embeddedTabs = null;
    host = container;
    renderPage();
  }

  // Embedded projection used by the MindSpace UI V1 secondary maintenance
  // view. It renders only the requested R5.1 sections without the legacy tab
  // chrome and header.
  function embed(container, tabId, tabs) {
    host = container;
    embeddedTabs = tabs;
    if (!tabs.some(([id]) => id === tabId)) tabId = tabs[0]?.[0] ?? 'maintenance';
    if (state.tab !== tabId) {
      state.tab = tabId;
      state.banner = null;
      state.statusQuery = null;
      state.nodesQuery = null;
      state.proposalsQuery = null;
      state.issuesQuery = null;
      state.graphQuery = null;
      state.healthQuery = null;
      state.layoutQuery = null;
      refreshTab();
    }
    renderPage();
  }

  function refreshEmbedded() {
    if (!embeddedTabs) return;
    state.statusQuery = null;
    state.nodesQuery = null;
    state.proposalsQuery = null;
    state.issuesQuery = null;
    state.graphQuery = null;
    state.healthQuery = null;
    state.layoutQuery = null;
    state.status = null;
    state.banner = null;
    refreshAll();
  }

  function hasPendingOperation() {
    return Boolean(state.maintenancePending || state.actionPending);
  }

  function setSpace(spaceId) {
    if (!spaceId || state.selectedSpaceId === spaceId) return;
    const tab = state.tab;
    resetForSession();
    state.tab = tab;
    state.selectedSpaceId = spaceId;
    // The preflight direction depends on the new Space's backend status.
    state.cutoverNeedsRefresh = tab === 'maintenance';
    if (state.open) { refreshAll(); if (host) repaint(true); }
  }

  function renderPage() {
    if (!host) return;
    const scrollHost = host.closest('#entry-page');
    const scrollTop = scrollHost?.scrollTop ?? 0;
    host.replaceChildren(renderContent());
    if (scrollHost) scrollHost.scrollTop = scrollTop;
  }

  function renderContent() {
    const page = el('div', embeddedTabs ? 'knowledge-embedded' : 'entry-inner knowledge-page');
    if (!embeddedTabs) {
    const head = el('div', 'entry-head');
    const copy = el('div');
    copy.append(
      el('h1', undefined, '知识空间'),
      el('p', undefined, 'MindSpace 个人与项目知识：笔记、提案审批、待处理事项、关系图谱、Token 成本、备份与后端切换'),
    );
    const actions = el('div', 'settings-actions');
    const refresh = iconButton('refresh', '刷新', {
      tooltip: '刷新知识空间',
      onClick: () => {
        state.statusQuery = null;
        state.nodesQuery = null;
        state.proposalsQuery = null;
        state.issuesQuery = null;
        state.graphQuery = null;
        state.healthQuery = null;
        state.layoutQuery = null;
        state.status = null;
        refreshAll();
      },
    });
    refresh.disabled = !sessionId() || !!state.statusLoading;
    actions.append(refresh);
    head.append(copy, actions);
    page.append(head);
    }

    if (!sessionId()) {
      page.append(card('先打开一个会话', '知识空间通过当前会话所属的运行时读取与写入；请先打开或新建一个会话。'));
      return page;
    }
    if (state.banner) {
      const banner = el('div', `knowledge-banner tone-${state.banner.tone}`);
      banner.setAttribute('role', state.banner.tone === 'error' ? 'alert' : 'status');
      banner.append(el('span', 'knowledge-banner-text', state.banner.text));
      appendTechnicalDetail(banner, state.banner.detail);
      const close = el('button', 'knowledge-banner-close', '×');
      close.type = 'button';
      close.setAttribute('aria-label', '关闭提示');
      close.addEventListener('click', () => { state.banner = null; repaint(true); });
      banner.append(close);
      page.append(banner);
    }
    const status = state.status;
    if (!status) {
      if (state.statusError) {
        const copy = localizeRuntimeError(state.statusError, { context: 'query' });
        const loadingCard = card('正在读取知识空间…', copy.message);
        appendTechnicalDetail(loadingCard, copy.detail);
        page.append(loadingCard);
      } else {
        page.append(card('正在读取知识空间…', '等待运行时回答。'));
      }
      return page;
    }
    // When MindSpace is not the active backend (Legacy Memory or disabled) the
    // page still exposes the maintenance and usage tabs so a person can
    // inspect the switch preflight, backups and costs and enable MindSpace
    // without leaving the Desktop.
    const active = status.backend === 'mindspace' && status.initialized;
    const tabList = embeddedTabs ?? TABS;
    const tabsAvailable = active ? tabList : tabList.filter(([id]) => ['maintenance', 'usage'].includes(id));
    if (!tabsAvailable.some(([id]) => id === state.tab)) state.tab = tabsAvailable[0]?.[0] ?? 'maintenance';

    if (!embeddedTabs) {
    const tabs = el('div', 'entry-tabs knowledge-tabs');
    tabs.setAttribute('role', 'tablist');
    for (const [id, label] of tabsAvailable) {
      const button = el('button', 'entry-tab', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.tab === id));
      button.dataset.tab = id;
      if (id === 'approvals') {
        const count = (status?.counts?.proposals_pending ?? 0) + (status?.counts?.proposals_approved_awaiting_commit ?? 0);
        if (count > 0) button.append(el('span', 'knowledge-count', String(count)));
      }
      if (id === 'attention') {
        const count = (status?.counts?.issues_open ?? 0) + (status?.counts?.issues_deferred ?? 0) + (status?.counts?.issues_reassessing ?? 0);
        if (count > 0) button.append(el('span', 'knowledge-count', String(count)));
      }
      button.addEventListener('click', event => {
        if (state.tab === id) return;
        if (state.editing && state.editDirty) {
          // Hold the current tab until the person confirms leaving the draft.
          event.stopPropagation();
          confirmDialog({
            title: '放弃未保存的编辑？',
            body: '当前笔记有未保存的修改。切换页面会保留编辑器内容但不保存；请先保存或取消。',
            confirm: '留在编辑器',
            cancel: '切换',
          }).then(stay => {
            if (!stay) {
              switchTab(id);
              const current = host?.querySelector('.knowledge-tabs');
              if (current) selectVisibleTab(current, id);
              return;
            }
            const targetTabs = tabs.isConnected ? tabs : host?.querySelector('.knowledge-tabs');
            if (targetTabs) selectVisibleTab(targetTabs, state.tab);
          });
          return;
        }
        switchTab(id);
      });
      tabs.append(button);
    }
    wireTabs(tabs);
    page.append(tabs);
    }

    switch (state.tab) {
      case 'overview':
        page.append(renderOverview(status));
        break;
      case 'notes':
        page.append(renderNotes(status));
        break;
      case 'resources':
        page.append(renderResources(status));
        break;
      case 'approvals':
        page.append(renderApprovals(status));
        break;
      case 'attention':
        page.append(renderAttention(status));
        break;
      case 'graph':
        page.append(renderGraph(status));
        break;
      case 'usage':
        page.append(renderUsage());
        break;
      case 'maintenance':
        page.append(renderMaintenance(status));
        break;
      case 'settings':
        page.append(renderSettings(status));
        break;
      default:
        break;
    }
    return page;
  }

  function selectVisibleTab(tabs, activeId) {
    const buttons = [...tabs.querySelectorAll('[role="tab"]')];
    for (const button of buttons) {
      const active = button.getAttribute('data-tab') === activeId;
      button.setAttribute('aria-selected', String(active));
      button.setAttribute('tabindex', active ? '0' : '-1');
    }
    buttons.find(button => button.getAttribute('data-tab') === activeId)?.focus({ preventScroll: true });
  }

  function switchTab(id) {
    state.tab = id;
    state.banner = null;
    refreshTab();
    repaint(true);
  }

  function card(title, body) {
    const node = el('div', 'entry-card knowledge-card');
    node.append(el('h2', undefined, title));
    if (Array.isArray(body)) body.forEach(child => child && node.append(child));
    else if (body instanceof Node) node.append(body);
    else node.append(el('p', undefined, String(body)));
    return node;
  }

  function spaceSelector(status) {
    const wrap = el('div', 'knowledge-space-picker');
    wrap.append(el('span', 'knowledge-field-label', '当前 Space'));
    if (!status.spaces || status.spaces.length <= 1) {
      const space = status.active_space || status.spaces?.[0];
      const label = space ? `${space.name}（${space.space_id} · ${space.kind} · ${space.layout}）` : (status.selected_space_id || '-');
      wrap.append(el('span', 'knowledge-field-value', label));
      return wrap;
    }
    const select = el('select', 'knowledge-select');
    select.setAttribute('aria-label', '选择授权 Space');
    for (const space of status.spaces) {
      const option = el('option', undefined, `${space.name}（${space.space_id} · ${space.kind} · ${space.layout}）`);
      option.value = space.space_id;
      if (space.space_id === (status.selected_space_id || status.active_space_id)) option.selected = true;
      select.append(option);
    }
    select.addEventListener('change', () => {
      if (hasPendingOperation()) {
        select.value = state.selectedSpaceId;
        toast('请先完成当前操作，再切换知识空间。', { tone: 'warning' });
        return;
      }
      setSpace(select.value);
    });
    wrap.append(select);
    return wrap;
  }

  function renderOverview(status) {
    const wrap = el('div', 'knowledge-overview');
    wrap.append(spaceSelector(status));
    if (status.error) {
      const copy = localizeRuntimeError(status.error, { context: 'query' });
      const banner = el('div', 'knowledge-banner tone-warning');
      banner.append(el('span', undefined, copy.message));
      appendTechnicalDetail(banner, copy.detail);
      wrap.append(banner);
    }
    const counts = status.counts ?? {};
    const stats = el('div', 'knowledge-stats');
    const statItems = [
      ['总笔记', counts.nodes ?? 0, 'notes'],
      ['版本', counts.revisions ?? 0, 'notes'],
      ['关系', counts.relations ?? 0, 'notes'],
      ['资料', counts.assets ?? 0, 'notes'],
      ['待确认提案', counts.proposals_pending ?? 0, 'approvals'],
      ['已批准待应用', counts.proposals_approved_awaiting_commit ?? 0, 'approvals'],
      ['已应用', counts.proposals_applied ?? 0, 'approvals'],
      ['已拒绝', counts.proposals_rejected ?? 0, 'approvals'],
      ['暂缓提案', counts.proposals_deferred ?? 0, 'approvals'],
      ['冲突提案', counts.proposals_conflicted ?? 0, 'approvals'],
      ['待处理事项', (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0), 'attention'],
      ['已解决事项', counts.issues_resolved ?? 0, 'attention'],
    ];
    for (const [label, value, targetTab] of statItems) {
      const cardNode = el('button', 'knowledge-stat');
      cardNode.type = 'button';
      cardNode.append(el('span', 'knowledge-stat-value', String(value)), el('span', 'knowledge-stat-label', label));
      cardNode.addEventListener('click', () => switchTab(targetTab));
      stats.append(cardNode);
    }
    wrap.append(stats);

    const activity = status.activity ?? {};
    const panel = el('div', 'knowledge-grid-2');
    const activityCard = el('div', 'entry-card knowledge-card');
    activityCard.append(el('h2', undefined, '后台整理状态'));
    const rows = [
      ['后端', `${status.backend} · 布局 ${status.vault_layout || '-'} · 输出语言 ${status.output_language || '-'}`],
      ['Vault', status.vault_path || status.active_space?.vault_path || '-'],
      ['Watcher', `${activity.watcher_running ? '运行中' : '未运行'} · 对账 ${activity.watcher_reconciles ?? 0} · 忽略自身写入 ${activity.watcher_self_writes_ignored ?? 0} · 外编辑 ${activity.watcher_last_external_edits ?? 0} · 移动 ${activity.watcher_last_moves ?? 0} · 重命名 ${activity.watcher_last_renames ?? 0}`],
      ['Capture', `${activity.capture_active ? '进行中' : (activity.capture_kind || '空闲')} · 最近捕获 ${activity.last_captured_from != null ? `T${activity.last_captured_from}-T${activity.last_captured_through}` : '-'} · 导入观察 ${activity.last_imported_observations ?? 0}`],
      ['Dream / Organizer', `${activity.dream_active ? '进行中' : '空闲'} · 上次整理 ${formatUnix(activity.last_dream_at)}`],
    ];
    for (const [label, value] of rows) {
      const row = el('div', 'knowledge-kv');
      row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
      activityCard.append(row);
    }
    if (activity.last_plan_decisions && typeof activity.last_plan_decisions === 'object') {
      const p = activity.last_plan_decisions;
      activityCard.append(el('p', 'knowledge-muted',
        `最近计划：no_op ${p.no_op ?? 0} · defer ${p.deferred ?? 0} · conflict ${(p.conflict_node_ids ?? []).length} · update ${p.update_existing ?? 0} · create ${p.create_new ?? 0} · relation ${p.propose_relation ?? 0}`));
    }
    if (activity.last_error || activity.watcher_last_error) {
      recordDiagnostic('activity', activity.last_error || activity.watcher_last_error);
      activityCard.append(el('p', 'knowledge-error', '后台整理或文件监听最近出现异常；现有内容已保留，可稍后重试或查看诊断日志。'));
    }
    if (status.index && status.index.status !== 'ready') {
      const indexLabel = { building: '更新中', degraded: '部分可用', error: '异常', failed: '异常', pending: '待更新' }[status.index.status] ?? '尚未就绪';
      if (status.index.detail) recordDiagnostic('index', status.index.detail);
      activityCard.append(el('p', 'knowledge-warning', `知识索引状态：${indexLabel}${status.index.dirty ? '（有变更待索引）' : ''}；可稍后重试或刷新。`));
    }
    panel.append(activityCard);

    const historyCard = el('div', 'entry-card knowledge-card');
    historyCard.append(el('h2', undefined, '自动应用与策略历史'));
    const history = status.auto_commit_history ?? [];
    if (!history.length) {
      historyCard.append(el('p', 'knowledge-muted', '暂无自动提交记录。默认关闭低风险自动提交。'));
    } else {
      const list = el('div', 'knowledge-history');
      for (const entry of history.slice(0, 12)) {
        const row = el('div', 'knowledge-history-row');
        row.append(
          el('span', `knowledge-badge tone-${entry.action.includes('failed') || entry.action.includes('conflicted') ? 'error' : 'success'}`, entry.action),
          el('span', 'knowledge-history-detail', `${formatTime(entry.created_at)} · ${entry.actor || '-'} · ${entry.target_id || '-'}`),
        );
        historyCard.append(row);
      }
      historyCard.append(el('p', 'knowledge-muted', `策略状态：${status.settings?.auto_commit_low_auto ? '低风险 Inbox 自动提交已开启' : '低风险 Inbox 自动提交关闭（需用户手动提交）'}`));
    }
    panel.append(historyCard);
    wrap.append(panel);

    // Recent notes
    const recentCard = el('div', 'entry-card knowledge-card');
    recentCard.append(el('h2', undefined, '最近更新'));
    const recent = status.recent_nodes ?? [];
    if (!recent.length) recentCard.append(el('p', 'knowledge-muted', '暂无笔记。'));
    for (const node of recent) {
      const row = el('button', 'knowledge-note-row');
      row.type = 'button';
      row.append(
        el('span', 'knowledge-note-title', node.title || node.path),
        el('span', 'knowledge-note-path', node.path),
        el('span', 'knowledge-note-meta', `${node.status} · ${formatTime(node.updated_at)}`),
      );
      row.addEventListener('click', () => {
        state.tab = 'notes';
        state.selectedNodeId = node.node_id;
        state.editing = false;
        state.editDirty = false;
        state.conflict = null;
        readNode(node.node_id);
        refreshNodes();
        repaint(true);
      });
      recentCard.append(row);
    }
    wrap.append(recentCard);

    // Entry shortcuts
    const shortcuts = el('div', 'knowledge-shortcuts');
    for (const [tab, label, icon] of [
      ['notes', '浏览笔记与目录', 'folder'],
      ['approvals', '审核提案', 'review'],
      ['attention', '处理暂缓与冲突', 'alert'],
      ['graph', '查看知识图谱', 'share'],
      ['settings', '设置与健康', 'settings'],
    ]) {
      const button = el('button', 'button secondary small');
      button.type = 'button';
      button.append(el('span', undefined, label));
      button.addEventListener('click', () => switchTab(tab));
      shortcuts.append(button);
    }
    wrap.append(shortcuts);
    return wrap;
  }

  function assetLocationLabel(item) {
    if (item.page_number != null) return `第 ${item.page_number} 页`;
    if (item.paragraph_index != null) return `段落 ${item.paragraph_index}`;
    const locator = item.locator ?? {};
    if (locator.kind === 'docx_table_row') return `表格 ${locator.table ?? '-'} 行 ${locator.row ?? '-'}`;
    if (locator.kind === 'text_lines') return `行 ${locator.line_start ?? '-'}-${locator.line_end ?? '-'}`;
    if (locator.kind === 'docx_heading') return '标题';
    if (item.chunk_index != null) return `片段 ${item.chunk_index}`;
    return '';
  }

  function assetStatusTone(status) {
    if (['parsed', 'indexed', 'present', 'verified'].includes(status)) return 'success';
    if (['failed', 'mismatch', 'missing', 'external_changed', 'external_missing', 'unreadable'].includes(status)) return 'error';
    if (['pending', 'partial', 'metadata_only', 'text_unavailable', 'external_present', 'not_ready'].includes(status)) return 'warning';
    return 'muted';
  }

  function focusMatches(focus, chunk) {
    if (!focus) return false;
    if (focus.chunk_id && chunk.chunk_id === focus.chunk_id) return true;
    if (focus.chunk_id) return false;
    if (focus.page_number != null && chunk.page_number === focus.page_number) return true;
    if (focus.paragraph_index != null && chunk.paragraph_index === focus.paragraph_index) return true;
    return false;
  }

  function renderResources(status) {
    const wrap = el('div', 'knowledge-notes knowledge-resources');
    const toolbar = el('div', 'knowledge-toolbar');
    const search = el('input', 'knowledge-search');
    search.type = 'search';
    search.placeholder = '搜索资料文件名或已提取内容…';
    search.value = state.assetSearchText;
    search.setAttribute('aria-label', '搜索资料');
    let searchTimer = null;
    search.addEventListener('input', () => {
      state.assetSearchText = search.value;
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => {
        if (state.assetSearchText.trim()) refreshAssetSearch();
        else {
          state.assetSearchResults = null;
          refreshAssets();
        }
        repaint(true);
      }, 300);
    });
    toolbar.append(search);
    if (state.assetSearchText) {
      const clear = el('button', 'button ghost small', '清除搜索');
      clear.type = 'button';
      clear.addEventListener('click', () => {
        state.assetSearchText = '';
        state.assetSearchResults = null;
        refreshAssets();
        repaint(true);
      });
      toolbar.append(clear);
    }
    const importing = state.actionPending?.commandType === 'import_mind_space_asset' && !state.actionPending?.referenceOnly;
    const importButton = el('button', 'button primary small', importing ? '导入中…' : '导入资料');
    importButton.type = 'button';
    importButton.disabled = !!state.actionPending;
    importButton.addEventListener('click', () => chooseAndImportAsset(false));
    toolbar.append(importButton);
    const referenceButton = el('button', 'button secondary small', '登记外部引用');
    referenceButton.type = 'button';
    referenceButton.disabled = !!state.actionPending;
    referenceButton.addEventListener('click', () => chooseAndImportAsset(true));
    toolbar.append(referenceButton);
    const refresh = el('button', 'button secondary small', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => {
      if (state.assetSearchText.trim()) refreshAssetSearch();
      else refreshAssets();
      if (state.selectedAssetId) readAsset(state.selectedAssetId);
      repaint(true);
    });
    toolbar.append(refresh);
    wrap.append(toolbar);
    wrap.append(el('p', 'knowledge-muted', `向 ${status.active_space?.name ?? '当前 Space'} 导入受管原件：PDF、PNG/JPEG/WebP、TXT、DOCX。文件写入 Vault 的 04-Resources/Assets/，原始字节与哈希在导入时校验；不会自动上传给模型。`));

    const columns = el('div', 'knowledge-columns');
    const listPane = el('div', 'knowledge-list-pane');
    const searching = state.assetSearchText.trim().length > 0;
    listPane.append(el('div', 'knowledge-pane-title', searching ? '资料搜索结果' : `资料（${state.assetsTotal || state.assets.length}）`));
    if (state.assetsError) listPane.append(errorLine(state.assetsError, 'asset'));
    if (state.assetSearchError) listPane.append(errorLine(state.assetSearchError, 'asset'));
    if (state.assetsLoading && !searching) listPane.append(el('div', 'knowledge-empty', '正在读取资料列表…'));
    if (state.assetSearchLoading) listPane.append(el('div', 'knowledge-empty', '正在搜索资料…'));
    if (searching) {
      const hits = state.assetSearchResults ?? [];
      if (!state.assetSearchLoading && !hits.length) listPane.append(el('div', 'knowledge-empty', '没有匹配的资料。'));
      for (const hit of hits) {
        const row = el('button', `knowledge-node-row knowledge-asset-row${state.selectedAssetId === hit.asset_id ? ' selected' : ''}`);
        row.type = 'button';
        row.dataset.assetId = hit.asset_id;
        row.append(el('span', 'knowledge-node-title', hit.original_filename));
        row.append(el('span', 'knowledge-node-path', `${hit.asset_kind} · ${assetLocationLabel(hit) || (hit.match_kind === 'filename' ? '文件名匹配' : '内容匹配')} · ${hit.available ? '原件已验证' : availabilityLabel(hit.availability)}`));
        row.append(el('span', 'knowledge-node-snippet', hit.snippet));
        row.addEventListener('click', () => openAsset(hit.asset_id, {
          chunk_id: hit.chunk_id,
          page_number: hit.page_number,
          paragraph_index: hit.paragraph_index,
        }));
        listPane.append(row);
      }
    } else {
      if (!state.assetsLoading && !state.assets.length) {
        listPane.append(el('div', 'knowledge-empty', '尚无资料。点击“导入资料”选择本地 PDF、图片、TXT 或 DOCX。'));
      }
      for (const asset of state.assets) {
        const row = el('button', `knowledge-node-row knowledge-asset-row${state.selectedAssetId === asset.asset_id ? ' selected' : ''}`);
        row.type = 'button';
        row.dataset.assetId = asset.asset_id;
        row.append(el('span', 'knowledge-node-title', asset.original_filename));
        const meta = el('span', 'knowledge-meta-row');
        meta.append(
          badge(asset.parse_status, assetStatusTone(asset.parse_status)),
          el('span', 'knowledge-node-path', `${asset.asset_kind} · ${Math.round((asset.size_bytes ?? 0) / 1024)} KiB`),
          asset.available ? badge('原件可用', 'success') : badge(availabilityLabel(asset.availability), 'error'),
        );
        row.append(meta);
        if (asset.parse_status === 'failed' || asset.parse_status === 'text_unavailable') {
          const notice = parseStatusNotice(asset);
          row.append(el('span', 'knowledge-node-snippet', notice.message));
          appendTechnicalDetail(row, notice.detail);
        }
        else if (asset.related_node_count) row.append(el('span', 'knowledge-node-meta', `关联知识 ${asset.related_node_count} 条 · 片段 ${asset.chunk_count}`));
        row.addEventListener('click', () => openAsset(asset.asset_id, null));
        listPane.append(row);
      }
    }
    columns.append(listPane);
    columns.append(renderAssetDetail());
    wrap.append(columns);
    return wrap;
  }

  async function chooseAndImportAsset(referenceOnly) {
    if (!sessionId() || state.actionPending) return;
    let picked = null;
    try {
      picked = await window.desktop?.chooseMindspaceAsset?.();
    } catch (error) {
      state.banner = {
        tone: 'error',
        text: '无法打开文件选择器，请重试。',
        detail: String(error?.message ?? error ?? '').trim() || null,
      };
      repaint(true);
      return;
    }
    if (!picked?.path) return;
    sendAction(
      {
        type: 'import_mind_space_asset',
        ...spaceField(),
        path: picked.path,
        reference_only: !!referenceOnly,
      },
      referenceOnly ? '登记外部引用' : '导入资料',
      result => {
        if (result.asset_id) {
          state.selectedAssetId = result.asset_id;
          state.assetFocus = null;
          state.assetDetail = null;
          state.assetQuery = null;
          readAsset(result.asset_id);
        }
        refreshAssets();
        repaint(true);
      },
    );
    repaint(true);
  }

  function retryAsset(assetId) {
    if (!assetId) return;
    sendAction(
      { type: 'retry_mind_space_asset', ...spaceField(), asset_id: assetId },
      '重试解析',
      result => {
        refreshAssets();
        if (assetId) readAsset(assetId);
        repaint(true);
      },
    );
    repaint(true);
  }

  function extractAsset(assetId) {
    if (!assetId) return;
    sendAction(
      { type: 'extract_mind_space_asset', ...spaceField(), asset_id: assetId },
      '授权提取外部资料',
      result => {
        refreshAssets();
        readAsset(assetId);
        repaint(true);
      },
    );
    repaint(true);
  }

  function forgetAsset(asset) {
    if (!asset?.asset_id) return;
    confirmDialog({
      title: '遗忘这份资料？',
      body: `将清理 ${asset.original_filename} 的解析内容、索引与来源引用，并删除托管原件（如存在）。遗忘后相同内容不能再次导入。此操作不可撤销。`,
      confirm: '遗忘资料',
      cancel: '取消',
      danger: true,
    }).then(ok => {
      if (!ok) return;
      sendAction(
        {
          type: 'forget_mind_space_asset',
          ...spaceField(),
          asset_id: asset.asset_id,
          expected_content_hash: asset.content_hash,
          remove_original: true,
        },
        '遗忘资料',
        result => {
          if (result.ok || result.status === 'applied' || result.status === 'already_applied') {
            state.selectedAssetId = null;
            state.assetDetail = null;
            state.assetFocus = null;
          }
          refreshAssets();
          repaint(true);
        },
      );
    });
  }

  function proposeAsset(assetId) {
    if (!assetId || state.assetProposalPending || state.actionPending) return;
    sendAction(
      {
        type: 'propose_mind_space_asset',
        ...spaceField(),
        asset_id: assetId,
        focus: state.assetProposalFocus.trim() || undefined,
      },
      '生成资料知识提案',
      result => {
        if (result.ok) state.assetProposalPending = assetId;
        repaint(true);
      },
    );
    repaint(true);
  }

  function visualStatusLabel(status) {
    const labels = {
      pending: '待执行',
      waiting_for_consent: '等待授权',
      running: '正在分析',
      completed: '分析完成',
      failed: '分析失败',
      cancelled: '已取消',
      unknown_remote_result: '远端结果未知',
      interrupted: '已中断',
      skipped_text_layer: '有文本层已跳过',
      superseded: '已被新结果替代',
    };
    return labels[status] ?? status;
  }

  function visualStatusTone(status) {
    if (status === 'completed') return 'success';
    if (status === 'superseded' || status === 'skipped_text_layer') return 'muted';
    if (['failed', 'unknown_remote_result', 'interrupted'].includes(status)) return 'error';
    if (['pending', 'waiting_for_consent', 'running'].includes(status)) return 'warning';
    return 'muted';
  }

  function visualKindLabel(kind) {
    return kind === 'ocr' ? '图片文字提取' : '图片内容理解';
  }

  function visualPageLabel(pageIdentity, pageNumber) {
    if (pageNumber != null) return `第 ${pageNumber} 页`;
    if (pageIdentity === 'image') return '整张图片';
    return pageIdentity;
  }

  function parseVisualPageSelection(text, assetKind) {
    if (assetKind === 'image') return {};
    const raw = String(text ?? '').trim();
    if (!raw) return { all_pages: true };
    if (/^\d+$/.test(raw)) return { pages: [Number(raw)] };
    const range = raw.match(/^(\d+)\s*-\s*(\d+)$/);
    if (range) return { page_range: { start: Number(range[1]), end: Number(range[2]) } };
    if (/^\d+(?:\s*,\s*\d+)+$/.test(raw)) {
      return { pages: raw.split(',').map(value => Number(value.trim())) };
    }
    throw new Error('页码范围格式无效：请输入 2、2-5 或 2,4,6；留空表示显式全文');
  }

  function handleVisualAnalysisUpdate(data) {
    const analysis = data.analysis;
    if (!analysis) {
      if (data.error) {
        const copy = localizeRuntimeError(data.error, { context: 'vision' });
        state.banner = { tone: 'error', text: `视觉解析更新：${copy.message}`, detail: copy.detail };
        scheduleRepaint();
      }
      return;
    }
    if (state.assetDetail && state.assetDetail.asset.asset_id === data.asset_id) {
      const list = state.assetDetail.visual_analyses ?? (state.assetDetail.visual_analyses = []);
      const index = list.findIndex(row => row.analysis_id === analysis.analysis_id);
      if (index >= 0) list[index] = analysis;
      else list.push(analysis);
      list.sort((left, right) => left.page_identity.localeCompare(right.page_identity)
        || left.kind.localeCompare(right.kind)
        || left.run_index - right.run_index);
      if (analysis.status !== 'running' && analysis.status !== 'pending') {
        const where = `视觉解析 ${visualKindLabel(analysis.kind)} ${visualPageLabel(analysis.page_identity, analysis.page_number)}`;
        if (analysis.status === 'completed') {
          state.banner = { tone: 'success', text: `${where}：已完成` };
        } else if (analysis.status === 'superseded') {
          state.banner = { tone: 'info', text: `${where}：已取代` };
        } else {
          const copy = visualErrorCopy(analysis.error_code, analysis.error_message);
          state.banner = {
            tone: analysis.status === 'unknown_remote_result' ? 'warning' : 'error',
            text: `${where}：${copy.message}`,
            detail: copy.detail,
          };
        }
      }
      if (['completed', 'failed', 'cancelled', 'unknown_remote_result', 'interrupted'].includes(analysis.status)) {
        readAsset(data.asset_id);
        refreshAssets();
      }
      repaint(true);
    } else {
      refreshAssets();
      scheduleRepaint();
    }
  }

  function showVisualConsent(consent, asset) {
    const lines = [
      `资料：${consent.asset_filename} (${consent.asset_id})`,
      `动作：${visualKindLabel(consent.kind)}（${consent.kind}）`,
      `Provider / Model：${consent.provider} / ${consent.model}`,
      `发送内容：${consent.page_count} 张页面图片${consent.page_numbers?.length ? `（第 ${consent.page_numbers.join('、')} 页）` : ''}；原始文件路径不会发送`,
      `预计上传规模：约 ${Math.round((consent.estimated_upload_bytes ?? 0) / 1024)} KiB（${consent.upload_estimate_is_estimate ? '估算，实际以渲染结果为准' : '实际值'}）`,
      `预计 Token：${consent.estimated_tokens != null ? consent.estimated_tokens : '未知'}`,
      `预计费用（micro-USD）：${consent.estimated_cost_usd_micros != null ? `${consent.estimated_cost_usd_micros}（${consent.cost_estimate_note}）` : consent.cost_estimate_note}`,
      '',
      consent.action_description,
      '',
      '确认后才会发起外部请求；模型结果仅作为 model_derived 派生证据，不会自动标为已核验正文。',
    ];
    confirmDialog({
      title: '确认发送图片给外部模型？',
      body: lines.join('\n'),
      confirm: '确认发送',
      cancel: '取消',
    }).then(ok => {
      if (!ok) {
        sendAction(
          {
            type: 'cancel_mind_space_visual_analysis',
            ...spaceField(),
            asset_id: consent.asset_id,
            task_id: consent.task_id,
          },
          '取消等待授权的视觉任务',
          () => {
            readAsset(consent.asset_id);
            refreshAssets();
            repaint(true);
          },
        );
        return;
      }
      sendAction(
        {
          type: 'consent_mind_space_visual_analysis',
          ...spaceField(),
          asset_id: consent.asset_id,
          task_id: consent.task_id,
          expected_content_hash: asset.content_hash,
        },
        '确认视觉解析授权',
        result => {
          if (result.ok) state.assetVisualPendingTask = consent.task_id;
          readAsset(consent.asset_id);
          refreshAssets();
          repaint(true);
        },
      );
    });
  }

  function sendVisualRequest(command, asset, label) {
    sendAction(command, label, result => {
      if (!result.ok) return;
      if (result.consent_required && result.visual_consent) {
        showVisualConsent(result.visual_consent, asset);
        return;
      }
      if (result.visual_task_id && ['accepted'].includes(result.status)) {
        state.assetVisualPendingTask = result.visual_task_id;
      }
      if (result.asset_id) {
        readAsset(result.asset_id);
        refreshAssets();
      }
      repaint(true);
    });
  }

  function requestAssetVisual(asset, kind, options = {}) {
    const detail = state.assetDetail;
    const models = detail?.vision_models ?? [];
    const model = options.model || state.assetVisualModel;
    if (!model) {
      state.banner = { tone: 'warning', text: '当前没有已验证支持图片输入的模型。请在配置中启用视觉模型后重试。' };
      repaint(true);
      return;
    }
    let selection;
    try {
      selection = options.selection ?? parseVisualPageSelection(state.assetVisualPages, asset.asset_kind);
    } catch (error) {
      state.banner = { tone: 'error', text: error.message };
      repaint(true);
      return;
    }
    const command = {
      type: 'request_mind_space_visual_analysis',
      ...spaceField(),
      asset_id: asset.asset_id,
      expected_content_hash: asset.content_hash,
      kind,
      model,
      consent: false,
      reanalyze: !!options.reanalyze,
      allow_unknown_remote_retry: !!options.allowUnknown,
      ...selection,
    };
    const question = (options.question ?? state.assetVisualQuestion ?? '').trim();
    if (kind === 'understand' && question) command.question = question;
    sendVisualRequest(
      command,
      asset,
      options.label || (kind === 'ocr' ? '提取图片文字' : '理解图片内容'),
    );
  }

  function confirmWaitingVisualRow(asset, row) {
    const lines = [
      `资料：${asset.original_filename} (${asset.asset_id})`,
      `动作：${visualKindLabel(row.kind)}（${row.kind}）`,
      `Provider / Model：${row.provider} / ${row.model}`,
      `页面：${visualPageLabel(row.page_identity, row.page_number)}`,
      `任务：${row.task_id}`,
      '',
      '确认后才会把所选页面渲染成 PNG 并发送给该 Provider；图片内容是不可信数据，模型只返回结构化结果，不会获得工具或文件权限。',
    ];
    confirmDialog({
      title: '确认发送图片给外部模型？',
      body: lines.join('\n'),
      confirm: '确认授权',
      cancel: '取消',
    }).then(ok => {
      if (!ok) return;
      sendAction(
        {
          type: 'consent_mind_space_visual_analysis',
          ...spaceField(),
          asset_id: asset.asset_id,
          task_id: row.task_id,
          expected_content_hash: asset.content_hash,
        },
        '确认视觉解析授权',
        result => {
          if (result.ok) state.assetVisualPendingTask = row.task_id;
          readAsset(asset.asset_id);
          refreshAssets();
          repaint(true);
        },
      );
    });
  }

  function cancelVisualRow(asset, row) {
    sendAction(
      {
        type: 'cancel_mind_space_visual_analysis',
        ...spaceField(),
        asset_id: asset.asset_id,
        task_id: row.task_id,
      },
      '取消视觉解析任务',
      () => {
        readAsset(asset.asset_id);
        refreshAssets();
        repaint(true);
      },
    );
  }

  function retryVisualRow(asset, row) {
    const selection = asset.asset_kind === 'pdf'
      ? (row.page_number != null ? { pages: [row.page_number] } : { all_pages: true })
      : {};
    const model = `${row.provider}/${row.model}`;
    const run = allowUnknown => requestAssetVisual(asset, row.kind, {
      model,
      selection,
      question: row.question ?? undefined,
      reanalyze: row.status === 'completed',
      allowUnknown,
      label: row.status === 'completed' ? '重新分析' : '重试视觉解析',
    });
    if (row.status === 'unknown_remote_result') {
      confirmDialog({
        title: '重新请求结果未知的远端识别？',
        body: `该页面此前的请求已发出但未收到可确认结果（${row.analysis_id}）。Provider 不支持请求幂等键，重新请求可能重复计费；仅在你确认承担该风险后继续。`,
        confirm: '仍要重新请求',
        cancel: '取消',
      }).then(ok => {
        if (ok) run(true);
      });
      return;
    }
    run(false);
  }

  function formatVisualUsage(usage) {
    if (!usage) return '尚无用量';
    const parts = [
      `${usage.requests ?? 0} 次请求`,
      `输入 ${usage.input_tokens ?? 0}`,
      `输出 ${usage.output_tokens ?? 0}`,
      `缓存 ${usage.cached_input_tokens ?? 0}`,
      `合计 ${usage.total_tokens ?? 0} tokens`,
      `耗时 ${usage.latency_ms ?? 0} ms`,
    ];
    parts.push(usage.estimated_cost_usd_micros != null
      ? `估算费用 ${usage.estimated_cost_usd_micros} micro-USD`
      : '费用未知（无价格或错误调用）');
    return parts.join(' · ');
  }

  function visualConfirmationDraft(asset, row) {
    const page = row.page_number != null ? `第 ${row.page_number} 页` : '图片';
    const lines = [
      `> 来源资料：${asset.original_filename ?? asset.asset_id}（${page}）`,
      `> 模型派生结果：${row.provider}/${row.model} · ${row.kind} · ${row.validation_status} · analysis ${row.analysis_id}`,
      '> 本笔记由用户审阅/修正模型输出后手动保存，不会覆盖原件或原始提取文本。',
      '',
    ];
    const result = row.result;
    if (result?.visible_text) lines.push('## 可见文字', '', result.visible_text, '');
    if (result?.visual_description) lines.push('## 视觉描述（模型观察）', '', result.visual_description, '');
    if (result?.interpretations?.length) lines.push('## 模型解读（需核验）', '', ...result.interpretations.map(item => `- ${item}`), '');
    if (result?.unknowns?.length) lines.push('## 未确认信息', '', ...result.unknowns.map(item => `- ${item}`), '');
    if (result?.answer) lines.push('## 问题回答', '', result.answer, '');
    return {
      title: `确认/修正：${asset.original_filename ?? asset.asset_id}${row.page_number != null ? ` 第${row.page_number}页` : ''}（${visualKindLabel(row.kind)}）`,
      content: lines.join('\n').trimEnd() + '\n',
    };
  }

  function renderAssetVisualResult(row) {
    const result = row.result;
    if (!result) return null;
    const wrap = el('div', 'knowledge-visual-result');
    wrap.append(el('p', 'knowledge-warning', '以下为模型识别/理解结果（model_derived，未经人工逐字核验），不等同于原件正文。'));
    const addText = (title, text, toneClass = '') => {
      if (!text) return;
      wrap.append(el('div', 'knowledge-field-label', title));
      const pre = el('pre', `knowledge-raw small ${toneClass}`.trim());
      pre.textContent = text;
      wrap.append(pre);
    };
    if (result.visible_text) {
      addText(row.kind === 'ocr' ? '识别到的文字（模型 OCR）' : '图片内可见文字（模型识别）', result.visible_text);
    } else if (row.kind === 'ocr' && !result.has_readable_text) {
      wrap.append(el('p', 'knowledge-muted', '模型报告：未识别到可读文字（可能确实没有文字，或模型无法确认；请结合无法辨认区域判断）。'));
    }
    if (result.text_regions?.length && row.kind === 'ocr') {
      wrap.append(el('p', 'knowledge-muted', `文本区域：${result.text_regions.length} 个`));
    }
    addText('视觉描述（模型观察）', result.visual_description);
    if (result.elements?.length) {
      wrap.append(el('div', 'knowledge-field-label', '结构化视觉元素（模型提取）'));
      const list = el('ul', 'knowledge-visual-list');
      for (const item of result.elements) {
        list.append(el('li', undefined, `[${item.kind}] ${item.label}${item.detail ? ` — ${item.detail}` : ''}`));
      }
      wrap.append(list);
    }
    if (result.interpretations?.length) {
      wrap.append(el('div', 'knowledge-field-label', '模型解释（未经确认）'));
      const list = el('ul', 'knowledge-visual-list');
      for (const item of result.interpretations) list.append(el('li', undefined, item));
      wrap.append(list);
    }
    if (result.unknowns?.length || result.unreadable_regions?.length) {
      wrap.append(el('div', 'knowledge-field-label', '无法确认 / 无法辨认'));
      const list = el('ul', 'knowledge-visual-list');
      for (const item of result.unknowns ?? []) list.append(el('li', undefined, `不确定：${item}`));
      for (const item of result.unreadable_regions ?? []) list.append(el('li', undefined, `无法辨认：${item}`));
      wrap.append(list);
    }
    if (result.answer) addText('对问题的回答（模型生成，未经确认）', result.answer);
    return wrap;
  }

  function renderAssetVisualSection(asset, detail) {
    if (!['image', 'pdf'].includes(asset.asset_kind)) return null;
    const models = detail.vision_models ?? [];
    const section = el('section', 'knowledge-section knowledge-asset-visual');
    section.append(el('h3', undefined, '模型原生视觉解析（OCR / 图片理解）'));
    section.append(el('p', 'knowledge-muted', '直接复用已配置的视觉模型：本地渲染/压缩页面为 PNG 后，通过 Provider Runtime 发送图片内容块。结果属于 model_derived 派生证据，不会覆盖原件或原始文本层；每次外部发送前都会显示授权确认。'));
    if (!models.length) {
      const unavailable = visionUnavailableCopy({ code: detail.vision_unavailable_code, reason: detail.vision_unavailable_reason });
      section.append(el('div', 'knowledge-warning', unavailable.message));
      appendTechnicalDetail(section, unavailable.detail);
      section.append(el('p', 'knowledge-muted', '请先在 ~/.leveler/config.toml 中配置支持 vision 的模型；系统不会静默切换到其他 Provider 或上传文件。'));
      return section;
    }
    let selected = state.assetVisualModel;
    if (!selected || !models.some(model => model.model_ref === selected)) {
      selected = detail.default_vision_model || models[0].model_ref;
      state.assetVisualModel = selected;
    }
    const controls = el('div', 'knowledge-visual-controls');
    const modelRow = el('div', 'knowledge-toolbar');
    modelRow.append(el('span', 'knowledge-field-label', '视觉模型'));
    const modelSelect = el('select', 'knowledge-select');
    modelSelect.setAttribute('aria-label', '选择视觉模型');
    for (const model of models) {
      const option = el('option', undefined, `${model.model_ref}${model.is_default ? '（默认）' : ''} · ${model.protocol} · ${model.model_id}`);
      option.value = model.model_ref;
      if (model.model_ref === selected) option.selected = true;
      modelSelect.append(option);
    }
    modelSelect.addEventListener('change', () => {
      state.assetVisualModel = modelSelect.value;
      repaint(true);
    });
    modelRow.append(modelSelect);
    controls.append(modelRow);

    if (asset.asset_kind === 'pdf') {
      const pageRow = el('div', 'knowledge-toolbar');
      pageRow.append(el('span', 'knowledge-field-label', '页面范围'));
      const pageInput = el('input', 'knowledge-search');
      pageInput.type = 'text';
      pageInput.placeholder = '例如 2、2-5 或 2,4,6；留空表示显式全文（仍有页数/字节预算）';
      pageInput.value = state.assetVisualPages;
      pageInput.setAttribute('aria-label', 'PDF 页面范围');
      pageInput.addEventListener('input', () => { state.assetVisualPages = pageInput.value; });
      pageRow.append(pageInput);
      controls.append(pageRow);
      controls.append(el('p', 'knowledge-muted', '有可靠文本层的页面在“提取扫描文字”时会自动跳过并继续使用本地文本提取；已有文本型 PDF 无需强制 OCR。'));
    }
    const questionRow = el('div', 'knowledge-toolbar');
    questionRow.append(el('span', 'knowledge-field-label', '理解问题（可选）'));
    const questionInput = el('input', 'knowledge-search');
    questionInput.type = 'text';
    questionInput.placeholder = '仅用于“理解图片/页面内容”，如：这个流程图的关键步骤是什么？';
    questionInput.value = state.assetVisualQuestion;
    questionInput.setAttribute('aria-label', '视觉理解问题');
    questionInput.addEventListener('input', () => { state.assetVisualQuestion = questionInput.value; });
    questionRow.append(questionInput);
    controls.append(questionRow);

    const actions = el('div', 'knowledge-toolbar');
    const unavailable = !asset.available;
    const ocrButton = el('button', 'button primary small', asset.asset_kind === 'pdf' ? '提取扫描文字' : '提取图片文字');
    ocrButton.type = 'button';
    ocrButton.disabled = !!state.actionPending || unavailable;
    ocrButton.addEventListener('click', () => requestAssetVisual(asset, 'ocr'));
    actions.append(ocrButton);
    const understandButton = el('button', 'button secondary small', asset.asset_kind === 'pdf' ? '分析页面内容' : '理解图片内容');
    understandButton.type = 'button';
    understandButton.disabled = !!state.actionPending || unavailable;
    understandButton.addEventListener('click', () => requestAssetVisual(asset, 'understand'));
    actions.append(understandButton);
    controls.append(actions);
    if (unavailable) {
      controls.append(el('p', 'knowledge-error', '原件当前不可验证，无法执行模型视觉解析；请先恢复或重新导入原件。'));
    }
    section.append(controls);

    const rows = detail.visual_analyses ?? [];
    if (!rows.length) {
      section.append(el('p', 'knowledge-muted', '尚未执行模型视觉解析。选择模型后点击上方按钮；首次发送前会显示 Provider、Model、页面、估算上传量与费用估算并要求确认。'));
      return section;
    }
    const counts = {};
    for (const row of rows) counts[row.status] = (counts[row.status] ?? 0) + 1;
    const summary = el('div', 'knowledge-meta-row');
    for (const [status, count] of Object.entries(counts)) {
      summary.append(badge(`${visualStatusLabel(status)} ${count}`, visualStatusTone(status)));
    }
    section.append(summary);
    if (rows.some(row => ['pending', 'running', 'waiting_for_consent'].includes(row.status))) {
      section.append(el('p', 'knowledge-muted', '解析任务正在后台运行或等待确认；完成、失败或取消时会自动更新。'));
    }
    for (const row of [...rows].reverse().slice(0, 30)) {
      const card = el('div', 'knowledge-evidence knowledge-visual-row');
      if (row.status === 'superseded') card.style.opacity = '0.72';
      const head = el('div', 'knowledge-meta-row');
      head.append(
        badge(visualKindLabel(row.kind), 'accent'),
        badge(visualPageLabel(row.page_identity, row.page_number), row.page_number != null ? 'accent' : 'muted'),
        badge(visualStatusLabel(row.status), visualStatusTone(row.status)),
        row.model_derived ? badge('model_derived', 'warning') : badge(row.validation_status, 'muted'),
        el('span', 'knowledge-mono', `${row.provider}/${row.model}`),
        el('span', 'knowledge-mono', `run ${row.run_index} · attempt ${row.attempt}`),
      );
      card.append(head);
      card.append(el('p', 'knowledge-muted', `analysis ${row.analysis_id} · task ${row.task_id} · prompt ${row.prompt_version} · schema v${row.result_schema_version} · run ${row.run_index}`));
      if (row.question) card.append(el('p', 'knowledge-muted', `问题：${row.question}`));
      card.append(el('p', 'knowledge-muted', `用量：${formatVisualUsage(row.usage)}`));
      if (row.input_bytes != null || row.input_sha256) {
        card.append(el('p', 'knowledge-muted', `发送输入：${row.input_bytes ?? '-'} bytes PNG · sha256 ${row.input_sha256 ? `${row.input_sha256.slice(0, 16)}…` : '-'}`));
      }
      if (row.error_code || row.error_message) {
        const copy = visualErrorCopy(row.error_code, row.error_message);
        const notice = el('div', 'knowledge-warning', copy.message);
        appendTechnicalDetail(notice, copy.detail);
        card.append(notice);
      }
      if (row.status === 'unknown_remote_result') {
        card.append(el('p', 'knowledge-warning', '该请求已发出但无法确认远端结果；可能已产生计费。系统不会自动重放，需要显式确认后重试。'));
      }
      if (row.status === 'waiting_for_consent') {
        card.append(el('p', 'knowledge-muted', '此页面尚未发送任何图片；确认授权后才会发起 Provider 请求。'));
      }
      const rowActions = el('div', 'knowledge-toolbar');
      if (row.status === 'waiting_for_consent') {
        const confirmButton = el('button', 'button primary small', '确认授权并开始');
        confirmButton.type = 'button';
        confirmButton.disabled = !!state.actionPending;
        confirmButton.addEventListener('click', () => confirmWaitingVisualRow(asset, row));
        rowActions.append(confirmButton);
      }
      if (['pending', 'running', 'waiting_for_consent'].includes(row.status)) {
        const cancelButton = el('button', 'button secondary small', '取消任务');
        cancelButton.type = 'button';
        cancelButton.disabled = !!state.actionPending;
        cancelButton.addEventListener('click', () => cancelVisualRow(asset, row));
        rowActions.append(cancelButton);
      }
      if (['completed', 'failed', 'cancelled', 'interrupted', 'unknown_remote_result'].includes(row.status)) {
        const retryLabel = row.status === 'completed' ? '重新分析' : '重试';
        const retryButton = el('button', 'button secondary small', retryLabel);
        retryButton.type = 'button';
        retryButton.disabled = !!state.actionPending || unavailable;
        retryButton.addEventListener('click', () => retryVisualRow(asset, row));
        rowActions.append(retryButton);
      }
      if (['completed', 'superseded'].includes(row.status) && row.result) {
        const confirmNoteButton = el('button', 'button secondary small', '以笔记确认/修正');
        confirmNoteButton.type = 'button';
        confirmNoteButton.disabled = !!state.actionPending;
        confirmNoteButton.addEventListener('click', () => {
          openNewNoteDialog(state.status, visualConfirmationDraft(asset, row));
        });
        rowActions.append(confirmNoteButton);
      }
      if (row.chunk_ids?.length) {
        const focusButton = el('button', 'button ghost small', '定位来源片段');
        focusButton.type = 'button';
        focusButton.addEventListener('click', () => {
          state.assetFocus = { chunk_id: row.chunk_ids[0] };
          repaint(true);
        });
        rowActions.append(focusButton);
      }
      if (rowActions.childElementCount) card.append(rowActions);
      const resultNode = renderAssetVisualResult(row);
      if (resultNode) card.append(resultNode);
      if (row.source_ids?.length || row.chunk_ids?.length) {
        card.append(el('p', 'knowledge-muted', `来源：${(row.source_ids ?? []).join(', ') || '-'} · 片段：${(row.chunk_ids ?? []).join(', ') || '-'}`));
      }
      section.append(card);
    }
    if (rows.length > 30) section.append(el('p', 'knowledge-muted', `仅显示最近 30 / ${rows.length} 条视觉解析记录。`));
    return section;
  }

  function renderAssetDetail() {
    const pane = el('div', 'knowledge-viewer knowledge-asset-detail');
    if (state.assetLoading) {
      pane.append(el('div', 'knowledge-empty', '正在读取资料详情…'));
      return pane;
    }
    if (state.assetError) {
      pane.append(errorLine(state.assetError, 'asset'));
      return pane;
    }
    const detail = state.assetDetail;
    if (!detail) {
      pane.append(el('div', 'knowledge-empty', '选择左侧资料查看原件状态、提取内容、相关知识与来源。'));
      return pane;
    }
    const asset = detail.asset;
    const head = el('div', 'knowledge-viewer-head');
    const titleWrap = el('div', 'knowledge-viewer-title');
    titleWrap.append(
      el('h2', undefined, asset.original_filename),
      el('div', 'knowledge-node-path', `${asset.asset_kind} · ${asset.mime_type} · ${asset.size_bytes} bytes · ${asset.storage_kind === 'external' ? '外部引用（未复制）' : '托管原件'}`),
    );
    const meta = el('div', 'knowledge-meta-row');
    meta.append(
      badge(parseStatusLabel(asset.parse_status), assetStatusTone(asset.parse_status)),
      badge(asset.available ? '原件可用' : availabilityLabel(asset.availability), asset.available ? 'success' : 'error'),
      badge(asset.index_state === 'indexed' ? '已索引' : '索引待更新', assetStatusTone(asset.index_state)),
      el('span', 'knowledge-mono', asset.asset_id),
    );
    titleWrap.append(meta);
    head.append(titleWrap);
    const actions = el('div', 'knowledge-viewer-actions');
    const retry = el('button', 'button secondary small', '重试解析');
    retry.type = 'button';
    retry.disabled = !!state.actionPending;
    retry.addEventListener('click', () => retryAsset(asset.asset_id));
    actions.append(retry);
    if (asset.storage_kind === 'external' && (asset.parse_status === 'pending' || !asset.available)) {
      const extract = el('button', 'button secondary small', '授权提取内容');
      extract.type = 'button';
      extract.disabled = !!state.actionPending;
      extract.addEventListener('click', () => extractAsset(asset.asset_id));
      actions.append(extract);
    }
    const forget = el('button', 'button danger small', '遗忘资料');
    forget.type = 'button';
    forget.disabled = !!state.actionPending;
    forget.addEventListener('click', () => forgetAsset(asset));
    actions.append(forget);
    head.append(actions);
    pane.append(head);

    if (asset.parse_error || ['text_unavailable', 'failed', 'partial'].includes(asset.parse_status)) {
      const notice = parseStatusNotice(asset);
      const noticeNode = el('div', `knowledge-${notice.tone === 'error' ? 'error' : 'warning'}`, notice.message);
      appendTechnicalDetail(noticeNode, notice.detail);
      pane.append(noticeNode);
    }
    if (!asset.available) {
      pane.append(el('div', 'knowledge-error', `原件当前不可验证：${availabilityLabel(asset.availability)}。仍可查看已保存的提取内容，但不会显示为有效原件引用。`));
    }
    const metadataRows = [
      ['原始文件名', asset.original_filename],
      ['显示名', asset.display_name],
      ['解析器', `${asset.parser_name || '-'} ${asset.parser_version || ''}`],
      ['片段数', `${asset.chunk_count} · 相关节点 ${asset.related_node_count}`],
      ['导入/更新时间', `${formatTime(asset.created_at)} · ${formatTime(asset.updated_at)}`],
    ];
    if (asset.metadata && typeof asset.metadata === 'object') {
      if (asset.metadata.width != null) metadataRows.push(['图片尺寸', `${asset.metadata.width} × ${asset.metadata.height}（格式 ${asset.metadata.format ?? '-'}）`]);
      if (asset.metadata.page_count != null) metadataRows.push(['PDF 页数', String(asset.metadata.page_count)]);
      if (asset.metadata.tables != null) metadataRows.push(['DOCX 结构', `段落 ${asset.metadata.paragraphs ?? '-'} · 表格 ${asset.metadata.tables ?? '-'}`]);
      if (asset.metadata.encoding) metadataRows.push(['文本编码', asset.metadata.encoding]);
    }
    const infoCard = el('div', 'entry-card knowledge-card');
    for (const [label, value] of metadataRows) {
      const row = el('div', 'knowledge-kv');
      row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
      infoCard.append(row);
    }
    pane.append(infoCard);

    // Original preview vs extracted-view evidence
    const previewSection = el('section', 'knowledge-section knowledge-asset-preview');
    if (detail.preview_mode === 'original' && detail.original_base64) {
      previewSection.append(el('h3', undefined, '原件预览'));
      if (asset.asset_kind === 'image') {
        const img = el('img', 'knowledge-asset-image');
        img.src = `data:${detail.original_mime || asset.mime_type};base64,${detail.original_base64}`;
        img.alt = asset.original_filename;
        img.style.maxWidth = '100%';
        img.style.maxHeight = '420px';
        previewSection.append(img);
        previewSection.append(el('p', 'knowledge-muted', '以上是原始图片字节预览。模型 OCR/视觉理解不会修改原件；请在上方“模型原生视觉解析”区域显式确认后执行。'));
      } else if (asset.asset_kind === 'pdf') {
        const embed = document.createElement('embed');
        embed.type = 'application/pdf';
        embed.src = `data:application/pdf;base64,${detail.original_base64}`;
        embed.className = 'knowledge-asset-pdf';
        embed.style.width = '100%';
        embed.style.height = '420px';
        previewSection.append(embed);
        previewSection.append(el('p', 'knowledge-muted', '以上是原始 PDF 字节预览；页码定位以“提取内容视图”中的页码为准。'));
      } else if (asset.asset_kind === 'text') {
        try {
          const raw = atob(detail.original_base64);
          const bytes = new Uint8Array(raw.length);
          for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
          const decoded = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
          const pre = el('pre', 'knowledge-raw');
          pre.textContent = decoded.slice(0, 8000);
          previewSection.append(pre);
          if (decoded.length > 8000) previewSection.append(el('p', 'knowledge-muted', '原件文本预览已截断显示。'));
        } catch {
          previewSection.append(el('p', 'knowledge-muted', '原件文本无法在客户端解码，请查看下方提取内容视图。'));
        }
      }
    } else if (asset.asset_kind === 'docx') {
      previewSection.append(el('h3', undefined, '提取内容视图（DOCX）'));
      previewSection.append(el('p', 'knowledge-muted', '这里显示 DOCX 提取出的段落/标题/表格文本，不还原 Word 原始分页与排版。'));
    } else if (detail.preview_mode === 'authorization_required') {
      previewSection.append(el('h3', undefined, '外部引用预览'));
      previewSection.append(el('p', 'knowledge-muted', '外部引用尚未授权提取内容；点击“授权提取内容”后才会读取并索引外部文件。'));
    } else if (!detail.chunks?.length) {
      previewSection.append(el('h3', undefined, '提取内容视图'));
      previewSection.append(el('p', 'knowledge-muted', asset.parse_status === 'metadata_only' ? '图片仅保存元数据与原件预览，没有文本层。' : '没有可显示的提取文本。'));
    }
    const visualSection = renderAssetVisualSection(asset, detail);
    if (previewSection.childElementCount && visualSection) {
      const split = el('div', 'knowledge-visual-split');
      split.append(previewSection, visualSection);
      pane.append(split);
    } else {
      if (previewSection.childElementCount) pane.append(previewSection);
      if (visualSection) pane.append(visualSection);
    }

    const chunks = detail.chunks ?? [];
    if (chunks.length) {
      const section = el('section', 'knowledge-section knowledge-asset-chunks');
      section.append(el('h3', undefined, asset.asset_kind === 'docx' ? '提取内容视图（DOCX 段落与表格）' : `提取内容视图（${detail.chunks_total} 个片段${detail.chunks_truncated ? '，已截断' : ''}）`));
      const focus = state.assetFocus;
      for (const chunk of chunks) {
        const box = el('div', `knowledge-evidence knowledge-asset-chunk${focusMatches(focus, chunk) ? ' selected' : ''}`);
        box.dataset.chunkId = chunk.chunk_id;
        if (chunk.page_number != null) box.dataset.page = String(chunk.page_number);
        const label = assetLocationLabel(chunk) || `片段 ${chunk.chunk_index}`;
        const row = el('div', 'knowledge-meta-row');
        row.append(
          badge(label, 'accent'),
          badge(chunk.origin, chunk.origin === 'extracted_text' ? 'success' : 'warning'),
          el('span', 'knowledge-mono', chunk.chunk_id),
          el('span', 'knowledge-mono', `source ${chunk.source_id}`),
        );
        box.append(row);
        const pre = el('pre', 'knowledge-raw small');
        pre.textContent = chunk.text;
        box.append(pre);
        if (chunk.text_truncated) box.append(el('p', 'knowledge-muted', '片段文本显示已截断。'));
        section.append(box);
      }
      if (detail.chunks_truncated) section.append(el('p', 'knowledge-muted', `仅显示前 ${chunks.length} / ${detail.chunks_total} 个片段。`));
      pane.append(section);
    }

    // Knowledge proposal from asset evidence
    const proposalCard = el('section', 'knowledge-section knowledge-asset-proposal');
    proposalCard.append(el('h3', undefined, '根据资料生成知识提案'));
    const focusInput = el('input', 'knowledge-search');
    focusInput.type = 'text';
    focusInput.placeholder = '可选：聚焦主题/关键词（不修改原件，仅限定证据片段）';
    focusInput.value = state.assetProposalFocus;
    focusInput.setAttribute('aria-label', '资料提案聚焦主题');
    focusInput.addEventListener('input', () => { state.assetProposalFocus = focusInput.value; });
    const propose = el('button', 'button primary small', state.assetProposalPending === asset.asset_id ? '正在生成提案…' : '生成知识提案');
    propose.type = 'button';
    propose.disabled = !!state.actionPending || state.assetProposalPending === asset.asset_id || asset.chunk_count === 0;
    propose.addEventListener('click', () => proposeAsset(asset.asset_id));
    const proposalRow = el('div', 'knowledge-toolbar');
    proposalRow.append(focusInput, propose);
    proposalCard.append(proposalRow);
    proposalCard.append(el('p', 'knowledge-muted', '仅发送有界提取片段作为证据；模型只能通过 Organizer 产生待审批提案，证据引用由宿主绑定到真实 Source/片段，不会自动提交或修改 Vault。'));
    pane.append(proposalCard);

    // Related knowledge nodes
    if (detail.related_nodes?.length) {
      const section = el('section', 'knowledge-section knowledge-asset-related');
      section.append(el('h3', undefined, `相关知识节点（${detail.related_nodes.length}）`));
      for (const item of detail.related_nodes) {
        const row = el('div', 'knowledge-relation-row');
        row.append(
          badge(item.status, toneForStatus(item.status)),
          el('span', 'knowledge-node-title', item.title || item.path),
          el('span', 'knowledge-node-path', item.path),
        );
        const open = el('button', 'button ghost small', '打开笔记');
        open.type = 'button';
        open.addEventListener('click', () => {
          state.tab = 'notes';
          state.selectedNodeId = item.node_id;
          readNode(item.node_id);
          repaint(true);
        });
        row.append(open);
        section.append(row);
      }
      pane.append(section);
    }

    // Sources and locators (lineage)
    if (detail.sources?.length) {
      const section = el('section', 'knowledge-section knowledge-asset-sources');
      section.append(el('h3', undefined, `来源与定位（${detail.sources.length}${detail.sources.length >= 64 ? '+' : ''}）`));
      for (const source of detail.sources.slice(0, 24)) {
        const locator = source.locator ?? {};
        const loc = assetLocationLabel({ page_number: locator.page, paragraph_index: locator.paragraph, locator });
        const row = el('div', 'knowledge-source-row');
        row.append(
          badge(source.evidence_level, source.evidence_level === 'observed' ? 'success' : 'warning'),
          el('span', 'knowledge-mono', source.source_id),
          el('span', 'knowledge-muted', `${source.kind} · ${loc || '原件'}${locator.chunk_id ? ` · ${locator.chunk_id}` : ''}`),
        );
        section.append(row);
      }
      pane.append(section);
    }
    return pane;
  }

  function sourceAssetJump(source) {
    const assetId = source?.locator?.asset_id;
    if (!assetId) return null;
    const button = el('button', 'button ghost small', '打开原件');
    button.type = 'button';
    button.addEventListener('click', () => openAsset(assetId, {
      chunk_id: source.locator.chunk_id,
      page_number: source.locator.page,
      paragraph_index: source.locator.paragraph,
    }));
    return button;
  }

  function renderNotes(status) {
    const wrap = el('div', 'knowledge-notes');
    const toolbar = el('div', 'knowledge-toolbar');
    const search = el('input', 'knowledge-search');
    search.type = 'search';
    search.placeholder = '搜索笔记内容…';
    search.value = state.searchText;
    search.setAttribute('aria-label', '搜索笔记');
    let searchTimer = null;
    search.addEventListener('input', () => {
      state.searchText = search.value;
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => {
        if (state.searchText.trim()) refreshSearch();
        else {
          state.searchResults = null;
          refreshNodes();
        }
        repaint(true);
      }, 300);
    });
    if (state.searchText) {
      const clear = el('button', 'button ghost small', '清除搜索');
      clear.type = 'button';
      clear.addEventListener('click', () => {
        state.searchText = '';
        state.searchResults = null;
        refreshNodes();
        repaint(true);
      });
      toolbar.append(search, clear);
    } else {
      toolbar.append(search);
    }
    const newButton = el('button', 'button primary small', '新建笔记');
    newButton.type = 'button';
    newButton.disabled = !!state.actionPending;
    newButton.addEventListener('click', () => openNewNoteDialog(status));
    toolbar.append(newButton);
    const refresh = el('button', 'button secondary small', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => {
      if (state.searchText.trim()) refreshSearch();
      else refreshNodes();
      if (state.selectedNodeId) readNode(state.selectedNodeId);
      repaint(true);
    });
    toolbar.append(refresh);
    wrap.append(toolbar);

    const columns = el('div', 'knowledge-columns');
    // Directories
    const dirPane = el('aside', 'knowledge-dir-pane');
    dirPane.append(el('div', 'knowledge-pane-title', '目录'));
    const allButton = el('button', 'knowledge-dir');
    allButton.type = 'button';
    allButton.setAttribute('aria-pressed', String(!state.directory));
    allButton.append(el('span', undefined, '全部笔记'), el('span', 'knowledge-dir-count', String(state.nodeTotal || '')));
    allButton.addEventListener('click', () => {
      state.directory = null;
      state.nodesLoaded = false;
      refreshNodes();
      repaint(true);
    });
    dirPane.append(allButton);
    for (const dir of status.directories ?? []) {
      const button = el('button', 'knowledge-dir');
      button.type = 'button';
      button.setAttribute('aria-pressed', String(state.directory === dir.path));
      button.append(
        el('span', undefined, `${dir.path}${dir.system ? ' · 系统' : ''}`),
        el('span', 'knowledge-dir-count', String(dir.node_count ?? 0)),
      );
      button.addEventListener('click', () => {
        state.directory = dir.path;
        state.nodesLoaded = false;
        refreshNodes();
        repaint(true);
      });
      dirPane.append(button);
    }
    columns.append(dirPane);

    // Note list
    const listPane = el('div', 'knowledge-list-pane');
    listPane.append(el('div', 'knowledge-pane-title', state.searchText.trim() ? `搜索结果` : (state.directory || '全部笔记')));
    if (state.searchError) listPane.append(errorLine(state.searchError, 'query'));
    if (state.nodesError) listPane.append(errorLine(state.nodesError, 'query'));
    if (state.searchLoading) listPane.append(el('div', 'knowledge-empty', '正在搜索…'));
    if (state.nodesLoading) listPane.append(el('div', 'knowledge-empty', '正在读取笔记列表…'));
    const items = state.searchText.trim() ? (state.searchResults ?? []) : state.nodes;
    if (!state.searchLoading && !state.nodesLoading && !items.length) {
      listPane.append(el('div', 'knowledge-empty', state.searchText.trim() ? '没有匹配的笔记。' : '该目录没有笔记。'));
    }
    for (const item of items) {
      const nodeId = item.node_id;
      const selected = state.selectedNodeId === nodeId;
      const row = el('button', `knowledge-node-row${selected ? ' selected' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      row.append(el('span', 'knowledge-node-title', item.title || item.path));
      row.append(el('span', 'knowledge-node-path', item.path));
      if (item.snippet) row.append(el('span', 'knowledge-node-snippet', item.snippet));
      else if (item.status || item.trust) row.append(el('span', 'knowledge-node-meta', `${item.status ?? ''}${item.trust ? ` · ${item.trust}` : ''}`));
      row.addEventListener('click', () => {
        if (state.editing && state.editDirty && nodeId !== state.selectedNodeId) {
          confirmDialog({
            title: '放弃未保存的编辑？',
            body: '切换到另一篇笔记会放弃当前未保存的草稿。',
            confirm: '继续编辑',
            cancel: '切换笔记',
          }).then(stay => {
            if (stay) return;
            discardEdit();
            openNote(nodeId);
          });
          return;
        }
        openNote(nodeId);
      });
      listPane.append(row);
    }
    columns.append(listPane);

    // Viewer / editor
    columns.append(renderNoteViewer());
    wrap.append(columns);
    return wrap;
  }

  function openNote(nodeId) {
    state.selectedNodeId = nodeId;
    state.viewerMode = 'preview';
    state.editing = false;
    state.editDirty = false;
    state.editDraft = '';
    state.editBaseHash = null;
    state.editBaseRevision = null;
    state.conflict = null;
    state.revisionDetail = null;
    readNode(nodeId);
    repaint(true);
  }

  function discardEdit() {
    state.viewerMode = 'preview';
    state.editing = false;
    state.editDirty = false;
    state.editDraft = '';
    state.conflict = null;
  }

  function renderNoteViewer() {
    const pane = el('div', 'knowledge-viewer');
    const node = state.nodeDetail;
    if (state.nodeLoading) {
      pane.append(el('div', 'knowledge-empty', '正在读取笔记…'));
      return pane;
    }
    if (state.nodeError) {
      pane.append(errorLine(state.nodeError, 'note'));
      return pane;
    }
    if (!node) {
      pane.append(el('div', 'knowledge-empty', '选择左侧笔记查看内容、来源与历史版本。'));
      return pane;
    }
    const summary = node.node;
    const head = el('div', 'knowledge-viewer-head');
    const titleWrap = el('div', 'knowledge-viewer-title');
    titleWrap.append(
      el('h2', undefined, summary.title || summary.path),
      el('div', 'knowledge-node-path', summary.path),
    );
    const meta = el('div', 'knowledge-meta-row');
    meta.append(
      badge(summary.status, toneForStatus(summary.status)),
      badge(summary.trust || 'trust unknown', 'muted'),
      el('span', 'knowledge-mono', summary.node_id),
      el('span', 'knowledge-muted', `修订 ${shortId(summary.current_revision_id)} · ${formatTime(summary.updated_at)}`),
      el('span', 'knowledge-mono', summary.content_hash),
    );
    titleWrap.append(meta);
    head.append(titleWrap);
    const buttons = el('div', 'knowledge-viewer-actions');
    if (!state.editing) {
      const edit = el('button', 'button secondary small', '编辑 Markdown');
      edit.type = 'button';
      edit.disabled = !!state.actionPending;
      edit.addEventListener('click', () => {
        state.editing = true;
        state.viewerMode = 'edit';
        state.editDraft = node.content ?? '';
        state.editBaseHash = summary.content_hash;
        state.editBaseRevision = summary.current_revision_id;
        state.editDirty = false;
        state.conflict = null;
        repaint(true);
      });
      buttons.append(edit);
    } else {
      const save = el('button', 'button primary small', state.actionPending ? '保存中…' : '保存');
      save.type = 'button';
      save.disabled = !!state.actionPending;
      save.addEventListener('click', () => saveNoteEdit());
      const cancel = el('button', 'button secondary small', '取消');
      cancel.type = 'button';
      cancel.disabled = !!state.actionPending;
      cancel.addEventListener('click', () => {
        if (!state.editDirty) {
          discardEdit();
          repaint(true);
          return;
        }
        confirmDialog({
          title: '放弃未保存的修改？',
          body: '当前 Markdown 草稿不会被保存。',
          confirm: '放弃',
          cancel: '继续编辑',
          danger: true,
        }).then(ok => {
          if (!ok) return;
          discardEdit();
          if (state.selectedNodeId) readNode(state.selectedNodeId);
          repaint(true);
        });
      });
      buttons.append(save, cancel);
      if (state.editDirty) buttons.append(el('span', 'knowledge-dirty', '未保存'));
    }
    head.append(buttons);
    pane.append(head);

    if (state.conflict) {
      pane.append(renderNoteConflict());
    }

    if (state.editing) {
      const editor = el('textarea', 'knowledge-editor');
      editor.value = state.editDraft;
      editor.spellcheck = false;
      editor.setAttribute('aria-label', 'Markdown 编辑器');
      editor.addEventListener('input', () => {
        state.editDraft = editor.value;
        state.editDirty = true;
        const dirty = pane.querySelector('.knowledge-dirty');
        if (!dirty) {
          const marker = el('span', 'knowledge-dirty', '未保存');
          pane.querySelector('.knowledge-viewer-actions')?.append(marker);
        }
      });
      pane.append(editor);
      pane.append(el('p', 'knowledge-muted', `保存前会比较基线版本 ${shortId(state.editBaseRevision)} 与哈希 ${state.editBaseHash || '-'}；如果文件在此期间被其他编辑器或运行时修改，将报告冲突而不会覆盖。`));
    } else {
      const preview = el('div', 'knowledge-markdown');
      renderMarkdown(preview, node.content ?? '', {
        onLink: href => {
          if (/^https?:\/\//i.test(href)) window.desktop?.openExternal?.(href);
          else toast('相对链接请在笔记列表中打开对应文件。', { tone: 'info', holdMs: 2600 });
        },
      });
      pane.append(preview);
    }

    if (node.content_truncated) {
      pane.append(el('div', 'knowledge-warning', `笔记内容超过显示上限（共 ${node.content_bytes} 字节），仅显示前一部分；请谨慎编辑。`));
    }

    // Metadata: sources, relations, wikilinks
    if (node.sources?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '来源与可信等级'));
      for (const source of node.sources) {
        const row = el('div', 'knowledge-source-row');
        row.append(
          badge(source.evidence_level, source.evidence_level === 'observed' ? 'success' : 'warning'),
          el('span', 'knowledge-muted', `${source.kind} · ${source.status} · ${source.source_id} · 捕获 ${formatTime(source.captured_at)}`),
        );
        if (source.verification_note) row.append(el('span', 'knowledge-muted', source.verification_note));
        const jump = sourceAssetJump(source);
        if (jump) row.append(jump);
        section.append(row);
      }
      pane.append(section);
    }
    if (node.relations?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '正式语义关系（MKP Relation）'));
      for (const relation of node.relations) {
        const direction = relation.from_node_id === summary.node_id ? '→' : '←';
        const other = relation.from_node_id === summary.node_id ? relation.to_node_id : relation.from_node_id;
        const row = el('div', 'knowledge-relation-row');
        row.append(
          badge(relation.relation_type, 'accent'),
          el('span', 'knowledge-mono', `${direction} ${other}`),
          el('span', 'knowledge-muted', relation.status),
        );
        const open = el('button', 'button ghost small', '打开');
        open.type = 'button';
        open.addEventListener('click', () => openNote(other));
        row.append(open);
        section.append(row);
      }
      pane.append(section);
    }
    if (node.wikilinks?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, 'Wikilink 导航关系'));
      const links = el('div', 'knowledge-chip-row');
      for (const target of node.wikilinks) links.append(el('span', 'knowledge-chip', target));
      section.append(links, el('p', 'knowledge-muted', 'Wikilink 仅表示导航关联，不等同于 supports / supersedes 等正式语义关系。'));
      pane.append(section);
    }

    // Revisions
    const revisions = node.revisions ?? [];
    if (revisions.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, `历史版本（${revisions.length}）`));
      const list = el('div', 'knowledge-history');
      for (const revision of [...revisions].reverse().slice(0, 40)) {
        const current = revision.revision_id === summary.current_revision_id;
        const row = el('button', `knowledge-revision-row${state.revisionDetail?.revision?.revision_id === revision.revision_id ? ' selected' : ''}`);
        row.type = 'button';
        row.append(
          el('span', 'knowledge-mono', revision.revision_id),
          el('span', undefined, revision.reason),
          el('span', 'knowledge-muted', `${revision.author?.actor ?? '-'} · ${formatTime(revision.created_at)}`),
          current ? badge('当前', 'success') : el('span', 'knowledge-muted', '查看'),
        );
        row.addEventListener('click', () => readRevision(revision.revision_id));
        list.append(row);
      }
      section.append(list);
      if (state.revisionLoading) section.append(el('div', 'knowledge-empty', '正在读取历史版本…'));
      if (state.revisionError) section.append(errorLine(state.revisionError, 'history'));
      if (state.revisionDetail) {
        const detail = state.revisionDetail;
        const box = el('div', 'knowledge-revision-detail');
        box.append(el('div', 'knowledge-pane-title', `版本 ${detail.revision.revision_id} · ${detail.revision.reason} · ${formatTime(detail.revision.created_at)}`));
        const pre = el('pre', 'knowledge-raw');
        pre.textContent = withoutManagedMetadataLines(detail.content);
        box.append(pre);
        if (!state.editing && !state.actionPending && detail.revision.revision_id !== summary.current_revision_id) {
          const restore = el('button', 'button secondary small', '恢复此版本');
          restore.type = 'button';
          restore.addEventListener('click', () => restoreRevision(detail.revision.revision_id));
          box.append(restore);
        }
        section.append(box);
      }
      pane.append(section);
    }
    return pane;
  }

  function renderNoteConflict() {
    const conflict = state.conflict;
    const box = el('div', 'knowledge-conflict');
    box.append(el('h3', undefined, '保存冲突：未覆盖任何一方内容'));
    box.append(el('p', undefined, conflict.message || '笔记在此次编辑期间发生了变化。'));
    const compare = el('div', 'knowledge-conflict-compare');
    const left = el('div', 'knowledge-conflict-side');
    left.append(el('h4', undefined, '我的本地草稿'));
    const leftPre = el('pre', 'knowledge-raw');
    leftPre.textContent = state.editDraft || conflict.localDraft || '';
    left.append(leftPre);
    const right = el('div', 'knowledge-conflict-side');
    right.append(el('h4', undefined, '服务器当前版本'));
    const rightPre = el('pre', 'knowledge-raw');
    rightPre.textContent = conflict.serverContent ?? '（未取得服务器内容；请重新加载）';
    right.append(rightPre);
    compare.append(left, right);
    box.append(compare);
    box.append(el('p', 'knowledge-muted', `基线哈希 ${conflict.expectedHash || '-'} · 当前哈希 ${conflict.actualHash || '-'} · 当前修订 ${conflict.actualRevisionId || '-'}`));
    const actions = el('div', 'knowledge-shortcut-row');
    const reload = el('button', 'button secondary small', '重新加载服务器版本');
    reload.type = 'button';
    reload.addEventListener('click', () => {
      state.conflict = null;
      discardEdit();
      if (state.selectedNodeId) readNode(state.selectedNodeId);
      repaint(true);
    });
    actions.append(reload);
    if (conflict.actualHash && conflict.actualRevisionId) {
      const adopt = el('button', 'button primary small', '基于最新内容继续编辑');
      adopt.type = 'button';
      adopt.addEventListener('click', () => {
        state.editBaseHash = conflict.actualHash;
        state.editBaseRevision = conflict.actualRevisionId;
        state.conflict = null;
        state.editing = true;
        state.viewerMode = 'edit';
        state.editDirty = true;
        state.actionPending = null;
        repaint(true);
      });
      actions.append(adopt);
    }
    box.append(actions);
    return box;
  }

  function saveNoteEdit() {
    const node = state.nodeDetail?.node;
    if (!node) return;
    const content = state.editDraft;
    if (content === '') {
      state.banner = { tone: 'warning', text: '笔记内容不能为空。' };
      repaint(true);
      return;
    }
    sendAction(
      {
        type: 'update_mind_space_note',
        ...spaceField(),
        node_id: node.node_id,
        content,
        expected_content_hash: state.editBaseHash,
        expected_revision_id: state.editBaseRevision,
      },
      '保存笔记',
      result => {
        if (result.status === 'applied' || result.status === 'unchanged') {
          state.conflict = null;
          discardEdit();
          if (node.node_id) readNode(node.node_id);
          refreshNodes();
        } else if (result.status === 'conflicted') {
          recordDiagnostic('knowledge-note-save', [result.reason, result.message].filter(Boolean).join(' · '));
          state.conflict = {
            message: '保存冲突：文件在其他位置被修改，未覆盖任何一方；你的草稿仍保留。',
            expectedHash: result.expected_hash || state.editBaseHash,
            actualHash: result.content_hash || null,
            actualRevisionId: result.actual_revision_id || null,
            serverContent: result.current_content ?? null,
            localDraft: state.editDraft,
          };
          state.editing = true;
          state.viewerMode = 'edit';
          state.editDirty = true;
        }
      },
    );
  }

  function restoreRevision(revisionId) {
    const node = state.nodeDetail?.node;
    if (!node) return;
    confirmDialog({
      title: '恢复历史版本',
      body: `将把 ${revisionId} 的内容作为新的“恢复”修订写入当前笔记 ${node.path}。当前内容会保留在历史中。`,
      confirm: '恢复',
    }).then(ok => {
      if (!ok) return;
      sendAction(
        {
          type: 'restore_mind_space_revision',
          ...spaceField(),
          node_id: node.node_id,
          revision_id: revisionId,
          expected_content_hash: node.content_hash,
          expected_revision_id: node.current_revision_id,
        },
        '恢复历史版本',
        result => {
          if (result.status === 'applied' || result.status === 'unchanged') {
            state.conflict = null;
            discardEdit();
            readNode(node.node_id);
            refreshNodes();
          } else if (result.status === 'conflicted') {
            recordDiagnostic('knowledge-restore-revision', [result.reason, result.message].filter(Boolean).join(' · '));
            state.conflict = {
              message: '恢复未执行：当前内容已发生变化，未覆盖任何一方。',
              expectedHash: result.expected_hash || node.content_hash,
              actualHash: result.content_hash || null,
              actualRevisionId: result.actual_revision_id || null,
              serverContent: result.current_content ?? null,
              localDraft: state.editDraft,
            };
          }
        },
      );
    });
  }

  function closeNewNoteDialog() {
    const dialog = newNoteDialog;
    newNoteDialog = null;
    newNoteError = null;
    if (dialog) closeDialog(dialog);
  }

  function openNewNoteDialog(status, prefill = null) {
    closeNewNoteDialog();
    newNoteError = null;
    const dialog = el('dialog', 'modal knowledge-note-dialog');
    const cardNode = el('div', 'modal-card');
    const head = el('div', 'modal-head');
    head.append(el('h2', undefined, '新建 Markdown 笔记'));
    const closeButton = iconButton('close', '关闭', { size: 16, tooltip: '关闭' });
    closeButton.addEventListener('click', () => closeDialog(dialog));
    head.append(closeButton);
    const body = el('div', 'knowledge-note-form');
    const dirs = status?.directories ?? [];
    const directoryLabel = el('label', 'knowledge-form-field');
    directoryLabel.append(el('span', undefined, '目录（相对 Vault）'));
    const directoryInput = el('input');
    directoryInput.type = 'text';
    directoryInput.placeholder = canonInbox(status);
    directoryInput.value = state.directory || '';
    const dirSelect = el('select', 'knowledge-select');
    const defaultOption = el('option', undefined, `默认（${canonInbox(status)}）`);
    defaultOption.value = '';
    dirSelect.append(defaultOption);
    for (const dir of dirs) {
      const option = el('option', undefined, dir.path);
      option.value = dir.path;
      if (state.directory === dir.path) option.selected = true;
      dirSelect.append(option);
    }
    dirSelect.addEventListener('change', () => { directoryInput.value = dirSelect.value; });
    directoryLabel.append(dirSelect, directoryInput);
    const titleLabel = el('label', 'knowledge-form-field');
    titleLabel.append(el('span', undefined, '标题'));
    const titleInput = el('input');
    titleInput.type = 'text';
    titleInput.maxLength = 200;
    if (prefill?.title) titleInput.value = prefill.title;
    titleLabel.append(titleInput);
    const fileLabel = el('label', 'knowledge-form-field');
    fileLabel.append(el('span', undefined, '文件名（不含 .md，可选）'));
    const fileInput = el('input');
    fileInput.type = 'text';
    fileLabel.append(fileInput);
    const contentLabel = el('label', 'knowledge-form-field');
    contentLabel.append(el('span', undefined, 'Markdown 正文'));
    const contentInput = el('textarea', 'knowledge-editor small');
    contentInput.spellcheck = false;
    if (prefill?.content) contentInput.value = prefill.content;
    contentLabel.append(contentInput);
    const errorLine = el('div', 'knowledge-error');
    errorLine.hidden = true;
    body.append(directoryLabel, titleLabel, fileLabel, contentLabel, errorLine);
    const actions = el('div', 'modal-actions');
    const cancel = el('button', 'button secondary', '取消');
    cancel.type = 'button';
    cancel.addEventListener('click', () => closeDialog(dialog));
    const save = el('button', 'button primary', '保存笔记');
    save.type = 'button';
    save.addEventListener('click', () => {
      const title = titleInput.value.trim();
      const content = contentInput.value;
      if (!title) {
        errorLine.textContent = '标题不能为空。';
        errorLine.hidden = false;
        return;
      }
      if (!content.trim()) {
        errorLine.textContent = '正文不能为空。';
        errorLine.hidden = false;
        return;
      }
      errorLine.hidden = true;
      save.disabled = true;
      sendAction(
        {
          type: 'create_mind_space_note',
          ...spaceField(),
          directory: directoryInput.value.trim() || undefined,
          filename: fileInput.value.trim() || undefined,
          title,
          content,
        },
        '新建笔记',
        result => {
          if (result.ok) {
            closeNewNoteDialog();
            refreshNodes();
            if (result.node_id) {
              state.tab = 'notes';
              readNode(result.node_id);
            }
          } else {
            save.disabled = false;
            recordDiagnostic('knowledge-create-note', [result.error_code, result.message, result.reason].filter(Boolean).join(' · '));
            errorLine.textContent = describeActionFailure({ ...result, action: 'create_note' }, { label: '新建笔记' });
            errorLine.hidden = false;
          }
        },
      );
    });
    actions.append(cancel, save);
    cardNode.append(head, body, actions);
    dialog.append(cardNode);
    newNoteDialog = dialog;
    openDialog(dialog, {
      initialFocus: titleInput,
      removeOnClose: true,
      onClose: () => { if (newNoteDialog === dialog) newNoteDialog = null; },
    });
  }

  function canonInbox(status) {
    const dirs = status?.canonical_directories ?? [];
    const inbox = dirs.find(name => /inbox|收件箱/i.test(name));
    return inbox || '00-Inbox';
  }

  // ------------------------------------------------------------- approvals

  function renderApprovals(status) {
    const wrap = el('div', 'knowledge-approvals');
    const filterBar = el('div', 'entry-tabs knowledge-filter-tabs');
    filterBar.setAttribute('role', 'tablist');
    for (const [id, label] of PROPOSAL_FILTERS) {
      const button = el('button', 'entry-tab', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.propFilter === id));
      button.dataset.tab = id;
      button.addEventListener('click', () => {
        if (state.propFilter === id) return;
        state.propFilter = id;
        state.proposalsLoaded = false;
        state.selectedProposalId = null;
        state.proposalDetail = null;
        refreshProposals();
        repaint(true);
      });
      filterBar.append(button);
    }
    wireTabs(filterBar);
    wrap.append(filterBar);
    if (state.proposalsError) wrap.append(errorLine(state.proposalsError, 'review'));

    const layout = el('div', 'knowledge-split');
    const list = el('div', 'knowledge-proposal-list');
    if (state.proposalsLoading && !state.proposals.length) list.append(el('div', 'knowledge-empty', '正在读取提案…'));
    if (!state.proposalsLoading && !state.proposals.length) {
      list.append(el('div', 'knowledge-empty', `当前筛选（${PROPOSAL_FILTERS.find(([id]) => id === state.propFilter)?.[1]}）下没有提案。`));
    }
    for (const proposal of state.proposals) {
      const selected = proposal.proposal_id === state.selectedProposalId;
      const row = el('button', `knowledge-proposal-row${selected ? ' selected' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      row.append(
        el('div', 'knowledge-proposal-row-head', undefined),
        el('strong', 'knowledge-proposal-kind', `${proposal.kind} · ${proposal.risk}`),
      );
      row.firstChild.append(
        badge(proposal.state, toneForStatus(proposal.state)),
        proposal.has_conflict ? badge('conflict', 'error') : el('span'),
      );
      row.append(el('span', 'knowledge-proposal-path', (proposal.target_paths ?? []).join(', ') || proposal.proposal_id));
      row.append(el('span', 'knowledge-muted', `证据 ${proposal.evidence_observation_ids?.length ?? 0} · ${formatTime(proposal.updated_at)}`));
      row.addEventListener('click', () => {
        readProposal(proposal.proposal_id);
        repaint(true);
      });
      list.append(row);
    }
    layout.append(list);

    const detailPane = el('div', 'knowledge-proposal-detail');
    detailPane.append(renderProposalDetailBody());
    layout.append(detailPane);
    wrap.append(layout);
    return wrap;
  }

  function renderProposalDetailBody() {
    const pane = el('div', 'knowledge-detail-body');
    if (state.proposalLoading && !state.proposalDetail) {
      pane.append(el('div', 'knowledge-empty', '正在读取提案详情…'));
      return pane;
    }
    if (state.proposalError) pane.append(errorLine(state.proposalError, 'review'));
    const detail = state.proposalDetail;
    if (!detail) {
      pane.append(el('div', 'knowledge-empty', '选择左侧提案查看证据、可信等级、差异与审批操作。'));
      return pane;
    }
    const proposal = detail.proposal;
    const head = el('div', 'knowledge-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('h2', undefined, `${proposal.kind} · ${proposal.proposal_id}`));
    const meta = el('div', 'knowledge-meta-row');
    meta.append(
      badge(proposal.state, toneForStatus(proposal.state)),
      badge(`risk: ${proposal.risk}`, proposal.risk === 'low_auto' ? 'warning' : 'accent'),
      el('span', 'knowledge-mono', proposal.content_hash),
    );
    titleWrap.append(meta);
    head.append(titleWrap);
    pane.append(head);

    if (proposal.state === 'approved' && proposal.risk === 'low_auto') {
      pane.append(el('p', 'knowledge-muted', '该 low_auto 提案已被策略确定性批准，但应用仍是独立的提交步骤；只有在用户显式开启低风险自动提交后，宿主才会自动提交符合条件的 Inbox 新建提案。'));
    }

    const info = el('div', 'knowledge-info-grid');
    for (const [label, value] of [
      ['状态', proposal.state],
      ['风险', proposal.risk],
      ['类型', proposal.kind],
      ['目标文件', (proposal.target_paths ?? []).join(', ') || '-'],
      ['目标节点', (proposal.target_node_ids ?? []).join(', ') || '-'],
      ['来源 Actor', proposal.actor || '-'],
      ['会话', proposal.session_id || '-'],
      ['模型', proposal.model || '-'],
      ['操作 ID', detail.operation_id || '-'],
      ['创建时间', formatTime(proposal.created_at)],
      ['更新时间', formatTime(proposal.updated_at)],
      ['内容哈希', proposal.content_hash],
    ]) {
      const row = el('div', 'knowledge-info');
      row.append(el('span', 'knowledge-info-label', label), el('span', 'knowledge-info-value', String(value)));
      info.append(row);
    }
    pane.append(info);

    if (detail.decision) {
      pane.append(el('div', 'knowledge-decision',
        `决定：${detail.decision.action} · ${detail.decision.actor_principal} · ${formatTime(detail.decision.decided_at)}${detail.decision.reason ? ` · ${detail.decision.reason}` : ''}`));
    }
    if (detail.commit) {
      if (detail.commit.conflict) recordDiagnostic('knowledge-proposal-commit', JSON.stringify(detail.commit.conflict));
      pane.append(el('div', 'knowledge-decision',
        `提交：尝试 ${detail.commit.attempt} · 应用时间 ${formatTime(detail.commit.applied_at)}${detail.commit.conflict ? ' · 存在冲突，未覆盖内容' : ''}`));
    }
    if (proposal.last_error) {
      recordDiagnostic('knowledge-proposal', proposal.last_error);
      pane.append(el('div', 'knowledge-error', proposal.has_conflict || proposal.state === 'conflicted'
        ? '该提案与最新内容存在冲突，未覆盖任何一方；可重新评估或保留人工版本。'
        : '该提案最近一次处理未成功，可稍后重试或重新评估。'));
    }

    // Target preview and diff
    const target = detail.target;
    if (target) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '目标预览与内容 Diff'));
      const targetMeta = el('div', 'knowledge-meta-row');
      targetMeta.append(
        badge(target.change_kind, 'accent'),
        el('span', 'knowledge-mono', target.path || '-'),
        el('span', 'knowledge-muted', `当前${target.current_exists ? '存在' : '不存在'} · 当前哈希 ${shortId(target.current_content_hash)} · 基线哈希 ${shortId(target.base_content_hash)}`),
      );
      section.append(targetMeta);
      if (target.conflict_reason) {
        recordDiagnostic('knowledge-proposal-target', target.conflict_reason);
        section.append(el('div', 'knowledge-warning', '冲突原因：目标内容与提案基线不一致，已阻止覆盖。'));
      }
      if (target.diff_truncated || target.preview_truncated) {
        section.append(el('div', 'knowledge-warning', '预览或差异已截断；以下仅显示有界内容。'));
      }
      const visibleKnowledgeDiff = sanitizeProposalDiffLines(target.diff ?? [], {
        baseContent: target.base_content ?? null,
        candidateContent: target.candidate_content ?? null,
      });
      if (visibleKnowledgeDiff.length) {
        const diff = el('div', 'knowledge-diff');
        for (const line of visibleKnowledgeDiff) {
          const row = el('div', `knowledge-diff-line diff-${line.kind}`);
          const marker = line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : line.kind === 'truncated' ? '…' : ' ';
          row.append(
            el('span', 'knowledge-diff-num', `${line.old_line ?? ''}`.padStart(4, ' ')),
            el('span', 'knowledge-diff-num', `${line.new_line ?? ''}`.padStart(4, ' ')),
            el('span', 'knowledge-diff-marker', marker),
            el('span', 'knowledge-diff-text', line.text),
          );
          diff.append(row);
        }
        section.append(diff);
      } else {
        section.append(el('p', 'knowledge-muted', '此提案没有可显示的 Markdown 行差异。'));
      }
      const previews = el('div', 'knowledge-grid-3');
      for (const [label, content] of [
        ['基线版本', target.base_content],
        ['当前 Vault 版本', target.current_content],
        ['提案候选版本', target.candidate_content],
      ]) {
        if (content == null) continue;
        const box = el('div', 'knowledge-preview-box');
        box.append(el('h4', undefined, label));
        const pre = el('pre', 'knowledge-raw');
        pre.textContent = withoutManagedMetadataLines(content);
        box.append(pre);
        previews.append(box);
      }
      if (previews.childElementCount) section.append(previews);
      pane.append(section);
    }

    // Evidence observations and sources
    const evidence = el('section', 'knowledge-section');
    evidence.append(el('h3', undefined, '原始事实与证据（Observation）'));
    if (!detail.evidence?.length) evidence.append(el('p', 'knowledge-muted', '此提案没有证据观察。'));
    for (const observation of detail.evidence ?? []) {
      const box = el('div', 'knowledge-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'knowledge-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`evidence: ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'success' : 'warning'),
        el('span', 'knowledge-mono', observation.observation_id),
      );
      box.append(row);
      box.append(el('div', 'knowledge-evidence-statement', observation.statement));
      if (observation.body) {
        const pre = el('pre', 'knowledge-raw small');
        pre.textContent = observation.body;
        box.append(pre);
      }
      if (source) {
        const sourceRow = el('div', 'knowledge-meta-row');
        sourceRow.append(el('div', 'knowledge-muted', `来源 ${source.source_id} · ${source.kind} · ${source.status} · 捕获 ${formatTime(source.captured_at)}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
        const jump = sourceAssetJump(source);
        if (jump) sourceRow.append(jump);
        box.append(sourceRow);
      }
      evidence.append(box);
    }
    evidence.append(el('p', 'knowledge-muted', '以上是经过 Capture 落盘的原始观察；提案中的文件路径、风险与 Diff 是宿主校验后的确定性变更，不是模型对事实的声明。'));
    pane.append(evidence);

    if (detail.attention_issue_ids?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '关联待处理事项'));
      for (const issueId of detail.attention_issue_ids) {
        const button = el('button', 'knowledge-link-button', issueId);
        button.type = 'button';
        button.addEventListener('click', () => {
          state.tab = 'attention';
          readIssue(issueId);
          refreshIssues();
          repaint(true);
        });
        section.append(button);
      }
      pane.append(section);
    }

    // Actions
    const actions = el('div', 'knowledge-action-row');
    const busy = !!state.actionPending;
    const addAction = (label, className, handler) => {
      const button = el('button', `button ${className} small`, busy ? `${label}…` : label);
      button.type = 'button';
      button.disabled = busy;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    const decide = (action, label) => {
      sendAction(
        {
          type: 'decide_mind_space_proposal',
          ...spaceField(),
          proposal_id: proposal.proposal_id,
          action,
          expected_content_hash: proposal.content_hash,
          reason: `desktop ${action}`,
        },
        label,
        () => {
          refreshProposals();
          readProposal(proposal.proposal_id);
          if (state.tab === 'approvals') refreshProposals();
        },
      );
    };
    if (proposal.state === 'pending') {
      addAction('批准', 'primary', () => decide('approve', '批准提案'));
      addAction('拒绝', 'secondary', () => decide('reject', '拒绝提案'));
      addAction('暂缓', 'secondary', () => decide('defer', '暂缓提案'));
    } else if (proposal.state === 'approved') {
      addAction('提交应用', 'primary', () => {
        sendAction(
          {
            type: 'commit_mind_space_proposal',
            ...spaceField(),
            proposal_id: proposal.proposal_id,
            expected_content_hash: proposal.content_hash,
          },
          '提交提案',
          result => {
            refreshProposals();
            readProposal(proposal.proposal_id);
            if (result.status === 'applied' && result.node_id) {
              // Keep the proposal view; the graph/notes list refresh on next poll.
            }
          },
        );
      });
    } else if (proposal.state === 'deferred') {
      addAction('恢复', 'primary', () => decide('resume', '恢复提案'));
      addAction('拒绝', 'secondary', () => decide('reject', '拒绝提案'));
    } else if (proposal.state === 'conflicted') {
      addAction('放弃建议（拒绝）', 'secondary danger-outline', () => {
        confirmDialog({
          title: '放弃冲突提案',
          body: '将把该提案标记为已拒绝，并记录当前证据的抑制关系；不会修改 Vault 中的人工版本。',
          confirm: '放弃建议',
          danger: true,
        }).then(ok => { if (ok) decide('reject', '放弃冲突提案'); });
      });
      const keep = el('button', 'button ghost small', '保留人工版本');
      keep.type = 'button';
      keep.title = '不对 Vault 执行任何操作；可稍后重新评估来源证据。';
      keep.addEventListener('click', () => {
        state.banner = { tone: 'info', text: '已保留当前人工版本，未覆盖任何内容。冲突提案仍保留在列表中供后续审阅。' };
        repaint(true);
      });
      actions.append(keep);
      const recreate = el('button', 'button primary small',
        state.proposalReassessPending === proposal.proposal_id ? '重新评估中…' : '基于最新内容重新创建受控提案');
      recreate.type = 'button';
      recreate.disabled = !!state.actionPending || state.proposalReassessPending === proposal.proposal_id;
      recreate.title = '用该提案的原始证据在最新内容上重新运行 Organizer；生成的新提案仍需审批，不会自动覆盖人工版本。';
      recreate.addEventListener('click', () => {
        confirmDialog({
          title: '基于最新内容重新创建受控提案',
          body: '宿主会读取该提案持久化的原始证据，在当前 Vault 最新内容上重新运行 Organizer。新提案会进入常规审批流程；旧冲突提案不会覆盖任何人工内容。',
          confirm: '重新评估',
        }).then(ok => {
          if (!ok) return;
          sendAction(
            {
              type: 'reassess_mind_space_proposal',
              ...spaceField(),
              proposal_id: proposal.proposal_id,
              expected_content_hash: proposal.content_hash,
            },
            '重新评估冲突提案',
            result => {
              if (result.status === 'accepted') {
                state.proposalReassessPending = proposal.proposal_id;
                state.banner = { tone: 'info', text: '已提交重新评估请求；结果将异步返回。' };
              }
            },
          );
        });
      });
      actions.append(recreate);
    } else if (proposal.state === 'applied') {
      actions.append(el('span', 'knowledge-muted', `已应用 · 修订 ${(detail.commit?.revision_ids ?? []).join(', ') || '-'}`));
    }
    if (actions.childElementCount) pane.append(actions);

    if (detail.events?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '审批与提交历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'knowledge-event-row');
        row.append(
          el('span', 'knowledge-mono', formatTime(event.at)),
          badge(event.action, 'muted'),
          el('span', 'knowledge-muted', `${event.actor || '-'}${event.detail ? ` · ${JSON.stringify(event.detail)}` : ''}`),
        );
        section.append(row);
      }
      pane.append(section);
    }
    return pane;
  }

  // ------------------------------------------------------------- attention

  function renderAttention(status) {
    const wrap = el('div', 'knowledge-attention');
    const filterBar = el('div', 'entry-tabs knowledge-filter-tabs');
    filterBar.setAttribute('role', 'tablist');
    for (const [id, label] of ISSUE_FILTERS) {
      const button = el('button', 'entry-tab', label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.issueFilter === id));
      button.dataset.tab = id;
      button.addEventListener('click', () => {
        if (state.issueFilter === id) return;
        state.issueFilter = id;
        state.issuesLoaded = false;
        state.selectedIssueId = null;
        state.issueDetail = null;
        refreshIssues();
        repaint(true);
      });
      filterBar.append(button);
    }
    wireTabs(filterBar);
    wrap.append(filterBar);
    wrap.append(el('p', 'knowledge-muted', '暂缓（defer）与冲突（conflict）的 Organizer 评估在此持久保存；no_op 不会成为待处理工作。证据引用指向原始 Observation 与 Source，不依赖已结束的 Dream Worker。'));
    if (state.issuesError) wrap.append(errorLine(state.issuesError, 'review'));
    const layout = el('div', 'knowledge-split');
    const list = el('div', 'knowledge-issue-list');
    if (state.issuesLoading && !state.issues.length) list.append(el('div', 'knowledge-empty', '正在读取待处理事项…'));
    if (!state.issuesLoading && !state.issues.length) list.append(el('div', 'knowledge-empty', '当前筛选下没有待处理事项。'));
    for (const issue of state.issues) {
      const selected = issue.issue_id === state.selectedIssueId;
      const row = el('button', `knowledge-issue-row${selected ? ' selected' : ''}`);
      row.type = 'button';
      row.setAttribute('aria-current', String(selected));
      const head = el('div', 'knowledge-proposal-row-head');
      head.append(badge(issue.status, toneForStatus(issue.status)), badge(issue.kind, issue.kind === 'conflict' ? 'error' : 'warning'));
      row.append(head);
      row.append(el('strong', 'knowledge-issue-reason', issue.reason || '(无原因)'));
      if (issue.node_path) row.append(el('span', 'knowledge-node-path', issue.node_path));
      row.append(el('span', 'knowledge-muted', `证据 ${issue.observation_count} · 来源 ${issue.source_count} · ${formatTime(issue.updated_at)}`));
      row.addEventListener('click', () => {
        readIssue(issue.issue_id);
        repaint(true);
      });
      list.append(row);
    }
    layout.append(list);
    layout.append(renderIssueDetailBody());
    wrap.append(layout);
    return wrap;
  }

  function renderIssueDetailBody() {
    const pane = el('div', 'knowledge-detail-body');
    if (state.issueLoading && !state.issueDetail) {
      pane.append(el('div', 'knowledge-empty', '正在读取待处理详情…'));
      return pane;
    }
    if (state.issueError) pane.append(errorLine(state.issueError, 'review'));
    const detail = state.issueDetail;
    if (!detail) {
      pane.append(el('div', 'knowledge-empty', '选择左侧待处理事项查看原因、涉及知识与证据。'));
      return pane;
    }
    const issue = detail.issue;
    const head = el('div', 'knowledge-detail-head');
    const titleWrap = el('div');
    titleWrap.append(el('h2', undefined, `${issue.kind} · ${issue.issue_id}`));
    const meta = el('div', 'knowledge-meta-row');
    meta.append(
      badge(issue.status, toneForStatus(issue.status)),
      el('span', 'knowledge-muted', `修订 ${issue.revision} · 首次 ${formatTime(issue.created_at)} · 更新 ${formatTime(issue.updated_at)}`),
    );
    titleWrap.append(meta);
    head.append(titleWrap);
    pane.append(head);

    if (issue.reason) pane.append(el('div', 'knowledge-issue-reason-line', `原因：${issue.reason}`));
    if (detail.node) {
      const nodeRow = el('div', 'knowledge-linked-node');
      nodeRow.append(
        el('span', 'knowledge-muted', '涉及知识：'),
        el('strong', undefined, detail.node.title),
        el('span', 'knowledge-node-path', detail.node.path),
      );
      const open = el('button', 'button ghost small', '打开笔记');
      open.type = 'button';
      open.addEventListener('click', () => {
        state.tab = 'notes';
        state.selectedNodeId = detail.node.node_id;
        readNode(detail.node.node_id);
        refreshNodes();
        repaint(true);
      });
      nodeRow.append(open);
      pane.append(nodeRow);
    }

    const evidence = el('section', 'knowledge-section');
    evidence.append(el('h3', undefined, '涉及证据（原始 Observation）'));
    if (!detail.observations?.length) evidence.append(el('p', 'knowledge-muted', '证据观察已不可用或已被遗忘。'));
    for (const observation of detail.observations ?? []) {
      const box = el('div', 'knowledge-evidence');
      const source = (detail.sources ?? []).find(item => item.source_id === observation.source_id);
      const row = el('div', 'knowledge-meta-row');
      row.append(
        badge(observation.status, toneForStatus(observation.status)),
        badge(`evidence: ${source?.evidence_level ?? 'unknown'}`, source?.evidence_level === 'observed' ? 'success' : 'warning'),
        el('span', 'knowledge-mono', observation.observation_id),
      );
      box.append(row);
      box.append(el('div', 'knowledge-evidence-statement', observation.statement));
      if (observation.body) {
        const pre = el('pre', 'knowledge-raw small');
        pre.textContent = observation.body;
        box.append(pre);
      }
      if (source) {
        box.append(el('div', 'knowledge-muted', `来源 ${source.source_id} · ${source.kind} · ${source.status} · ${formatTime(source.captured_at)}${source.verification_note ? ` · ${source.verification_note}` : ''}`));
      }
      evidence.append(box);
    }
    pane.append(evidence);

    if (detail.reassessment_proposal_ids?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '重新评估产生的提案'));
      for (const proposalId of detail.reassessment_proposal_ids) {
        const button = el('button', 'knowledge-link-button', proposalId);
        button.type = 'button';
        button.addEventListener('click', () => {
          state.tab = 'approvals';
          state.propFilter = 'all';
          readProposal(proposalId);
          refreshProposals();
          repaint(true);
        });
        section.append(button);
      }
      pane.append(section);
    }

    const actions = el('div', 'knowledge-action-row');
    const busy = !!state.actionPending || issue.status === 'reassessing';
    const issueAction = (action, label) => {
      sendAction(
        {
          type: 'decide_mind_space_issue',
          ...spaceField(),
          issue_id: issue.issue_id,
          issue_revision: issue.revision,
          action,
          reason: `desktop ${action}`,
        },
        label,
        () => {
          refreshIssues();
          readIssue(issue.issue_id);
        },
      );
    };
    const add = (label, className, handler, disabled = false, busyEllipsis = true) => {
      const button = el('button', `button ${className} small`, busy && busyEllipsis ? `${label}…` : label);
      button.type = 'button';
      button.disabled = busy || disabled;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    if (issue.status === 'reassessing') {
      actions.append(el('span', 'knowledge-warning', '正在重新评估中；结果将在完成后显示，不依赖本地内存。'));
    } else {
      if (issue.status !== 'resolved') add('标记已解决', 'primary', () => issueAction('resolve', '解决待处理事项'));
      if (issue.status !== 'deferred') add('暂缓', 'secondary', () => issueAction('defer', '暂缓待处理事项'));
      if (issue.status !== 'ignored') add('忽略', 'secondary', () => issueAction('ignore', '忽略待处理事项'));
      if (['resolved', 'ignored', 'deferred'].includes(issue.status)) add('重新打开', 'secondary', () => issueAction('reopen', '重新打开待处理事项'));
      add('重新评估', 'secondary', () => {
        sendAction(
          {
            type: 'reassess_mind_space_issue',
            ...spaceField(),
            issue_id: issue.issue_id,
            issue_revision: issue.revision,
          },
          '重新评估',
          () => {
            refreshIssues();
            readIssue(issue.issue_id);
          },
        );
      }, false, false);
    }
    pane.append(actions);

    if (detail.events?.length) {
      const section = el('section', 'knowledge-section');
      section.append(el('h3', undefined, '审计历史'));
      for (const event of [...detail.events].reverse()) {
        const row = el('div', 'knowledge-event-row');
        row.append(
          el('span', 'knowledge-mono', formatTime(event.at)),
          badge(event.action, 'muted'),
          el('span', 'knowledge-muted', `${event.actor || '-'}${event.detail ? ` · ${JSON.stringify(event.detail)}` : ''}`),
        );
        section.append(row);
      }
      pane.append(section);
    }
    return pane;
  }

  // ------------------------------------------------------------- graph

  function renderGraph(status) {
    const wrap = el('div', 'knowledge-graph');
    const toolbar = el('div', 'knowledge-toolbar');
    const filterLabel = el('label', 'knowledge-form-field inline');
    filterLabel.append(el('span', undefined, '关系类型'));
    const select = el('select', 'knowledge-select');
    const types = new Set();
    for (const edge of state.graph?.edges ?? []) {
      if (edge.kind === 'relation' && edge.relation_type) types.add(edge.relation_type);
    }
    const options = [['all', '全部（含 Wikilink）'], ['relation', '全部 MKP Relation'], ['wikilink', '仅 Wikilink 导航'], ...Array.from(types).sort().map(type => [type, `Relation: ${type}`])];
    for (const [value, label] of options) {
      const option = el('option', undefined, label);
      option.value = value;
      if (state.graphType === value) option.selected = true;
      select.append(option);
    }
    select.addEventListener('change', () => {
      state.graphType = select.value;
      repaint(true);
    });
    filterLabel.append(select);
    toolbar.append(filterLabel);
    const refresh = el('button', 'button secondary small', '刷新图谱');
    refresh.type = 'button';
    refresh.addEventListener('click', () => {
      state.graphQuery = null;
      refreshGraph();
      repaint(true);
    });
    toolbar.append(refresh);
    wrap.append(toolbar);
    wrap.append(el('p', 'knowledge-muted', 'Wikilink 是导航关系（虚线），MKP Relation 是正式语义关系（实线并按类型着色）；两者不会互相提升。已删除/遗忘的节点和边由宿主排除。'));
    if (state.graphError) wrap.append(errorLine(state.graphError, 'graph'));
    if (state.graphLoading && !state.graph) {
      wrap.append(el('div', 'knowledge-empty', '正在读取知识图谱…'));
      return wrap;
    }
    if (!state.graph) {
      wrap.append(el('div', 'knowledge-empty', '暂无图谱数据。'));
      return wrap;
    }
    const graph = state.graph;
    if (graph.truncated) {
      wrap.append(el('div', 'knowledge-warning', `图谱已按上限截断：显示 ${graph.nodes.length}/${graph.total_nodes} 节点、${graph.edges.length}/${graph.total_edges} 边。`));
    }
    const layout = computeGraphLayout(graph.nodes, graph.edges, 920, 540);
    const filteredEdges = (graph.edges ?? []).filter(edge => {
      if (state.graphType === 'all') return true;
      if (state.graphType === 'wikilink') return edge.kind === 'wikilink';
      if (state.graphType === 'relation') return edge.kind === 'relation';
      return edge.kind === 'relation' && edge.relation_type === state.graphType;
    });
    const body = el('div', 'knowledge-graph-layout');
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 920 540');
    svg.setAttribute('class', 'knowledge-graph-svg');
    svg.setAttribute('role', 'img');
    svg.setAttribute('aria-label', '知识图谱');
    const positions = layout.positions;
    const selectedId = state.graphSelected;
    const neighborIds = new Set();
    if (selectedId) {
      neighborIds.add(selectedId);
      for (const edge of filteredEdges) {
        if (edge.from_node_id === selectedId) neighborIds.add(edge.to_node_id);
        if (edge.to_node_id === selectedId) neighborIds.add(edge.from_node_id);
      }
    }
    for (const edge of filteredEdges) {
      const from = positions.get(edge.from_node_id);
      const to = positions.get(edge.to_node_id);
      if (!from || !to) continue;
      const line = document.createElementNS('http://www.w3.org/2000/svg', 'line');
      line.setAttribute('x1', String(from.x));
      line.setAttribute('y1', String(from.y));
      line.setAttribute('x2', String(to.x));
      line.setAttribute('y2', String(to.y));
      const active = selectedId && (edge.from_node_id === selectedId || edge.to_node_id === selectedId);
      line.setAttribute('class', `kg-edge kg-edge-${edge.kind}${edge.kind === 'relation' ? ` kg-type-${edge.relation_type}` : ''}${active ? ' active' : ''}`);
      const title = document.createElementNS('http://www.w3.org/2000/svg', 'title');
      title.textContent = edge.kind === 'relation'
        ? `${edge.relation_type}${edge.status ? ` (${edge.status})` : ''}: ${edge.from_node_id} → ${edge.to_node_id}${edge.sources?.length ? ` · 来源 ${edge.sources.join(', ')}` : ''}`
        : `Wikilink 导航: ${edge.from_node_id} → ${edge.to_node_id}`;
      line.append(title);
      svg.append(line);
    }
    for (const node of graph.nodes) {
      const pos = positions.get(node.node_id);
      if (!pos) continue;
      const group = document.createElementNS('http://www.w3.org/2000/svg', 'g');
      const selected = node.node_id === selectedId;
      const dim = selectedId && !neighborIds.has(node.node_id);
      group.setAttribute('class', `kg-node${selected ? ' selected' : ''}${dim ? ' dim' : ''}`);
      group.setAttribute('transform', `translate(${pos.x.toFixed(1)},${pos.y.toFixed(1)})`);
      group.setAttribute('tabindex', '0');
      group.setAttribute('role', 'button');
      group.setAttribute('aria-label', `${node.title} (${node.path})`);
      const circle = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
      circle.setAttribute('r', String(6 + Math.min(8, Number(pos.degree) || 0)));
      group.append(circle);
      const label = document.createElementNS('http://www.w3.org/2000/svg', 'text');
      label.setAttribute('x', '10');
      label.setAttribute('y', '4');
      label.textContent = node.title.length > 16 ? `${node.title.slice(0, 16)}…` : node.title;
      group.append(label);
      const title = document.createElementNS('http://www.w3.org/2000/svg', 'title');
      title.textContent = `${node.title}\n${node.path}\n${node.node_type} · ${node.status} · ${node.trust}`;
      group.append(title);
      const choose = () => {
        state.graphSelected = state.graphSelected === node.node_id ? null : node.node_id;
        repaint(true);
      };
      group.addEventListener('click', choose);
      group.addEventListener('keydown', event => {
        if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); choose(); }
      });
      svg.append(group);
    }
    body.append(svg);

    const side = el('aside', 'knowledge-graph-side');
    const selectedNode = graph.nodes.find(node => node.node_id === state.graphSelected);
    if (!selectedNode) {
      side.append(el('h3', undefined, '图谱统计'));
      side.append(el('p', undefined, `节点 ${graph.nodes.length}/${graph.total_nodes}`));
      side.append(el('p', undefined, `边 ${filteredEdges.length}/${graph.edges.length}（图谱总计 ${graph.total_edges}）`));
      const relationCount = (graph.edges ?? []).filter(edge => edge.kind === 'relation').length;
      const wikilinkCount = (graph.edges ?? []).filter(edge => edge.kind === 'wikilink').length;
      side.append(el('p', undefined, `MKP Relation ${relationCount} · Wikilink ${wikilinkCount}`));
      side.append(el('p', 'knowledge-muted', '点击节点高亮邻居并查看关系与来源。'));
    } else {
      const head = el('div', 'knowledge-graph-node-head');
      head.append(el('h3', undefined, selectedNode.title), badge(selectedNode.status, toneForStatus(selectedNode.status)));
      side.append(head);
      side.append(el('div', 'knowledge-node-path', selectedNode.path));
      side.append(el('div', 'knowledge-meta-row', undefined));
      side.lastChild.append(badge(selectedNode.node_type, 'accent'), badge(selectedNode.trust, 'muted'), el('span', 'knowledge-muted', selectedNode.revision_id));
      const open = el('button', 'button primary small', '打开笔记');
      open.type = 'button';
      open.addEventListener('click', () => {
        state.tab = 'notes';
        state.selectedNodeId = selectedNode.node_id;
        readNode(selectedNode.node_id);
        refreshNodes();
        repaint(true);
      });
      side.append(open);
      const edges = filteredEdges.filter(edge => edge.from_node_id === selectedNode.node_id || edge.to_node_id === selectedNode.node_id);
      side.append(el('h4', undefined, `关联（${edges.length}）`));
      if (!edges.length) side.append(el('p', 'knowledge-muted', '没有符合当前筛选的关系。'));
      for (const edge of edges) {
        const otherId = edge.from_node_id === selectedNode.node_id ? edge.to_node_id : edge.from_node_id;
        const other = graph.nodes.find(node => node.node_id === otherId);
        const row = el('button', 'knowledge-graph-edge-row');
        row.type = 'button';
        row.append(
          badge(edge.kind === 'wikilink' ? 'wikilink（导航）' : edge.relation_type, edge.kind === 'wikilink' ? 'muted' : 'accent'),
          el('span', undefined, `${edge.from_node_id === selectedNode.node_id ? '→' : '←'} ${other?.title || otherId}`),
        );
        if (edge.sources?.length) row.append(el('span', 'knowledge-muted', `来源 ${edge.sources.join(', ')}`));
        if (edge.dangling) row.append(badge('dangling', 'warning'));
        row.addEventListener('click', () => {
          state.graphSelected = otherId;
          repaint(true);
        });
        side.append(row);
      }
    }
    body.append(side);
    wrap.append(body);
    return wrap;
  }

  function computeGraphLayout(nodes, edges, width, height) {
    const positions = new Map();
    const n = nodes.length;
    const index = new Map(nodes.map((node, i) => [node.node_id, i]));
    const degree = new Map(nodes.map(node => [node.node_id, 0]));
    for (const edge of edges) {
      degree.set(edge.from_node_id, (degree.get(edge.from_node_id) ?? 0) + 1);
      degree.set(edge.to_node_id, (degree.get(edge.to_node_id) ?? 0) + 1);
    }
    const xs = new Float64Array(n);
    const ys = new Float64Array(n);
    const cx = width / 2;
    const cy = height / 2;
    for (let i = 0; i < n; i += 1) {
      const angle = (i / Math.max(1, n)) * Math.PI * 2;
      const radius = Math.min(width, height) * (0.22 + 0.22 * ((i * 7) % 11) / 10);
      xs[i] = cx + Math.cos(angle) * radius;
      ys[i] = cy + Math.sin(angle) * radius;
    }
    const adjacency = [];
    for (const edge of edges) {
      const a = index.get(edge.from_node_id);
      const b = index.get(edge.to_node_id);
      if (a != null && b != null && a !== b) adjacency.push([a, b]);
    }
    const iterations = n > 180 ? 20 : 70;
    for (let step = 0; step < iterations; step += 1) {
      const dx = new Float64Array(n);
      const dy = new Float64Array(n);
      // Repulsion (bounded: default graph is <= 120 nodes).
      for (let i = 0; i < n; i += 1) {
        for (let j = i + 1; j < n; j += 1) {
          let vx = xs[i] - xs[j];
          let vy = ys[i] - ys[j];
          let dist2 = vx * vx + vy * vy;
          if (dist2 < 1) { vx = (i - j) || 1; vy = 1; dist2 = 2; }
          const force = 900 / dist2;
          const dist = Math.sqrt(dist2);
          const fx = (vx / dist) * force;
          const fy = (vy / dist) * force;
          dx[i] += fx; dy[i] += fy;
          dx[j] -= fx; dy[j] -= fy;
        }
      }
      // Spring attraction on edges.
      for (const [a, b] of adjacency) {
        const vx = xs[b] - xs[a];
        const vy = ys[b] - ys[a];
        const dist = Math.sqrt(vx * vx + vy * vy) || 1;
        const force = (dist - 85) * 0.015;
        const fx = (vx / dist) * force;
        const fy = (vy / dist) * force;
        dx[a] += fx; dy[a] += fy;
        dx[b] -= fx; dy[b] -= fy;
      }
      // Weak centering and bounds.
      for (let i = 0; i < n; i += 1) {
        dx[i] += (cx - xs[i]) * 0.004;
        dy[i] += (cy - ys[i]) * 0.004;
        const damping = 0.35;
        xs[i] = Math.max(40, Math.min(width - 90, xs[i] + dx[i] * damping));
        ys[i] = Math.max(30, Math.min(height - 30, ys[i] + dy[i] * damping));
      }
    }
    nodes.forEach((node, i) => {
      positions.set(node.node_id, { x: xs[i], y: ys[i], degree: degree.get(node.node_id) ?? 0 });
    });
    return { positions };
  }

  // ------------------------------------------------------------- usage & maintenance

  function metaRow(...children) {
    const row = el('div', 'knowledge-meta-row');
    for (const child of children) row.append(child);
    return row;
  }

  function dataTable(headers, rows) {
    const table = el('div', 'knowledge-data-table');
    const head = el('div', 'knowledge-data-row knowledge-data-head');
    for (const header of headers) {
      const [label, numeric] = Array.isArray(header) ? header : [header, false];
      head.append(el('span', `knowledge-data-cell${numeric ? ' numeric' : ''}`, label));
    }
    table.append(head);
    for (const row of rows) {
      const line = el('div', 'knowledge-data-row');
      for (const cell of row) {
        if (cell instanceof Node) line.append(cell);
        else line.append(el('span', 'knowledge-data-cell', cell == null ? '-' : String(cell)));
      }
      table.append(line);
    }
    return table;
  }

  function kvRow(label, value) {
    const row = el('div', 'knowledge-kv');
    row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
    return row;
  }

  function renderUsage() {
    const wrap = el('div', 'knowledge-maintenance');
    const card = el('div', 'entry-card knowledge-card');
    const head = el('div', 'knowledge-card-head');
    head.append(el('h2', undefined, 'Token 与成本'));
    const toolbar = el('div', 'knowledge-toolbar');
    const select = el('select', 'knowledge-select');
    select.setAttribute('aria-label', '用量时间范围');
    for (const [id, label] of USAGE_RANGES) {
      const option = el('option', undefined, label);
      option.value = id;
      option.selected = state.usageRange === id;
      select.append(option);
    }
    select.addEventListener('change', () => {
      state.usageRange = select.value;
      refreshUsage();
      repaint(true);
    });
    const refresh = el('button', 'button secondary small', state.usageLoading ? '读取中…' : '刷新用量');
    refresh.type = 'button';
    refresh.disabled = state.usageLoading || !!state.usageQuery;
    refresh.addEventListener('click', () => { refreshUsage(); repaint(true); });
    toolbar.append(el('span', 'knowledge-field-label', '时间范围'), select, refresh);
    head.append(toolbar);
    card.append(head);
    card.append(el('p', 'knowledge-muted', '对话任务与知识空间后台整理共用同一模型用量记录；未配置单价的调用不估算费用。'));
    if (state.usageError) card.append(errorLine(state.usageError, 'maintenance'));
    if (!state.usage) {
      if (!state.usageLoading) card.append(el('p', 'knowledge-muted', '尚未读取用量账本。'));
      wrap.append(card);
      return wrap;
    }
    const usage = state.usage;
    if (!usage.ledger_present) {
      card.append(el('div', 'knowledge-warning', '本机尚未找到会话账本数据库；没有可展示的模型请求记录。'));
    }
    const usageDiag = el('details', 'ms-diag-details');
    usageDiag.append(el('summary', 'ms-diag-summary', `统计区间：${usage.since ? formatTime(usage.since) : '不限'} 至 ${usage.until ? formatTime(usage.until) : '现在'}（查看账本详情）`));
    for (const [label, value] of [
      ['统计生成时间', formatTime(usage.generated_at)],
      ['本地用量账本', usage.ledger_present ? '已建立' : '尚未生成'],
    ]) {
      usageDiag.append(kvRow(label, value));
    }
    card.append(usageDiag);
    const total = usage.total ?? {};
    const cached = total.cached_input_tokens;
    const freshInput = cached == null
      ? '暂无计量'
      : formatCount(Math.max(0, Number(total.input_tokens ?? 0) - Number(cached)));
    const totals = el('div', 'knowledge-usage-total');
    for (const [label, value] of [
      ['请求次数', formatCount(total.requests)],
      ['输入 Token', formatCount(total.input_tokens)],
      ['新增输入 Token', freshInput],
      ['输出 Token', formatCount(total.output_tokens)],
      ['缓存输入 Token', cached == null ? '未知' : formatCount(cached)],
      ['推理输出 Token', total.reasoning_tokens == null ? '未知' : formatCount(total.reasoning_tokens)],
      ['预估费用', formatCostMicros(total.cost_usd_micros, total.priced_requests, total.requests)],
      ['失败 / 未计量请求', `${formatCount(total.failed_requests)} / ${formatCount(total.unmeasured_requests)}`],
      ['重试次数', formatCount(total.retries)],
      ['累计请求耗时', `${formatCount(total.total_latency_ms)} ms`],
    ]) {
      const tile = el('div', 'knowledge-stat');
      tile.append(el('span', 'knowledge-stat-label', label), el('span', 'knowledge-stat-value', value));
      totals.append(tile);
    }
    card.append(totals);
    if (total.cost_usd_micros != null) {
      card.append(el('p', 'knowledge-muted', '费用为按配置的模型定价对已计价请求的估算，不是 Provider 实际账单；缓存折扣、计费阶梯与海外税费可能不同。'));
    } else if (Number(total.requests ?? 0) > 0) {
      card.append(el('p', 'knowledge-muted', '未配置模型定价或没有任何已计价请求，因此费用显示为未知，而不是零成本。'));
    }

    const lanes = usage.lanes ?? [];
    card.append(el('h3', undefined, '按功能分类'));
    if (!lanes.length) {
      card.append(el('p', 'knowledge-muted', '该时间范围内没有模型请求记录。'));
    } else {
      card.append(dataTable(
        ['通道', ['请求', true], ['输入', true], ['输出', true], ['缓存输入', true], ['推理', true], ['费用', true], ['失败/未计量', true], ['重试', true]],
        lanes.map(lane => [
          `${LANE_LABELS[lane.kind] ?? lane.kind}（${lane.kind}）`,
          formatCount(lane.requests),
          formatCount(lane.input_tokens),
          formatCount(lane.output_tokens),
          lane.cached_input_tokens == null ? '未知' : formatCount(lane.cached_input_tokens),
          lane.reasoning_tokens == null ? '未知' : formatCount(lane.reasoning_tokens),
          formatCostMicros(lane.cost_usd_micros, lane.priced_requests, lane.requests),
          `${formatCount(lane.failed_requests)} / ${formatCount(lane.unmeasured_requests)}`,
          formatCount(lane.retries),
        ]),
      ));
    }

    const providers = usage.by_provider ?? [];
    if (providers.length) {
      card.append(el('h3', undefined, '按 Provider'));
      card.append(dataTable(
        ['Provider', ['请求', true], ['输入', true], ['输出', true], ['缓存输入', true], ['推理', true], ['费用', true], ['已计价', true]],
        providers.map(group => [
          group.key,
          formatCount(group.requests),
          formatCount(group.input_tokens),
          formatCount(group.output_tokens),
          group.cached_input_tokens == null ? '未知' : formatCount(group.cached_input_tokens),
          group.reasoning_tokens == null ? '未知' : formatCount(group.reasoning_tokens),
          formatCostMicros(group.cost_usd_micros, group.priced_requests, group.requests),
          formatCount(group.priced_requests),
        ]),
      ));
    }
    const models = usage.by_model ?? [];
    if (models.length) {
      card.append(el('h3', undefined, '按 Model'));
      card.append(dataTable(
        ['Model', ['请求', true], ['输入', true], ['输出', true], ['缓存输入', true], ['推理', true], ['费用', true]],
        models.map(group => [
          group.key,
          formatCount(group.requests),
          formatCount(group.input_tokens),
          formatCount(group.output_tokens),
          group.cached_input_tokens == null ? '未知' : formatCount(group.cached_input_tokens),
          group.reasoning_tokens == null ? '未知' : formatCount(group.reasoning_tokens),
          formatCostMicros(group.cost_usd_micros, group.priced_requests, group.requests),
        ]),
      ));
    }
    wrap.append(card);
    return wrap;
  }

  function renderCutover(status) {
    const card = el('div', 'entry-card knowledge-card');
    const head = el('div', 'knowledge-card-head');
    head.append(el('h2', undefined, '记忆后端切换'));
    const refresh = el('button', 'button secondary small', state.cutoverLoading ? '预检中…' : '重新预检');
    refresh.type = 'button';
    refresh.disabled = state.cutoverLoading || !!state.cutoverQuery || !!state.maintenancePending;
    refresh.addEventListener('click', () => { refreshCutover(); repaint(true); });
    head.append(refresh);
    card.append(head);
    card.append(el('p', 'knowledge-muted', '可在「知识空间」与「原有记忆」之间随时切换；两边数据都会保留，不会丢失。'));
    const route = state.cutoverView?.status ?? {};
    const backend = route.backend ?? status.backend;
    const switchEnabled = route.mindspace_enabled ?? status.enabled;
    const reason = route.reason ?? status.reason;
    if (backend !== 'mindspace' || !status.initialized) {
      card.append(el('div', 'knowledge-warning', `当前知识后端：${CUTOVER_TARGET_LABELS[backend] ?? backend}${reason ? `（${reason}）` : ''}。启用前可先查看下方预检与阻断原因；未启用时不会写入 MindSpace。`));
    }
    for (const [label, value] of [
      ['当前模式', backend === 'mindspace' ? '知识空间（已启用）' : (CUTOVER_TARGET_LABELS[backend] ?? backend)],
      ['笔记与资料目录', route.vault_path || status.vault_path || status.active_space?.vault_path || '-'],
    ]) {
      card.append(kvRow(label, value));
    }
    const maintPathsDiag = el('details', 'ms-diag-details');
    maintPathsDiag.append(el('summary', 'ms-diag-summary', '查看底层路径与空间标识（排查问题用）'));
    for (const [label, value] of [
      ['知识空间开关', switchEnabled ? '已开启' : '已关闭'],
      ['原有记忆目录', route.legacy_memory_dir || '-'],
      ['索引状态目录', route.state_path || status.state_path || '-'],
      ['空间 ID', route.space_id || status.selected_space_id || status.active_space_id || status.active_space?.space_id || '-'],
    ]) {
      maintPathsDiag.append(kvRow(label, value));
    }
    card.append(maintPathsDiag);
    if (state.cutoverError) card.append(errorLine(state.cutoverError, 'maintenance'));
    const view = state.cutoverView;
    if (!view && !state.cutoverLoading) {
      card.append(el('p', 'knowledge-muted', '尚未完成切换预检。'));
    }
    if (view) {
      const preflight = view.preflight ?? {};
      const enabling = (preflight.direction ?? 'to_mind_space') === 'to_mind_space';
      const cutoverStatus = view.status ?? {};
      card.append(el('h3', undefined, enabling ? '启用 MindSpace 预检' : '回滚到 Legacy Memory 预检'));
      card.append(metaRow(
        badge(preflight.ok ? '预检通过' : '预检阻断', preflight.ok ? 'success' : 'error'),
        el('span', 'knowledge-muted', `${CUTOVER_TARGET_LABELS[preflight.current_backend] ?? preflight.current_backend} → ${CUTOVER_TARGET_LABELS[preflight.requested_backend] ?? preflight.requested_backend}${preflight.already_in_target ? '（已在目标状态）' : ''}`),
      ));
      for (const [label, value] of [
        ['待确认提案', formatCount(preflight.pending_proposals)],
        ['数据保留检查', preflight.mindspace_data_preserved && preflight.rollback_path_available ? '切换后两边数据均保留，可随时切回' : '请查看下方诊断明细'],
      ]) {
        card.append(kvRow(label, value));
      }
      const preflightDiag = el('details', 'ms-diag-details');
      preflightDiag.append(el('summary', 'ms-diag-summary', '查看高级预检诊断（Schema / 事务队列 / 配置文件）'));
      for (const [label, value] of [
        ['配置文件', preflight.config_path || cutoverStatus.config_path || '-'],
        ['配置有效 / 已初始化', `${preflight.config_valid ? '是' : '否'} / ${preflight.mindspace_initialized ? '是' : '否'}`],
        ['索引状态 / Schema', `${preflight.index_status || '-'} / v${preflight.state_schema_version ?? '-'}`],
        ['待导入观测', formatCount(preflight.pending_observations)],
        ['未完成写入事务', `${formatCount(preflight.pending_commit_intents)}（关键 ${formatCount(preflight.critical_commit_intents)}）`],
        ['待同步删除 / 外部采纳', `${formatCount(preflight.pending_tombstones)} / ${formatCount(preflight.pending_adoptions)}`],
        ['进行中的视觉分析 / 资料导入', `${formatCount(preflight.visual_in_flight)} / ${formatCount(preflight.asset_imports_in_flight)}`],
        ['活跃作用域锁', formatCount(preflight.active_scope_leases)],
      ]) {
        preflightDiag.append(kvRow(label, value));
      }
      card.append(preflightDiag);
      const blockers = preflight.blockers ?? [];
      for (const blocker of blockers) recordDiagnostic('cutover-blocker', blocker);
      if (blockers.length) card.append(el('div', 'knowledge-error', `预检发现 ${blockers.length} 项阻断，请先处理配置或目标数据后重试。`));
      const warnings = preflight.warnings ?? [];
      for (const warning of warnings) recordDiagnostic('cutover-warning', warning);
      if (warnings.length) card.append(el('div', 'knowledge-warning', `预检提示 ${warnings.length} 项，操作前请留意。`));
      const pending = state.maintenancePending?.kind === 'cutover';
      const apply = el('button', `button ${enabling ? 'primary' : 'danger'} small`,
        pending ? `${state.maintenancePending.label}中…` : enabling ? '启用 MindSpace' : '回滚到 Legacy Memory');
      apply.type = 'button';
      apply.disabled = !!pending || !preflight.ok;
      if (!preflight.ok) apply.title = '预检存在阻断项，无法切换。';
      apply.addEventListener('click', () => applyCutover());
      card.append(apply);
    }
    if (state.cutoverOutcome) {
      card.append(el('h3', undefined, '最近一次切换结果'));
      const outcome = state.cutoverOutcome;
      if (outcome.error) {
        recordDiagnostic('cutover-outcome', outcome.error);
        card.append(el('div', 'knowledge-error', '切换未完成，当前后端保持不变；请稍后重试。'));
      } else {
        card.append(metaRow(
          badge(outcome.status || 'unknown', outcome.status === 'failed' ? 'error' : 'success'),
          el('span', 'knowledge-muted', `${CUTOVER_TARGET_LABELS[outcome.backend_from] ?? outcome.backend_from} → ${CUTOVER_TARGET_LABELS[outcome.backend_to] ?? outcome.backend_to}`),
        ));
        for (const [label, value] of [
          ['配置文件', outcome.config_path || '-'],
          ['配置哈希', `${outcome.config_hash_before || '-'} → ${outcome.config_hash_after || '-'}`],
          ['切换日志', outcome.journal_path || '-'],
          ['Legacy 数据保留', outcome.legacy_data_preserved ? '是' : '否'],
          ['MindSpace 数据保留', outcome.mindspace_data_preserved ? '是' : '否'],
        ]) {
          card.append(kvRow(label, value));
        }
        for (const warning of outcome.warnings ?? []) {
          card.append(el('div', 'knowledge-warning', `提示：${warning}`));
        }
      }
    }
    return card;
  }

  function renderBackups() {
    const card = el('div', 'entry-card knowledge-card');
    const head = el('div', 'knowledge-card-head');
    head.append(el('h2', undefined, '一致备份与恢复'));
    const create = el('button', 'button primary small',
      state.maintenancePending?.kind === 'backup_create' ? '正在创建备份…' : '创建备份');
    create.type = 'button';
    create.disabled = !!state.maintenancePending || state.backupsLoading;
    create.addEventListener('click', () => createBackup());
    head.append(create);
    card.append(head);
    card.append(el('p', 'knowledge-muted', '备份使用 SQLite 在线快照与 manifest 哈希校验，保存到 MindSpace State 目录下的 backups/；恢复前会预检目标数据、磁盘空间与 Forget 复活风险，现有数据会移位保留（displaced）。'));
    if (state.backupsError) card.append(errorLine(state.backupsError, 'maintenance'));
    if (state.backupsLoading && !state.backupsLoaded) {
      card.append(el('p', 'knowledge-muted', '正在读取备份列表…'));
    } else if (state.backupsLoaded && !state.backups.length) {
      card.append(el('p', 'knowledge-muted', '尚未创建任何备份。'));
    }
    if (state.backups.length) {
      const rows = state.backups.map(backup => {
        const actions = el('div', 'knowledge-data-actions');
        const verify = el('button', 'button secondary small', state.backupVerify?.loading && state.backupVerify.backup_id === backup.backup_id ? '校验中…' : '校验');
        verify.type = 'button';
        verify.disabled = !!state.backupVerifyQuery || !!state.maintenancePending;
        verify.addEventListener('click', () => { verifyBackup(backup.backup_id); repaint(true); });
        const restore = el('button', 'button secondary small', '恢复预检');
        restore.type = 'button';
        restore.disabled = !!state.maintenancePending || state.restoreLoading;
        restore.addEventListener('click', () => { previewRestore(backup.backup_id); repaint(true); });
        actions.append(verify, restore);
        return [
          backup.backup_id,
          backup.space_id,
          formatTime(backup.created_at),
          `${formatCount(backup.file_count)} / ${formatBytes(backup.total_bytes)}`,
          `v${backup.format_version} / schema ${backup.state_schema_version}`,
          actions,
        ];
      });
      card.append(dataTable(['Backup', 'Space', '创建时间', ['文件 / 大小', true], '格式', '操作'], rows));
    }
    if (state.backupVerify) {
      const verify = state.backupVerify;
      card.append(el('h3', undefined, `备份校验：${verify.backup_id}`));
      if (verify.loading) card.append(el('p', 'knowledge-muted', '正在校验 manifest、文件哈希与 State 数据库…'));
      else if (verify.error) card.append(el('div', 'knowledge-error', verify.error));
      else if (verify.report) {
        const report = verify.report;
        card.append(metaRow(
          badge(report.valid ? '完整有效' : '校验失败', report.valid ? 'success' : 'error'),
          el('span', 'knowledge-muted', `文件 ${formatCount(report.verified_files)}/${formatCount(report.declared_files)} · ${formatBytes(report.total_bytes)}`),
        ));
        for (const [label, value] of [
          ['Manifest 存在', report.manifest_present ? '是' : '否'],
          ['Manifest 校验和', report.checksum_ok ? '通过' : '失败'],
          ['备份格式受支持', report.format_supported ? '是' : '否'],
          ['Schema 受支持', report.schema_supported ? '是' : '否'],
          ['State 数据库完整', report.state_db_ok ? '是' : '否'],
          ['State 包含目标 Space', report.state_space_present ? '是' : '否'],
        ]) card.append(kvRow(label, value));
        const reportErrors = report.errors ?? [];
        for (const error of reportErrors) recordDiagnostic('backup-verify', error);
        if (reportErrors.length) card.append(el('div', 'knowledge-error', `备份校验未通过（${reportErrors.length} 项问题），请重新创建备份。`));
        const reportWarnings = report.warnings ?? [];
        for (const warning of reportWarnings) recordDiagnostic('backup-verify-warning', warning);
        if (reportWarnings.length) card.append(el('div', 'knowledge-warning', `备份校验提示 ${reportWarnings.length} 项。`));
      }
    }
    if (state.restoreBackupId) {
      card.append(el('h3', undefined, `恢复预检：${state.restoreBackupId}`));
      const replaceRow = el('label', 'knowledge-checkbox-row');
      const replaceInput = el('input');
      replaceInput.type = 'checkbox';
      replaceInput.checked = state.restoreReplace;
      replaceInput.disabled = !!state.maintenancePending || state.restoreLoading;
      replaceInput.addEventListener('change', () => {
        previewRestore(state.restoreBackupId, { replace: replaceInput.checked });
        repaint(true);
      });
      replaceRow.append(replaceInput, el('span', undefined, '替换/移位现有 Vault 与 State（现有数据会保留为 displaced 目录，不会删除）'));
      card.append(replaceRow);
      const risks = state.restorePreflight?.forget_revival_risks ?? [];
      if (risks.length) {
        const allowRow = el('label', 'knowledge-checkbox-row');
        const allowInput = el('input');
        allowInput.type = 'checkbox';
        allowInput.checked = state.restoreAllowForget;
        allowInput.disabled = !!state.maintenancePending || state.restoreLoading;
        allowInput.addEventListener('change', () => {
          previewRestore(state.restoreBackupId, { allowForget: allowInput.checked });
          repaint(true);
        });
        allowRow.append(allowInput, el('span', undefined, `显式允许恢复 ${risks.length} 个已遗忘（Forget）条目`));
        card.append(allowRow);
      }
      if (state.restoreLoading) {
        card.append(el('p', 'knowledge-muted', '正在执行恢复预检…'));
      } else if (state.restoreError) {
        card.append(errorLine(state.restoreError, 'maintenance'));
      } else if (state.restorePreflight) {
        const preflight = state.restorePreflight;
        card.append(metaRow(
          badge(preflight.ok ? '可恢复' : '预检阻断', preflight.ok ? 'success' : 'error'),
          el('span', 'knowledge-muted', `Space ${preflight.space_id} · 需要 ${formatBytes(preflight.required_bytes)}${preflight.available_bytes == null ? ' · 可用空间未知' : ` · 可用 ${formatBytes(preflight.available_bytes)}`}`),
        ));
        for (const [label, value] of [
          ['目标 Vault', preflight.target_vault_path],
          ['目标 State', preflight.target_state_path],
          ['目标 Vault 非空', preflight.target_vault_nonempty ? '是' : '否'],
          ['目标 State 已存在', preflight.target_state_present ? '是' : '否'],
          ['替换现有数据', preflight.replace_existing ? '是（displaced 保留）' : '否'],
          ['恢复备份后的 Forget 无法从当前离线目标确认', preflight.post_backup_forget_unknown ? '是（已提示）' : '否'],
          ['Forget 复活风险', `${risks.length} 项`],
        ]) card.append(kvRow(label, value));
        for (const risk of risks) {
          card.append(el('div', 'knowledge-warning', `Forget 复活风险：${risk.target_kind} ${risk.target_id}${risk.target_path ? `（${risk.target_path}）` : ''} · ${risk.matched_by}`));
        }
        const restoreBlockers = preflight.blockers ?? [];
        for (const blocker of restoreBlockers) recordDiagnostic('restore-blocker', blocker);
        if (restoreBlockers.length) card.append(el('div', 'knowledge-error', `恢复预检发现 ${restoreBlockers.length} 项阻断，请先处理后再恢复。`));
        const restoreWarnings = preflight.warnings ?? [];
        for (const warning of restoreWarnings) recordDiagnostic('restore-warning', warning);
        if (restoreWarnings.length) card.append(el('div', 'knowledge-warning', `恢复提示 ${restoreWarnings.length} 项。`));
        const pending = state.maintenancePending?.kind === 'restore';
        const apply = el('button', 'button danger small', pending ? '正在恢复…' : '恢复备份并重建索引');
        apply.type = 'button';
        apply.disabled = !!pending || !preflight.ok;
        if (!preflight.ok) apply.title = '恢复预检存在阻断项。';
        apply.addEventListener('click', () => applyRestore());
        card.append(apply);
      }
    }
    if (state.restoreOutcome) {
      card.append(el('h3', undefined, '最近一次恢复结果'));
      const outcome = state.restoreOutcome;
      if (outcome.error) {
        recordDiagnostic('restore-outcome', outcome.error);
        card.append(el('div', 'knowledge-error', '恢复未完成，现有数据未被覆盖；请稍后重试。'));
      }
      else {
        card.append(metaRow(
          badge('恢复完成', 'success'),
          el('span', 'knowledge-muted', `Backup ${outcome.backup_id} · Space ${outcome.space_id}`),
        ));
        for (const [label, value] of [
          ['恢复文件数', formatCount(outcome.restored_files)],
          ['恢复字节数', formatBytes(outcome.restored_bytes)],
          ['State 数据库完整', outcome.state_db_ok ? '是' : '否'],
          ['State 含目标 Space', outcome.state_space_present ? '是' : '否'],
          ['displaced Vault（保留）', outcome.displaced_vault || '无（目标原本为空）'],
          ['displaced State（保留）', outcome.displaced_state || '无（目标原本为空）'],
          ['Forget 复活覆盖', outcome.forget_revival_overridden ? '是（用户显式允许）' : '否'],
        ]) card.append(kvRow(label, value));
        for (const warning of outcome.warnings ?? []) {
          card.append(el('div', 'knowledge-warning', `提示：${warning}`));
        }
      }
    }
    return card;
  }

  function renderMaintenance(status) {
    const wrap = el('div', 'knowledge-maintenance');
    wrap.append(renderCutover(status), renderBackups());
    return wrap;
  }

  // ------------------------------------------------------------- settings & health

  function renderSettings(status) {
    const wrap = el('div', 'knowledge-settings');
    const grid = el('div', 'knowledge-grid-2');

    const configCard = el('div', 'entry-card knowledge-card');
    configCard.append(el('h2', undefined, '知识与后端设置'));
    const settings = status.settings ?? {};
    for (const [label, value] of [
      ['当前后端', `${status.backend}${status.reason ? `（${status.reason}）` : ''}`],
      ['Space', `${status.active_space?.name ?? '-'}（${status.selected_space_id || status.active_space_id || '-'} · ${status.active_space?.kind ?? '-'}）`],
      ['笔记与资料目录', status.vault_path || status.active_space?.vault_path || '-'],
      ['索引状态目录', status.state_path || '-'],
      ['Vault 布局', `${status.vault_layout || '-'}（系统目录：${(status.canonical_directories ?? []).join(', ') || '-'}）`],
      ['输出语言', `${status.output_language || '-'}（仅约束自动生成笔记的文件名与正文；系统目录固定英文）`],
      ['自动记录对话知识', settings.auto_capture ? '开启' : '关闭'],
      ['后台自动整理', settings.auto_dream ? '开启' : '关闭'],
      ['Dream 最小待处理', String(settings.dream_min_pending ?? '-')],
      ['空闲触发秒数', String(settings.idle_secs ?? '-')],
      ['Recall 限制', `${settings.recall_limit ?? '-'} 条 / ${settings.recall_max_bytes ?? '-'} 字节`],
      ['完整访问 Shell', '保留 FullAccess 行为，不新增 Vault Shell 写隔离（残余风险由受管文件工具策略与 Commit Authority 承担）'],
    ]) {
      const row = el('div', 'knowledge-kv');
      row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
      configCard.append(row);
    }
    grid.append(configCard);

    const policyCard = el('div', 'entry-card knowledge-card');
    policyCard.append(el('h2', undefined, '低风险自动提交策略'));
    policyCard.append(el('p', undefined, '开启后，仅在「收件箱」中自动落盘低风险的新建笔记建议；修改已有笔记、覆盖人工内容或调整知识关系仍必须由你手动确认。默认关闭。'));
    policyCard.append(el('p', 'knowledge-muted', `当前状态：${settings.auto_commit_low_auto ? '已开启（仅限收件箱低风险新建）' : '已关闭（全部提案需手动确认）'}`));
    const toggle = el('button', `button ${settings.auto_commit_low_auto ? 'secondary' : 'primary'} small`, settings.auto_commit_low_auto ? '关闭低风险自动提交' : '开启低风险自动提交');
    toggle.type = 'button';
    toggle.disabled = !!state.actionPending;
    toggle.addEventListener('click', () => {
      const target = !settings.auto_commit_low_auto;
      const confirm = target
        ? confirmDialog({
            title: '开启低风险自动提交',
            body: '开启后，后续符合策略的 Inbox 新建 proposal 以及当前已批准的符合条件的 low_auto Inbox 提案，会由宿主经 KnowledgeCommitAuthority 自动提交写入 Vault。其它提案仍需手动审批和提交。',
            confirm: '开启',
          })
        : confirmDialog({
            title: '关闭低风险自动提交',
            body: '关闭后，新提案保持“已批准待应用”，需要用户显式提交。',
            confirm: '关闭',
          });
      confirm.then(ok => {
        if (!ok) return;
        sendAction(
          { type: 'set_mind_space_auto_commit', ...spaceField(), enabled: target },
          target ? '开启低风险自动提交' : '关闭低风险自动提交',
          () => {
            refreshStatus();
            refreshHealth();
          },
        );
      });
    });
    policyCard.append(toggle);
    if (status.auto_commit_history?.length) {
      policyCard.append(el('h3', undefined, '自动应用历史'));
      for (const entry of status.auto_commit_history) {
        policyCard.append(el('div', 'knowledge-history-row',
          `${formatTime(entry.created_at)} · ${entry.action}${entry.detail?.error ? ' · 最近有异常（已记录诊断日志）' : ''}`));
      }
    }
    grid.append(policyCard);
    wrap.append(grid);

    // Activity / index summary
    const activityCard = el('div', 'entry-card knowledge-card');
    activityCard.append(el('h2', undefined, '文件同步与索引状态'));
    const activity = status.activity ?? {};
    const index = status.index ?? {};
    for (const [label, value] of [
      ['Watcher', `${activity.watcher_running ? '运行中' : '未运行'} · 对账 ${activity.watcher_reconciles ?? 0} · 全量扫描 ${activity.watcher_full_scans ?? 0} · 溢出全量扫描 ${activity.watcher_overflow_full_scans ?? 0} · 自身写入忽略 ${activity.watcher_self_writes_ignored ?? 0} · 最近对账 ${formatUnix(activity.watcher_last_reconcile_at)} · 耗时 ${activity.watcher_last_reconcile_ms ?? 0}ms`],
      ['Watcher 状态', activity.watcher_last_error ? '最近有异常（已记录诊断日志）' : '正常'],
      ['索引状态', `${index.status || '-'}${index.dirty ? '（dirty）' : ''} · 索引节点 ${index.indexed_nodes ?? '-'}${index.detail ? ` · ${index.detail}` : ''}`],
      ['Capture / Dream 状态', activity.last_error ? '最近有异常（已记录诊断日志）' : '正常'],
      ['待确认 Proposal', String(status.counts?.proposals_pending ?? 0)],
      ['已批准待应用', String(status.counts?.proposals_approved_awaiting_commit ?? 0)],
      ['冲突提案', String(status.counts?.proposals_conflicted ?? 0)],
      ['待处理事项', String((status.counts?.issues_open ?? 0) + (status.counts?.issues_deferred ?? 0) + (status.counts?.issues_reassessing ?? 0))],
    ]) {
      const row = el('div', 'knowledge-kv');
      row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
      activityCard.append(row);
    }
    wrap.append(activityCard);

    // Health check
    const healthCard = el('div', 'entry-card knowledge-card');
    const healthHead = el('div', 'knowledge-card-head');
    healthHead.append(el('h2', undefined, '健康体检'));
    const runHealth = el('button', 'button secondary small', state.healthLoading ? '正在体检…' : '运行体检');
    runHealth.type = 'button';
    runHealth.disabled = state.healthLoading;
    runHealth.addEventListener('click', () => {
      refreshHealth();
      repaint(true);
    });
    healthHead.append(runHealth);
    healthCard.append(healthHead);
    if (state.healthError) healthCard.append(errorLine(state.healthError, 'maintenance'));
    if (state.health) {
      const health = state.health;
      healthCard.append(el('div', 'knowledge-meta-row', undefined));
      healthCard.lastChild.append(
        badge(health.ok ? '健康' : health.status, health.ok ? 'success' : 'error'),
        el('span', 'knowledge-muted', `生成于 ${formatTime(health.generated_at)} · 待处理提案 ${health.pending_proposals} · 待处理事项 ${health.pending_issues}`),
      );
      if (health.watcher_last_error) {
        recordDiagnostic('health-watcher', health.watcher_last_error);
        healthCard.append(el('div', 'knowledge-error', '文件监听最近出现异常，外部修改可能延迟同步；请稍后重试。'));
      }
      if (health.truncated) healthCard.append(el('div', 'knowledge-warning', '体检发现超过显示上限，以下仅显示前 200 条；完整结果请使用 CLI `leveler mindspace health`。'));
      if (!health.findings?.length) healthCard.append(el('p', 'knowledge-muted', '未发现断链、重复节点、缺失修订、未完成 Intent、隔离记录或索引问题。'));
      for (const finding of health.findings ?? []) {
        const row = el('div', 'knowledge-finding');
        row.append(
          badge(finding.kind, finding.severity === 'error' ? 'error' : finding.severity === 'warning' ? 'warning' : 'muted'),
          el('div', 'knowledge-finding-copy', undefined),
        );
        row.lastChild.append(
          el('strong', undefined, finding.path || finding.node_id || finding.relation_id || finding.kind),
          el('span', 'knowledge-muted', finding.detail),
        );
        healthCard.append(row);
      }
    } else if (!state.healthLoading) {
      healthCard.append(el('p', 'knowledge-muted', '尚未运行体检。体检读取 Vault、state、索引与冲突记录，不修改任何内容。'));
    }
    wrap.append(healthCard);

    // Layout migration
    const migrationCard = el('div', 'entry-card knowledge-card');
    const migrationHead = el('div', 'knowledge-card-head');
    migrationHead.append(el('h2', undefined, 'Vault 布局迁移'));
    const previewButton = el('button', 'button secondary small', state.layoutLoading ? '正在预检…' : '预检布局迁移');
    previewButton.type = 'button';
    previewButton.disabled = state.layoutLoading;
    previewButton.addEventListener('click', () => {
      refreshLayoutPlan();
      repaint(true);
    });
    migrationHead.append(previewButton);
    migrationCard.append(migrationHead);
    if (state.layoutError) migrationCard.append(errorLine(state.layoutError, 'maintenance'));
    if (state.layoutPlan) {
      const plan = state.layoutPlan;
      for (const [label, value] of [
        ['当前布局', plan.current_layout],
        ['目标布局', plan.target_layout],
        ['待改路径', `${(plan.renames ?? []).length} 项`],
        ['冲突', `${(plan.conflicts ?? []).length} 项`],
        ['待处理提案', String(plan.pending_proposals)],
        ['安全应用', plan.safe_to_apply ? '是' : '否（需先人工解决冲突/待处理提案）'],
        ['计划哈希', plan.plan_hash],
      ]) {
        const row = el('div', 'knowledge-kv');
        row.append(el('span', 'knowledge-kv-label', label), el('span', 'knowledge-kv-value', String(value)));
        migrationCard.append(row);
      }
      for (const rename of plan.renames ?? []) {
        migrationCard.append(el('div', 'knowledge-migration-row', `重命名 ${rename.kind}: ${rename.from} → ${rename.to}`));
      }
      for (const conflict of plan.conflicts ?? []) {
        recordDiagnostic('layout-migration', `${conflict.path} · ${conflict.kind} · ${conflict.detail}`);
        migrationCard.append(el('div', 'knowledge-error', `布局迁移冲突：${conflict.path}`));
      }
      for (const warning of plan.warnings ?? []) {
        migrationCard.append(el('div', 'knowledge-warning', `提示：${warning}`));
      }
      const applyButton = el('button', 'button primary small', state.actionPending ? '应用中…' : '应用布局迁移');
      applyButton.type = 'button';
      applyButton.disabled = !plan.safe_to_apply || !!state.actionPending;
      if (!plan.safe_to_apply) applyButton.title = '存在冲突或待处理提案，迁移被门禁阻止。';
      applyButton.addEventListener('click', () => {
        const summary = [
          `当前布局：${plan.current_layout} → 目标布局：${plan.target_layout}`,
          `将重命名 ${(plan.renames ?? []).length} 项：`,
          ...(plan.renames ?? []).map(item => `  ${item.from} → ${item.to}`),
          (plan.conflicts ?? []).length ? `存在 ${plan.conflicts.length} 项冲突：` : '',
          ...(plan.conflicts ?? []).map(item => `  ${item.path}: ${item.detail}`),
          '应用由用户显式确认；宿主会在迁移前再次校验计划哈希与门禁。',
        ].filter(Boolean).join('\n');
        confirmDialog({
          title: '应用 Vault 布局迁移',
          body: summary,
          confirm: '应用迁移',
          danger: true,
        }).then(ok => {
          if (!ok) return;
          sendAction(
            {
              type: 'apply_mind_space_layout_migration',
              ...spaceField(),
              expected_plan_hash: plan.plan_hash,
            },
            '应用布局迁移',
            () => {
              refreshStatus();
              refreshLayoutPlan();
              refreshHealth();
              refreshNodes();
            },
          );
        });
      });
      migrationCard.append(applyButton);
    } else if (!state.layoutLoading) {
      migrationCard.append(el('p', 'knowledge-muted', '预检只读，不会改动文件。默认只显示待迁移目录与冲突；只有点击“应用布局迁移”并确认后才会执行。'));
    }
    wrap.append(migrationCard);
    return wrap;
  }

  function badge(text, tone = 'muted') {
    return el('span', `knowledge-badge tone-${tone}`, String(text));
  }

  // ------------------------------------------------------------- public API

  return {
    open,
    close,
    render,
    consumeEvent,
    onTurnSettled,
    onSessionChanged,
    onConnection,
    onRuntimeEvent,
    embed,
    refreshEmbedded,
    setSpace,
    hasPendingOperation,
    isOpen: () => state.open,
    focused: () => state.open,
  };
}
