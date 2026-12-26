// MindSpace UI V1 workspace shell: independent knowledge workspace with a
// left rail, real file/asset explorer, multi-tab content host, right context
// inspector and secondary maintenance entry. All reads and writes go through
// the typed MindSpace runtime protocol; the shell never touches SQLite or the
// Vault directly.
import { brandLogo } from '../icons.mjs';
import { el, iconButton, iconNode, toast, confirmDialog } from '../ui.mjs';
import { renderNoteView } from './note-view.mjs';
import { renderAssetView } from './reader-view.mjs';
import { renderGraphView } from './graph-view.mjs';
import { getTitle, parseFrontmatter, sameManagedMetadata, withoutManagedMetadataLines } from './frontmatter.mjs';
import { renderReviewView } from './review-view.mjs';
import { renderHomeView } from './home-view.mjs';
import { renderMaintenanceView } from './maintenance-view.mjs';
import { buildRelatedEntities } from './related.mjs';
import {
  availabilityLabel, describeActionFailure, describeActionResult, describeSaveFailure,
  describeSetupFailure, describeTransportFailure, initializationStateCopy, localizeRuntimeError,
  noteSaveUiState, parseStatusNotice,
  visionUnavailableCopy, visualErrorCopy,
} from './errors.mjs';
import { appendTechnicalDetail, recordDiagnostic } from './error-view.mjs';
import {
  createTab, tabKeyFor, loadPersisted, savePersisted,
  buildDirectoryTree, sortDirectories, canonicalDirectoryLabel, formatCount, formatTime,
  formatBytes, shortId, toneForStatus, proposalStateLabel, proposalKindLabel, proposalRiskLabel, relationTypeLabel,
  nodeTypeLabel, visualKindLabel, visualPageLabel, visualStatusLabel, assetLocationLabel, buildLocalGraph,
  filterGraph, parseWikilinkInner, mindSpaceInactiveView, EXPLORER_PAGE_LIMIT,
  GRAPH_NODE_LIMIT, GRAPH_EDGE_LIMIT,
} from './store.mjs';

const POLL_MS = 5000;
const QUERY_TIMEOUT_MS = 15000;
const ACTION_TIMEOUT_MS = 30000;
const ORIGINAL_PREVIEW_BYTES = 8 * 1024 * 1024;
const NOTE_CONTENT_BYTES = 256 * 1024;
const AUTOSAVE_DELAY_MS = 900;

function emptyExplorer() {
  return {
    dirs: {},
    assets: [],
    assetsTotal: 0,
    assetsLoading: false,
    assetsError: null,
    assetsQuery: null,
    assetsLoaded: false,
    viewTab: 'dirs', searchText: '',
    searchSeq: 0,
    noteSearch: { query: '', loading: false, error: null, hits: [] },
    assetSearch: { query: '', loading: false, error: null, hits: [] },
    searchTimer: null,
    searchInput: null,
    spaceSig: '',
  };
}

function emptyGraphState() {
  return {
    graph: null, loading: false, error: null, query: null,
    scope: 'global',
    filters: { category: 'all', relationType: 'all', nodeType: 'all' },
    focusId: null,
    details: new Map(),
    detailQueries: new Map(),
    detailErrors: new Map(),
    neighborSummaries: new Map(),
    neighborQueries: new Set(),
    localExtraEdges: new Map(),
    wikilinkResolved: new Map(),
    selectedNodeId: null,
    selectedEdgeId: null,
    view: { x: 0, y: 0, zoom: 1 },
  };
}

function emptyReviewState() {
  return {
    mode: 'proposals',
    filter: 'pending',
    issuesFilter: 'open',
    proposals: [], proposalsTotal: 0, proposalsLoading: false, proposalsError: null, proposalsQuery: null, proposalsLoaded: false,
    selectedProposalId: null, proposalDetail: null, proposalLoading: false, proposalError: null, proposalQuery: null, proposalReassessPending: null,
    issues: [], issuesTotal: 0, issuesLoading: false, issuesError: null, issuesQuery: null, issuesLoaded: false,
    selectedIssueId: null, issueDetail: null, issueLoading: false, issueError: null, issueQuery: null, issueReassessPending: null,
  };
}

function emptyNoteState() {
  return {
    detail: null, loading: false, error: null, query: null,
    mode: 'edit', savedContent: '', draft: '', baseHash: null, baseRevision: null,
    dirty: false, selection: null, conflict: null, externalChanged: false, saving: false,
    saveError: null, saveErrorDetail: null, saveUnknown: false, saveTimer: null, pendingSave: false,
    recovering: false,
    frontmatterView: 'body', propertiesOpen: false, scrollPositions: {}, pendingReveal: null,
    revision: { id: null, detail: null, loading: false, error: null, query: null },
  };
}

function emptyAssetState() {
  return {
    detail: null, loading: false, error: null, query: null,
    focus: null, page: 1, zoom: 1, ocrOpen: false,
    imageZoom: 1, imageX: 0, imageY: 0,
    visualModel: '', visualQuestion: '', pendingTask: null,
    proposalFocus: '', proposalPending: null,
  };
}

function badge(text, tone = 'muted') {
  return el('span', `ms-chip ms-chip-${tone}`, text);
}

export function createMindspaceWorkspace(ctx) {
  const state = {
    open: false, host: null, shell: null, refs: {},
    openStorageWhenReady: false,
    status: null, statusQuery: null, statusLoading: false, statusError: null, statusSig: '',
    browsingExisting: false,
    spaceId: null,
    tabs: [createTab('home')], activeKey: 'home', history: ['home'], historyIndex: 0, viewTokens: {},
    explorerOpen: true, inspectorOpen: true, narrowInspectorShown: false, inspectorTab: 'related',
    inspectorRelatedSelection: null, inspectorSourceFocus: null,
    expanded: new Set(),
    explorer: emptyExplorer(),
    notes: {}, assets: {},
    graph: emptyGraphState(),
    reviews: emptyReviewState(),
    proposalsAll: { items: [], total: 0, loading: false, error: null, query: null, loaded: false },
    maintenanceTab: 'storage',
    action: null, queries: new Map(),
    banner: null, connection: 'connected', connected: true,
    lastNoteId: null, lastWorkspaceKey: null,
    mounted: null, editorAdapter: null,
    paintTimer: null, pollTimer: null,
    theme: 'light',
    lastDeleted: null, treeSelectedPath: null,
    imageCache: new Map(), imageRequests: new Map(),
    dialogs: new Set(),
  };

  function currentTheme() { return ctx.currentTheme?.() ?? state.theme; }
  function spaceIdValue() { return state.spaceId || null; }
  function withSpace(command) {
    if (command.type === 'configure_mind_space' || command.type === 'query_mind_space') return command;
    const sid = spaceIdValue();
    return sid ? { ...command, space_id: sid } : { ...command };
  }
  function statusActive() {
    return state.status?.backend === 'mindspace' && Boolean(state.status?.initialized);
  }
  function statusBrowsing() {
    return Boolean(state.browsingExisting)
      && state.status?.initialization_state === 'initialized_disabled'
      && Boolean(state.status?.initialized);
  }
  function statusReadable() {
    return statusActive() || statusBrowsing();
  }
  function activeTab() {
    return state.tabs.find(tab => tab.key === state.activeKey) ?? state.tabs[0] ?? null;
  }
  function findTab(key) { return state.tabs.find(tab => tab.key === key) ?? null; }
  function ensureNoteState(nodeId) {
    if (!state.notes[nodeId]) state.notes[nodeId] = emptyNoteState();
    return state.notes[nodeId];
  }
  function ensureAssetState(assetId) {
    if (!state.assets[assetId]) state.assets[assetId] = emptyAssetState();
    return state.assets[assetId];
  }
  function bumpView(key) {
    state.viewTokens[key] = (state.viewTokens[key] ?? 0) + 1;
  }
  function setBanner(tone, text, detail = null, source = null) {
    state.banner = { tone, text, detail: detail || null, source: source || null };
  }
  function clearNoteBanner(source) {
    if (source && state.banner?.source === source) state.banner = null;
  }
  function transportFailureText(label, info) {
    const failure = describeTransportFailure(label, info);
    if (failure.detail) recordDiagnostic(`transport:${label}`, failure.detail);
    return failure.message;
  }
  function actionFailureText(label, result) {
    const detail = [result?.error_code, result?.message, result?.reason].filter(Boolean).join(' · ');
    if (detail) recordDiagnostic(`action:${label}`, detail);
    return describeActionFailure(result, { label });
  }
  function clearBanner() {
    state.banner = null;
    schedulePaint();
  }

  // ------------------------------------------------------------ persistence
  function snapshotPersisted() {
    return {
      spaceId: state.spaceId,
      tabs: state.tabs.map(tab => ({ key: tab.key, type: tab.type, id: tab.id, title: tab.title })),
      activeKey: state.activeKey,
      history: state.history,
      historyIndex: state.historyIndex,
      expanded: [...state.expanded],
      explorerOpen: state.explorerOpen,
      inspectorOpen: state.inspectorOpen,
      inspectorTab: state.inspectorTab,
      graphScope: state.graph.scope,
      graphRelationType: state.graph.filters.relationType,
      drafts: Object.entries(state.notes)
        .filter(([nodeId, note]) => (note.dirty || note.conflict) && findTab(tabKeyFor('note', nodeId)))
        .slice(0, 16)
        .map(([nodeId, note]) => ({
          nodeId,
          draft: note.draft,
          savedContent: note.savedContent,
          baseHash: note.baseHash,
          baseRevision: note.baseRevision,
          conflict: note.conflict ? {
            message: note.conflict.message,
            expectedHash: note.conflict.expectedHash ?? null,
            actualHash: note.conflict.actualHash ?? null,
            actualRevisionId: note.conflict.actualRevisionId ?? null,
            serverContent: note.conflict.serverContent ?? null,
          } : null,
        })),
    };
  }
  function scheduleDraftPersist() {
    if (state.persistTimer) return;
    state.persistTimer = setTimeout(() => {
      state.persistTimer = null;
      persist();
    }, 220);
  }
  function persist() {
    if (state.spaceId) savePersisted(ctx.storage, 'space:' + state.spaceId, snapshotPersisted());
  }
  function clearAllNoteSaveTimers() {
    for (const note of Object.values(state.notes)) {
      if (note?.saveTimer) {
        clearTimeout(note.saveTimer);
        note.saveTimer = null;
      }
    }
  }
  function clearQueries() {
    for (const entry of state.queries.values()) clearTimeout(entry.timer);
    state.queries.clear();
    if (state.action?.timer) clearTimeout(state.action.timer);
    state.action = null;
  }
  function cleanupMounted() {
    const mounted = state.mounted;
    state.mounted = null;
    if (mounted?.controller?.destroy) {
      try { mounted.controller.destroy(); } catch (error) { console.error('mindspace view teardown failed', error); }
    }
    state.editorAdapter = null;
  }
  function closeWorkspaceDialogs() {
    closeContextMenu({ restoreFocus: false });
    for (const dialog of [...state.dialogs]) {
      try { dialog.close(); dialog.remove(); } catch { /* dialog already closed */ }
      state.dialogs.delete(dialog);
    }
  }
  function loadSpaceState(spaceId) {
    persist();
    if (state.explorer.searchTimer) clearTimeout(state.explorer.searchTimer);
    const searchInput = state.explorer.searchInput;
    if (searchInput) searchInput.value = '';
    state.lastDeleted = null;
    state.treeSelectedPath = null;
    state.imageCache.clear();
    state.imageRequests.clear();
    clearAllNoteSaveTimers();
    cleanupMounted();
    closeWorkspaceDialogs();
    clearQueries();
    if (state.persistTimer) {
      clearTimeout(state.persistTimer);
      state.persistTimer = null;
    }
    // Only restore tabs and drafts after the host has authorized this Space.
    const saved = loadPersisted(ctx.storage, spaceId ? 'space:' + spaceId : null);
    state.tabs = saved.tabs;
    state.activeKey = saved.activeKey;
    state.history = saved.history;
    state.historyIndex = saved.historyIndex;
    state.explorerOpen = saved.explorerOpen;
    state.inspectorOpen = saved.inspectorOpen;
    state.inspectorTab = saved.inspectorTab;
    state.expanded = new Set(saved.expanded);
    state.spaceId = spaceId;
    state.notes = {};
    for (const entry of saved.drafts ?? []) {
      const conflict = entry.conflict ? {
        message: entry.conflict.message || '文件在其他位置被修改。你的编辑内容仍然保留，请查看差异后处理。',
        detail: null,
        expectedHash: entry.conflict.expectedHash ?? null,
        actualHash: entry.conflict.actualHash ?? null,
        actualRevisionId: entry.conflict.actualRevisionId ?? null,
        serverContent: entry.conflict.serverContent ?? null,
        localDraft: entry.draft,
      } : null;
      state.notes[entry.nodeId] = {
        ...emptyNoteState(),
        mode: 'edit',
        savedContent: entry.savedContent ?? '',
        draft: entry.draft,
        baseHash: entry.baseHash,
        baseRevision: entry.baseRevision,
        conflict,
        recovering: !conflict,
        dirty: true, focusEditor: true,
      };
    }
    state.assets = {};
    state.explorer = { ...emptyExplorer(), searchInput };
    state.graph = emptyGraphState();
    state.graph.scope = saved.graphScope;
    state.graph.filters.relationType = saved.graphRelationType || 'all';
    state.reviews = emptyReviewState();
    state.proposalsAll = { items: [], total: 0, loading: false, error: null, query: null, loaded: false };
    state.status = null;
    state.statusSig = '';
    state.statusError = null;
    state.statusLoading = false;
    state.statusQuery = null;
    state.banner = null;
    state.lastNoteId = null;
    state.lastWorkspaceKey = null;
    state.viewTokens = {};
    state.maintenanceTab = 'storage';
  }

  // --------------------------------------------------------------- protocol
  function sendQuery(command, onResult, onError, timeoutMs = QUERY_TIMEOUT_MS) {
    const queryId = crypto.randomUUID();
    const timer = setTimeout(() => {
      if (!state.queries.delete(queryId)) return;
      onError?.('未收到运行时响应（结果未知）');
    }, timeoutMs);
    state.queries.set(queryId, { onResult, onError, timer });
    ctx.deliver({ ...withSpace(command), session_id: ctx.channel, query_id: queryId }).catch(error => {
      const entry = state.queries.get(queryId);
      if (!entry) return;
      clearTimeout(entry.timer);
      state.queries.delete(queryId);
      entry.onError?.(error?.message || '发送失败');
    });
    return queryId;
  }

  function sendAction(command, label, onResult, onAbort = null, { silent = false, meta = null } = {}) {
    if (state.action) {
      toast('上一个操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    const queryId = crypto.randomUUID();
    const abortPending = info => {
      try { onAbort?.(info); } catch (error) { console.error('mindspace action abort cleanup failed', error); }
    };
    const timer = setTimeout(() => {
      if (state.action?.queryId !== queryId) return;
      state.action = null;
      abortPending({ outcome: 'unknown', timeout: true });
      if (meta?.kind !== 'note-save' && meta?.kind !== 'setup') setBanner('warning', `操作“${label}”的结果未知：未在限定时间内收到运行时答复。已刷新权威状态；请确认后手动重试，系统不会自动重放该操作。`);
      refreshStatus();
      bumpActiveView();
      paintAll();
    }, ACTION_TIMEOUT_MS);
    state.action = { queryId, label, onResult, timer, silent, meta };
    state.banner = null;
    paintAll();
    ctx.deliver({ ...withSpace(command), session_id: ctx.channel, query_id: queryId }).catch(error => {
      if (state.action?.queryId !== queryId) return;
      clearTimeout(timer);
      state.action = null;
      abortPending(error);
      const failure = describeTransportFailure(label, error);
      if (failure.detail) recordDiagnostic(`transport:${label}`, failure.detail);
      if (meta?.kind !== 'note-save' && meta?.kind !== 'setup') setBanner('error', failure.message, null);
      refreshStatus();
      bumpActiveView();
      paintAll();
    });
    return true;
  }

  function settleAction(data) {
    const pending = state.action;
    if (!pending || pending.queryId !== data.query_id) return;
    clearTimeout(pending.timer);
    state.action = null;
    const result = data.result ?? { ok: false, status: 'failed', message: '缺少结果' };
    const succeeded = result.ok !== false && ['applied', 'unchanged'].includes(result.status);
    if (pending.meta?.kind !== 'setup' && pending.meta?.kind !== 'note-save' && (!pending.silent || !succeeded)) {
      const summary = describeActionResult(pending.label, result);
      if (summary.detail) recordDiagnostic(`action:${pending.label}`, summary.detail);
      setBanner(summary.tone, summary.message, null);
    }
    try { pending.onResult?.(result, data); } catch (error) { console.error('mindspace action callback failed', error); }
    if (pending.meta?.kind === 'setup') {
      refreshStatus();
      paintAll();
      return;
    }
    if (result.asset_id) refreshAssets();
    refreshStatus();
    refreshSuggestions();
    if (['create_note', 'update_note', 'restore_revision', 'create_directory', 'rename_node', 'move_node', 'rename_directory', 'move_directory', 'delete_node', 'delete_directory', 'restore_trash', 'proposal_decision', 'proposal_commit', 'issue_action', 'issue_reassess', 'migrate_layout'].includes(result.action)) {
      refreshExplorerNodes();
      if (state.graph.graph) refreshGraph();
      if (state.activeKey === 'reviews') {
        const review = state.reviews;
        if (review.mode === 'proposals') refreshProposals();
        else refreshIssues();
      }
    }
    paintAll();
  }

  function consumeEvent(frame) {
    if (frame?.event !== 'runtime') return false;
    const type = String(frame.data?.type ?? '');
    if (!type.startsWith('mind_space_')) return false;
    if (frame.session_id !== ctx.channel) return true;
    const data = frame.data;
    if (data.query_id) {
      const entry = state.queries.get(data.query_id);
      if (entry) {
        clearTimeout(entry.timer);
        state.queries.delete(data.query_id);
        entry.onResult?.(data);
      }
      if (state.action?.queryId === data.query_id) settleAction(data);
    }
    switch (type) {
      case 'mind_space_visual_analysis_updated':
        handleVisualUpdated(data);
        break;
      case 'mind_space_asset_proposal_finished':
        handleAssetProposalFinished(data);
        break;
      case 'mind_space_proposal_reassessment_finished':
        handleProposalReassessmentFinished(data);
        break;
      case 'mind_space_issue_reassessment_finished':
        handleIssueReassessmentFinished(data);
        break;
      case 'mind_space_cutover_finished':
        refreshStatus();
        break;
      default:
        break;
    }
    schedulePaint();
    return true;
  }

  function handleVisualUpdated(data) {
    if (!data.asset_id) return;
    const assetState = state.assets[data.asset_id];
    if (data.error) {
      const copy = localizeRuntimeError(data.error, { context: 'vision' });
      setBanner('error', `视觉解析更新：${copy.message}`, copy.detail);
    }
    if (!assetState) { paintAll(); return; }
    const detail = assetState.detail;
    if (!detail) { paintAll(); return; }
    const analysis = data.analysis;
    if (analysis) {
      const list = detail.visual_analyses ?? (detail.visual_analyses = []);
      const index = list.findIndex(row => row.analysis_id === analysis.analysis_id);
      if (index >= 0) list[index] = analysis;
      else list.push(analysis);
      list.sort((left, right) => String(left.page_identity).localeCompare(String(right.page_identity))
        || String(left.kind).localeCompare(String(right.kind))
        || (left.run_index ?? 0) - (right.run_index ?? 0));
      if (assetState.pendingTask && analysis.task_id === assetState.pendingTask
        && !['queued', 'running', 'waiting_consent'].includes(analysis.status)) {
        assetState.pendingTask = null;
      }
      if (!['queued', 'running', 'waiting_consent', 'pending'].includes(analysis.status)) {
        const where = `视觉解析 ${visualKindLabel(analysis.kind)} ${visualPageLabel(analysis.page_identity, analysis.page_number)}`;
        if (analysis.status === 'completed') {
          const detail = [analysis.error_code, analysis.error_message].filter(Boolean).join(' · ');
          setBanner('success', `${where}：已完成`, detail || null);
        } else if (analysis.status === 'superseded') {
          setBanner('info', `${where}：已取代`);
        } else if (analysis.status === 'unknown_remote_result') {
          const copy = visualErrorCopy(analysis.error_code || 'VISUAL_REMOTE_RESULT_UNKNOWN', analysis.error_message);
          setBanner('warning', `${where}：${copy.message}`, copy.detail);
        } else {
          const copy = visualErrorCopy(analysis.error_code, analysis.error_message);
          setBanner('error', `${where}：${copy.message}`, copy.detail);
        }
        const assetId = data.asset_id;
        // Pull authoritative detail shortly after a terminal update so derived
        // source fields stay in sync; the event itself already updated the row.
        setTimeout(() => { if (state.assets[assetId]) reloadAsset(assetId); }, 120);
      }
      if (state.activeKey === tabKeyFor('asset', data.asset_id)) bumpView(tabKeyFor('asset', data.asset_id));
    }
    paintAll();
  }

  function handleAssetProposalFinished(data) {
    const assetState = state.assets[data.asset_id];
    if (assetState && assetState.proposalPending) assetState.proposalPending = null;
    const result = data.result ?? {};
    const summary = describeActionResult('资料知识提案', result);
    setBanner(summary.tone, summary.message, summary.detail);
    refreshSuggestions();
    if (state.activeKey === 'reviews') refreshProposals();
    if (state.assets[data.asset_id]) reloadAsset(data.asset_id);
    paintAll();
  }

  function handleProposalReassessmentFinished(data) {
    state.reviews.proposalReassessPending = null;
    const result = data.result ?? {};
    const summary = describeActionResult('提案重新评估', result);
    setBanner(summary.tone, summary.message, summary.detail);
    refreshSuggestions();
    if (state.activeKey === 'reviews') {
      refreshProposals();
      if (state.reviews.selectedProposalId) readProposal(state.reviews.selectedProposalId);
    }
    if (data.proposal_id && state.reviews.selectedProposalId === data.proposal_id) readProposal(data.proposal_id);
    paintAll();
  }

  function handleIssueReassessmentFinished(data) {
    const result = data.result ?? {};
    const summary = describeActionResult('事项重新评估', result);
    setBanner(summary.tone, summary.message, summary.detail);
    refreshSuggestions();
    if (state.activeKey === 'reviews') {
      refreshIssues();
      if (state.reviews.selectedIssueId) readIssue(state.reviews.selectedIssueId);
    }
    if (data.issue_id && state.reviews.selectedIssueId === data.issue_id) readIssue(data.issue_id);
    paintAll();
  }

  // ---------------------------------------------------------------- status
  function statusSignature(status) {
    if (!status) return '';
    return JSON.stringify([
      status.backend, status.enabled, status.initialized, status.initialization_state ?? '',
      status.error_code ?? '', status.reason ?? '',
      status.vault_layout, status.vault_path ?? '', status.state_path ?? '',
      status.suggested_vault_path ?? '', status.suggested_state_path ?? '',
      status.selected_space_id ?? '', status.active_space_id ?? '',
      status.counts ?? {}, status.health ?? {},
      (status.spaces ?? []).map(space => [space.space_id, space.name, space.kind, space.bound, space.node_count, space.counts]),
      (status.directories ?? []).map(dir => [dir.path, dir.name, dir.node_count, dir.system]),
      (status.recent_nodes ?? []).map(node => [node.node_id, node.title, node.updated_at]),
      status.activity?.watcher_running ?? false, status.activity?.watcher_last_error ?? '',
      status.error ?? '',
    ]);
  }

  function refreshStatus(requestedSpace = state.spaceId) {
    if (state.statusQuery) return;
    state.statusLoading = !state.status;
    state.statusQuery = sendQuery({ type: 'query_mind_space', space_id: requestedSpace || undefined }, data => {
      state.statusQuery = null;
      state.statusLoading = false;
      if (data.error || !data.status) {
        const message = data.error || '知识空间状态不可用';
        state.statusError = message;
        paintAll();
        return;
      }
      const status = data.status;
      if (status.error && !status.initialized && requestedSpace) {
        setBanner('warning', '所选知识空间不存在或无权访问，正在重新读取当前配置。');
        refreshStatus(null);
        return;
      }
      const enabledNow = status.backend === 'mindspace' || status.initialization_state === 'initialized_enabled';
      if (enabledNow) state.browsingExisting = false;
      const browseEnabled = state.browsingExisting && status.initialization_state === 'initialized_disabled';
      const selected = status.initialized && (enabledNow || browseEnabled)
        ? status.selected_space_id || status.active_space_id || status.active_space?.space_id || null
        : null;
      const changedSpace = selected !== state.spaceId;
      const keepMaintenance = changedSpace && state.activeKey === 'maintenance'
        && state.maintenanceTab === 'maintenance';
      if (changedSpace) {
        if (spaceSwitchBlocked()) {
          setBanner('warning', '知识空间已变更。请先处理未保存的笔记，再重新载入空间。');
          paintBanner();
          return;
        }
        loadSpaceState(selected);
      }
      state.statusError = status.error || null;
      const previousSig = state.statusSig;
      const wasActive = statusActive();
      const signature = statusSignature(status);
      const firstLoad = !state.status;
      state.status = status;
      state.statusSig = signature;
      state.spaceId = selected;
      if (selected) ctx.knowledge?.setSpace?.(selected);
      if (state.openStorageWhenReady) {
        state.openStorageWhenReady = false;
        openMaintenance('storage');
      } else if (keepMaintenance) {
        // Keep the cutover result visible when rollback disables the current Space.
        openMaintenance('maintenance');
      } else if (firstLoad && selected) {
        activateTabInternal(state.activeKey);
      }
      const readableNow = statusReadable();
      if (readableNow && (changedSpace || !wasActive)) {
        refreshExplorerData();
        refreshSuggestions();
      }
      if (previousSig !== signature || firstLoad) {
        if (state.activeKey === 'home') bumpView('home');
        if (state.activeKey === 'maintenance') bumpView('maintenance');
        if (readableNow && !state.proposalsAll.loaded && !state.proposalsAll.loading) refreshSuggestions();
        paintAll();
      } else {
        paintExplorerFoot();
        paintRail();
        paintStatusbar();
      }
    }, error => {
      state.statusQuery = null;
      state.statusLoading = false;
      state.statusError = error || '未收到知识空间状态（结果未知）';
      paintAll();
    });
    paintAll();
  }

  function reloadStatus(force = false) {
    if (state.statusQuery) return;
    if (force) { state.status = null; state.statusSig = ''; }
    refreshStatus();
  }

  // -------------------------------------------------------------- explorer
  function loadDirectory(directory, { append = false, ensureOnly = false } = {}) {
    if (!directory) return;
    const record = state.explorer.dirs[directory] ?? (state.explorer.dirs[directory] = {
      items: [], total: 0, loading: false, error: null, query: null, loaded: false, truncated: false,
    });
    if (record.query) return;
    if (record.loaded && !append && !ensureOnly) return;
    if (ensureOnly && (record.loaded || record.loading)) return;
    record.loading = true;
    record.error = null;
    const offset = append ? record.items.length : 0;
    record.query = sendQuery(withSpace({
      type: 'list_mind_space_nodes', directory, limit: EXPLORER_PAGE_LIMIT, offset,
    }), data => {
      record.query = null;
      record.loading = false;
      if (data.error || !data.page) {
        record.error = data.error || '笔记列表不可用';
        paintExplorerTree();
        return;
      }
      const items = data.page.items ?? [];
      record.items = append ? [...record.items, ...items] : items;
      record.total = data.page.total ?? record.items.length;
      record.truncated = Boolean(data.page.truncated) || record.items.length < record.total;
      record.loaded = true;
      record.error = null;
      paintExplorerTree();
    }, error => {
      record.query = null;
      record.loading = false;
      record.error = error || '未收到笔记列表（结果未知）';
      paintExplorerTree();
    });
    if (!ensureOnly) paintExplorerTree();
  }

  function refreshAssets() {
    if (state.explorer.assetsQuery) return;
    if (state.status && !statusReadable()) {
      state.explorer.assetsLoaded = true;
      return;
    }
    state.explorer.assetsLoading = !state.explorer.assetsLoaded;
    state.explorer.assetsError = null;
    state.explorer.assetsQuery = sendQuery(withSpace({
      type: 'list_mind_space_assets', limit: EXPLORER_PAGE_LIMIT, offset: 0,
    }), data => {
      state.explorer.assetsQuery = null;
      state.explorer.assetsLoading = false;
      state.explorer.assetsLoaded = true;
      if (data.error || !data.page) {
        state.explorer.assetsError = data.error || '资料列表不可用';
      } else {
        state.explorer.assets = data.page.items ?? [];
        state.explorer.assetsTotal = data.page.total ?? state.explorer.assets.length;
        state.explorer.assetsError = null;
      }
      paintExplorerTree();
    }, error => {
      state.explorer.assetsQuery = null;
      state.explorer.assetsLoading = false;
      state.explorer.assetsError = error || '未收到资料列表（结果未知）';
      paintExplorerTree();
    });
  }

  function refreshExplorerNodes() {
    refreshAssets();
    for (const directory of Object.keys(state.explorer.dirs)) {
      const record = state.explorer.dirs[directory];
      if (!record.loaded) continue;
      if (record.query) return;
      record.loaded = false;
      record.items = [];
      loadDirectory(directory);
    }
  }

  function refreshExplorerData() {
    refreshAssets();
    for (const key of state.expanded) {
      const top = key.split('/')[0];
      const record = state.explorer.dirs[top];
      if (record?.loaded || record?.loading) continue;
      loadDirectory(top, { ensureOnly: true });
    }
  }

  function performSearch(rawQuery) {
    const query = rawQuery.trim();
    if (!query) return;
    const seq = ++state.explorer.searchSeq;
    state.explorer.noteSearch = { query, loading: true, error: null, hits: [] };
    state.explorer.assetSearch = { query, loading: true, error: null, hits: [] };
    paintExplorerTree();
    sendQuery(withSpace({ type: 'search_mind_space', query, limit: 30, offset: 0 }), data => {
      if (seq !== state.explorer.searchSeq || state.explorer.searchText.trim() !== query) return;
      const target = state.explorer.noteSearch;
      if (data.error || !data.page) {
        state.explorer.noteSearch = { ...target, loading: false, error: data.error || '搜索不可用', hits: [] };
      } else {
        state.explorer.noteSearch = { query, loading: false, error: null, hits: data.page.items ?? [] };
      }
      paintExplorerTree();
    }, error => {
      if (seq !== state.explorer.searchSeq) return;
      state.explorer.noteSearch = { query, loading: false, error: error || '搜索失败（结果未知）', hits: [] };
      paintExplorerTree();
    });
    sendQuery(withSpace({ type: 'search_mind_space_assets', query, limit: 30, offset: 0 }), data => {
      if (seq !== state.explorer.searchSeq || state.explorer.searchText.trim() !== query) return;
      if (data.error || !data.page) {
        state.explorer.assetSearch = { query, loading: false, error: data.error || '资料搜索不可用', hits: [] };
      } else {
        state.explorer.assetSearch = { query, loading: false, error: null, hits: data.page.items ?? [] };
      }
      paintExplorerTree();
    }, error => {
      if (seq !== state.explorer.searchSeq) return;
      state.explorer.assetSearch = { query, loading: false, error: error || '资料搜索失败（结果未知）', hits: [] };
      paintExplorerTree();
    });
  }

  function clearSearch() {
    if (state.explorer.searchTimer) clearTimeout(state.explorer.searchTimer);
    state.explorer.searchText = '';
    state.explorer.searchSeq += 1;
    state.explorer.noteSearch = { query: '', loading: false, error: null, hits: [] };
    state.explorer.assetSearch = { query: '', loading: false, error: null, hits: [] };
    if (state.explorer.searchInput) state.explorer.searchInput.value = '';
    paintExplorerTree();
  }

  function toggleExpand(key) {
    if (state.expanded.has(key)) state.expanded.delete(key);
    else {
      state.expanded.add(key);
      if (!key.includes('/')) loadDirectory(key);
    }
    persist();
    paintExplorerTree();
  }

  // ----------------------------------------------------------------- notes
  function titleFromCaches(nodeId) {
    for (const note of Object.values(state.notes)) {
      if (note.detail?.node?.node_id === nodeId) return note.detail.node.title || note.detail.node.path;
    }
    for (const node of state.status?.recent_nodes ?? []) if (node.node_id === nodeId) return node.title || node.path;
    for (const graphNode of state.graph.graph?.nodes ?? []) if (graphNode.node_id === nodeId) return graphNode.title || graphNode.path;
    for (const record of Object.values(state.explorer.dirs)) {
      const found = record.items.find(node => node.node_id === nodeId);
      if (found) return found.title || found.path;
    }
    for (const detail of state.graph.details.values()) {
      if (detail?.node?.node_id === nodeId) return detail.node.title || detail.node.path;
    }
    return '笔记';
  }

  function updateTabTitle(key, title) {
    const tab = findTab(key);
    const next = String(title ?? '').trim();
    if (!tab || !next || tab.title === next) return;
    tab.title = next;
    persist();
  }

  function loadNode(nodeId) {
    if (!nodeId) return;
    const note = ensureNoteState(nodeId);
    if (note.query) return;
    note.loading = !note.detail;
    note.error = null;
    note.query = sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: NOTE_CONTENT_BYTES,
    }), data => {
      note.query = null;
      note.loading = false;
      if (data.error || !data.node) {
        note.error = data.error || '笔记不可用';
        if (!note.detail) note.detail = null;
        paintAll();
        return;
      }
      applyNodeDetail(nodeId, data.node);
    }, error => {
      note.query = null;
      note.loading = false;
      note.error = error || '未收到笔记内容（结果未知）';
      paintAll();
    });
  }

  function reloadNote(nodeId) {
    const note = ensureNoteState(nodeId);
    if (note.query) return;
    note.loading = !note.detail;
    loadNode(nodeId);
  }

  function applyNodeDetail(nodeId, node) {
    const note = ensureNoteState(nodeId);
    const previous = note.detail;
    note.detail = node;
    note.loading = false;
    note.error = null;
    const key = tabKeyFor('note', nodeId);
    updateTabTitle(key, node.node.title || node.node.path || '笔记');
    const changed = !previous
      || previous.content !== node.content
      || previous.node.content_hash !== node.node.content_hash
      || previous.node.current_revision_id !== node.node.current_revision_id;
    if ((note.mode !== 'edit' && note.mode !== 'source') || !note.dirty) {
      note.savedContent = node.content ?? '';
      note.draft = note.savedContent;
      note.baseHash = node.node.content_hash;
      note.baseRevision = node.node.current_revision_id;
      note.dirty = false;
      note.conflict = null;
      note.externalChanged = false;
      note.selection = note.selection ? {
        anchor: Math.min(note.selection.anchor, note.draft.length),
        head: Math.min(note.selection.head, note.draft.length),
      } : null;
      if ((note.mode === 'edit' || note.mode === 'source') && changed) note.focusEditor = true;
      if (changed) note.discardAdapterOnUnmount = true;
      if (changed || (note.mode !== 'edit' && note.mode !== 'source')) bumpView(key);
    } else {
      note.externalChanged = Boolean(note.baseHash && note.baseHash !== node.node.content_hash);
      if (note.conflict && !note.conflict.serverContent && node.content != null) {
        note.conflict = {
          ...note.conflict,
          serverContent: node.content,
          actualHash: note.conflict.actualHash || node.node.content_hash,
          actualRevisionId: note.conflict.actualRevisionId || node.node.current_revision_id,
        };
      }
      if (note.recovering && note.recovering !== 'save') note.recovering = false;
      if (!previous || changed) bumpView(key);
    }
    paintAll();
  }

  function updateDirtyChrome() {
    paintTabs();
    paintToolbar();
    paintStatusbar();
  }

  function clearNoteSaveTimer(note) {
    if (note?.saveTimer) {
      clearTimeout(note.saveTimer);
      note.saveTimer = null;
    }
  }

  function noteSaveStatus(note) {
    if (!note) return { state: 'saved', key: 'saved', label: '', tone: 'muted', persistent: false };
    return noteSaveUiState(note);
  }

  function noteDraftChanged(nodeId, text) {
    const note = ensureNoteState(nodeId);
    const wasDirty = note.dirty;
    note.draft = text;
    note.dirty = text !== note.savedContent;
    if (!note.dirty && !note.saveUnknown && !note.conflict) {
      note.saveError = null;
      note.saveErrorDetail = null;
    }
    if (note.recovering && note.recovering !== 'save') note.recovering = false;
    if (note.detail?.node) {
      const nextTitle = getTitle(text, note.detail.node.title || note.detail.node.path || '笔记');
      if (nextTitle && nextTitle !== note.detail.node.title) {
        note.detail.node.title = nextTitle;
        updateTabTitle(tabKeyFor('note', nodeId), nextTitle);
        paintTabs();
      }
    }
    if (note.dirty) {
      if (!note.conflict && !note.saveUnknown) scheduleNoteSave(nodeId);
    } else {
      clearNoteSaveTimer(note);
    }
    if (note.dirty !== wasDirty) {
      updateDirtyChrome();
      if (note.dirty) { if (!note.conflict && !note.saveUnknown) scheduleNoteSave(nodeId); }
      else persist();
    } else {
      if (note.dirty) scheduleDraftPersist();
      else persist();
    }
    return note.dirty;
  }

  function scheduleNoteSave(nodeId, delay = AUTOSAVE_DELAY_MS) {
    const note = state.notes[nodeId];
    if (!note) return;
    clearNoteSaveTimer(note);
    if (!note.dirty || note.conflict || note.saving || note.saveUnknown || note.recovering) return;
    if (note.detail?.content_truncated) return;
    if (!note.baseHash || !note.baseRevision) return;
    note.saveTimer = setTimeout(() => {
      note.saveTimer = null;
      saveNote(nodeId, { automatic: true });
    }, Math.max(0, delay));
  }

  function noteSelectionChanged(nodeId, selection) {
    const note = ensureNoteState(nodeId);
    note.selection = selection;
  }

  function setActiveEditor(adapter) {
    state.editorAdapter = adapter;
  }

  function setNoteMode(nodeId, mode) {
    const note = ensureNoteState(nodeId);
    const next = mode === 'source' ? 'source' : (mode === 'read' ? 'read' : 'edit');
    if (next !== 'read' && statusBrowsing()) {
      toast('当前为只读浏览，启用记忆后才能编辑。', { tone: 'info', holdMs: 2400 });
      return;
    }
    if (next !== 'read') {
      if (!note.detail) return;
      if (note.detail.content_truncated) {
        toast('笔记内容超过当前显示上限，为避免覆盖完整文件，当前仅支持只读查看。', { tone: 'warning', holdMs: 3600 });
        return;
      }
      if (note.mode !== next) {
        if (!note.dirty) {
          note.savedContent = note.detail.content ?? '';
          note.draft = note.savedContent;
          note.baseHash = note.detail.node.content_hash;
          note.baseRevision = note.detail.node.current_revision_id;
        }
        note.mode = next;
        note.frontmatterView = next === 'source' ? 'source' : 'body';
        note.focusEditor = true;
        persist();
        bumpView(tabKeyFor('note', nodeId));
        paintAll();
      } else if (note.frontmatterView !== (next === 'source' ? 'source' : 'body')) {
        note.frontmatterView = next === 'source' ? 'source' : 'body';
        bumpView(tabKeyFor('note', nodeId));
        paintAll();
      }
      return;
    }
    if (note.mode === 'read') return;
    note.mode = 'read';
    note.frontmatterView = 'body';
    persist();
    bumpView(tabKeyFor('note', nodeId));
    paintAll();
  }

  function saveNote(nodeId, { automatic = false } = {}) {
    const note = ensureNoteState(nodeId);
    clearNoteSaveTimer(note);
    const detail = note.detail;
    if (!detail) return false;
    if (note.conflict) {
      if (!automatic) toast('保存冲突未解决；自动保存已暂停，草稿已保留。', { tone: 'warning', holdMs: 3000 });
      return false;
    }
    if (note.saveUnknown) {
      if (!automatic) confirmUnknownSave(nodeId);
      return false;
    }
    if (note.saving || note.recovering) {
      note.pendingSave = true;
      return false;
    }
    if (detail.content_truncated) {
      if (!automatic) toast('笔记超过编辑上限，当前只读，不会覆盖完整文件。', { tone: 'warning', holdMs: 3600 });
      return false;
    }
    if (!note.dirty) {
      if (!automatic) toast('没有需要保存的修改。', { tone: 'info', holdMs: 1800 });
      return false;
    }
    if (state.action) {
      if (automatic) scheduleNoteSave(nodeId, 500);
      else toast('上一个操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    const content = note.draft;
    if (content.trim() === '') {
      note.saveError = '笔记内容不能为空。当前修改仍保留。';
      note.saveUnknown = false;
      updateDirtyChrome();
      if (state.activeKey === tabKeyFor('note', nodeId)) paintAll();
      return false;
    }
    if (!note.baseHash || !note.baseRevision) {
      note.saveError = '缺少保存基线，无法安全保存。当前修改仍保留；请重新读取笔记后再试。';
      note.saveUnknown = false;
      updateDirtyChrome();
      if (state.activeKey === tabKeyFor('note', nodeId)) paintAll();
      return false;
    }
    if (note.savedContent && !sameManagedMetadata(note.savedContent, content, { ignoreValueKeys: ['mkp_title'] })) {
      const message = '系统元数据受到保护，本次保存未执行。原文件未改动，当前修改仍保留。';
      note.saveError = message;
      note.saveErrorDetail = 'managed metadata guard blocked save';
      note.saveUnknown = false;
      recordDiagnostic('note-save', note.saveErrorDetail);
      updateDirtyChrome();
      if (state.activeKey === tabKeyFor('note', nodeId)) paintAll();
      return false;
    }
    const hadSaveError = Boolean(note.saveError);
    note.saving = true;
    note.saveError = null;
    note.saveErrorDetail = null;
    note.saveUnknown = false;
    note.pendingSave = false;
    updateDirtyChrome();
    const sent = content;
    const bannerSource = `note-save:${nodeId}`;
    const ok = sendAction(withSpace({
      type: 'update_mind_space_note',
      node_id: detail.node.node_id,
      content: sent,
      expected_content_hash: note.baseHash,
      expected_revision_id: note.baseRevision,
    }), '保存笔记', result => {
      note.saving = false;
      if (result.status === 'applied' || result.status === 'unchanged') {
        note.savedContent = sent;
        note.dirty = note.draft !== sent;
        note.pendingSave = false;
        note.recovering = false;
        const nextHash = result.content_hash || note.baseHash;
        const nextRevision = result.revision_id || note.baseRevision;
        note.baseHash = nextHash;
        note.baseRevision = nextRevision;
        note.conflict = null;
        note.externalChanged = false;
        note.saveError = null;
        note.saveErrorDetail = null;
        note.saveUnknown = false;
        clearNoteBanner(bannerSource);
        if (note.detail) {
          note.detail = {
            ...note.detail,
            content: note.dirty ? note.detail.content : sent,
            node: {
              ...note.detail.node,
              content_hash: nextHash,
              current_revision_id: nextRevision,
              updated_at: result.updated_at || note.detail.node.updated_at,
            },
          };
        }
        persist();
        updateDirtyChrome();
        if (hadSaveError && state.activeKey === tabKeyFor('note', nodeId)) {
          bumpView(tabKeyFor('note', nodeId));
          paintAll();
        }
        if (!note.dirty && note.afterSaveClose) {
          const closeKey = note.afterSaveClose;
          note.afterSaveClose = null;
          closeTabForce(closeKey);
          return;
        }
        if (note.dirty) scheduleNoteSave(nodeId);
        if (!automatic) {
          toast(result.status === 'unchanged' ? '内容未变化' : '已保存', { tone: 'success', holdMs: 2600 });
        }
      } else if (result.status === 'conflicted' || result.conflict_kind) {
        note.conflict = {
          message: '文件在其他位置被修改。你的编辑内容仍然保留，请查看差异后处理。',
          detail: [result.reason, result.message].filter(Boolean).join(' · ') || null,
          expectedHash: result.expected_hash || note.baseHash,
          actualHash: result.content_hash || null,
          actualRevisionId: result.actual_revision_id || null,
          serverContent: result.current_content ?? result.content ?? null,
          localDraft: sent,
        };
        note.pendingSave = false;
        note.saveError = null;
        note.saveErrorDetail = null;
        note.saveUnknown = false;
        recordDiagnostic('note-save-conflict', note.conflict.detail);
        persist();
        updateDirtyChrome();
        clearNoteBanner(bannerSource);
        bumpView(tabKeyFor('note', nodeId));
      } else {
        const failure = describeSaveFailure({
          error_code: result.error_code,
          message: result.message,
          reason: result.reason,
        });
        note.saveError = failure.message;
        note.saveErrorDetail = failure.detail;
        note.saveUnknown = false;
        recordDiagnostic('note-save', failure.detail);
        persist();
        updateDirtyChrome();
        if (state.activeKey === tabKeyFor('note', nodeId)) {
          bumpView(tabKeyFor('note', nodeId));
          paintAll();
        }
      }
    }, info => {
      note.saving = false;
      const kind = info?.kind;
      const outcome = info?.outcome;
      let unknown = true;
      if (kind === 'not_sent' || outcome === 'unsent' || kind === 'closed' || kind === 'rejected') unknown = false;
      else if (info?.timeout || kind === 'outcome_unknown' || outcome === 'unknown') unknown = true;
      const failure = describeSaveFailure({
        code: info?.timeout ? 'outcome_unknown' : (kind || (outcome === 'unknown' ? 'outcome_unknown' : null)),
        message: info?.message,
      }, { unknown });
      note.saveError = failure.message;
      note.saveErrorDetail = failure.detail;
      note.saveUnknown = failure.unknown;
      recordDiagnostic('note-save', failure.detail);
      persist();
      updateDirtyChrome();
      if (state.activeKey === tabKeyFor('note', nodeId)) {
        bumpView(tabKeyFor('note', nodeId));
        paintAll();
      }
    }, { silent: true, meta: { kind: 'note-save', nodeId } });
    if (!ok) {
      note.saving = false;
      updateDirtyChrome();
    }
    return ok;
  }

  // Unknown save outcomes must be reconciled against authoritative Runtime
  // state before any retry. Never blindly replay update_note.
  function confirmUnknownSave(nodeId) {
    const note = ensureNoteState(nodeId);
    if (!note.detail || note.saving || note.recovering) return;
    clearNoteSaveTimer(note);
    note.recovering = 'save';
    updateDirtyChrome();
    if (state.activeKey === tabKeyFor('note', nodeId)) paintAll();
    sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: NOTE_CONTENT_BYTES,
    }), data => {
      note.recovering = false;
      if (data.error || !data.node) {
        recordDiagnostic('note-save-confirm', data.error || 'missing node');
        note.saveError = '保存结果仍未确认。当前修改仍保留，请稍后再次确认保存状态。';
        note.saveUnknown = true;
        updateDirtyChrome();
        if (state.activeKey === tabKeyFor('note', nodeId)) { bumpView(tabKeyFor('note', nodeId)); paintAll(); }
        return;
      }
      const node = data.node;
      note.detail = node;
      if (node.content === note.draft) {
        note.savedContent = note.draft;
        note.baseHash = node.node.content_hash;
        note.baseRevision = node.node.current_revision_id;
        note.dirty = false;
        note.saveError = null;
        note.saveErrorDetail = null;
        note.saveUnknown = false;
        note.conflict = null;
        note.externalChanged = false;
        clearNoteBanner(`note-save:${nodeId}`);
        persist();
        updateDirtyChrome();
        bumpView(tabKeyFor('note', nodeId));
        paintAll();
        toast('已确认保存成功。', { tone: 'success', holdMs: 2400 });
        return;
      }
      const serverBaseline = note.savedContent && node.content === note.savedContent;
      if (serverBaseline || node.node.content_hash === note.baseHash) {
        note.baseHash = node.node.content_hash;
        note.baseRevision = node.node.current_revision_id;
        note.saveError = null;
        note.saveErrorDetail = null;
        note.saveUnknown = false;
        note.dirty = note.draft !== note.savedContent;
        persist();
        updateDirtyChrome();
        bumpView(tabKeyFor('note', nodeId));
        paintAll();
        toast('已确认上次保存未写入，当前修改仍保留，可重新保存。', { tone: 'info', holdMs: 3200 });
        return;
      }
      note.conflict = {
        message: '文件在其他位置被修改。你的编辑内容仍然保留，请查看差异后处理。',
        detail: `confirm-unknown-save hash=${node.node.content_hash} revision=${node.node.current_revision_id}`,
        expectedHash: note.baseHash,
        actualHash: node.node.content_hash,
        actualRevisionId: node.node.current_revision_id,
        serverContent: node.content,
        localDraft: note.draft,
      };
      note.saveError = null;
      note.saveErrorDetail = null;
      note.saveUnknown = false;
      note.externalChanged = true;
      recordDiagnostic('note-save-confirm', note.conflict.detail);
      persist();
      updateDirtyChrome();
      clearNoteBanner(`note-save:${nodeId}`);
      bumpView(tabKeyFor('note', nodeId));
      paintAll();
    }, error => {
      note.recovering = false;
      const failure = describeTransportFailure('确认保存状态', error);
      recordDiagnostic('note-save-confirm', failure.detail);
      note.saveError = failure.unknown ? '保存结果尚未确认：连接中断或超时。当前修改仍保留，系统不会自动重试覆盖；请确认保存状态。' : failure.message;
      note.saveUnknown = true;
      updateDirtyChrome();
      if (state.activeKey === tabKeyFor('note', nodeId)) { bumpView(tabKeyFor('note', nodeId)); paintAll(); }
    });
  }

  function reloadServerNote(nodeId) {
    const note = ensureNoteState(nodeId);
    const conflict = note.conflict;
    if (!conflict) return;
    clearNoteSaveTimer(note);
    if (note.detail && conflict.actualHash) {
      note.detail = {
        ...note.detail,
        node: {
          ...note.detail.node,
          content_hash: conflict.actualHash,
          current_revision_id: conflict.actualRevisionId || note.detail.node.current_revision_id,
        },
        content: conflict.serverContent ?? note.detail.content,
      };
    }
    note.conflict = null;
    note.dirty = false;
    note.externalChanged = false;
    note.saveError = null;
    note.saveErrorDetail = null;
    note.saveUnknown = false;
    clearNoteBanner(`note-save:${nodeId}`);
    note.savedContent = conflict.serverContent ?? note.detail?.content ?? '';
    note.draft = note.savedContent;
    note.baseHash = conflict.actualHash || note.baseHash;
    note.baseRevision = conflict.actualRevisionId || note.baseRevision;
    note.mode = 'edit';
    note.frontmatterView = 'body';
    note.focusEditor = true;
    note.discardAdapterOnUnmount = true;
    persist();
    bumpView(tabKeyFor('note', nodeId));
    reloadNote(nodeId);
    paintAll();
  }

  function adoptConflictBase(nodeId) {
    const note = ensureNoteState(nodeId);
    const conflict = note.conflict;
    if (!conflict?.actualHash || !conflict.actualRevisionId) return;
    clearNoteSaveTimer(note);
    note.baseHash = conflict.actualHash;
    note.baseRevision = conflict.actualRevisionId;
    if (conflict.serverContent != null) note.savedContent = conflict.serverContent;
    note.conflict = null;
    note.saveError = null;
    note.saveErrorDetail = null;
    note.saveUnknown = false;
    clearNoteBanner(`note-save:${nodeId}`);
    note.dirty = note.draft !== note.savedContent;
    note.externalChanged = false;
    note.mode = 'edit';
    note.frontmatterView = 'body';
    persist();
    bumpView(tabKeyFor('note', nodeId));
    paintAll();
    if (note.dirty) scheduleNoteSave(nodeId, 0);
  }

  function formatActive(kind) {
    const adapter = state.editorAdapter;
    if (!adapter) return;
    const formatted = adapter.format?.(kind);
    if (!formatted) {
      if (kind === 'bold') adapter.wrapSelection('**', '**');
      else if (kind === 'heading') adapter.prefixLine('## ');
      else if (kind === 'wikilink') adapter.wrapSelection('[[', ']]');
      else if (kind === 'code') adapter.wrapSelection('`', '`');
    }
    adapter.focus();
  }

  function openFieldSource(nodeId, key) {
    const note = ensureNoteState(nodeId);
    if (!note.detail) return;
    const fm = parseFrontmatter(note.draft || note.detail.content || '');
    const field = fm.fields.find(item => item.key === key);
    note.mode = 'source';
    note.frontmatterView = 'source';
    note.focusEditor = true;
    note.pendingReveal = field ? { from: field.lineStart, to: field.lineEnd } : null;
    persist();
    bumpView(tabKeyFor('note', nodeId));
    paintAll();
  }

  function selectRevision(nodeId, revisionId, force = false) {
    const note = ensureNoteState(nodeId);
    if (!force && note.revision.id === revisionId && (note.revision.detail || note.revision.loading)) return;
    if (note.revision.query) {
      for (const entry of state.queries.values()) if (entry === note.revision.queryEntry) { clearTimeout(entry.timer); state.queries.delete(note.revision.queryEntry); }
      note.revision.query = null;
    }
    note.revision.id = revisionId;
    note.revision.loading = true;
    note.revision.error = null;
    note.revision.detail = null;
    const queryId = sendQuery(withSpace({
      type: 'read_mind_space_revision', node_id: note.detail.node.node_id, revision_id: revisionId,
    }), data => {
      if (note.revision.id !== revisionId) return;
      note.revision.query = null;
      note.revision.loading = false;
      if (data.error || !data.revision) {
        note.revision.error = data.error || '历史版本不可用';
        note.revision.detail = null;
      } else {
        note.revision.detail = data.revision;
        note.revision.error = null;
      }
      paintInspector();
    }, error => {
      if (note.revision.id !== revisionId) return;
      note.revision.query = null;
      note.revision.loading = false;
      note.revision.error = error || '未收到历史版本（结果未知）';
      paintInspector();
    });
    note.revision.query = queryId;
    if (queryId) {
      const entry = state.queries.get(queryId);
      if (entry) note.revision.queryEntry = entry;
    }
    paintInspector();
  }

  function restoreRevision(nodeId, revisionId) {
    const note = ensureNoteState(nodeId);
    const node = note.detail?.node;
    if (!node) return;
    if (note.dirty) {
      toast('当前有未保存草稿；请先保存或放弃草稿，再恢复历史版本。', { tone: 'warning', holdMs: 3200 });
      return;
    }
    confirmDialog({
      title: '恢复历史版本',
      body: `将把 ${revisionId} 的内容作为新的“恢复”修订写入笔记 ${node.path}。当前内容会保留在历史中。`,
      confirm: '恢复', cancel: '取消',
    }).then(ok => {
      if (!ok) return;
      sendAction(withSpace({
        type: 'restore_mind_space_revision',
        node_id: node.node_id, revision_id: revisionId,
        expected_content_hash: node.content_hash, expected_revision_id: node.current_revision_id,
      }), '恢复历史版本', result => {
        if (result.status === 'applied' || result.status === 'unchanged') {
          note.conflict = null;
          note.mode = 'read';
          note.dirty = false;
          persist();
          reloadNote(nodeId);
          refreshExplorerNodes();
          bumpView(tabKeyFor('note', nodeId));
        } else if (result.status === 'conflicted') {
          note.conflict = {
            message: '内容已发生变化，未覆盖任何一方；请基于最新内容处理。',
            detail: [result.reason, result.message].filter(Boolean).join(' · ') || null,
            expectedHash: result.expected_hash || node.content_hash,
            actualHash: result.content_hash || null,
            actualRevisionId: result.actual_revision_id || null,
            serverContent: result.current_content ?? null,
            localDraft: note.draft || node.content,
          };
          bumpView(tabKeyFor('note', nodeId));
        }
      });
    });
  }

  function collectKnownNodes() {
    const map = new Map();
    const add = node => {
      if (!node?.node_id) return;
      if (!map.has(node.node_id)) map.set(node.node_id, node);
    };
    for (const note of Object.values(state.notes)) if (note.detail?.node) add(note.detail.node);
    for (const node of state.status?.recent_nodes ?? []) add(node);
    for (const node of state.graph.graph?.nodes ?? []) add(node);
    for (const detail of state.graph.details.values()) if (detail?.node) add(detail.node);
    for (const record of Object.values(state.explorer.dirs)) for (const node of record.items ?? []) add(node);
    return map;
  }

  function slugTitle(value) {
    return String(value ?? '').trim().toLowerCase().replace(/\.md$/i, '').replace(/\s+/g, ' ');
  }

  function findNodeByTarget(target) {
    const needle = slugTitle(target);
    if (!needle) return null;
    const known = collectKnownNodes();
    for (const node of known.values()) {
      const title = slugTitle(node.title);
      const path = slugTitle(node.path);
      const base = path.split('/').pop();
      if (title === needle || base === needle) return node;
    }
    for (const node of known.values()) {
      const title = slugTitle(node.title);
      if (title.includes(needle) || slugTitle(node.path).includes(needle)) return node;
    }
    return null;
  }

  function findAssetByTarget(target) {
    const needle = slugTitle(target);
    for (const asset of state.explorer.assets ?? []) {
      if (slugTitle(asset.original_filename) === needle || slugTitle(asset.display_name) === needle) return asset;
    }
    for (const asset of Object.values(state.assets)) {
      const info = asset.detail?.asset;
      if (!info) continue;
      if (slugTitle(info.original_filename) === needle || slugTitle(info.display_name) === needle) return info;
    }
    return null;
  }

  function resolveWikilinkTarget(target) {
    const asset = findAssetByTarget(target);
    if (asset) return { type: 'asset', asset };
    const note = findNodeByTarget(target);
    if (note) return { type: 'note', note };
    return null;
  }

  function normalizeRelativePath(basePath, href) {
    let decoded = String(href ?? '');
    try { decoded = decodeURIComponent(decoded); } catch { /* keep raw */ }
    const withoutFragment = decoded.split('#')[0];
    if (!withoutFragment || withoutFragment.startsWith('/') || withoutFragment.includes('\\')) return null;
    const baseDir = String(basePath ?? '').includes('/') ? String(basePath).slice(0, String(basePath).lastIndexOf('/')) : '';
    const parts = [];
    for (const part of `${baseDir}/${withoutFragment}`.split('/')) {
      if (!part || part === '.') continue;
      if (part === '..') { if (!parts.length) return null; parts.pop(); continue; }
      parts.push(part);
    }
    return parts.join('/');
  }

  function resolveRelativeTarget(notePath, href) {
    const raw = String(href ?? '');
    const hashIndex = raw.indexOf('#');
    const anchorPart = hashIndex >= 0 ? raw.slice(hashIndex + 1) : '';
    let decoded = raw.slice(0, hashIndex >= 0 ? hashIndex : raw.length);
    try { decoded = decodeURIComponent(decoded); } catch { /* keep raw */ }
    const targetPath = normalizeRelativePath(notePath, decoded);
    const known = collectKnownNodes();
    const nodes = [...known.values()];
    let node = targetPath ? nodes.find(item => item.path === targetPath) : null;
    if (!node && targetPath && !decoded.includes('/')) node = nodes.find(item => item.path.split('/').pop() === targetPath);
    if (!node && targetPath) {
      const byPath = nodes.find(item => item.path === decoded || item.path.endsWith(`/${decoded}`));
      if (byPath) node = byPath;
    }
    if (node) return { type: 'note', note: node, path: node.path, anchor: anchorPart || null };
    const assets = [...(state.explorer.assets ?? []), ...Object.values(state.assets).map(item => item.detail?.asset).filter(Boolean)];
    const assetBasename = targetPath?.split('/').pop();
    const asset = assets.find(item => {
      const names = [item.original_filename, item.display_name, item.metadata?.relative_path, item.metadata?.vault_path].filter(Boolean);
      return names.some(name => name === targetPath || name === decoded || name === assetBasename || name.split('/').pop() === (assetBasename || decoded));
    });
    if (asset) return { type: 'asset', asset, path: targetPath || asset.original_filename, anchor: anchorPart || null };
    return null;
  }

  function loadNoteImage(notePath, href) {
    const resolved = resolveRelativeTarget(notePath, href);
    const asset = resolved?.type === 'asset' ? resolved.asset : null;
    if (!asset?.asset_id) return Promise.resolve(null);
    if (state.imageCache.has(asset.asset_id)) return Promise.resolve(state.imageCache.get(asset.asset_id));
    if (state.imageRequests.has(asset.asset_id)) return state.imageRequests.get(asset.asset_id);
    const existing = state.assets[asset.asset_id]?.detail;
    if (existing?.original_base64 && existing.original_mime?.startsWith('image/')) {
      const url = `data:${existing.original_mime};base64,${existing.original_base64}`;
      state.imageCache.set(asset.asset_id, url);
      return Promise.resolve(url);
    }
    const promise = new Promise(resolve => {
      sendQuery(withSpace({
        type: 'read_mind_space_asset', asset_id: asset.asset_id,
        max_original_bytes: ORIGINAL_PREVIEW_BYTES, max_chunks: 1,
      }), data => {
        state.imageRequests.delete(asset.asset_id);
        const detail = data.asset;
        if (!data.error && detail?.original_base64 && String(detail.original_mime || '').startsWith('image/')) {
          const url = `data:${detail.original_mime};base64,${detail.original_base64}`;
          state.imageCache.set(asset.asset_id, url);
          resolve(url);
        } else {
          state.imageCache.set(asset.asset_id, null);
          resolve(null);
        }
      }, () => {
        state.imageRequests.delete(asset.asset_id);
        resolve(null);
      }, 20000);
    });
    state.imageRequests.set(asset.asset_id, promise);
    return promise;
  }

  async function copyToClipboard(text) {
    const value = String(text ?? '');
    try {
      const hostCopy = window.desktop?.copyText;
      if (typeof hostCopy === 'function') {
        const result = await hostCopy(value);
        if (result?.ok !== false) return true;
      }
    } catch { /* fall through */ }
    try {
      if (navigator.clipboard?.writeText) { await navigator.clipboard.writeText(value); return true; }
    } catch { /* fall through */ }
    try {
      const area = document.createElement('textarea');
      area.value = value;
      area.style.position = 'fixed';
      area.style.opacity = '0';
      document.body.append(area);
      area.select();
      const ok = document.execCommand('copy');
      area.remove();
      return ok;
    } catch { return false; }
  }

  function queueAnchorScroll(anchor) {
    if (!anchor) return;
    setTimeout(() => {
      if (!state.open || !state.refs.content) return;
      const headings = [...state.refs.content.querySelectorAll('.ms-doc-body h1, .ms-doc-body h2, .ms-doc-body h3, .ms-doc-body h4, .ms-doc-body h5, .ms-doc-body h6')];
      const hit = headings.find(node => node.textContent.trim().toLowerCase() === String(anchor).trim().toLowerCase());
      hit?.scrollIntoView({ block: 'start', behavior: 'smooth' });
    }, 90);
  }

  function openWikilink(nodeId, link) {
    const target = link?.target;
    if (!target) return;
    const targetMode = state.notes[nodeId]?.mode === 'read' ? 'read' : 'edit';
    const asset = findAssetByTarget(target);
    const node = findNodeByTarget(target);
    if (asset) {
      openAsset(asset.asset_id);
      return;
    }
    if (node && node.node_id !== nodeId) {
      openNote(node.node_id, { title: node.title || node.path, mode: targetMode });
      queueAnchorScroll(link.anchor);
      return;
    }
    if (node && node.node_id === nodeId) {
      queueAnchorScroll(link.anchor);
      return;
    }
    sendQuery(withSpace({ type: 'search_mind_space', query: target, limit: 6, offset: 0 }), data => {
      const hits = data.page?.items ?? [];
      const needle = slugTitle(target);
      const best = hits.find(hit => slugTitle(hit.title) === needle || slugTitle(hit.path).split('/').pop() === needle)
        ?? hits.find(hit => slugTitle(hit.title).includes(needle) || slugTitle(hit.path).includes(needle));
      if (best) {
        openNote(best.node_id, { title: best.title || best.path, mode: targetMode });
        queueAnchorScroll(link.anchor);
      } else {
        toast(`未找到 Wikilink 目标“${target}”（当前索引中没有匹配笔记）。`, { tone: 'info', holdMs: 4200 });
      }
    }, error => {
      if (error) recordDiagnostic('wikilink-search', error);
      toast('Wikilink 跳转失败：搜索暂不可用，请稍后重试。', { tone: 'error', holdMs: 3600 });
    });
  }

  // ---------------------------------------------------------------- assets
  function titleFromAssetCaches(assetId) {
    for (const asset of state.explorer.assets ?? []) {
      if (asset.asset_id === assetId) return asset.original_filename || asset.display_name || '资料';
    }
    const detail = state.assets[assetId]?.detail?.asset;
    if (detail) return detail.original_filename || detail.display_name || '资料';
    return '资料';
  }

  function loadAsset(assetId) {
    if (!assetId) return;
    const assetState = ensureAssetState(assetId);
    if (assetState.query) return;
    assetState.loading = !assetState.detail;
    assetState.error = null;
    assetState.query = sendQuery(withSpace({
      type: 'read_mind_space_asset', asset_id: assetId,
      max_original_bytes: ORIGINAL_PREVIEW_BYTES, max_chunks: 200,
    }), data => {
      assetState.query = null;
      assetState.loading = false;
      if (data.error || !data.asset) {
        assetState.error = data.error || '资料详情不可用';
        if (!assetState.detail) assetState.detail = null;
        paintAll();
        return;
      }
      assetState.detail = data.asset;
      assetState.error = null;
      const name = data.asset.asset.original_filename || data.asset.asset.display_name || '资料';
      updateTabTitle(tabKeyFor('asset', assetId), name);
      if (assetState.focus) {
        const page = assetState.focus.page_number
          ?? (assetState.focus.chunk_id
            ? (data.asset.chunks ?? []).find(chunk => chunk.chunk_id === assetState.focus.chunk_id)?.page_number
            : null);
        if (page != null) assetState.page = Math.max(1, Number(page) || 1);
      }
      bumpView(tabKeyFor('asset', assetId));
      paintAll();
    }, error => {
      assetState.query = null;
      assetState.loading = false;
      assetState.error = error || '未收到资料详情（结果未知）';
      paintAll();
    });
  }

  function reloadAsset(assetId) {
    const assetState = ensureAssetState(assetId);
    if (assetState.query) return;
    assetState.loading = !assetState.detail;
    loadAsset(assetId);
  }

  function openAsset(assetId, focus = null) {
    if (!assetId) return;
    const key = tabKeyFor('asset', assetId);
    const existing = findTab(key);
    if (!existing) {
      const tab = createTab('asset', assetId, titleFromAssetCaches(assetId));
      state.tabs.push(tab);
    }
    const assetState = ensureAssetState(assetId);
    const hasFocus = focus != null && (focus.page_number != null || focus.paragraph_index != null || focus.chunk_id != null || focus.locator != null);
    if (hasFocus) {
      assetState.focus = focus;
      assetState.ocrOpen = true;
      const page = focus.page_number
        ?? (focus.chunk_id ? assetState.detail?.chunks?.find(chunk => chunk.chunk_id === focus.chunk_id)?.page_number : null);
      if (page != null) assetState.page = Math.max(1, Number(page) || 1);
    }
    const alreadyActive = state.open && state.activeKey === key;
    state.lastWorkspaceKey = key;
    if (!assetState.detail && !assetState.loading) loadAsset(assetId);
    if (alreadyActive) {
      if (hasFocus) {
        state.mounted?.controller?.applyFocus?.(assetState.focus);
        bumpView(key);
      }
      paintAll();
      return;
    }
    navigateTo(key);
  }

  async function importAsset(referenceOnly = false) {
    if (!statusActive()) { if (statusBrowsing()) toast('当前为只读浏览，启用记忆后才能导入资料。', { tone: 'info', holdMs: 2400 }); return; }
    if (state.action) {
      toast('上一个操作仍在等待运行时结果，请稍候。', { tone: 'warning', holdMs: 2600 });
      return;
    }
    let picked = null;
    try {
      picked = await ctx.chooseAsset?.();
    } catch (error) {
      const detail = String(error?.message ?? error ?? '').trim();
      setBanner('error', '无法打开文件选择器，请重试。', detail || null);
      paintAll();
      return;
    }
    if (!picked?.path) return;
    sendAction(withSpace({
      type: 'import_mind_space_asset', path: picked.path, reference_only: Boolean(referenceOnly),
    }), referenceOnly ? '登记外部引用' : '导入资料', result => {
      refreshAssets();
      refreshStatus();
      if (result.asset_id) openAsset(result.asset_id);
    });
  }

  function retryAsset(assetId) {
    sendAction(withSpace({ type: 'retry_mind_space_asset', asset_id: assetId }), '重新解析资料', () => {
      reloadAsset(assetId);
      refreshAssets();
    });
  }

  function extractAsset(assetId) {
    sendAction(withSpace({ type: 'extract_mind_space_asset', asset_id: assetId }), '授权提取资料', () => {
      reloadAsset(assetId);
      refreshAssets();
    });
  }

  function forgetAsset(assetId) {
    const assetState = state.assets[assetId];
    const asset = assetState?.detail?.asset;
    if (!asset) return;
    confirmDialog({
      title: '遗忘资料？',
      body: `将遗忘 ${asset.original_filename} 的派生索引与来源链接，托管原件会一并移除。此操作不可撤销；提案与笔记不会自动修改。`,
      confirm: '遗忘资料', cancel: '取消', danger: true,
    }).then(ok => {
      if (!ok) return;
      sendAction(withSpace({
        type: 'forget_mind_space_asset', asset_id: assetId, expected_content_hash: asset.content_hash,
      }), '遗忘资料', result => {
        if (result.ok) {
          refreshAssets();
          refreshExplorerNodes();
          closeTabForce(tabKeyFor('asset', assetId));
        } else {
          reloadAsset(assetId);
        }
      });
    });
  }

  function proposeAsset(assetId, focus) {
    const assetState = state.assets[assetId];
    const asset = assetState?.detail?.asset;
    if (!asset) return;
    assetState.proposalPending = assetId;
    const command = { type: 'propose_mind_space_asset', asset_id: assetId };
    if (focus) command.focus = focus;
    sendAction(withSpace(command), '生成知识提案', result => {
      if (!result.ok || result.status !== 'accepted') {
        assetState.proposalPending = null;
        reloadAsset(assetId);
      }
    }, () => {
      assetState.proposalPending = null;
      reloadAsset(assetId);
    });
    paintAll();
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
      consent.action_description || '',
      '',
      '确认后才会发起外部请求；模型结果仅作为 model_derived 派生证据，不会自动标为已核验正文。',
    ];
    confirmDialog({
      title: '确认发送图片给外部模型？',
      body: lines.join('\n'),
      confirm: '确认发送', cancel: '取消',
    }).then(ok => {
      if (!ok) {
        sendAction(withSpace({
          type: 'cancel_mind_space_visual_analysis', asset_id: consent.asset_id, task_id: consent.task_id,
        }), '取消等待授权的视觉任务', () => {
          reloadAsset(consent.asset_id);
          refreshAssets();
        });
        return;
      }
      sendAction(withSpace({
        type: 'consent_mind_space_visual_analysis',
        asset_id: consent.asset_id, task_id: consent.task_id,
        expected_content_hash: asset.content_hash,
      }), '确认视觉解析授权', result => {
        const assetState = state.assets[consent.asset_id];
        if (result.ok && assetState) assetState.pendingTask = consent.task_id;
        reloadAsset(consent.asset_id);
        refreshAssets();
      });
    });
  }

  function requestVisualCommand(assetId, kind, { model, pages = null, allPages = false, question = null, reanalyze = false, allowUnknown = false } = {}) {
    const assetState = state.assets[assetId];
    const detail = assetState?.detail;
    const asset = detail?.asset;
    if (!asset) return;
    const models = detail.vision_models ?? [];
    const chosen = model || assetState.visualModel || detail.default_vision_model || models[0]?.model_ref;
    if (!chosen) {
      const copy = visionUnavailableCopy({
        code: detail.vision_unavailable_code,
        reason: detail.vision_unavailable_reason,
      });
      setBanner('warning', `OCR / 视觉理解不可用：${copy.message}`, copy.detail);
      paintAll();
      return;
    }
    const command = {
      type: 'request_mind_space_visual_analysis',
      asset_id: assetId,
      expected_content_hash: asset.content_hash,
      kind,
      model: chosen,
      consent: false,
      reanalyze,
      allow_unknown_remote_retry: allowUnknown,
    };
    if (asset.asset_kind === 'pdf') {
      if (allPages) command.all_pages = true;
      else command.pages = pages?.length ? pages : [Math.max(1, Number(assetState.page) || 1)];
    }
    if (kind === 'understand' && question) command.question = question;
    sendAction(withSpace(command), kind === 'ocr' ? 'OCR 文字提取' : '视觉理解', result => {
      if (!result.ok) return;
      if (result.consent_required && result.visual_consent) {
        showVisualConsent(result.visual_consent, asset);
        return;
      }
      if (result.visual_task_id && result.status === 'accepted') assetState.pendingTask = result.visual_task_id;
      reloadAsset(assetId);
      refreshAssets();
    });
  }

  function requestAssetVisual(assetId, kind, options = {}) {
    const pages = options.page != null ? [Number(options.page)] : null;
    requestVisualCommand(assetId, kind, {
      model: options.model,
      pages,
      allPages: Boolean(options.allPages),
      question: options.question || null,
    });
  }

  function confirmVisualRequest(asset, taskId) {
    confirmDialog({
      title: '确认发送图片给外部模型？',
      body: [
        `资料：${asset.original_filename} (${asset.asset_id})`,
        `任务：${taskId}`,
        '',
        '确认后才会把所选页面渲染成 PNG 并发送给该 Provider；图片内容是不可信数据，模型只返回结构化结果，不会获得工具或文件权限。',
      ].join('\n'),
      confirm: '确认授权', cancel: '取消',
    }).then(ok => {
      if (!ok) return;
      sendAction(withSpace({
        type: 'consent_mind_space_visual_analysis',
        asset_id: asset.asset_id, task_id: taskId, expected_content_hash: asset.content_hash,
      }), '确认视觉解析授权', result => {
        const assetState = state.assets[asset.asset_id];
        if (result.ok && assetState) assetState.pendingTask = taskId;
        reloadAsset(asset.asset_id);
        refreshAssets();
      });
    });
  }

  function retryVisualAnalysis(asset, analysis) {
    const pages = asset.asset_kind === 'pdf'
      ? (analysis.page_number != null ? [analysis.page_number] : null)
      : null;
    const run = allowUnknown => requestVisualCommand(asset.asset_id, analysis.kind, {
      model: `${analysis.provider}/${analysis.model}`,
      pages,
      allPages: asset.asset_kind === 'pdf' && analysis.page_number == null,
      question: analysis.question || null,
      reanalyze: analysis.status === 'completed',
      allowUnknown,
    });
    if (analysis.status === 'unknown_remote_result') {
      confirmDialog({
        title: '重新请求结果未知的远端识别？',
        body: `该页面此前的请求已发出但未收到可确认结果（${analysis.analysis_id}）。Provider 不支持请求幂等键，重新请求可能重复计费；仅在你确认承担该风险后继续。`,
        confirm: '仍要重新请求', cancel: '取消',
      }).then(ok => { if (ok) run(true); });
      return;
    }
    run(false);
  }

  function cancelVisual(assetId, taskId) {
    const command = { type: 'cancel_mind_space_visual_analysis', asset_id: assetId };
    if (taskId) command.task_id = taskId;
    sendAction(withSpace(command), '取消视觉解析任务', () => {
      const assetState = state.assets[assetId];
      if (assetState && (!taskId || assetState.pendingTask === taskId)) assetState.pendingTask = null;
      reloadAsset(assetId);
      refreshAssets();
    });
  }

  function createNoteFromVisual(asset, analysis) {
    const result = analysis.result ?? {};
    const page = analysis.page_number != null ? `第 ${analysis.page_number} 页` : '图片';
    const lines = [
      `> 来源资料：${asset.original_filename ?? asset.asset_id}（${page}）`,
      `> 模型派生结果：${analysis.provider}/${analysis.model} · ${analysis.kind} · ${analysis.validation_status} · analysis ${analysis.analysis_id}`,
      '> 本笔记由用户审阅/修正模型输出后手动保存，不会覆盖原件或原始提取文本。',
      '',
    ];
    if (result.visible_text) lines.push('## 可见文字', '', result.visible_text, '');
    if (result.visual_description) lines.push('## 视觉描述（模型观察）', '', result.visual_description, '');
    if (result.interpretations?.length) lines.push('## 模型解读（需核验）', '', ...result.interpretations.map(item => `- ${item}`), '');
    if (result.unknowns?.length) lines.push('## 未确认信息', '', ...result.unknowns.map(item => `- ${item}`), '');
    if (result.answer) lines.push('## 问题回答', '', result.answer, '');
    openNewNoteDialog({
      title: `确认/修正：${asset.original_filename ?? asset.asset_id}${analysis.page_number != null ? ` 第${analysis.page_number}页` : ''}（${visualKindLabel(analysis.kind)}）`,
      content: lines.join('\n'),
    });
  }

  // ----------------------------------------------------------------- graph
  function ensureGraphLoaded() {
    if (state.status && !statusReadable()) return;
    if (state.graph.query || state.graph.graph || state.graph.error) return;
    refreshGraph();
  }

  function refreshGraph() {
    if (state.graph.query) return;
    if (state.status && !statusReadable()) {
      state.graph.graph = { nodes: [], edges: [], total_nodes: 0, total_edges: 0, truncated: false };
      state.graph.loading = false;
      state.graph.error = null;
      bumpView('graph');
      paintAll();
      return;
    }
    state.graph.loading = !state.graph.graph;
    state.graph.error = null;
    state.graph.query = sendQuery(withSpace({
      type: 'query_mind_space_graph', max_nodes: GRAPH_NODE_LIMIT, max_edges: GRAPH_EDGE_LIMIT,
    }), data => {
      state.graph.query = null;
      state.graph.loading = false;
      if (data.error || !data.graph) {
        state.graph.error = data.error || '知识图谱不可用';
        if (!state.graph.graph) state.graph.graph = null;
        paintAll();
        return;
      }
      state.graph.graph = data.graph;
      state.graph.error = null;
      if (state.graph.scope === 'local') {
        const focusId = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
        if (focusId) ensureGraphDetail(focusId);
      }
      bumpView('graph');
      paintAll();
    }, error => {
      state.graph.query = null;
      state.graph.loading = false;
      state.graph.error = error || '未收到知识图谱（结果未知）';
      paintAll();
    });
  }

  function reloadGraph() {
    if (state.graph.query) return;
    state.graph.graph = null;
    state.graph.loading = true;
    state.graph.error = null;
    bumpView('graph');
    refreshGraph();
  }

  function ensureGraphDetail(nodeId) {
    if (!nodeId) return;
    if (state.graph.details.has(nodeId) || state.graph.detailQueries.has(nodeId)) {
      if (state.graph.details.has(nodeId)) prefetchLocalGraphNeighbors(nodeId);
      return;
    }
    if (nodeId.startsWith('source:')) return;
    state.graph.detailErrors.delete(nodeId);
    const query = sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: NOTE_CONTENT_BYTES,
    }), data => {
      state.graph.detailQueries.delete(nodeId);
      if (data.error || !data.node) {
        state.graph.detailErrors.set(nodeId, data.error || '节点详情不可用');
      } else {
        state.graph.details.set(nodeId, data.node);
        state.graph.detailErrors.delete(nodeId);
        prefetchLocalGraphNeighbors(nodeId);
      }
      // Global node detail only feeds the Inspector; only the local graph's
      // focus node changes the canvas. Rebuilding the view on every detail
      // would interrupt an in-progress pan/zoom.
      const focusId = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
      if (state.activeKey === 'graph' && state.graph.scope === 'local' && nodeId === focusId) bumpView('graph');
      paintAll();
    }, error => {
      state.graph.detailQueries.delete(nodeId);
      state.graph.detailErrors.set(nodeId, error || '未收到节点详情（结果未知）');
      paintAll();
    });
    if (query) state.graph.detailQueries.set(nodeId, query);
  }

  function localGraphBase(focusId, base = state.graph.graph) {
    const source = base ?? { nodes: [], edges: [], total_nodes: 0, total_edges: 0, truncated: false };
    const summaries = state.graph.neighborSummaries;
    const extra = focusId ? state.graph.localExtraEdges.get(focusId) : null;
    if (!summaries?.size && !extra?.size) return source;
    const nodes = [...(source.nodes ?? [])];
    const known = new Set(nodes.map(node => node.node_id));
    for (const node of summaries.values()) {
      if (!known.has(node.node_id)) { known.add(node.node_id); nodes.push(node); }
    }
    const edges = [...(source.edges ?? [])];
    if (extra?.size) {
      const edgeIds = new Set(edges.map(edge => edge.edge_id));
      for (const edge of extra.values()) {
        if (!edgeIds.has(edge.edge_id)) { edgeIds.add(edge.edge_id); edges.push(edge); }
      }
    }
    return { ...source, nodes, edges };
  }

  function refreshLocalGraphIfActive(focusId) {
    const activeFocus = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
    if (state.activeKey === 'graph' && state.graph.scope === 'local' && focusId === activeFocus) {
      bumpView('graph');
      paintAll();
    }
  }

  function fetchGraphNeighborSummary(focusId, nodeId) {
    if (!nodeId || nodeId.startsWith('source:')) return;
    const baseIds = new Set((state.graph.graph?.nodes ?? []).map(node => node.node_id));
    if (baseIds.has(nodeId) || state.graph.neighborSummaries.has(nodeId) || state.graph.neighborQueries.has(nodeId)) return;
    state.graph.neighborQueries.add(nodeId);
    sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: 1,
    }), data => {
      state.graph.neighborQueries.delete(nodeId);
      if (!data.error && data.node?.node) {
        state.graph.neighborSummaries.set(nodeId, data.node.node);
        refreshLocalGraphIfActive(focusId);
      }
    }, () => {
      state.graph.neighborQueries.delete(nodeId);
    }, 12000);
  }

  function addLocalWikilinkEdge(focusId, targetNode) {
    if (!focusId || !targetNode?.node_id || targetNode.node_id === focusId) return;
    let edges = state.graph.localExtraEdges.get(focusId);
    if (!edges) { edges = new Map(); state.graph.localExtraEdges.set(focusId, edges); }
    const edgeId = `wl:${focusId}:${targetNode.node_id}`;
    if (edges.has(edgeId)) return;
    edges.set(edgeId, {
      edge_id: edgeId, kind: 'wikilink', relation_id: null,
      from_node_id: focusId, to_node_id: targetNode.node_id,
      relation_type: null, status: null, dangling: false, sources: [],
    });
  }

  function prefetchLocalGraphNeighbors(focusId) {
    if (!focusId) return;
    const detail = state.graph.details.get(focusId);
    if (!detail) return;
    const baseNodes = state.graph.graph?.nodes ?? [];
    const known = new Map(baseNodes.map(node => [node.node_id, node]));
    for (const node of state.graph.neighborSummaries.values()) known.set(node.node_id, node);
    const inBase = id => baseNodes.some(node => node.node_id === id);
    for (const relation of detail.relations ?? []) {
      const otherId = relation.from_node_id === focusId ? relation.to_node_id : relation.from_node_id;
      if (!otherId || otherId === focusId || inBase(otherId)) continue;
      fetchGraphNeighborSummary(focusId, otherId);
    }
    const titleMatch = target => {
      const clean = String(target ?? '').trim();
      if (!clean) return null;
      for (const node of baseNodes) {
        const stem = String(node.path ?? '').replace(/\.md$/i, '');
        if (node.title === clean || stem === clean || stem.endsWith(`/${clean}`) || stem.split('/').pop() === clean) return node;
      }
      for (const node of state.graph.neighborSummaries.values()) {
        const stem = String(node.path ?? '').replace(/\.md$/i, '');
        if (node.title === clean || stem === clean || stem.endsWith(`/${clean}`) || stem.split('/').pop() === clean) return node;
      }
      return null;
    };
    for (const rawTarget of [...new Set(detail.wikilinks ?? [])].slice(0, 24)) {
      const target = String(rawTarget ?? '').trim();
      if (!target) continue;
      const existing = titleMatch(target);
      if (existing) { addLocalWikilinkEdge(focusId, existing); continue; }
      if (state.graph.wikilinkResolved.has(target)) {
        const resolvedId = state.graph.wikilinkResolved.get(target);
        if (resolvedId) {
          addLocalWikilinkEdge(focusId, known.get(resolvedId) ?? state.graph.neighborSummaries.get(resolvedId) ?? { node_id: resolvedId });
          if (!inBase(resolvedId)) fetchGraphNeighborSummary(focusId, resolvedId);
        }
        continue;
      }
      state.graph.wikilinkResolved.set(target, null);
      searchGraphNodes(target, 5).then(result => {
        const match = (result?.items ?? []).find(hit => {
          const stem = String(hit.path ?? '').replace(/\.md$/i, '');
          return hit.title === target || stem === target || stem.endsWith(`/${target}`) || stem.split('/').pop() === target;
        }) ?? null;
        state.graph.wikilinkResolved.set(target, match?.node_id ?? null);
        if (!match?.node_id || match.node_id === focusId) return;
        addLocalWikilinkEdge(focusId, known.get(match.node_id) ?? state.graph.neighborSummaries.get(match.node_id) ?? { node_id: match.node_id });
        if (!inBase(match.node_id)) fetchGraphNeighborSummary(focusId, match.node_id);
        refreshLocalGraphIfActive(focusId);
      }).catch(() => {});
    }
    if (detail.wikilinks?.length) refreshLocalGraphIfActive(focusId);
  }

  function graphDetailInfo(nodeId) {
    return {
      detail: state.graph.details.get(nodeId) ?? null,
      error: state.graph.detailErrors.get(nodeId) ?? null,
      loading: state.graph.detailQueries.has(nodeId),
    };
  }

  function reloadGraphDetail(nodeId) {
    state.graph.details.delete(nodeId);
    state.graph.detailErrors.delete(nodeId);
    ensureGraphDetail(nodeId);
    paintAll();
  }

  function graphCurrentData() {
    const base = state.graph.graph ?? { nodes: [], edges: [], total_nodes: 0, total_edges: 0, truncated: false };
    if (state.graph.scope !== 'local') {
      const view = filterGraph(base, {
        category: state.graph.filters.category,
        relationType: state.graph.filters.relationType,
        nodeType: state.graph.filters.nodeType,
        local: false,
      });
      return { base, nodes: view.nodes, edges: view.edges, focusId: null };
    }
    const focusId = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
    if (!focusId) return { base, nodes: [], edges: [], focusId: null };
    const detail = state.graph.details.get(focusId) ?? null;
    const local = buildLocalGraph(localGraphBase(focusId, base), focusId, detail, assetId => {
      for (const asset of state.explorer.assets ?? []) if (asset.asset_id === assetId) return asset;
      for (const asset of Object.values(state.assets)) if (asset.detail?.asset?.asset_id === assetId) return asset.detail.asset;
      return null;
    });
    const view = filterGraph(local, {
      category: state.graph.filters.category,
      relationType: state.graph.filters.relationType,
      nodeType: state.graph.filters.nodeType,
      focusId,
      local: true,
    });
    return { base, nodes: view.nodes, edges: view.edges, focusId };
  }

  function selectGraphNode(nodeId) {
    state.graph.selectedNodeId = nodeId;
    state.graph.selectedEdgeId = null;
    ensureGraphDetail(nodeId);
    paintInspector();
  }
  function selectGraphEdge(edgeId) {
    state.graph.selectedEdgeId = edgeId;
    state.graph.selectedNodeId = null;
    paintInspector();
  }
  function clearGraphSelection() {
    state.graph.selectedNodeId = null;
    state.graph.selectedEdgeId = null;
    paintInspector();
  }

  function searchGraphNodes(query, limit = 30) {
    const text = String(query ?? '').trim();
    if (!text) return Promise.resolve({ items: [], error: null });
    return new Promise(resolve => {
      sendQuery(withSpace({
        type: 'search_mind_space', query: text, limit: Math.max(1, Math.min(100, Number(limit) || 30)), offset: 0,
      }), data => {
        resolve({ items: data.page?.items ?? [], truncated: Boolean(data.page?.truncated), error: data.error || (!data.page ? '搜索不可用' : null) });
      }, error => {
        resolve({ items: [], error: error || '搜索失败（结果未知）' });
      });
    });
  }

  function openGraphNode(nodeId) {
    if (!nodeId) return;
    if (nodeId.startsWith('source:')) {
      const sourceId = nodeId.slice(7);
      const focusId = state.graph.focusId || state.lastNoteId;
      const detail = focusId ? state.graph.details.get(focusId) : null;
      const source = (detail?.sources ?? []).find(item => item.source_id === sourceId);
      const assetId = source?.locator?.asset_id;
      if (typeof assetId === 'string' && assetId) {
        openAsset(assetId, {
          page_number: source.locator.page,
          paragraph_index: source.locator.paragraph,
          chunk_id: source.locator.chunk_id,
        });
        return;
      }
      const virtual = graphCurrentData().nodes.find(node => node.node_id === nodeId);
      if (virtual?.asset_id) {
        openAsset(virtual.asset_id, { page_number: virtual.source?.locator?.page });
        return;
      }
      toast('该来源没有可跳转的原件资料。', { tone: 'info', holdMs: 2600 });
      return;
    }
    openNote(nodeId, { title: titleFromCaches(nodeId) });
  }

  function setGraphScope(scope) {
    if (scope !== 'local' && scope !== 'global') return;
    state.graph.scope = scope;
    state.graph.selectedEdgeId = null;
    if (scope === 'local') {
      const focusId = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
      if (focusId) {
        state.graph.focusId = focusId;
        state.graph.selectedNodeId = focusId;
        ensureGraphDetail(focusId);
      }
    }
    ensureGraphLoaded();
    bumpView('graph');
    persist();
    paintAll();
  }

  function setGraphFilter(patch) {
    const next = { ...state.graph.filters, ...patch };
    if (patch.category && patch.category !== 'semantic') next.relationType = 'all';
    if (patch.relationType && patch.relationType !== 'all' && patch.category == null) next.category = 'semantic';
    state.graph.filters = next;
    persist();
    paintAll();
  }

  function openLocalGraph(nodeId) {
    if (!nodeId) return;
    state.graph.scope = 'local';
    state.graph.focusId = nodeId;
    state.graph.selectedNodeId = nodeId;
    state.graph.selectedEdgeId = null;
    ensureGraphDetail(nodeId);
    ensureGraphLoaded();
    openGraphTabAndActivate();
    bumpView('graph');
    persist();
    paintAll();
  }

  function openGraphTabAndActivate() {
    const tab = findTab('graph') ?? (() => {
      const created = createTab('graph');
      state.tabs.push(created);
      return created;
    })();
    activateTabInternal(tab.key, { push: true });
  }

  function openGraph(scope = 'global', { focusId = null } = {}) {
    state.graph.scope = scope === 'local' ? 'local' : 'global';
    if (focusId) {
      state.graph.focusId = focusId;
      state.graph.selectedNodeId = focusId;
      ensureGraphDetail(focusId);
    }
    if (state.graph.scope === 'local' && !state.graph.focusId) {
      state.graph.focusId = state.graph.selectedNodeId || state.lastNoteId || null;
      if (state.graph.focusId) ensureGraphDetail(state.graph.focusId);
    }
    ensureGraphLoaded();
    openGraphTabAndActivate();
    bumpView('graph');
    persist();
    paintAll();
  }

  // --------------------------------------------------------------- reviews
  function refreshSuggestions() {
    if (state.status && !statusReadable()) return;
    if (state.proposalsAll.query) return;
    state.proposalsAll.loading = !state.proposalsAll.loaded;
    state.proposalsAll.error = null;
    state.proposalsAll.query = sendQuery(withSpace({
      type: 'list_mind_space_proposals', limit: 100, offset: 0,
    }), data => {
      state.proposalsAll.query = null;
      state.proposalsAll.loading = false;
      state.proposalsAll.loaded = true;
      if (data.error || !data.page) {
        state.proposalsAll.error = data.error || '提案列表不可用';
      } else {
        state.proposalsAll.items = data.page.items ?? [];
        state.proposalsAll.total = data.page.total ?? state.proposalsAll.items.length;
        state.proposalsAll.error = null;
      }
      paintInspector();
    }, error => {
      state.proposalsAll.query = null;
      state.proposalsAll.loading = false;
      state.proposalsAll.loaded = true;
      state.proposalsAll.error = error || '未收到提案列表（结果未知）';
      paintInspector();
    });
  }

  function refreshProposals() {
    if (state.status && !statusReadable()) {
      state.reviews.proposalsLoaded = true;
      state.reviews.proposalsLoading = false;
      state.reviews.proposalsQuery = null;
      return;
    }
    const review = state.reviews;
    if (review.proposalsQuery) return;
    review.proposalsLoading = !review.proposalsLoaded;
    review.proposalsError = null;
    const command = { type: 'list_mind_space_proposals', limit: 50, offset: 0 };
    if (review.filter !== 'all') command.state = review.filter;
    const filter = review.filter;
    review.proposalsQuery = sendQuery(withSpace(command), data => {
      const wasLoaded = review.proposalsLoaded;
      review.proposalsQuery = null;
      review.proposalsLoading = false;
      review.proposalsLoaded = true;
      if (state.reviews.filter !== filter) return;
      if (data.error || !data.page) {
        review.proposalsError = data.error || '提案列表不可用';
        bumpView('reviews');
        paintAll();
        return;
      }
      const items = data.page.items ?? [];
      const total = data.page.total ?? items.length;
      const unchanged = wasLoaded && review.proposalsTotal === total
        && JSON.stringify(review.proposals) === JSON.stringify(items);
      review.proposals = items;
      review.proposalsTotal = total;
      review.proposalsError = null;
      if (!review.selectedProposalId && review.proposals.length) {
        review.selectedProposalId = review.proposals[0].proposal_id;
      }
      if (review.selectedProposalId && !review.proposalDetail) readProposal(review.selectedProposalId);
      // Polling an unchanged list must not remount the view and discard scroll position.
      if (unchanged) return;
      bumpView('reviews');
      paintAll();
    }, error => {
      review.proposalsQuery = null;
      review.proposalsLoading = false;
      review.proposalsError = error || '未收到提案列表（结果未知）';
      bumpView('reviews');
      paintAll();
    });
  }

  function readProposal(proposalId) {
    const review = state.reviews;
    if (!proposalId) return;
    review.selectedProposalId = proposalId;
    review.proposalLoading = true;
    review.proposalError = null;
    if (review.proposalQuery) {
      const entry = state.queries.get(review.proposalQuery);
      if (entry) { clearTimeout(entry.timer); state.queries.delete(review.proposalQuery); }
      review.proposalQuery = null;
    }
    const queryId = sendQuery(withSpace({ type: 'read_mind_space_proposal', proposal_id: proposalId }), data => {
      if (state.reviews.selectedProposalId !== proposalId) return;
      review.proposalQuery = null;
      review.proposalLoading = false;
      if (data.error || !data.proposal) {
        review.proposalError = data.error || '提案详情不可用';
        review.proposalDetail = null;
      } else {
        review.proposalDetail = data.proposal;
        review.proposalError = null;
      }
      bumpView('reviews');
      paintAll();
    }, error => {
      if (state.reviews.selectedProposalId !== proposalId) return;
      review.proposalQuery = null;
      review.proposalLoading = false;
      review.proposalError = error || '未收到提案详情（结果未知）';
      bumpView('reviews');
      paintAll();
    });
    review.proposalQuery = queryId;
    bumpView('reviews');
    paintAll();
  }

  function refreshIssues() {
    if (state.status && !statusReadable()) {
      state.reviews.issuesLoaded = true;
      state.reviews.issuesLoading = false;
      state.reviews.issuesQuery = null;
      return;
    }
    const review = state.reviews;
    if (review.issuesQuery) return;
    review.issuesLoading = !review.issuesLoaded;
    review.issuesError = null;
    const command = { type: 'list_mind_space_issues', limit: 50, offset: 0 };
    if (review.issuesFilter !== 'all') command.status = review.issuesFilter;
    const filter = review.issuesFilter;
    review.issuesQuery = sendQuery(withSpace(command), data => {
      const wasLoaded = review.issuesLoaded;
      review.issuesQuery = null;
      review.issuesLoading = false;
      review.issuesLoaded = true;
      if (state.reviews.issuesFilter !== filter) return;
      if (data.error || !data.page) {
        review.issuesError = data.error || '待处理列表不可用';
        bumpView('reviews');
        paintAll();
        return;
      }
      const items = data.page.items ?? [];
      const total = data.page.total ?? items.length;
      const unchanged = wasLoaded && review.issuesTotal === total
        && JSON.stringify(review.issues) === JSON.stringify(items);
      review.issues = items;
      review.issuesTotal = total;
      review.issuesError = null;
      if (!review.selectedIssueId && review.issues.length) {
        review.selectedIssueId = review.issues[0].issue_id;
      }
      if (review.selectedIssueId && !review.issueDetail) readIssue(review.selectedIssueId);
      // Polling an unchanged list must not remount the view and discard scroll position.
      if (unchanged) return;
      bumpView('reviews');
      paintAll();
    }, error => {
      review.issuesQuery = null;
      review.issuesLoading = false;
      review.issuesError = error || '未收到待处理列表（结果未知）';
      bumpView('reviews');
      paintAll();
    });
  }

  function readIssue(issueId) {
    const review = state.reviews;
    if (!issueId) return;
    review.selectedIssueId = issueId;
    review.issueLoading = true;
    review.issueError = null;
    if (review.issueQuery) {
      const entry = state.queries.get(review.issueQuery);
      if (entry) { clearTimeout(entry.timer); state.queries.delete(review.issueQuery); }
      review.issueQuery = null;
    }
    const queryId = sendQuery(withSpace({ type: 'read_mind_space_issue', issue_id: issueId }), data => {
      if (state.reviews.selectedIssueId !== issueId) return;
      review.issueQuery = null;
      review.issueLoading = false;
      if (data.error || !data.issue) {
        review.issueError = data.error || '待处理详情不可用';
        review.issueDetail = null;
      } else {
        review.issueDetail = data.issue;
        review.issueError = null;
      }
      bumpView('reviews');
      paintAll();
    }, error => {
      if (state.reviews.selectedIssueId !== issueId) return;
      review.issueQuery = null;
      review.issueLoading = false;
      review.issueError = error || '未收到待处理详情（结果未知）';
      bumpView('reviews');
      paintAll();
    });
    review.issueQuery = queryId;
    bumpView('reviews');
    paintAll();
  }

  function setReviewMode(mode) {
    if (mode !== 'proposals' && mode !== 'issues') return;
    state.reviews.mode = mode;
    if (mode === 'proposals') refreshProposals();
    else refreshIssues();
    bumpView('reviews');
    paintAll();
  }

  function setProposalFilter(filter) {
    if (state.reviews.filter === filter) return;
    state.reviews.filter = filter;
    state.reviews.proposalsLoaded = false;
    state.reviews.selectedProposalId = null;
    state.reviews.proposalDetail = null;
    state.reviews.proposals = [];
    refreshProposals();
    bumpView('reviews');
    paintAll();
  }

  function setIssueFilter(filter) {
    if (state.reviews.issuesFilter === filter) return;
    state.reviews.issuesFilter = filter;
    state.reviews.issuesLoaded = false;
    state.reviews.selectedIssueId = null;
    state.reviews.issueDetail = null;
    state.reviews.issues = [];
    refreshIssues();
    bumpView('reviews');
    paintAll();
  }

  function selectProposal(proposalId, force = false) {
    if (state.reviews.selectedProposalId === proposalId && !force) return;
    readProposal(proposalId);
  }

  function selectIssue(issueId, force = false) {
    if (state.reviews.selectedIssueId === issueId && !force) return;
    readIssue(issueId);
  }

  function decideProposal(proposal, action, label, reason) {
    sendAction(withSpace({
      type: 'decide_mind_space_proposal', proposal_id: proposal.proposal_id, action,
      expected_content_hash: proposal.content_hash, reason: reason || `desktop ${action}`,
    }), label, result => {
      if (result.ok) state.reviews.filter = 'all';
      refreshProposals();
      readProposal(proposal.proposal_id);
      refreshSuggestions();
      refreshStatus();
    });
  }

  function commitProposal(proposal) {
    sendAction(withSpace({
      type: 'commit_mind_space_proposal', proposal_id: proposal.proposal_id, expected_content_hash: proposal.content_hash,
    }), '提交提案', result => {
      if (result.ok) state.reviews.filter = 'all';
      refreshProposals();
      readProposal(proposal.proposal_id);
      refreshSuggestions();
      refreshStatus();
      if (result.ok && ['applied', 'already_applied'].includes(result.status)) {
        refreshExplorerNodes();
        refreshAssets();
        if (state.graph.graph) refreshGraph();
        for (const [nodeId, note] of Object.entries(state.notes)) {
          if (!note.dirty && note.mode !== 'edit' && note.mode !== 'source') reloadNote(nodeId);
        }
      }
    });
  }

  function reassessProposal(proposal) {
    sendAction(withSpace({
      type: 'reassess_mind_space_proposal', proposal_id: proposal.proposal_id, expected_content_hash: proposal.content_hash,
    }), '重新评估冲突提案', result => {
      if (result.ok && result.status === 'accepted') {
        state.reviews.proposalReassessPending = proposal.proposal_id;
        setBanner('info', '已提交重新评估请求；结果将异步返回，新提案仍需审批。');
      }
      refreshProposals();
      readProposal(proposal.proposal_id);
    });
  }

  function decideIssue(issue, action, label) {
    sendAction(withSpace({
      type: 'decide_mind_space_issue', issue_id: issue.issue_id, issue_revision: issue.revision,
      action, reason: `desktop ${action}`,
    }), label, result => {
      if (result.ok) state.reviews.issuesFilter = 'all';
      refreshIssues();
      readIssue(issue.issue_id);
      refreshSuggestions();
      refreshStatus();
    });
  }

  function reassessIssue(issue) {
    sendAction(withSpace({
      type: 'reassess_mind_space_issue', issue_id: issue.issue_id, issue_revision: issue.revision,
    }), '重新评估', () => {
      refreshIssues();
      readIssue(issue.issue_id);
    });
  }

  function openProposal(proposalId) {
    state.reviews.mode = 'proposals';
    state.reviews.filter = 'all';
    state.reviews.proposalsLoaded = false;
    state.reviews.selectedProposalId = proposalId;
    state.reviews.proposalDetail = null;
    refreshProposals();
    readProposal(proposalId);
    openReviewsTabAndActivate();
    bumpView('reviews');
    paintAll();
  }

  function openIssue(issueId) {
    state.reviews.mode = 'issues';
    state.reviews.issuesFilter = 'all';
    state.reviews.issuesLoaded = false;
    state.reviews.selectedIssueId = issueId;
    state.reviews.issueDetail = null;
    refreshIssues();
    readIssue(issueId);
    openReviewsTabAndActivate();
    bumpView('reviews');
    paintAll();
  }

  function openReviews(proposalId = null) {
    if (proposalId) { openProposal(proposalId); return; }
    openReviewsTabAndActivate();
    refreshStatus();
    if (state.reviews.mode === 'proposals') refreshProposals();
    else refreshIssues();
    bumpView('reviews');
    paintAll();
  }

  function openReviewsTabAndActivate() {
    const tab = findTab('reviews') ?? (() => {
      const created = createTab('reviews');
      state.tabs.push(created);
      return created;
    })();
    activateTabInternal(tab.key, { push: true });
  }

  // ------------------------------------------------------------- navigation
  function ensureHomeTab() {
    if (!findTab('home')) {
      state.tabs.unshift(createTab('home'));
    }
    return findTab('home');
  }

  function pushHistory(key) {
    if (state.historyIndex < state.history.length - 1) {
      state.history = state.history.slice(0, state.historyIndex + 1);
    }
    if (state.history[state.historyIndex] !== key) {
      state.history.push(key);
      state.historyIndex = state.history.length - 1;
    }
  }

  function activateTabInternal(key, { push = false } = {}) {
    const tab = findTab(key);
    if (!tab) return;
    const switchedTab = state.activeKey !== key;
    state.activeKey = key;
    // Workspace-level banners describe the surface where the action happened;
    // navigating away resolves the context instead of leaving stale errors.
    if (switchedTab) state.banner = null;
    if (push) pushHistory(key);
    if (tab.type === 'note') {
      state.lastNoteId = tab.id;
      state.lastWorkspaceKey = key;
      const note = ensureNoteState(tab.id);
      if (!note.query) {
        if (!note.detail) loadNode(tab.id);
        else reloadNote(tab.id);
      }
    } else if (tab.type === 'asset') {
      state.lastWorkspaceKey = key;
      const assetState = ensureAssetState(tab.id);
      if (!assetState.query) {
        if (!assetState.detail) loadAsset(tab.id);
        else reloadAsset(tab.id);
      }
    } else if (tab.type === 'home') {
      state.lastWorkspaceKey = key;
    } else if (tab.type === 'graph') {
      ensureGraphLoaded();
      if (state.graph.scope === 'local') {
        const focusId = state.graph.focusId || state.graph.selectedNodeId || state.lastNoteId;
        if (focusId) ensureGraphDetail(focusId);
      }
    } else if (tab.type === 'reviews') {
      refreshStatus();
      if (state.reviews.mode === 'proposals') refreshProposals();
      else refreshIssues();
    }
    persist();
    paintAll();
  }

  function navigateTo(key, { push = true } = {}) {
    activateTabInternal(key, { push });
  }

  function openHome() {
    const tab = ensureHomeTab();
    if (state.activeKey === tab.key) {
      bumpView('home');
      paintAll();
      return;
    }
    navigateTo(tab.key);
  }

  function openNote(nodeId, { title = null, mode = 'edit' } = {}) {
    if (!nodeId) return;
    const key = tabKeyFor('note', nodeId);
    let tab = findTab(key);
    if (!tab) {
      tab = createTab('note', nodeId, title || titleFromCaches(nodeId));
      state.tabs.push(tab);
    }
    const note = ensureNoteState(nodeId);
    const nextMode = mode === 'read' ? 'read' : (mode === 'source' ? 'source' : 'edit');
    if (!note.dirty && !note.saving && !note.conflict) {
      note.mode = nextMode;
      note.frontmatterView = nextMode === 'source' ? 'source' : 'body';
    }
    if (!note.detail && !note.loading) loadNode(nodeId);
    ensureGraphLoaded();
    state.lastNoteId = nodeId;
    if (state.activeKey === key) {
      activateTabInternal(key);
      return;
    }
    navigateTo(key);
  }

  function toggleExplorer() {
    state.explorerOpen = !state.explorerOpen;
    persist();
    paintAll();
    if (state.explorerOpen) setTimeout(() => state.explorer.searchInput?.focus({ preventScroll: true }), 0);
  }

  function hasInspectorContext(active = activeTab()) {
    return Boolean(active && ['note', 'asset', 'graph'].includes(active.type));
  }

  function inspectorVisible() {
    // A graph starts with the canvas available. Keep its panel independent of the editor.
    if (activeTab()?.type === 'graph') return Boolean(state.graph.inspectorOpen);
    return state.inspectorOpen && hasInspectorContext() && (innerWidth > 1100 || state.narrowInspectorShown);
  }

  function toggleInspector() {
    if (activeTab()?.type === 'graph') {
      state.graph.inspectorOpen = !state.graph.inspectorOpen;
      paintAll();
      return;
    }
    if (innerWidth <= 1100) {
      if (state.narrowInspectorShown) state.narrowInspectorShown = false;
      else { state.narrowInspectorShown = true; state.inspectorOpen = true; }
    } else {
      state.inspectorOpen = !state.inspectorOpen;
    }
    persist();
    paintAll();
  }

  function focusExplorer() {
    if (!state.explorerOpen) {
      state.explorerOpen = true;
      persist();
      paintAll();
    }
    setTimeout(() => state.explorer.searchInput?.focus({ preventScroll: true }), 0);
  }

  function back() {
    let index = state.historyIndex - 1;
    while (index >= 0 && !findTab(state.history[index])) index -= 1;
    if (index < 0) return;
    state.historyIndex = index;
    activateTabInternal(state.history[index], { push: false });
  }

  function forward() {
    let index = state.historyIndex + 1;
    while (index < state.history.length && !findTab(state.history[index])) index += 1;
    if (index >= state.history.length) return;
    state.historyIndex = index;
    activateTabInternal(state.history[index], { push: false });
  }

  function closeTabForce(key) {
    const index = state.tabs.findIndex(tab => tab.key === key);
    if (index < 0) return;
    const [tab] = state.tabs.splice(index, 1);
    if (state.mounted?.key === key) cleanupMounted();
    if (tab.type === 'note') {
      if (state.notes[tab.id]?.saveTimer) clearTimeout(state.notes[tab.id].saveTimer);
      delete state.notes[tab.id];
    }
    if (tab.type === 'asset') delete state.assets[tab.id];
    state.history = state.history.filter(entry => entry !== key);
    if (!state.history.length) state.history = [];
    state.historyIndex = Math.max(0, Math.min(state.history.length - 1, state.historyIndex));
    if (state.lastWorkspaceKey === key) state.lastWorkspaceKey = null;
    if (state.activeKey === key) {
      const neighbor = state.tabs[Math.max(0, index - 1)] ?? state.tabs[index] ?? ensureHomeTab();
      state.activeKey = neighbor.key;
      if (state.history[state.historyIndex] !== neighbor.key) {
        state.history = state.history.slice(0, state.historyIndex + 1);
        state.history.push(neighbor.key);
        state.historyIndex = state.history.length - 1;
      }
      activateTabInternal(neighbor.key, { push: false });
      return;
    }
    persist();
    paintAll();
  }

  function closeTab(key) {
    const tab = findTab(key);
    if (!tab) return;
    const noteId = tab.type === 'note' ? tab.id : null;
    if (noteId) {
      const note = state.notes[noteId];
      if (note?.saving) {
        toast('笔记正在保存，请等待保存结果后再关闭标签。', { tone: 'processing', holdMs: 2600 });
        return;
      }
      if (note?.conflict) {
        confirmDialog({
          title: '关闭有保存冲突的笔记？',
          body: `“${note.detail?.node?.title || tab.title}”存在保存冲突，未覆盖任何一方。关闭标签会丢弃本地草稿与冲突提示；建议先比较并处理冲突。`,
          confirm: '放弃草稿并关闭', cancel: '返回处理冲突', danger: true,
        }).then(ok => { if (ok) closeTabForce(key); });
        return;
      }
      if (note?.dirty) {
        const dialog = el('dialog', 'modal confirm-modal ms-close-dialog');
        const card = el('div', 'confirm-card');
        card.append(el('h3', undefined, '关闭未保存的笔记？'));
        card.append(el('p', undefined, `“${note.detail?.node?.title || tab.title}”有未保存的 Markdown 草稿。保存并关闭失败或冲突时标签会保持打开。`));
        const actions = el('div', 'confirm-actions ms-close-actions');
        const cancel = el('button', 'button ghost small', '取消');
        cancel.type = 'button';
        const discard = el('button', 'button secondary small ms-danger-text', '放弃修改并关闭');
        discard.type = 'button';
        const save = el('button', 'button primary small', '保存并关闭');
        save.type = 'button';
        const cleanup = () => { state.dialogs.delete(dialog); try { dialog.close(); dialog.remove(); } catch { /* removed */ } };
        cancel.addEventListener('click', cleanup);
        discard.addEventListener('click', () => { cleanup(); closeTabForce(key); });
        save.addEventListener('click', () => {
          if (!note.dirty) { cleanup(); closeTabForce(key); return; }
          note.afterSaveClose = key;
          const started = saveNote(noteId);
          if (!started) note.afterSaveClose = null;
          cleanup();
        });
        actions.append(cancel, discard, save);
        card.append(actions);
        dialog.append(card);
        dialog.addEventListener('cancel', event => { event.preventDefault(); cleanup(); });
        dialog.addEventListener('close', () => { state.dialogs.delete(dialog); dialog.remove(); });
        document.body.append(dialog);
        state.dialogs.add(dialog);
        dialog.showModal();
        save.focus();
        return;
      }
    }
    closeTabForce(key);
  }

  function spaceSwitchBlocked() {
    return state.action || ctx.knowledge?.hasPendingOperation?.()
      || Object.values(state.notes).some(note => note.dirty || note.saving || note.saveUnknown || note.conflict);
  }

  function switchSpace(spaceId) {
    if (!spaceId || spaceId === state.spaceId) return;
    if (spaceSwitchBlocked()) {
      toast('请先完成当前操作并保存所有笔记，再切换知识空间。', { tone: 'warning' });
      state.refs.spacePickerHost.querySelector('select').value = state.spaceId;
      return;
    }
    if (state.statusQuery) {
      clearTimeout(state.queries.get(state.statusQuery)?.timer);
      state.queries.delete(state.statusQuery);
      state.statusQuery = null;
    }
    refreshStatus(spaceId);
  }

  // ---------------------------------------------------- tree context / files
  let contextMenu = null;

  function closeContextMenu({ restoreFocus = true } = {}) {
    if (!contextMenu) return;
    const menu = contextMenu;
    contextMenu = null;
    menu.element.remove();
    document.removeEventListener('pointerdown', menu.onOutside, true);
    document.removeEventListener('keydown', menu.onKey, true);
    if (restoreFocus) menu.restoreFocus?.focus?.();
  }

  function openContextMenuAt(x, y, items, { restoreFocus = null } = {}) {
    closeContextMenu({ restoreFocus: false });
    const menu = el('div', 'ms-context-menu');
    menu.setAttribute('role', 'menu');
    menu.setAttribute('tabindex', '-1');
    const buttons = [];
    for (const item of items) {
      if (!item) continue;
      if (item.separator) {
        menu.append(el('div', 'ms-context-sep'));
        continue;
      }
      const button = el('button', `ms-context-item${item.danger ? ' ms-danger-text' : ''}`);
      button.type = 'button';
      button.setAttribute('role', 'menuitem');
      button.disabled = Boolean(item.disabled);
      if (item.title) button.title = item.title;
      button.textContent = item.label;
      if (item.shortcut) button.append(el('span', 'ms-context-shortcut', item.shortcut));
      button.addEventListener('click', () => {
        closeContextMenu({ restoreFocus: false });
        item.onSelect?.();
      });
      menu.append(button);
      buttons.push(button);
    }
    if (!buttons.length) return;
    document.body.append(menu);
    const rect = menu.getBoundingClientRect();
    const left = Math.max(6, Math.min(innerWidth - rect.width - 6, x));
    const top = Math.max(6, Math.min(innerHeight - rect.height - 6, y));
    menu.style.left = `${left}px`;
    menu.style.top = `${top}px`;
    const onOutside = event => {
      if (!menu.contains(event.target)) closeContextMenu({ restoreFocus: false });
    };
    const onKey = event => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeContextMenu(); return; }
      const enabled = buttons.filter(button => !button.disabled);
      const index = enabled.indexOf(document.activeElement);
      if (event.key === 'ArrowDown') { event.preventDefault(); enabled[(index + 1 + enabled.length) % enabled.length]?.focus(); }
      else if (event.key === 'ArrowUp') { event.preventDefault(); enabled[(index - 1 + enabled.length) % enabled.length]?.focus(); }
      else if (event.key === 'Home') { event.preventDefault(); enabled[0]?.focus(); }
      else if (event.key === 'End') { event.preventDefault(); enabled[enabled.length - 1]?.focus(); }
    };
    document.addEventListener('pointerdown', onOutside, true);
    document.addEventListener('keydown', onKey, true);
    contextMenu = { element: menu, onOutside, onKey, restoreFocus };
    buttons.find(button => !button.disabled)?.focus();
  }

  function folderPathOfNote(note) {
    const path = note?.path || '';
    return path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '';
  }

  function currentNoteDirectory() {
    const active = activeTab();
    if (active?.type !== 'note') return null;
    const note = state.notes[active.id];
    const path = note?.detail?.node?.path || collectKnownNodes().get(active.id)?.path;
    return path && path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : null;
  }

  function selectedFolderDirectory() {
    const selected = state.treeSelectedPath;
    if (!selected) return null;
    const directories = new Set([
      ...(state.status?.directories ?? []).map(dir => dir.path),
      ...(state.extraDirectories ?? []).map(dir => dir.path),
    ]);
    return directories.has(selected) ? selected : null;
  }

  function noteCreationDirectory(preferredDirectory = null) {
    return preferredDirectory
      || selectedFolderDirectory()
      || currentNoteDirectory()
      || (state.status?.canonical_directories ?? []).find(name => /inbox/i.test(name))
      || (state.status?.directories ?? []).map(dir => dir.path).find(name => /inbox/i.test(name))
      || pickerDirectories()[0]?.path
      || '';
  }

  function createNewNote(preferred = null) {
    if (!statusActive()) { if (statusBrowsing()) toast('当前为只读浏览，启用记忆后才能编辑。', { tone: 'info', holdMs: 2400 }); return; }
    const NEW_NOTE_BASE_TITLE = '未命名笔记';
    const directory = noteCreationDirectory(preferred?.directory);
    const used = new Set();
    for (const node of collectKnownNodes().values()) {
      if (node.path) used.add(String(node.path).normalize('NFC').toLowerCase());
    }
    let suffix = 0;
    const attemptCreate = () => {
      let stem = NEW_NOTE_BASE_TITLE;
      while (used.has(`${directory ? `${directory}/` : ''}${stem}.md`.normalize('NFC').toLowerCase())) {
        suffix += 1;
        stem = `${NEW_NOTE_BASE_TITLE} ${suffix}`;
      }
      used.add(`${directory ? `${directory}/` : ''}${stem}.md`.normalize('NFC').toLowerCase());
      const title = stem;
      sendAction(withSpace({
        type: 'create_mind_space_note',
        directory: directory || undefined,
        filename: stem,
        title,
        content: `# ${title}\n\n`,
      }), '新建笔记', result => {
        if (result.ok && ['applied', 'unchanged'].includes(result.status) && result.node_id) {
          if (result.path) {
            state.treeSelectedPath = result.path;
            const resultDirectory = result.path.includes('/') ? result.path.slice(0, result.path.lastIndexOf('/')) : '';
            const parts = resultDirectory.split('/').filter(Boolean);
            for (let index = 1; index <= parts.length; index += 1) {
              state.expanded.add(parts.slice(0, index).join('/'));
            }
          }
          const createdDir = result.path && result.path.includes('/') ? result.path.slice(0, result.path.lastIndexOf('/')) : directory;
          if (createdDir) {
            const topDir = createdDir.split('/')[0];
            if (topDir) {
              const rec = state.explorer.dirs[topDir];
              if (rec) rec.loaded = false;
              loadDirectory(topDir);
            }
          }
          refreshExplorerNodes();
          refreshSuggestions();
          openNote(result.node_id, { title, mode: 'edit' });
          return;
        }
        if (result.status === 'conflicted') attemptCreate();
      }, null, { silent: true });
    };
    attemptCreate();
  }

  function pickerDirectories() {
    const canonical = state.status?.canonical_directories ?? [];
    const list = (state.status?.directories ?? []).map(dir => ({ ...dir }));
    const known = new Set(list.map(dir => dir.path));
    for (const dir of state.extraDirectories ?? []) {
      if (!known.has(dir.path)) { list.push(dir); known.add(dir.path); }
    }
    return sortDirectories(list, canonical);
  }

  function validateEntryName(value) {
    const name = String(value ?? '').trim();
    if (!name) return '名称不能为空。';
    if (name === '.' || name === '..' || name.startsWith('.') || name.endsWith('.')) return '名称不能以点开头或结尾，也不能是 . 或 ..。';
    if (/[\\/:*?"<>|]/.test(name)) return '名称不能包含 / \\ : * ? " < > |。';
    if (/[\u0000-\u001f\u007f]/.test(name)) return '名称不能包含控制字符。';
    if ([...name].length > 80) return '名称不能超过 80 个字符。';
    if (/^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i.test(name)) return '名称是系统保留名称。';
    if (name.includes('..')) return '名称不能包含连续的 ..。';
    return null;
  }

  function directoryPickerElement({ directories, selected, onSelect, allowCreate = false, onCreate = null, label = '目标目录' }) {
    const wrap = el('div', 'ms-dir-picker');
    wrap.setAttribute('role', 'group');
    wrap.setAttribute('aria-label', label);
    const selectedPath = { value: selected || directories[0]?.path || '' };
    const listHost = el('div', 'ms-dir-picker-list');
    const items = new Map();
    const getDirs = () => directories;
    function paintList() {
      listHost.replaceChildren();
      items.clear();
      for (const dir of getDirs()) {
        const depth = dir.path.split('/').length - 1;
        const button = el('button', `ms-dir-picker-item${dir.path === selectedPath.value ? ' selected' : ''}`);
        button.type = 'button';
        button.dataset.path = dir.path;
        button.style.paddingLeft = `${10 + depth * 16}px`;
        button.setAttribute('aria-pressed', String(dir.path === selectedPath.value));
        button.append(iconNode('folder', { size: 13 }), el('span', undefined, dir.path.split('/').pop() || dir.path));
        button.title = dir.path;
        button.addEventListener('click', () => {
          selectedPath.value = dir.path;
          paintList();
          onSelect?.(dir.path);
        });
        listHost.append(button);
        items.set(dir.path, button);
      }
      items.get(selectedPath.value)?.scrollIntoView?.({ block: 'nearest' });
    }
    paintList();
    wrap.append(listHost);
    const api = {
      element: wrap,
      get value() { return selectedPath.value; },
      select(path, { add = false, dirObject = null } = {}) {
        if (add && dirObject && !directories.some(dir => dir.path === dirObject.path)) {
          directories.push(dirObject);
          directories = sortDirectories(directories, state.status?.canonical_directories ?? []);
        }
        selectedPath.value = path;
        paintList();
      },
      repaint: paintList,
    };
    if (allowCreate) {
      const createRow = el('div', 'ms-dir-picker-create');
      const input = el('input', 'ms-input ms-dir-picker-input');
      input.type = 'text';
      input.placeholder = '新建子文件夹名称';
      input.maxLength = 80;
      input.setAttribute('aria-label', '新建子文件夹名称');
      const button = el('button', 'button secondary small', '新建子文件夹');
      button.type = 'button';
      const error = el('div', 'ms-error-line');
      error.hidden = true;
      button.addEventListener('click', async () => {
        const problem = validateEntryName(input.value);
        if (problem) { error.textContent = problem; error.hidden = false; return; }
        error.hidden = true;
        button.disabled = true;
        button.textContent = '创建中…';
        try {
          const created = await onCreate?.(input.value.trim(), selectedPath.value);
          if (created?.path) {
            api.select(created.path, { add: true, dirObject: { path: created.path, name: created.path.split('/').pop(), node_count: 0, system: false } });
            input.value = '';
          }
        } catch (err) {
          error.textContent = err?.message || '新建文件夹失败';
          error.hidden = false;
        } finally {
          button.disabled = false;
          button.textContent = '新建子文件夹';
        }
      });
      createRow.append(input, button);
      wrap.append(createRow, error);
    }
    return api;
  }

  function createDirectoryViaAction(parent, name) {
    return new Promise((resolve, reject) => {
      const ok = sendAction(withSpace({
        type: 'create_mind_space_directory', parent: parent || undefined, name,
      }), '新建文件夹', result => {
        if (result.ok && ['applied', 'unchanged'].includes(result.status) && result.path) {
          refreshStatus();
          resolve({ path: result.path });
        } else {
          reject(new Error(actionFailureText('新建文件夹', result)));
        }
      }, info => {
        reject(new Error(transportFailureText('新建文件夹', info)));
      }, { silent: true, meta: { kind: 'file-op' } });
      if (!ok) reject(new Error('另一个操作仍在进行，请稍候。'));
    });
  }

  function openTextEntryDialog({ title, label, initialValue = '', placeholder = '', confirmLabel = '确定', description = '', onSubmit }) {
    if (!statusActive()) return;
    const dialog = el('dialog', 'modal ms-note-dialog ms-text-dialog');
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, title));
    const close = el('button', 'icon-button');
    close.type = 'button'; close.setAttribute('aria-label', '关闭'); close.append(iconNode('close', { size: 16 }));
    head.append(close);
    card.append(head);
    const form = el('form', 'ms-modal-form');
    const input = el('input', 'ms-input');
    input.type = 'text'; input.value = initialValue; input.placeholder = placeholder; input.maxLength = 120;
    const labelEl = el('label', 'ms-field');
    labelEl.append(el('span', 'ms-field-label', label), input);
    const errorLine = el('div', 'ms-error-line');
    errorLine.hidden = true;
    if (description) form.append(el('p', 'ms-muted ms-small', description));
    form.append(labelEl, errorLine);
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', '取消');
    cancel.type = 'button';
    const submit = el('button', 'button primary small', confirmLabel);
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(actions);
    card.append(form); dialog.append(card); document.body.append(dialog); state.dialogs.add(dialog);
    const cleanup = () => { state.dialogs.delete(dialog); try { dialog.close(); dialog.remove(); } catch { /* removed */ } };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
    dialog.addEventListener('cancel', event => { event.preventDefault(); cleanup(); });
    dialog.addEventListener('close', () => { state.dialogs.delete(dialog); dialog.remove(); });
    form.addEventListener('submit', event => {
      event.preventDefault();
      const value = input.value.trim();
      const localError = validateEntryName(value);
      if (localError) { errorLine.textContent = localError; errorLine.hidden = false; return; }
      submit.disabled = true; submit.textContent = '处理中…'; errorLine.hidden = true;
      let settled = false;
      const api = {
        error(message) { errorLine.textContent = message || '操作失败'; errorLine.hidden = false; submit.disabled = false; submit.textContent = confirmLabel; },
        close() { settled = true; cleanup(); },
        busy(flag) { submit.disabled = Boolean(flag); submit.textContent = flag ? '处理中…' : confirmLabel; },
      };
      try { onSubmit(value, api); } catch (err) { api.error(err?.message || '操作失败'); }
      if (!settled && submit.disabled && !state.action) { /* callback controls state */ }
    });
    dialog.showModal();
    input.focus();
    input.select?.();
  }

  function newFolderDialog(parentDirectory) {
    if (!parentDirectory) {
      toast('请先选择一个目标目录。', { tone: 'info', holdMs: 2200 });
      return;
    }
    openTextEntryDialog({
      title: '新建文件夹',
      label: `在 ${parentDirectory} 下新建文件夹`,
      placeholder: '文件夹名称',
      confirmLabel: '新建文件夹',
      onSubmit(name, api) {
        const ok = sendAction(withSpace({
          type: 'create_mind_space_directory', parent: parentDirectory, name,
        }), '新建文件夹', result => {
          if (result.ok && ['applied', 'unchanged'].includes(result.status) && result.path) {
            const newPath = result.path;
            const parts = newPath.split('/');
            for (let index = 1; index <= parts.length; index += 1) state.expanded.add(parts.slice(0, index).join('/'));
            state.treeSelectedPath = newPath;
            api.close();
            refreshStatus();
            refreshExplorerNodes();
            paintAll();
          } else {
            api.error(actionFailureText('新建文件夹', result));
          }
        }, info => {
          api.error(transportFailureText('新建文件夹', info));
        }, { silent: true, meta: { kind: 'file-op' } });
        if (!ok) api.error('另一个操作仍在进行，请稍候。');
      },
    });
  }

  function renameNodeDialog(node) {
    if (!node?.node_id) return;
    const openState = state.notes[node.node_id];
    if (openState?.dirty) { toast('当前笔记有未保存草稿，请先保存后再重命名。', { tone: 'warning', holdMs: 3000 }); return; }
    if (openState?.saving) { toast('笔记正在保存，请稍候再重命名。', { tone: 'processing', holdMs: 2200 }); return; }
    const currentStem = String(node.path || node.title || '').split('/').pop().replace(/\.md$/i, '');
    openTextEntryDialog({
      title: '重命名笔记',
      label: `新名称（将同步更新文件名、H1 与 mkp_title）`,
      initialValue: currentStem,
      confirmLabel: '重命名',
      onSubmit(name, api) {
        const detailNode = openState?.detail?.node;
        const expectedHash = detailNode?.content_hash || node.content_hash || undefined;
        const expectedRevision = detailNode?.current_revision_id || node.current_revision_id || undefined;
        const ok = sendAction(withSpace({
          type: 'rename_mind_space_node',
          node_id: node.node_id,
          new_name: name,
          expected_content_hash: expectedHash,
          expected_revision_id: expectedRevision,
        }), '重命名笔记', result => {
          if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
            api.close();
            refreshStatus();
            refreshExplorerNodes();
            if (openState?.detail) reloadNote(node.node_id);
            updateTabTitle(tabKeyFor('note', node.node_id), result.path ? String(result.path).split('/').pop().replace(/\.md$/i, '') : name);
            paintAll();
          } else {
            api.error(actionFailureText('重命名笔记', { ...result, action: 'rename_node' }));
          }
        }, info => {
          api.error(transportFailureText('重命名笔记', info));
        }, { silent: true, meta: { kind: 'file-op' } });
        if (!ok) api.error('另一个操作仍在进行，请稍候。');
      },
    });
  }

  function openDirectoryPickerDialog({ title, description, directories, initial, confirmLabel, onSubmit, exclude = null }) {
    if (!statusActive()) return;
    const candidates = directories.filter(dir => !exclude || !exclude(dir.path));
    if (!candidates.length) { toast('没有可用的目标目录。', { tone: 'info', holdMs: 2400 }); return; }
    const dialog = el('dialog', 'modal ms-note-dialog ms-dir-dialog');
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, title));
    const close = el('button', 'icon-button');
    close.type = 'button'; close.setAttribute('aria-label', '关闭'); close.append(iconNode('close', { size: 16 }));
    head.append(close);
    card.append(head);
    const form = el('form', 'ms-modal-form');
    if (description) form.append(el('p', 'ms-muted ms-small', description));
    const picker = directoryPickerElement({ directories: candidates.map(dir => ({ ...dir })), selected: initial || candidates[0].path, label: '目标文件夹' });
    form.append(picker.element);
    const errorLine = el('div', 'ms-error-line');
    errorLine.hidden = true;
    form.append(errorLine);
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', '取消');
    cancel.type = 'button';
    const submit = el('button', 'button primary small', confirmLabel);
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(actions);
    card.append(form); dialog.append(card); document.body.append(dialog); state.dialogs.add(dialog);
    const cleanup = () => { state.dialogs.delete(dialog); try { dialog.close(); dialog.remove(); } catch { /* removed */ } };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
    dialog.addEventListener('cancel', event => { event.preventDefault(); cleanup(); });
    dialog.addEventListener('close', () => { state.dialogs.delete(dialog); dialog.remove(); });
    form.addEventListener('submit', event => {
      event.preventDefault();
      const target = picker.value;
      if (!target) { errorLine.textContent = '请选择目标目录。'; errorLine.hidden = false; return; }
      submit.disabled = true; submit.textContent = '处理中…'; errorLine.hidden = true;
      const api = {
        error(message) { errorLine.textContent = message || '操作失败'; errorLine.hidden = false; submit.disabled = false; submit.textContent = confirmLabel; },
        close() { cleanup(); },
      };
      try { onSubmit(target, api); } catch (err) { api.error(err?.message || '操作失败'); }
    });
    dialog.showModal();
  }

  function moveNodeDialog(node) {
    if (!node?.node_id) return;
    const openState = state.notes[node.node_id];
    if (openState?.dirty) { toast('当前笔记有未保存草稿，请先保存后再移动。', { tone: 'warning', holdMs: 3000 }); return; }
    if (openState?.saving) { toast('笔记正在保存，请稍候再移动。', { tone: 'processing', holdMs: 2200 }); return; }
    const currentDir = folderPathOfNote(node);
    openDirectoryPickerDialog({
      title: '移动笔记',
      description: `将“${node.title || node.path}”移动到目标目录：`,
      directories: pickerDirectories(),
      initial: currentDir,
      confirmLabel: '移动到这里',
      exclude: path => path === currentDir,
      onSubmit(targetDirectory, api) {
        const detailNode = openState?.detail?.node;
        const expectedHash = detailNode?.content_hash || node.content_hash || undefined;
        const expectedRevision = detailNode?.current_revision_id || node.current_revision_id || undefined;
        const ok = sendAction(withSpace({
          type: 'move_mind_space_node',
          node_id: node.node_id,
          target_directory: targetDirectory,
          expected_content_hash: expectedHash,
          expected_revision_id: expectedRevision,
        }), '移动笔记', result => {
          if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
            api.close();
            refreshStatus();
            refreshExplorerNodes();
            if (openState?.detail) reloadNote(node.node_id);
            paintAll();
          } else {
            api.error(actionFailureText('移动笔记', { ...result, action: 'move_node' }));
          }
        }, info => {
          api.error(transportFailureText('移动笔记', info));
        }, { silent: true, meta: { kind: 'file-op' } });
        if (!ok) api.error('另一个操作仍在进行，请稍候。');
      },
    });
  }

  function dirtyNotesUnder(prefix) {
    const hits = [];
    const withSlash = prefix.endsWith('/') ? prefix : `${prefix}/`;
    for (const [nodeId, note] of Object.entries(state.notes)) {
      if (!note?.dirty) continue;
      const path = note.detail?.node?.path || collectKnownNodes().get(nodeId)?.path || '';
      if (path === prefix || path.startsWith(withSlash)) hits.push(note);
    }
    return hits;
  }

  function renameDirectoryDialog(directory) {
    if (!directory) return;
    if (dirtyNotesUnder(directory).length) {
      toast('该文件夹内有未保存草稿，请先保存后再重命名。', { tone: 'warning', holdMs: 3000 });
      return;
    }
    const currentName = directory.split('/').pop() || directory;
    openTextEntryDialog({
      title: '重命名文件夹',
      label: `新文件夹名称（将迁移目录内路径与 Markdown 链接）`,
      initialValue: currentName,
      confirmLabel: '重命名并迁移',
      description: `重命名 “${directory}” 后，Runtime 会原子移动目录并同步迁移受影响的目录限定链接。`,
      onSubmit(name, api) {
        const ok = sendAction(withSpace({
          type: 'rename_mind_space_directory', directory, new_name: name,
        }), '重命名文件夹', result => {
          if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
            api.close();
            const newPath = result.path || directory;
            if (typeof newPath === 'string' && newPath && newPath !== directory) {
              const replaced = new Set();
              for (const entry of state.expanded) {
                if (entry === directory) replaced.add(newPath);
                else if (entry.startsWith(`${directory}/`)) replaced.add(`${newPath}${entry.slice(directory.length)}`);
                else replaced.add(entry);
              }
              state.expanded = replaced;
              for (const note of Object.values(state.notes)) {
                const path = note.detail?.node?.path;
                if (path && path.startsWith(`${directory}/`)) {
                  note.detail.node.path = `${newPath}${path.slice(directory.length)}`;
                }
              }
            }
            refreshStatus();
            refreshExplorerNodes();
            for (const [nodeId, note] of Object.entries(state.notes)) {
              if (note.detail?.node?.path?.startsWith(`${newPath}/`)) reloadNote(nodeId);
            }
            paintAll();
          } else {
            api.error(actionFailureText('重命名文件夹', { ...result, action: 'rename_directory' }));
          }
        }, info => {
          api.error(transportFailureText('重命名文件夹', info));
        }, { silent: true, meta: { kind: 'file-op' } });
        if (!ok) api.error('另一个操作仍在进行，请稍候。');
      },
    });
  }

  function moveDirectoryDialog(directory) {
    if (!directory) return;
    if (dirtyNotesUnder(directory).length) {
      toast('该文件夹内有未保存草稿，请先保存后再移动。', { tone: 'warning', holdMs: 3000 });
      return;
    }
    openDirectoryPickerDialog({
      title: '移动文件夹',
      description: `将 “${directory}” 移动到目标目录下（禁止移入自身或子目录），并迁移目录限定链接：`,
      directories: pickerDirectories(),
      initial: pickerDirectories()[0]?.path,
      confirmLabel: '移动并迁移',
      exclude: path => path === directory || path.startsWith(`${directory}/`),
      onSubmit(targetParent, api) {
        const ok = sendAction(withSpace({
          type: 'move_mind_space_directory', directory, target_parent: targetParent,
        }), '移动文件夹', result => {
          if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
            api.close();
            const newPath = result.path || `${targetParent}/${directory.split('/').pop()}`;
            for (const entry of [...state.expanded]) {
              if (entry === directory || entry.startsWith(`${directory}/`)) state.expanded.delete(entry);
            }
            state.expanded.add(targetParent);
            const parts = newPath.split('/');
            for (let index = 1; index <= parts.length; index += 1) state.expanded.add(parts.slice(0, index).join('/'));
            for (const note of Object.values(state.notes)) {
              const path = note.detail?.node?.path;
              if (path && path.startsWith(`${directory}/`)) {
                note.detail.node.path = `${newPath}${path.slice(directory.length)}`;
              }
            }
            refreshStatus();
            refreshExplorerNodes();
            for (const [nodeId, note] of Object.entries(state.notes)) {
              if (note.detail?.node?.path?.startsWith(`${newPath}/`)) reloadNote(nodeId);
            }
            paintAll();
          } else {
            api.error(actionFailureText('移动文件夹', { ...result, action: 'move_directory' }));
          }
        }, info => {
          api.error(transportFailureText('移动文件夹', info));
        }, { silent: true, meta: { kind: 'file-op' } });
        if (!ok) api.error('另一个操作仍在进行，请稍候。');
      },
    });
  }

  function knownNodeFor(nodeId) {
    return collectKnownNodes().get(nodeId) || null;
  }

  function notesUnderDirectory(directory) {
    const withSlash = `${directory}/`;
    const nodes = [...collectKnownNodes().values()].filter(node => node.path?.startsWith(withSlash) || node.path === directory);
    return nodes;
  }

  function deleteNodeDialog(node) {
    if (!node?.node_id) return;
    const openState = state.notes[node.node_id];
    if (openState?.saving) { toast('笔记正在保存，请稍候再删除。', { tone: 'processing', holdMs: 2200 }); return; }
    const dirty = Boolean(openState?.dirty);
    const title = node.title || node.path || node.node_id;
    confirmDialog({
      title: '删除笔记？',
      body: `将把“${title}”移到 Vault 回收站（.mindspace/trash），这不是 Forget，可在“恢复最近删除”中找回。影响 1 篇笔记。${dirty ? '\n\n该笔记还有未保存草稿，删除后草稿会随标签关闭而丢弃。' : ''}`,
      confirm: '移到回收站', cancel: '取消', danger: true,
    }).then(ok => {
      if (!ok) return;
      const detailNode = openState?.detail?.node;
      const expectedHash = detailNode?.content_hash || node.content_hash || undefined;
      const expectedRevision = detailNode?.current_revision_id || node.current_revision_id || undefined;
      sendAction(withSpace({
        type: 'delete_mind_space_node',
        node_id: node.node_id,
        expected_content_hash: expectedHash,
        expected_revision_id: expectedRevision,
      }), '删除笔记', result => {
        if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
          state.lastDeleted = {
            kind: 'node', trashId: result.trash_id || null,
            path: result.path || node.path, label: title,
          };
          const key = tabKeyFor('note', node.node_id);
          if (findTab(key)) closeTabForce(key);
          delete state.notes[node.node_id];
          refreshStatus();
          refreshExplorerNodes();
          paintAll();
          toast('已移到 Vault 回收站（不是 Forget），可在侧栏底部“恢复最近删除”找回。', { tone: 'success', holdMs: 4200 });
        } else {
          setBanner('warning', actionFailureText('删除笔记', { ...result, action: 'delete_node' }), null);
          paintAll();
        }
      }, info => {
        setBanner('warning', transportFailureText('删除笔记', info), null);
        paintAll();
      }, { silent: true, meta: { kind: 'file-op' } });
    });
  }

  function deleteDirectoryDialog(directory) {
    if (!directory) return;
    const nodes = notesUnderDirectory(directory);
    const dirty = dirtyNotesUnder(directory).length;
    const prefix = `${directory}/`;
    const childDirs = (state.status?.directories ?? []).map(item => item.path).filter(path => path.startsWith(prefix));
    const topDir = (state.status?.directories ?? []).find(item => item.path === directory);
    const indexedCount = nodes.length || topDir?.node_count || 0;
    const affectedNotes = nodes.slice(0, 5).map(node => node.title || node.path).join('、');
    const affectedDirs = childDirs.slice(0, 5).join('、');
    const details = [
      `将把文件夹 “${directory}” 及其中${indexedCount ? `至少 ${indexedCount} 篇已索引笔记` : '其内容'}移到 Vault 回收站（不是 Forget），可在“恢复最近删除”中找回。`,
      affectedDirs ? `影响子目录：${affectedDirs}${childDirs.length > 5 ? ` 等 ${childDirs.length} 个` : ''}` : '',
      affectedNotes ? `影响笔记：${affectedNotes}${nodes.length > 5 ? ` 等 ${nodes.length} 篇` : ''}` : '',
      '管理权限、同名冲突与受保护路径由 Runtime 在移动前校验；失败时不会部分删除。',
      dirty ? `其中 ${dirty} 篇有未保存草稿，相关标签关闭后草稿会被丢弃。` : '',
    ].filter(Boolean).join('\n');
    confirmDialog({
      title: '删除文件夹？',
      body: details,
      confirm: '移到回收站', cancel: '取消', danger: true,
    }).then(ok => {
      if (!ok) return;
      sendAction(withSpace({
        type: 'delete_mind_space_directory', directory,
      }), '删除文件夹', result => {
        if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
          state.lastDeleted = { kind: 'directory', trashId: result.trash_id || null, path: result.path || directory, label: directory };
          const prefix = `${directory}/`;
          for (const tab of [...state.tabs]) {
            if (tab.type !== 'note') continue;
            const node = state.notes[tab.id]?.detail?.node || knownNodeFor(tab.id);
            if (node?.path?.startsWith(prefix) || node?.path === directory) closeTabForce(tab.key);
          }
          for (const key of [...state.expanded]) {
            if (key === directory || key.startsWith(prefix)) state.expanded.delete(key);
          }
          refreshStatus();
          refreshExplorerNodes();
          paintAll();
          toast('文件夹已移到 Vault 回收站（不是 Forget），可在侧栏底部“恢复最近删除”找回。', { tone: 'success', holdMs: 4200 });
        } else {
          setBanner('warning', actionFailureText('删除文件夹', { ...result, action: 'delete_directory' }), null);
          paintAll();
        }
      }, info => {
        setBanner('warning', transportFailureText('删除文件夹', info), null);
        paintAll();
      }, { silent: true, meta: { kind: 'file-op' } });
    });
  }

  function restoreLastDeleted() {
    const entry = state.lastDeleted;
    if (!entry?.trashId) { toast('没有可恢复的回收站条目。', { tone: 'info', holdMs: 2000 }); return; }
    sendAction(withSpace({ type: 'restore_mind_space_trash', trash_id: entry.trashId }), '恢复最近删除', result => {
      if (result.ok && ['applied', 'unchanged'].includes(result.status)) {
        state.lastDeleted = null;
        refreshStatus();
        refreshExplorerNodes();
        if (entry.kind === 'directory') {
          const parts = (result.path || entry.path || '').split('/');
          for (let index = 1; index <= parts.length; index += 1) state.expanded.add(parts.slice(0, index).join('/'));
        } else {
          state.expanded.add(folderPathOfNote({ path: result.path || entry.path }));
        }
        paintAll();
        toast('已从回收站恢复。', { tone: 'success', holdMs: 2600 });
      } else {
        setBanner('warning', actionFailureText('恢复最近删除', { ...result, action: 'restore_trash' }), null);
        paintAll();
      }
    }, info => {
      setBanner('warning', transportFailureText('恢复最近删除', info), null);
      paintAll();
    }, { silent: true, meta: { kind: 'file-op' } });
  }

  function copyTreePath(path) {
    copyToClipboard(path).then(ok => {
      toast(ok ? `已复制路径：${path}` : '复制路径失败：剪贴板不可用', { tone: ok ? 'success' : 'error', holdMs: 2200 });
    });
  }

  function directoryMenuItems(directory) {
    return [
      { label: '在此新建笔记', onSelect: () => createNewNote({ directory }) },
      { label: '新建子文件夹', onSelect: () => newFolderDialog(directory) },
      { separator: true },
      { label: '重命名…', onSelect: () => renameDirectoryDialog(directory) },
      { label: '移动到…', onSelect: () => moveDirectoryDialog(directory) },
      { label: '复制路径', onSelect: () => copyTreePath(directory) },
      { separator: true },
      { label: '删除文件夹（移到回收站）', danger: true, onSelect: () => deleteDirectoryDialog(directory) },
    ];
  }

  function noteMenuItems(node) {
    return [
      { label: '打开', onSelect: () => openNote(node.node_id, { title: node.title || node.path }) },
      { label: '重命名…', onSelect: () => renameNodeDialog(node) },
      { label: '移动到…', onSelect: () => moveNodeDialog(node) },
      { label: '复制路径', onSelect: () => copyTreePath(node.path) },
      { separator: true },
      { label: '删除（移到回收站）', danger: true, onSelect: () => deleteNodeDialog(node) },
    ];
  }

  function attachTreeContextMenu(button, itemsFactory) {
    button.addEventListener('contextmenu', event => {
      event.preventDefault();
      event.stopPropagation();
      openContextMenuAt(event.clientX, event.clientY, itemsFactory(), { restoreFocus: button });
    });
    button.addEventListener('keydown', event => {
      if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
        event.preventDefault();
        event.stopPropagation();
        const rect = button.getBoundingClientRect();
        openContextMenuAt(rect.left + 24, rect.bottom, itemsFactory(), { restoreFocus: button });
      }
    });
  }

  // --------------------------------------------------------------- dialogs
  function openNewNoteDialog(prefill = null) {
    if (!statusActive()) { if (statusBrowsing()) toast('当前为只读浏览，启用记忆后才能编辑。', { tone: 'info', holdMs: 2400 }); return; }
    const dialog = el('dialog', 'modal ms-note-dialog');
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, '新建 Markdown 笔记'));
    const closeButton = iconNode('close', { size: 16 });
    const close = el('button', 'icon-button');
    close.type = 'button';
    close.setAttribute('aria-label', '关闭');
    close.append(closeButton);
    head.append(close);
    card.append(head);
    const form = el('form', 'ms-modal-form');
    const errorLine = el('div', 'ms-error-line');
    errorLine.hidden = true;
    const mkField = (labelText, input) => {
      const label = el('label', 'ms-field');
      label.append(el('span', 'ms-field-label', labelText), input);
      return label;
    };
    const titleInput = el('input', 'ms-input');
    titleInput.type = 'text';
    titleInput.required = true;
    titleInput.maxLength = 200;
    titleInput.value = prefill?.title ?? '';
    titleInput.placeholder = '例如：部署复盘';
    const preferredDir = noteCreationDirectory(prefill?.directory);
    const directoryPicker = directoryPickerElement({
      directories: pickerDirectories(),
      selected: preferredDir,
      allowCreate: true,
      label: '目标目录',
      onCreate: async (name, parentDirectory) => {
        if (!parentDirectory) throw new Error('请先选择父目录');
        return createDirectoryViaAction(parentDirectory, name);
      },
    });
    const directoryField = el('div', 'ms-field ms-field-directory');
    directoryField.append(el('span', 'ms-field-label', '目标目录（可选择文件夹，或现场新建子文件夹）'), directoryPicker.element);
    const filenameInput = el('input', 'ms-input');
    filenameInput.type = 'text';
    filenameInput.maxLength = 80;
    filenameInput.placeholder = '可选：文件名（留空按标题生成）';
    const contentInput = el('textarea', 'ms-input ms-modal-textarea');
    contentInput.rows = 10;
    contentInput.spellcheck = false;
    contentInput.value = prefill?.content ?? '';
    contentInput.placeholder = '# 标题\n\n开始记录你的知识…';
    form.append(
      mkField('标题', titleInput),
      directoryField,
      mkField('文件名（可选）', filenameInput),
      mkField('Markdown 内容', contentInput),
      errorLine,
    );
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', '取消');
    cancel.type = 'button';
    const submit = el('button', 'button primary small', '创建笔记');
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(actions);
    card.append(form);
    dialog.append(card);
    document.body.append(dialog);
    state.dialogs.add(dialog);
    const cleanup = () => {
      state.dialogs.delete(dialog);
      try { dialog.close(); dialog.remove(); } catch { /* already removed */ }
    };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
    dialog.addEventListener('cancel', event => { event.preventDefault(); cleanup(); });
    dialog.addEventListener('close', () => { state.dialogs.delete(dialog); dialog.remove(); });
    form.addEventListener('submit', event => {
      event.preventDefault();
      const title = titleInput.value.trim();
      if (!title) {
        errorLine.textContent = '请输入笔记标题。';
        errorLine.hidden = false;
        titleInput.focus();
        return;
      }
      if (state.action) {
        errorLine.textContent = '上一个操作仍在等待运行时结果，请稍候。';
        errorLine.hidden = false;
        return;
      }
      submit.disabled = true;
      submit.textContent = '创建中…';
      errorLine.hidden = true;
      const created = sendAction(withSpace({
        type: 'create_mind_space_note',
        directory: directoryPicker.value || undefined,
        filename: filenameInput.value.trim() || undefined,
        title,
        content: contentInput.value,
      }), '新建笔记', result => {
        if (result.ok && ['applied', 'unchanged'].includes(result.status) && result.node_id) {
          cleanup();
          if (result.path) {
            state.treeSelectedPath = result.path;
            const directory = result.path.includes('/') ? result.path.slice(0, result.path.lastIndexOf('/')) : '';
            const parts = directory.split('/').filter(Boolean);
            for (let index = 1; index <= parts.length; index += 1) {
              state.expanded.add(parts.slice(0, index).join('/'));
            }
          }
          refreshExplorerNodes();
          refreshSuggestions();
          openNote(result.node_id, { title: title, mode: 'edit' });
        } else {
          submit.disabled = false;
          submit.textContent = '创建笔记';
          errorLine.textContent = actionFailureText('新建笔记', result);
          errorLine.hidden = false;
        }
      }, null, { silent: true });
      if (!created) {
        submit.disabled = false;
        submit.textContent = '创建笔记';
      }
    });
    dialog.showModal();
    titleInput.focus();
  }

  // ------------------------------------------------------- maintenance etc.
  function spaceActions() {
    const actions = el('div', 'ms-row ms-space-actions');
    for (const [create, label, icon] of [[true, '创建知识空间', 'plus'], [false, '打开已有知识空间', 'folderOpen']]) {
      const button = el('button', create ? 'button primary' : 'button secondary');
      button.type = 'button';
      button.append(iconNode(icon, { size: 16 }), el('span', undefined, label));
      button.addEventListener('click', () => openSpaceDialog(create));
      actions.append(button);
    }
    return actions;
  }

  function openDisabledSpace() {
    if (state.status?.initialization_state !== 'initialized_disabled' || !state.status?.initialized) return;
    state.browsingExisting = true;
    refreshStatus();
  }

  function openEnableMemory() {
    if (!['initialized_disabled', 'initialized_enabled'].includes(state.status?.initialization_state)) return;
    state.maintenanceTab = 'maintenance';
    openMaintenance('maintenance');
  }

  function openRecoveryDialog() {
    const status = state.status;
    if (!status) return;
    const recovery = status.initialization_state === 'initialization_incomplete';
    openSpaceDialog(true, {
      vault: status.vault_path || null,
      statePath: status.state_path || null,
      recovery,
    });
  }

  function openSpaceDialog(create, options = {}) {
    const recovery = Boolean(options.recovery);
    const title = recovery ? '恢复知识空间初始化' : create ? '创建知识空间' : '打开已有知识空间';
    const dialog = el('dialog', 'modal ms-note-dialog ms-setup-dialog');
    dialog.setAttribute('aria-label', title);
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, title));
    const form = el('form', 'ms-modal-form');
    const error = el('div', 'ms-error-line');
    error.setAttribute('role', 'alert');
    error.hidden = true;
    const showError = (message, detail) => {
      error.textContent = message;
      appendTechnicalDetail(error, detail);
      error.hidden = false;
    };
    function field(label, value, directory = false) {
      const group = el('div', 'ms-field');
      const caption = el('label', 'ms-field-label', label);
      const row = el('div', 'ms-path-row');
      const input = el('input', 'ms-input');
      input.id = 'ms-setup-' + form.elements.length;
      caption.htmlFor = input.id;
      input.value = value || '';
      input.required = true;
      input.autocomplete = 'off';
      input.maxLength = directory ? 4096 : 80;
      row.append(input);
      if (directory) {
        input.placeholder = '输入绝对路径或选择文件夹';
        const browse = el('button', 'button secondary', '选择…');
        browse.type = 'button';
        browse.setAttribute('aria-label', '选择' + label);
        browse.addEventListener('click', async () => {
          try {
            const selected = await ctx.chooseDirectory();
            if (selected) { input.value = selected; error.hidden = true; }
          } catch (err) {
            showError(err.message || '无法打开目录选择器');
          }
        });
        row.append(browse);
      }
      group.append(caption, row);
      form.append(group);
      return input;
    }
    const name = create ? field('空间名称', '我的知识空间') : null;
    const initialVault = create
      ? (options.vault || state.status?.suggested_vault_path || state.status?.vault_path)
      : state.status?.vault_path;
    const initialState = create
      ? (options.statePath || state.status?.suggested_state_path || state.status?.state_path)
      : state.status?.state_path;
    const vault = field('笔记与资料目录', initialVault, true);
    let database;
    if (create && !recovery) {
      const adv = el('details', 'ms-advanced-details');
      adv.append(el('summary', 'ms-advanced-summary', '高级存储设置（状态与索引目录）'));
      const advBody = el('div', 'ms-advanced-body');
      database = field('状态目录', initialState, true);
      const dbGroup = database.closest('.ms-field');
      if (dbGroup) advBody.append(dbGroup);
      advBody.append(el('p', 'ms-muted ms-small', '状态目录用于存放本地索引与历史数据库，默认已自动隔离在笔记目录之外，一般无需修改。'));
      adv.append(advBody);
      form.append(adv);
    } else {
      database = field('状态目录', initialState, true);
    }
    const hint = recovery
      ? '将保留原目录中已有的内容并补全初始化，不会删除文件；如无法安全恢复，可改用全新的目录。'
      : create
        ? '笔记以标准 Markdown 保存在本地文件夹；启用后原有记忆会保留，随时可切换。'
        : '请选择创建空间时使用的笔记目录与状态目录。';
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary', '取消');
    cancel.type = 'button';
    cancel.addEventListener('click', () => dialog.close());
    const submit = el('button', 'button primary', recovery ? '恢复并启用' : create ? '创建并启用' : '打开并启用');
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(el('p', 'ms-muted', hint), error, actions);
    card.append(head, form);
    dialog.append(card);
    dialog.addEventListener('cancel', event => { if (submit.disabled) event.preventDefault(); });
    dialog.addEventListener('close', () => { state.dialogs.delete(dialog); dialog.remove(); });
    form.addEventListener('submit', event => {
      event.preventDefault();
      if (submit.disabled) return;
      if (spaceSwitchBlocked()) {
        showError('请先完成当前操作并保存所有笔记，再切换知识空间。');
        return;
      }
      if (name && !name.value.trim()) { showError('请输入空间名称。'); name.focus(); return; }
      for (const input of [vault, database]) {
        if (!/^(\/|[A-Za-z]:[\\/])/.test(input.value)) {
          showError('请填写目录的绝对路径，或使用「选择…」按钮。');
          input.focus();
          return;
        }
      }
      if (vault.value === database.value) {
        showError('笔记与资料目录和状态目录不能相同，请选择两个独立目录。');
        database.focus();
        return;
      }
      if (create && statusActive() && (vault.value === state.status.vault_path || database.value === state.status.state_path)) {
        showError('请为新空间分别选择两个空目录，不能沿用当前空间的笔记或状态目录。');
        return;
      }
      error.hidden = true;
      const idleLabel = submit.textContent;
      let verifyTimer = null;
      const stopVerify = () => { if (verifyTimer) { clearInterval(verifyTimer); verifyTimer = null; } };
      dialog.addEventListener('close', stopVerify, { once: true });
      const fail = (message, detail, { keepDisabled = false } = {}) => {
        for (const control of form.elements) control.disabled = keepDisabled;
        if (!keepDisabled) submit.textContent = idleLabel;
        showError(message, detail);
      };
      for (const control of form.elements) control.disabled = true;
      submit.textContent = create ? (recovery ? '正在恢复…' : '正在创建…') : '正在打开…';
      sendAction({
        type: 'configure_mind_space', create, name: name?.value.trim() ?? '',
        vault_path: vault.value, state_path: database.value,
      }, title, result => {
        if (!result.ok || !['applied', 'unchanged'].includes(result.status)) {
          const failure = describeSetupFailure(result, { create });
          if (failure.detail) recordDiagnostic(`setup:${title}`, failure.detail);
          fail(failure.message, failure.detail);
          return;
        }
        stopVerify();
        loadSpaceState(null);
      }, info => {
        const unknown = Boolean(info?.timeout || info?.outcome === 'unknown' || info?.kind === 'outcome_unknown');
        if (!unknown) {
          fail(transportFailureText(title, info), info?.message);
          return;
        }
        stopVerify();
        fail('无法确认创建结果，正在核对实际状态…', info?.message, { keepDisabled: true });
        refreshStatus();
        let tries = 0;
        verifyTimer = setInterval(() => {
          tries += 1;
          if (!state.statusQuery) refreshStatus();
          const current = state.status;
          const matched = current?.initialized && current?.enabled
            && current?.vault_path === vault.value && current?.state_path === database.value;
          if (matched) {
            stopVerify();
            if (dialog.open) dialog.close();
            bumpView('home');
            paintAll();
            return;
          }
          if (current?.initialized && current?.enabled && tries >= 2) {
            stopVerify();
            fail('知识空间已处于启用状态，请核对当前存储路径；不会重复创建。', info?.message, { keepDisabled: true });
            return;
          }
          if (tries >= 12) {
            stopVerify();
            fail('无法确认创建结果。已刷新知识空间状态，请确认当前空间后再决定是否重试。', info?.message, { keepDisabled: false });
          }
        }, 500);
      }, { silent: true, meta: { kind: 'setup' } });
    });
    document.body.append(dialog);
    state.dialogs.add(dialog);
    dialog.showModal();
    (name || vault).select();
  }

  function openStorageSettings() {
    if (!state.status) { state.openStorageWhenReady = true; return; }
    openMaintenance('storage');
  }

  function openMaintenance(tab = 'storage') {
    const active = statusActive();
    const next = (!active && tab === 'settings') ? 'maintenance' : tab;
    state.maintenanceTab = next;
    const existing = findTab('maintenance');
    if (!existing) state.tabs.push(createTab('maintenance', null, '设置与维护'));
    if (state.activeKey === 'maintenance') {
      bumpView('maintenance');
      paintAll();
    } else {
      navigateTo('maintenance');
    }
    if (!ctx.knowledge?.focused?.()) ctx.knowledge?.open?.();
  }
  function setMaintenanceTab(tab) {
    state.maintenanceTab = tab;
    bumpView('maintenance');
    paintAll();
  }
  function openSettings(section = 'general') {
    ctx.openSettings?.(section);
  }
  function openExternal(url) {
    ctx.openExternal?.(url);
  }

  // --------------------------------------------------------- render helpers
  function buildShell(container) {
    const shell = el('div', 'ms-shell');
    const sidebar = el('div', 'ms-sidebar');
    const topstrip = el('header', 'sidebar-topstrip');
    const brand = el('div', 'sidebar-brand');
    const mark = el('span', 'brand-mark');
    mark.append(brandLogo(18));
    brand.append(mark, el('span', 'brand-name', 'CodeLeveler'));
    const explorerToggle = iconButton('panel', '切换文件目录', { onClick: toggleExplorer });
    topstrip.append(brand, explorerToggle);
    const body = el('div', 'ms-body');
    const rail = el('nav', 'ms-rail');
    rail.setAttribute('aria-label', 'MindSpace 工作区导航');
    const explorer = el('aside', 'ms-explorer');
    explorer.setAttribute('aria-label', '文件目录与 Space');
    const explorerHead = el('div', 'ms-explorer-head');
    const spacePickerHost = el('div', 'ms-space-picker-host');
    const searchBox = el('label', 'ms-search-box');
    searchBox.append(iconNode('search', { size: 14 }));
    const searchInput = el('input', 'ms-explorer-search');
    searchInput.type = 'search';
    searchInput.placeholder = '搜索笔记与资料';
    searchInput.setAttribute('aria-label', '搜索笔记与资料');
    searchInput.autocomplete = 'off';
    searchInput.addEventListener('input', () => {
      const text = searchInput.value;
      state.explorer.searchText = text;
      if (state.explorer.searchTimer) clearTimeout(state.explorer.searchTimer);
      const trimmed = text.trim();
      if (!trimmed) {
        state.explorer.searchSeq += 1;
        state.explorer.noteSearch = { query: '', loading: false, error: null, hits: [] };
        state.explorer.assetSearch = { query: '', loading: false, error: null, hits: [] };
        paintExplorerTree();
        return;
      }
      state.explorer.noteSearch = { query: trimmed, loading: true, error: null, hits: [] };
      state.explorer.assetSearch = { query: trimmed, loading: true, error: null, hits: [] };
      paintExplorerTree();
      state.explorer.searchTimer = setTimeout(() => performSearch(trimmed), 260);
    });
    searchInput.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        clearSearch();
        searchInput.blur();
      } else if (event.key === 'Enter') {
        event.preventDefault();
        if (state.explorer.searchTimer) clearTimeout(state.explorer.searchTimer);
        if (searchInput.value.trim()) performSearch(searchInput.value);
      }
    });
    const searchKbd = el('kbd', undefined, '⌘K');
    searchBox.append(searchInput, searchKbd);
    explorerHead.append(spacePickerHost, searchBox);
    const explorerActions = el('div', 'ms-explorer-actions');
    const newNote = el('button', 'ms-explorer-action');
    newNote.type = 'button';
    newNote.title = '新建 Markdown 笔记';
    newNote.append(iconNode('plus', { size: 13 }), el('span', undefined, '新建笔记'));
    newNote.addEventListener('click', () => createNewNote());
    const importButton = el('button', 'ms-explorer-action');
    importButton.type = 'button';
    importButton.title = '导入 PDF、图片、TXT 或 DOCX 到 04-Resources/Assets';
    importButton.append(iconNode('upload', { size: 13 }), el('span', undefined, '导入资料'));
    importButton.addEventListener('click', () => importAsset(false));
    explorerActions.append(newNote, importButton);
    explorerHead.append(explorerActions);
    const explorerScroll = el('div', 'ms-explorer-scroll');
    explorerScroll.addEventListener('contextmenu', event => {
      if (!statusActive() || event.target.closest?.('.ms-tree-row')) return;
      event.preventDefault();
      const targetDirectory = noteCreationDirectory() || null;
      const items = [
        { label: '新建笔记', onSelect: () => createNewNote({ directory: targetDirectory }) },
        { label: '新建文件夹…', disabled: !targetDirectory, onSelect: () => newFolderDialog(targetDirectory) },
      ];
      if (targetDirectory) items.push({ label: '复制当前目录路径', onSelect: () => copyTreePath(targetDirectory) });
      if (state.lastDeleted?.trashId) {
        items.push({ separator: true }, { label: `恢复最近删除：${state.lastDeleted.label || state.lastDeleted.path}`, onSelect: () => restoreLastDeleted() });
      }
      openContextMenuAt(event.clientX, event.clientY, items);
    });
    const explorerFoot = el('div', 'ms-explorer-foot');
    explorer.append(explorerHead, explorerScroll, explorerFoot);
    state.explorer.searchInput = searchInput;

    const workspace = el('main', 'ms-workspace');
    const toolbar = el('header', 'ms-toolbar');
    const tabsBar = el('div', 'ms-tabs-bar');
    const tabsHost = el('div', 'ms-tabs');
    tabsHost.addEventListener('wheel', event => {
      if (Math.abs(event.deltaY) > Math.abs(event.deltaX) && tabsHost.scrollWidth > tabsHost.clientWidth) {
        event.preventDefault();
        tabsHost.scrollLeft += event.deltaY;
      }
    }, { passive: false });
    const tabsOverflow = el('button', 'ms-tabs-overflow');
    tabsOverflow.type = 'button';
    tabsOverflow.title = '查看所有已打开标签页';
    tabsOverflow.setAttribute('aria-label', '查看所有已打开标签页');
    tabsOverflow.append(iconNode('chevronDown', { size: 14 }));
    tabsOverflow.addEventListener('click', event => {
      event.stopPropagation();
      const rect = tabsOverflow.getBoundingClientRect();
      openContextMenuAt(Math.max(8, rect.right - 220), rect.bottom + 4, state.tabs.map(t => ({
        label: `${t.key === state.activeKey ? '● ' : ''}${t.title}`,
        onSelect: () => navigateTo(t.key),
      })));
    });
    tabsBar.append(tabsHost, tabsOverflow);
    tabsHost.setAttribute('role', 'tablist');
    tabsHost.setAttribute('aria-label', '工作区标签页');
    tabsHost.addEventListener('keydown', event => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight' && event.key !== 'Home' && event.key !== 'End') return;
      const buttons = [...tabsHost.querySelectorAll('.ms-tab')];
      if (!buttons.length) return;
      const index = buttons.indexOf(document.activeElement);
      if (index < 0) return;
      event.preventDefault();
      let next = index;
      if (event.key === 'ArrowLeft') next = (index - 1 + buttons.length) % buttons.length;
      else if (event.key === 'ArrowRight') next = (index + 1) % buttons.length;
      else if (event.key === 'Home') next = 0;
      else if (event.key === 'End') next = buttons.length - 1;
      buttons[next].focus();
      buttons[next].click();
    });
    const bannerHost = el('div', 'ms-banner-host');
    bannerHost.hidden = true;
    const contentHost = el('section', 'ms-content');
    contentHost.setAttribute('aria-label', '知识工作区内容');
    const statusbar = el('footer', 'ms-statusbar');
    workspace.append(toolbar, tabsBar, bannerHost, contentHost, statusbar);

    const inspector = el('aside', 'ms-inspector');
    inspector.setAttribute('aria-label', '关联上下文');
    sidebar.append(topstrip, rail, explorer);
    body.append(workspace, inspector);
    shell.append(sidebar, body);
    container.replaceChildren(shell);
    state.shell = shell;
    state.refs = {
      shell, explorerToggle, rail, explorer, explorerScroll, explorerFoot, searchBox, explorerActions,
      spacePickerHost, toolbar, tabsHost, bannerHost, contentHost, statusbar, inspector,
      inspectorHost: null,
    };
    paintAll();
  }

  function applyShellClasses() {
    if (!state.shell) return;
    state.shell.classList.toggle('ms-explorer-closed', !state.explorerOpen);
    state.refs.explorerToggle.title = state.explorerOpen ? '收起文件目录' : '展开文件目录';
    state.refs.explorerToggle.setAttribute('aria-expanded', String(state.explorerOpen));
    state.refs.explorer.inert = !state.explorerOpen;
    state.shell.classList.toggle('ms-inspector-open', inspectorVisible());
    state.shell.dataset.inspectorTab = state.inspectorTab;
  }

  function spaceLabel() {
    const status = state.status;
    const space = status?.active_space ?? status?.spaces?.find(item => item.space_id === state.spaceId);
    return space?.name || '知识空间';
  }

  function pendingReviewCount() {
    const counts = state.status?.counts;
    if (!counts) return 0;
    return (counts.proposals_pending ?? 0) + (counts.proposals_approved_awaiting_commit ?? 0)
      + (counts.issues_open ?? 0) + (counts.issues_deferred ?? 0) + (counts.issues_reassessing ?? 0);
  }

  function railButton({ iconName, label, shortLabel, active, badgeText, onClick, ariaCurrent }) {
    const button = el('button', `ms-rail-btn${active ? ' active' : ''}`);
    button.type = 'button';
    button.title = label;
    button.setAttribute('aria-label', label);
    if (active) button.setAttribute('aria-current', ariaCurrent || 'page');
    if (active) button.setAttribute('aria-pressed', 'true');
    button.append(iconNode(iconName, { size: 18 }));
    if (shortLabel) button.append(el('span', 'ms-rail-label', shortLabel));
    if (badgeText) {
      const badgeNode = el('span', 'ms-rail-badge', badgeText);
      button.append(badgeNode);
    }
    if (active) button.append(el('i', 'ms-rail-active-line'));
    button.addEventListener('click', onClick);
    return button;
  }

  function paintRail() {
    const rail = state.refs.rail;
    if (!rail) return;
    rail.replaceChildren();
    const items = el('div', 'ms-rail-items');
    const active = activeTab();
    const activeType = active?.type ?? 'home';
    const workspaceActive = ['home', 'note', 'asset'].includes(activeType);
    items.append(railButton({
      iconName: 'message', label: '打开 CodeLeveler 主窗口', shortLabel: '对话',
      active: false, onClick: () => ctx.closePage?.(),
    }));
    items.append(railButton({
      iconName: 'brain', label: '知识空间工作区', shortLabel: '空间',
      active: workspaceActive, onClick: () => goWorkspace(),
    }));
    if (statusReadable()) items.append(railButton({
      iconName: 'network', label: '知识图谱 · 全局与局部关系', shortLabel: '图谱',
      active: activeType === 'graph', onClick: () => openGraph(state.graph.scope),
    }));
    const reviewCount = pendingReviewCount();
    if (statusReadable()) items.append(railButton({
      iconName: 'inbox', label: reviewCount ? `待确认建议 · ${reviewCount} 项待处理` : '待确认建议', shortLabel: '审查',
      active: activeType === 'reviews',
      badgeText: reviewCount > 0 ? (reviewCount > 99 ? '99+' : String(reviewCount)) : '',
      onClick: () => openReviews(),
    }));
    rail.append(items);
    const bottom = el('div', 'ms-rail-bottom');
    const theme = currentTheme();
    bottom.append(railButton({
      iconName: theme === 'dark' ? 'sun' : 'moon', label: theme === 'dark' ? '切换到浅色主题' : '切换到深色主题', shortLabel: theme === 'dark' ? '浅色' : '深色',
      active: false, onClick: () => {
        ctx.toggleTheme?.();
        state.theme = currentTheme();
        state.editorAdapter?.setTheme?.(state.theme);
        paintRail();
      },
    }));
    bottom.append(railButton({
      iconName: 'settings', label: '设置与维护', shortLabel: '设置',
      active: activeType === 'maintenance', onClick: () => openMaintenance(state.maintenanceTab),
    }));
    rail.append(bottom);
  }

  function goWorkspace() {
    const active = activeTab();
    if (active && ['home', 'note', 'asset'].includes(active.type)) return;
    const last = state.lastWorkspaceKey ? findTab(state.lastWorkspaceKey) : null;
    if (last) activateTabInternal(last.key);
    else openHome();
  }

  function paintSpacePicker() {
    const host = state.refs.spacePickerHost;
    if (!host) return;
    const status = state.status;
    const spaces = status?.spaces ?? [];
    const sig = JSON.stringify([
      spaces.map(space => [space.space_id, space.name, space.kind, space.bound]),
      state.spaceId, status?.active_space?.name ?? '', status?.backend ?? '',
    ]);
    if (sig === state.explorer.spaceSig && host.childElementCount) return;
    state.explorer.spaceSig = sig;
    host.replaceChildren();
    if (spaces.length > 1) {
      const picker = el('button', 'ms-space-picker');
      picker.type = 'button';
      const pickerMenu = el('select', 'ms-space-select');
      pickerMenu.setAttribute('aria-label', '切换授权 Space');
      for (const space of spaces) {
        const option = el('option', undefined, space.name || space.space_id);
        option.value = space.space_id;
        if (space.space_id === (state.spaceId || status?.selected_space_id)) option.selected = true;
        pickerMenu.append(option);
      }
      pickerMenu.addEventListener('change', () => switchSpace(pickerMenu.value));
      const label = el('span', 'ms-space-name', spaces.find(space => space.space_id === (state.spaceId || status?.selected_space_id))?.name || spaces[0].name || 'Space');
      picker.append(label, iconNode('chevronDown', { size: 14 }));
      picker.addEventListener('click', () => pickerMenu.showPicker ? pickerMenu.showPicker() : pickerMenu.focus());
      host.append(picker, pickerMenu);
    } else {
      const space = spaces[0] ?? status?.active_space;
      const picker = el('button', 'ms-space-picker ms-space-menu-btn');
      picker.type = 'button';
      picker.title = '切换、创建或打开知识空间';
      picker.setAttribute('aria-label', '切换或管理知识空间');
      picker.append(el('span', 'ms-space-name', space?.name || space?.space_id || '知识空间'), iconNode('chevronDown', { size: 14 }));
      picker.addEventListener('click', event => {
        event.stopPropagation();
        const rect = picker.getBoundingClientRect();
        openContextMenuAt(rect.left, rect.bottom + 4, [
          { label: '创建新知识空间…', onSelect: () => openSpaceDialog(true) },
          { label: '打开已有知识空间…', onSelect: () => openSpaceDialog(false) },
          { separator: true },
          { label: '存储路径与备份设置', onSelect: () => openMaintenance('storage') },
        ]);
      });
      host.append(picker);
    }
  }

  function paintExplorerFoot() {
    const foot = state.refs.explorerFoot;
    if (!foot) return;
    foot.replaceChildren();
    if (state.lastDeleted?.trashId) {
      const restore = el('button', 'ms-restore-deleted', `恢复最近删除：${state.lastDeleted.label || state.lastDeleted.path}`);
      restore.type = 'button';
      restore.title = '从 Vault 回收站恢复刚刚删除的笔记或文件夹（不是 Forget）';
      restore.addEventListener('click', () => restoreLastDeleted());
      foot.append(restore);
    }
    const active = statusReadable();
    const dot = el('span', `ms-little-dot${statusActive() && state.connected ? '' : ' ms-dot-idle'}`);
    foot.hidden = !active;
    if (active) foot.append(dot, el('span', undefined, '本地知识空间'));
  }

  function treeRow({ iconName, label, title, active = false, depth = 0, onClick, extra = null, className = '' }) {
    const button = el('button', `ms-tree-row${active ? ' active' : ''}${className ? ` ${className}` : ''}`);
    button.type = 'button';
    if (depth) button.style.paddingLeft = `${9 + depth * 15}px`;
    if (active) button.setAttribute('aria-current', 'true');
    if (title) button.title = title;
    button.append(iconNode(iconName, { size: 14 }));
    button.append(el('span', 'ms-tree-label', label));
    if (extra) button.append(extra);
    button.addEventListener('click', onClick);
    return button;
  }

  function paintExplorerHead() {
    state.refs.searchBox.hidden = !statusReadable();
    state.refs.explorerActions.hidden = !statusActive();
    paintSpacePicker();
  }

  function paintExplorerTree() {
    const scroll = state.refs.explorerScroll;
    if (!scroll) return;
    const keepScroll = scroll.scrollTop;
    scroll.replaceChildren();
    const status = state.status;
    const query = state.explorer.searchText.trim();
    if (query) {
      renderSearchResults(scroll, query);
      paintExplorerFoot();
      return;
    }
    if (!status && !state.statusError) {
      scroll.append(el('div', 'ms-explorer-empty', '正在读取知识空间…'));
      paintExplorerFoot();
      return;
    }
    if (!status) {
      const box = el('div', 'ms-explorer-empty');
      box.append(el('p', undefined, state.statusError ? localizeRuntimeError(state.statusError, { context: 'query' }).message : '知识空间状态不可用'));
      const retry = el('button', 'button secondary small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => reloadStatus(true));
      box.append(retry);
      scroll.append(box);
      paintExplorerFoot();
      return;
    }
    if (!statusReadable()) {
      const copy = mindSpaceInactiveView(status);
      const box = el('div', 'ms-explorer-empty');
      box.append(
        el('strong', undefined, copy.title),
        el('p', undefined, copy.desc),
      );
      const go = el('button', 'button secondary small', '存储路径');
      go.type = 'button';
      go.addEventListener('click', openStorageSettings);
      box.append(go);
      scroll.append(box);
      paintExplorerFoot();
      return;
    }

    const allDirs = sortDirectories(status.directories ?? [], status.canonical_directories ?? []);
    const dirPathSet = new Set(allDirs.map(dir => dir.path));
    const dirs = allDirs.filter(dir => {
      const parts = dir.path.split('/');
      for (let index = 1; index < parts.length; index += 1) {
        if (dirPathSet.has(parts.slice(0, index).join('/'))) return false;
      }
      return true;
    });
    const active = activeTab();
    const sectionTitle = text => el('div', 'ms-section-title', text);
    const viewSwitch = el('div', 'ms-explorer-tabs');
    viewSwitch.setAttribute('role', 'tablist');
    viewSwitch.setAttribute('aria-label', '侧栏视图');
    const assetsCount = status.counts?.assets ?? state.explorer.assets?.length ?? 0;
    for (const [id, label] of [['dirs', '目录'], ['assets', assetsCount ? `资料（${assetsCount}）` : '资料']]) {
      const b = el('button', `ms-explorer-tab${state.explorer.viewTab === id ? ' active' : ''}`, label);
      b.type = 'button';
      b.setAttribute('role', 'tab');
      b.setAttribute('aria-selected', String(state.explorer.viewTab === id));
      b.addEventListener('click', () => {
        if (state.explorer.viewTab === id) return;
        state.explorer.viewTab = id;
        if (id === 'assets' && !state.explorer.assetsLoaded && !state.explorer.assetsLoading) refreshAssets();
        paintExplorerTree();
      });
      viewSwitch.append(b);
    }
    scroll.append(viewSwitch);

    if (state.explorer.viewTab === 'assets') {
      if (!state.explorer.assetsLoaded && !state.explorer.assetsLoading) refreshAssets();
      if (state.explorer.assetsLoading && !state.explorer.assets.length) {
        scroll.append(el('div', 'ms-tree-note', '正在读取资料…'));
      } else if (state.explorer.assetsError) {
        scroll.append(el('div', 'ms-tree-note ms-error-line', localizeRuntimeError(state.explorer.assetsError, { context: 'asset' }).message));
      } else if (!state.explorer.assets.length) {
        const empty = el('div', 'ms-explorer-empty');
        empty.append(el('p', undefined, '暂无导入资料（PDF / 图片 / DOCX / TXT）'));
        const imp = el('button', 'button secondary small', '导入资料');
        imp.type = 'button';
        imp.addEventListener('click', () => importAsset(false));
        empty.append(imp);
        scroll.append(empty);
      } else {
        for (const asset of state.explorer.assets) {
          scroll.append(treeRow({
            iconName: asset.asset_kind === 'image' ? 'image' : 'fileText',
            label: asset.display_name || asset.original_filename,
            title: asset.original_filename,
            active: active?.key === tabKeyFor('asset', asset.asset_id),
            onClick: () => openAsset(asset.asset_id),
            extra: el('span', `ms-kind-badge ms-kind-${asset.asset_kind}`, asset.asset_kind === 'pdf' ? 'PDF' : asset.asset_kind === 'image' ? 'IMG' : asset.asset_kind === 'docx' ? 'DOCX' : 'TXT'),
          }));
        }
      }
      scroll.scrollTop = keepScroll;
      paintExplorerFoot();
      return;
    }

    const wsHeader = el('div', 'ms-section-title');
    wsHeader.append(el('span', undefined, '工作区'));
    const newFolderBtn = el('button', 'ms-section-action');
    newFolderBtn.type = 'button';
    newFolderBtn.title = '新建文件夹';
    newFolderBtn.setAttribute('aria-label', '新建文件夹');
    newFolderBtn.append(iconNode('plus', { size: 12 }));
    newFolderBtn.addEventListener('click', () => newFolderDialog(noteCreationDirectory() || '00-Inbox'));
    wsHeader.append(newFolderBtn);
    scroll.append(wsHeader);
    if ((status.counts?.nodes ?? 0) === 0 && (status.counts?.assets ?? 0) === 0) {
      const empty = el('div', 'ms-explorer-empty');
      empty.append(el('p', undefined, '暂无笔记'));
      scroll.append(empty);
    }
    for (const dir of dirs) {
      const expanded = state.expanded.has(dir.path);
      const record = state.explorer.dirs[dir.path];
      const cnLabel = canonicalDirectoryLabel(dir.path);
      const row = treeRow({
        iconName: expanded ? 'folderOpen' : 'folder',
        label: cnLabel || dir.path,
        title: `${cnLabel ? `${cnLabel} · ` : ''}${dir.path}（${dir.node_count ?? 0} 篇笔记）`,
        onClick: () => { state.treeSelectedPath = dir.path; toggleExpand(dir.path); },
        extra: el('span', 'ms-row-count', String(record?.loaded ? record.total : (dir.node_count ?? 0))),
        className: `ms-dir-row${state.treeSelectedPath === dir.path ? ' selected' : ''}`,
      });
      row.setAttribute('aria-expanded', String(expanded));
      row.prepend(iconNode(expanded ? 'chevronDown' : 'chevronRight', { size: 12 }));
      row.firstChild.classList.add('ms-tree-chevron');
      attachTreeContextMenu(row, () => directoryMenuItems(dir.path));
      scroll.append(row);
      if (!expanded) continue;
      const holder = el('div', 'ms-dir-children');
      scroll.append(holder);
      if (!record) {
        loadDirectory(dir.path);
        holder.append(el('div', 'ms-tree-note', '正在读取目录…'));
        continue;
      }
      if (record.loading && !record.items.length) {
        holder.append(el('div', 'ms-tree-note', '正在读取目录…'));
        continue;
      }
      if (record.error && !record.items.length) {
        const err = el('div', 'ms-tree-note ms-error-line');
        err.append(el('span', undefined, localizeRuntimeError(record.error, { context: 'explorer' }).message));
        const retry = el('button', 'button ghost small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => {
          record.loaded = false;
          loadDirectory(dir.path);
        });
        err.append(retry);
        holder.append(err);
        continue;
      }
      if (!record.loaded && !record.loading && !record.query) {
        loadDirectory(dir.path);
        holder.append(el('div', 'ms-tree-note', '正在读取目录…'));
        continue;
      }
      const includeAssets = /resource/i.test(dir.path) && (state.explorer.assets?.length ?? 0) > 0;
      if (includeAssets && state.explorer.assetsLoading && !state.explorer.assetsLoaded) {
        holder.append(el('div', 'ms-tree-note', '正在读取资料…'));
      }
      const tree = buildDirectoryTree(record.items ?? [], includeAssets ? state.explorer.assets : [], dir.path);
      // Include real Vault directories that are still empty (newly created folders).
      for (const statusDir of status.directories ?? []) {
        if (!statusDir.path || !statusDir.path.startsWith(`${dir.path}/`)) continue;
        const relative = statusDir.path.slice(dir.path.length + 1);
        const segments = relative.split('/').filter(Boolean);
        let cursor = tree;
        let currentPrefix = '';
        for (const segment of segments) {
          currentPrefix = currentPrefix ? `${currentPrefix}/${segment}` : segment;
          let child = cursor.children.find(item => item.name === segment);
          if (!child) {
            child = { kind: 'folder', name: segment, path: currentPrefix, children: [], files: [] };
            cursor.children.push(child);
            cursor.children.sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
          }
          cursor = child;
        }
      }
      const renderFolder = (folder, depth, prefix) => {
        for (const child of folder.children) {
          const fullKey = `${prefix}/${child.name}`;
          const nestedExpanded = state.expanded.has(fullKey);
          const childRow = treeRow({
            iconName: nestedExpanded ? 'folderOpen' : 'folder',
            label: child.name,
            title: fullKey,
            depth,
            onClick: () => { state.treeSelectedPath = fullKey; toggleExpand(fullKey); },
            className: state.treeSelectedPath === fullKey ? 'selected' : '',
          });
          childRow.setAttribute('aria-expanded', String(nestedExpanded));
          childRow.prepend(iconNode(nestedExpanded ? 'chevronDown' : 'chevronRight', { size: 11 }));
          childRow.firstChild.classList.add('ms-tree-chevron');
          attachTreeContextMenu(childRow, () => directoryMenuItems(fullKey));
          holder.append(childRow);
          if (nestedExpanded) {
            const sub = el('div', 'ms-folder-children');
            holder.append(sub);
            renderFolderChildren(sub, child, depth + 1, fullKey);
          }
        }
      };
      const renderFolderChildren = (container, folder, depth, prefix) => {
        renderFolder(folder, depth, prefix);
        for (const file of folder.files) {
          if (file.kind === 'node') {
            const node = file.node;
            const rowActive = active?.key === tabKeyFor('note', node.node_id);
            const noteRow = treeRow({
              iconName: 'fileText', label: node.title || file.name,
              title: node.path, active: rowActive, depth,
              className: state.treeSelectedPath === node.path ? 'selected' : '',
              onClick: () => { state.treeSelectedPath = node.path; openNote(node.node_id, { title: node.title || node.path }); },
              extra: rowActive ? el('span', 'ms-row-dot', '●') : null,
            });
            attachTreeContextMenu(noteRow, () => noteMenuItems(node));
            container.append(noteRow);
          } else if (file.kind === 'asset') {
            const asset = file.asset;
            const rowActive = active?.key === tabKeyFor('asset', asset.asset_id);
            const iconName = asset.asset_kind === 'image' ? 'image' : asset.asset_kind === 'pdf' ? 'fileText' : 'fileText';
            container.append(treeRow({
              iconName, label: asset.display_name || asset.original_filename || asset.asset_id,
              title: asset.original_filename || asset.asset_id, active: rowActive, depth,
              onClick: () => openAsset(asset.asset_id),
              extra: el('span', `ms-kind-badge ms-kind-${asset.asset_kind}`, asset.asset_kind === 'pdf' ? 'PDF' : asset.asset_kind === 'image' ? 'IMG' : asset.asset_kind === 'docx' ? 'DOCX' : 'TXT'),
            }));
          }
        }
      };
      renderFolderChildren(holder, tree, 1, dir.path);
      if (record.error) holder.append(el('div', 'ms-tree-note ms-error-line', record.error));
      if (record.truncated) {
        const more = el('button', 'ms-tree-more', record.loading ? '正在加载…' : `加载更多（${record.items.length} / ${record.total}）`);
        more.type = 'button';
        more.disabled = record.loading;
        more.addEventListener('click', () => loadDirectory(dir.path, { append: true }));
        holder.append(more);
      }
      if (includeAssets && state.explorer.assetsTotal > state.explorer.assets.length) {
        holder.append(el('div', 'ms-tree-note', `资料显示前 ${state.explorer.assets.length} / 共 ${state.explorer.assetsTotal}；可用搜索定位其余资料。`));
      }
      if (state.explorer.assetsError) holder.append(el('div', 'ms-tree-note ms-error-line', localizeRuntimeError(state.explorer.assetsError, { context: 'asset' }).message));
      if (!record.items.length && !includeAssets) holder.append(el('div', 'ms-tree-note', '该目录暂无笔记。'));
    }

    const recent = status.recent_nodes ?? [];
    if (recent.length && active?.type !== 'home') {
      scroll.append(sectionTitle('最近使用'));
      for (const node of recent.slice(0, 5)) {
        const recentRow = treeRow({
          iconName: 'fileText', label: node.title || node.path, title: node.path,
          active: active?.key === tabKeyFor('note', node.node_id),
          onClick: () => openNote(node.node_id, { title: node.title || node.path }),
        });
        attachTreeContextMenu(recentRow, () => noteMenuItems(node));
        scroll.append(recentRow);
      }
    }

    scroll.scrollTop = keepScroll;
    paintExplorerFoot();
  }

  function cleanSnippetText(raw) {
    return String(raw ?? '')
      .replace(/\s*\(nd_[0-9a-zA-Z]{8,}\)/g, '')
      .replace(/\bnd_[0-9a-zA-Z]{16,}\b/g, '')
      .replace(/^#{1,6}\s+/gm, '')
      .replace(/\[\[([^\]|]+)\|([^\]]+)\]\]/g, '$2')
      .replace(/\[\[([^\]]+)\]\]/g, '$1')
      .replace(/[*_`~>]+/g, ' ')
      .replace(/\s+/g, ' ')
      .trim();
  }
  function appendSearchSnippet(target, rawSnippet, query) {
    const clean = cleanSnippetText(rawSnippet);
    if (!clean) return;
    const q = String(query ?? '').trim();
    const lower = clean.toLowerCase();
    const qLower = q.toLowerCase();
    const hitIdx = qLower ? lower.indexOf(qLower) : -1;
    let excerpt = clean;
    let prefix = '';
    let suffix = '';
    if (clean.length > 100) {
      if (hitIdx >= 0) {
        const start = Math.max(0, hitIdx - 32);
        const end = Math.min(clean.length, hitIdx + q.length + 56);
        excerpt = clean.slice(start, end);
        if (start > 0) prefix = '…';
        if (end < clean.length) suffix = '…';
      } else {
        excerpt = clean.slice(0, 96);
        suffix = '…';
      }
    }
    if (prefix) target.append(document.createTextNode(prefix));
    if (!qLower) {
      target.append(document.createTextNode(excerpt + suffix));
      return;
    }
    let cursor = 0;
    const exLower = excerpt.toLowerCase();
    while (cursor < excerpt.length) {
      const pos = exLower.indexOf(qLower, cursor);
      if (pos < 0) {
        target.append(document.createTextNode(excerpt.slice(cursor)));
        break;
      }
      if (pos > cursor) target.append(document.createTextNode(excerpt.slice(cursor, pos)));
      const mark = document.createElement('mark');
      mark.className = 'ms-search-mark';
      mark.textContent = excerpt.slice(pos, pos + q.length);
      target.append(mark);
      cursor = pos + q.length;
    }
    if (suffix) target.append(document.createTextNode(suffix));
  }

  function renderSearchResults(scroll, query) {
    const noteSearch = state.explorer.noteSearch;
    const assetSearch = state.explorer.assetSearch;
    scroll.append(el('div', 'ms-section-title', `搜索“${query}”`));
    const noteSection = el('div', 'ms-search-section');
    noteSection.append(el('div', 'ms-panel-label', '笔记'));
    if (noteSearch.loading || noteSearch.query !== query) noteSection.append(el('div', 'ms-tree-note', '正在搜索笔记…'));
    else if (noteSearch.error) noteSection.append(el('div', 'ms-tree-note ms-error-line', localizeRuntimeError(noteSearch.error, { context: 'explorer' }).message));
    else if (!noteSearch.hits.length) noteSection.append(el('div', 'ms-tree-note', '没有匹配的笔记。'));
    else {
      for (const hit of noteSearch.hits) {
        const row = el('button', 'ms-search-row');
        row.type = 'button';
        row.dataset.nodeId = hit.node_id;
        row.append(iconNode('fileText', { size: 14 }));
        const copy = el('div', 'ms-search-copy');
        copy.append(el('div', 'ms-item-title', hit.title || hit.path));
        copy.append(el('div', 'ms-item-desc', hit.path));
        if (hit.snippet) {
          const snipEl = el('div', 'ms-search-snippet');
          appendSearchSnippet(snipEl, hit.snippet, query);
          copy.append(snipEl);
        }
        row.append(copy);
        row.addEventListener('click', () => openNote(hit.node_id, { title: hit.title || hit.path }));
        noteSection.append(row);
      }
    }
    scroll.append(noteSection);
    const assetSection = el('div', 'ms-search-section');
    assetSection.append(el('div', 'ms-panel-label', '资料'));
    if (assetSearch.loading || assetSearch.query !== query) assetSection.append(el('div', 'ms-tree-note', '正在搜索资料…'));
    else if (assetSearch.error) assetSection.append(el('div', 'ms-tree-note ms-error-line', localizeRuntimeError(assetSearch.error, { context: 'asset' }).message));
    else if (!assetSearch.hits.length) assetSection.append(el('div', 'ms-tree-note', '没有匹配的资料。'));
    else {
      for (const hit of assetSearch.hits) {
        const row = el('button', 'ms-search-row');
        row.type = 'button';
        row.dataset.assetId = hit.asset_id;
        row.append(iconNode(hit.asset_kind === 'image' ? 'image' : 'fileText', { size: 14 }));
        const copy = el('div', 'ms-search-copy');
        copy.append(el('div', 'ms-item-title', hit.display_name || hit.original_filename));
        const loc = assetLocationLabel({ page_number: hit.page_number, paragraph_index: hit.paragraph_index, locator: hit.locator });
        copy.append(el('div', 'ms-item-desc', `${hit.original_filename}${loc ? ` · ${loc}` : ''}`));
        if (hit.snippet) {
          const snipEl = el('div', 'ms-search-snippet');
          appendSearchSnippet(snipEl, hit.snippet, query);
          copy.append(snipEl);
        }
        row.append(copy);
        row.addEventListener('click', () => openAsset(hit.asset_id, {
          page_number: hit.page_number, paragraph_index: hit.paragraph_index, chunk_id: hit.chunk_id,
        }));
        assetSection.append(row);
      }
    }
    scroll.append(assetSection);
  }

  function paintTabs() {
    const host = state.refs.tabsHost;
    if (!host) return;
    host.replaceChildren();
    for (const tab of state.tabs) {
      const active = tab.key === state.activeKey;
      const button = el('button', `ms-tab${active ? ' active' : ''}`);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(active));
      button.tabIndex = active ? 0 : -1;
      button.dataset.key = tab.key;
      button.title = tab.title;
      const note = tab.type === 'note' ? state.notes[tab.id] : null;
      const dirty = Boolean(note?.dirty);
      const iconName = tab.type === 'note' ? 'fileText' : tab.type === 'asset' ? 'fileText' : tab.type === 'graph' ? 'network' : tab.type === 'reviews' ? 'inbox' : tab.type === 'maintenance' ? 'settings' : 'home';
      button.append(iconNode(iconName, { size: 13 }));
      button.append(el('span', 'ms-tab-name', tab.title + (dirty ? ' ●' : '')));
      const close = el('span', 'ms-tab-close', '×');
      close.setAttribute('aria-label', `关闭 ${tab.title}`);
      close.addEventListener('click', event => { event.stopPropagation(); closeTab(tab.key); });
      button.append(close);
      button.addEventListener('click', () => { if (!active) navigateTo(tab.key); });
      button.addEventListener('auxclick', event => { if (event.button === 1) { event.preventDefault(); closeTab(tab.key); } });
      host.append(button);
    }
  }

  function paintToolbar() {
    const host = state.refs.toolbar;
    if (!host) return;
    host.replaceChildren();
    const left = el('div', 'ms-toolbar-left');
    const backBtn = el('button', 'ms-tool-btn');
    backBtn.type = 'button';
    backBtn.title = '返回上一个位置';
    backBtn.setAttribute('aria-label', '返回上一个位置');
    backBtn.disabled = state.historyIndex <= 0;
    backBtn.append(iconNode('arrowLeft', { size: 15 }));
    backBtn.addEventListener('click', back);
    const forwardBtn = el('button', 'ms-tool-btn');
    forwardBtn.type = 'button';
    forwardBtn.title = '前进到下一个位置';
    forwardBtn.setAttribute('aria-label', '前进到下一个位置');
    forwardBtn.disabled = state.historyIndex >= state.history.length - 1;
    forwardBtn.append(iconNode('arrowRight', { size: 15 }));
    forwardBtn.addEventListener('click', forward);
    left.append(backBtn, forwardBtn, el('span', 'ms-divider-vert'));
    const active = activeTab();
    const crumbs = el('div', 'ms-crumbs');
    crumbs.append(el('span', 'ms-crumb', spaceLabel()), el('span', 'ms-crumb-sep', '/'), el('span', 'ms-crumb-current', active?.title || '知识首页'));
    left.append(crumbs);
    host.append(left);

    const right = el('div', 'ms-toolbar-right');
    if (active?.type === 'note') {
      const note = state.notes[active.id];
      if (note?.detail) {
        const modeSwitch = el('div', 'ms-mode-switch ms-segmented');
        modeSwitch.setAttribute('role', 'group');
        modeSwitch.setAttribute('aria-label', '笔记模式');
        const currentMode = note.mode === 'source' ? 'source' : (note.mode === 'read' ? 'read' : 'edit');
        const askAiWrap = el('div', 'ms-ai-menu-wrap');
        const askAiBtn = el('button', 'button secondary small ms-ask-ai-btn');
        askAiBtn.type = 'button';
        askAiBtn.title = '带着当前笔记上下文切换到 CodeLeveler 主窗口向 AI 提问';
        askAiBtn.append(iconNode('message', { size: 13 }), el('span', undefined, '问 AI'), iconNode('chevronDown', { size: 11 }));
        askAiBtn.addEventListener('click', event => {
          event.stopPropagation();
          const rect = askAiBtn.getBoundingClientRect();
          const title = note.detail?.node?.title || active.title || '当前笔记';
          const relPath = note.detail?.node?.path || '';
          const handoff = promptPrefix => {
            const fullPrompt = `${promptPrefix}知识空间笔记《${title}》${relPath ? `（${relPath}）` : ''}`;
            copyToClipboard(fullPrompt, '已复制提问指令并切换到主窗口，粘贴即可发送给 AI');
            setTimeout(() => ctx.closePage?.(), 160);
          };
          openContextMenuAt(rect.left, rect.bottom + 6, [
            { label: '让 AI 总结这篇笔记', onSelect: () => handoff('请帮我总结') },
            { label: '提炼关键要点与待办', onSelect: () => handoff('请提炼核心要点与可执行待办：') },
            { label: '分析与空间内其他笔记的关联', onSelect: () => handoff('请分析这篇笔记与知识空间里其他笔记的关联并提出整理建议：') },
            { separator: true },
            { label: '带引用去主窗口自由提问', onSelect: () => handoff('请结合这篇') },
          ]);
        });
        askAiWrap.append(askAiBtn);
        right.append(askAiWrap);
        const findButton = el('button', 'ms-tool-btn');
        findButton.type = 'button';
        findButton.title = '在文档中查找（⌘F）';
        findButton.setAttribute('aria-label', '在文档中查找');
        findButton.append(iconNode('search', { size: 15 }));
        findButton.addEventListener('click', () => {
          if (currentMode === 'read') state.mounted?.controller?.openFind?.();
          else state.editorAdapter?.openSearch?.();
        });
        right.append(findButton);
        for (const [mode, label, title] of [['read', '阅读', '只读渲染视图（⌘E 切换编辑）'], ['edit', '编辑', '直接编辑 Markdown（Live Preview）'], ['source', '源码', '完整 Markdown 源码（包含 Frontmatter）']]) {
          const button = el('button', `ms-mode-btn${currentMode === mode ? ' active' : ''}`, label);
          button.type = 'button';
          button.dataset.noteMode = mode;
          button.setAttribute('aria-pressed', String(currentMode === mode));
          button.title = title;
          button.addEventListener('click', () => setNoteMode(active.id, mode));
          modeSwitch.append(button);
        }
        right.append(modeSwitch);
        const saveStatus = noteSaveStatus(note);
        if (currentMode !== 'read' || saveStatus.state === 'read_only' || saveStatus.state === 'conflict') {
          const pill = el('span', `ms-save-label ms-pill ms-pill-${saveStatus.tone} ms-save-${saveStatus.key}`, `● ${saveStatus.label}`);
          pill.dataset.saveStatus = saveStatus.key;
          pill.setAttribute('role', 'status');
          pill.title = saveStatus.state === 'conflict'
            ? '保存冲突未解决，本地草稿已保留'
            : (saveStatus.state === 'saved' ? '已保存到知识空间' : saveStatus.label);
          right.append(pill);
        }
      }
    }
    if (hasInspectorContext(active)) {
      const inspectorBtn = el('button', 'ms-tool-btn');
      inspectorBtn.type = 'button';
      inspectorBtn.title = inspectorVisible() ? '收起关联上下文' : '展开关联上下文';
      inspectorBtn.setAttribute('aria-label', '切换关联上下文面板');
      inspectorBtn.setAttribute('aria-pressed', String(inspectorVisible()));
      inspectorBtn.append(iconNode('panelRight', { size: 16 }));
      inspectorBtn.addEventListener('click', toggleInspector);
      right.append(inspectorBtn);
    }
    host.append(right);
  }

  function paintBanner() {
    const host = state.refs.bannerHost;
    if (!host) return;
    host.replaceChildren();
    const items = [];
    if (state.banner) items.push({ tone: state.banner.tone, text: state.banner.text, detail: state.banner.detail || null, close: true });
    if (!state.connected) items.push({ tone: 'warning', text: 'Runtime 连接已断开。当前显示的是最近一次权威状态；重新连接后会自动刷新，不会自动重放未知结果的操作。', action: () => ctx.reconnect?.() });
    if (!items.length) { host.hidden = true; return; }
    host.hidden = false;
    for (const item of items) {
      const banner = el('div', `ms-banner ms-banner-${item.tone}`);
      banner.setAttribute('role', item.tone === 'error' ? 'alert' : 'status');
      const copy = el('div', 'ms-banner-copy');
      copy.append(el('span', 'ms-banner-text', item.text));
      appendTechnicalDetail(copy, item.detail);
      banner.append(copy);
      if (item.action) {
        const retry = el('button', 'button secondary small', '重新连接');
        retry.type = 'button';
        retry.addEventListener('click', item.action);
        banner.append(retry);
      }
      if (item.close) {
        const close = el('button', 'ms-banner-close', '×');
        close.type = 'button';
        close.setAttribute('aria-label', '关闭提示');
        close.addEventListener('click', clearBanner);
        banner.append(close);
      }
      host.append(banner);
    }
  }

  function paintContent() {
    const host = state.refs.contentHost;
    if (!host) return;
    const active = activeTab();
    const key = active?.key ?? 'home';
    const token = state.viewTokens[key] ?? 0;
    if (state.mounted?.key === key && state.mounted?.token === token) return;
    cleanupMounted();
    host.replaceChildren();
    host.classList.remove('ms-ocr-hidden');
    if (!active) return;
    let controller = null;
    switch (active.type) {
      case 'note':
        controller = renderNoteView(api, host, active.id);
        break;
      case 'asset': {
        controller = renderAssetView(api, host, active.id);
        const assetState = state.assets[active.id];
        if (assetState && !assetState.ocrOpen) host.classList.add('ms-ocr-hidden');
        break;
      }
      case 'graph':
        controller = renderGraphView(api, host);
        break;
      case 'reviews':
        controller = renderReviewView(api, host);
        break;
      case 'maintenance':
        controller = renderMaintenanceView(api, host, state.maintenanceTab);
        break;
      default:
        controller = renderHomeView(api, host);
        break;
    }
    state.mounted = { key, token, controller, type: active.type, id: active.id };
  }

  function nodeTitleById(nodeId) {
    const known = collectKnownNodes().get(nodeId);
    if (known) return known.title || known.path || nodeId;
    return nodeId;
  }

  function assetInfoById(assetId) {
    for (const asset of state.explorer.assets ?? []) if (asset.asset_id === assetId) return asset;
    for (const asset of Object.values(state.assets)) if (asset.detail?.asset?.asset_id === assetId) return asset.detail.asset;
    return null;
  }

  function paintInspector() {
    const inspector = state.refs.inspector;
    if (!inspector) return;
    const active = activeTab();
    const body = active?.type === 'note' ? state.notes[active.id] : null;
    const assetBody = active?.type === 'asset' ? state.assets[active.id] : null;
    const detail = body?.detail ?? assetBody?.detail ?? null;
    if (state.inspectorTab === 'related' && active?.type === 'note' && detail) ensureGraphLoaded();
    const host = el('div', 'ms-inspector-shell');
    const top = el('div', 'ms-inspector-top');
    top.append(el('span', 'ms-inspector-title', '关联上下文'));
    const close = el('button', 'ms-tool-btn');
    close.type = 'button';
    close.title = '关闭关联上下文';
    close.setAttribute('aria-label', '关闭关联上下文');
    close.append(iconNode('close', { size: 14 }));
    close.addEventListener('click', toggleInspector);
    top.append(close);
    host.append(top);
    const tabs = el('div', 'ms-inspector-tabs');
    tabs.setAttribute('role', 'tablist');
    tabs.setAttribute('aria-label', '关联上下文分类');
    for (const [id, label] of [['related', '关联'], ['sources', '来源'], ['history', '历史']]) {
      const button = el('button', `ms-inspector-tab${state.inspectorTab === id ? ' active' : ''}`, label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.inspectorTab === id));
      button.addEventListener('click', () => {
        state.inspectorTab = id;
        persist();
        paintInspector();
      });
      tabs.append(button);
    }
    host.append(tabs);
    const scroll = el('div', 'ms-inspector-scroll');
    host.append(scroll);
    inspector.replaceChildren(host);

    if (!active) return;
    if (active.type === 'note') {
      if (!detail) {
        scroll.append(el('div', 'ms-muted ms-small', body?.loading ? '正在读取笔记关联信息…' : '打开笔记后显示关联知识、来源与历史版本。'));
      } else if (state.inspectorTab === 'sources') paintNoteSources(scroll, detail);
      else if (state.inspectorTab === 'history') paintNoteHistory(scroll, active.id, detail);
      else paintNoteRelated(scroll, active.id, detail);
      return;
    }
    if (active.type === 'asset') {
      if (!assetBody?.detail) {
        scroll.append(el('div', 'ms-muted ms-small', assetBody?.loading ? '正在读取资料关联信息…' : '打开资料后显示关联知识、来源与 OCR 结果。'));
      } else if (state.inspectorTab === 'sources') paintAssetSources(scroll, assetBody.detail);
      else if (state.inspectorTab === 'history') paintAssetHistory(scroll, assetBody.detail);
      else paintAssetRelated(scroll, assetBody.detail);
      return;
    }
    if (active.type === 'graph') {
      paintGraphInspector(scroll);
      return;
    }
    if (active.type === 'reviews') {
      scroll.append(el('div', 'ms-panel-note', '审核中心的 Diff、证据与来源定位都在中间审核视图中完成；点击“打开原件”会在新资料标签中对照第 N 页，并可用返回按钮回到当前审核上下文。'));
      return;
    }
    if (active.type === 'maintenance') {
      scroll.append(el('div', 'ms-panel-note', 'Token 与成本、Backup/Restore、Cutover/Rollback、Watcher/Health 与布局迁移由 Runtime 投影；维护操作在中间视图进行，不会自动覆盖人工文件。'));
      return;
    }
    scroll.append(el('div', 'ms-panel-note', '打开一篇笔记、资料或图谱节点后，这里显示关联知识、反向链接、来源与修订历史。'));
  }

  function panelLabel(text) { return el('div', 'ms-panel-label', text); }

  function panelButton({ iconName, title, desc, onClick, badgeText }) {
    const row = el('button', 'ms-panel-item');
    row.type = 'button';
    if (iconName) row.append(iconNode(iconName, { size: 15 }));
    const copy = el('div', 'ms-panel-item-copy');
    copy.append(el('div', 'ms-item-title', title));
    if (desc) copy.append(el('div', 'ms-item-desc', desc));
    row.append(copy);
    if (badgeText) row.append(badge(badgeText, toneForStatus(badgeText)));
    row.addEventListener('click', onClick);
    return row;
  }

  function paintNoteRelated(scroll, nodeId, detail) {
    const node = detail.node;
    const suggestions = (state.proposalsAll.items ?? []).filter(proposal =>
      (proposal.target_node_ids ?? []).includes(nodeId)
      || (proposal.target_paths ?? []).some(path => path === node.path || path.endsWith(`/${node.path.split('/').pop()}`) && path === node.path));
    if (suggestions.length || state.proposalsAll.loading || state.proposalsAll.error) {
      scroll.append(panelLabel(`AI 建议${suggestions.length ? `（${suggestions.length}）` : ''}`));
      if (state.proposalsAll.loading && !suggestions.length) scroll.append(el('div', 'ms-muted ms-small', '正在读取相关建议…'));
      if (state.proposalsAll.error) scroll.append(el('div', 'ms-error-line', state.proposalsAll.error));
      for (const proposal of suggestions.slice(0, 8)) {
        scroll.append(panelButton({
          iconName: 'sparkle',
          title: `${proposalStateLabel(proposal.state)} · ${proposalKindLabel(proposal.kind)}`,
          desc: `${proposal.state === 'pending' ? `${proposalRiskLabel(proposal.risk)} · ` : ''}${(proposal.target_paths ?? []).join(', ') || '关联提案'}`,
          onClick: () => openProposal(proposal.proposal_id),
        }));
      }
      if (!suggestions.length && !state.proposalsAll.loading && !state.proposalsAll.error) {
        scroll.append(el('div', 'ms-muted ms-small', '暂无针对这篇笔记的 AI 提案。'));
      }
      scroll.append(el('hr', 'ms-inspector-sep'));
    }

    const knownNodes = collectKnownNodes();
    const knownAssets = [];
    const addAsset = info => {
      if (!info?.asset_id || knownAssets.some(asset => asset.asset_id === info.asset_id)) return;
      knownAssets.push(info);
    };
    for (const asset of state.explorer.assets ?? []) addAsset(asset);
    for (const body of Object.values(state.assets)) addAsset(body.detail?.asset);
    const spaceId = state.spaceId || state.status?.active_space?.space_id || state.status?.selected_space_id || null;
    const entities = buildRelatedEntities({
      nodeId,
      spaceId,
      detail,
      graph: state.graph.graph,
      knownNodes,
      knownAssets,
      resolveWikilink: parsed => {
        const asset = findAssetByTarget(parsed.target);
        if (asset) return { type: 'asset', asset };
        const targetNode = findNodeByTarget(parsed.target);
        if (targetNode) return { type: 'node', node: targetNode };
        return null;
      },
    });
    scroll.append(panelLabel(`关联知识${entities.length ? `（${entities.length}）` : ''}`));
    if (!entities.length) scroll.append(el('div', 'ms-muted ms-small', '暂无关联知识'));
    for (const entity of entities) {
      const selected = state.inspectorRelatedSelection?.nodeId === nodeId
        && state.inspectorRelatedSelection?.entityKey === entity.key;
      const card = el('div', `ms-related-entity${entity.available ? '' : ' ms-related-unavailable'}${selected ? ' active' : ''}`);
      card.dataset.entityKey = entity.key;
      card.dataset.entityType = entity.type;
      card.dataset.entityId = entity.id;
      card.dataset.relationCount = String(entity.relations.length);
      card.dataset.available = String(entity.available);
      if (selected) card.setAttribute('aria-current', 'true');
      if (entity.available) {
        const row = el('button', 'ms-panel-item ms-related-open');
        row.type = 'button';
        row.title = `${entity.type === 'asset' ? '打开资料' : '打开笔记'} ${entity.title}`;
        row.setAttribute('aria-label', `${entity.type === 'asset' ? '打开资料' : '打开笔记'}：${entity.title}`);
        row.append(iconNode('fileText', { size: 15 }));
        const copy = el('div', 'ms-panel-item-copy');
        copy.append(
          el('div', 'ms-item-title', entity.title),
          el('div', 'ms-item-desc', entity.path || (entity.relations.length ? `${entity.relations.length} 项关系` : '')),
        );
        row.append(copy);
        row.addEventListener('click', () => {
          state.inspectorRelatedSelection = { nodeId, entityKey: entity.key };
          if (entity.type === 'asset') {
            openAsset(entity.id);
          } else {
            openNote(entity.id, { title: entity.title });
            if (entity.anchors?.length) queueAnchorScroll(entity.anchors[0]);
          }
        });
        card.append(row);
      } else {
        const row = el('div', 'ms-panel-item ms-related-open ms-related-disabled');
        row.setAttribute('aria-disabled', 'true');
        row.append(iconNode(entity.type === 'unresolved' ? 'link' : 'fileText', { size: 15 }));
        const copy = el('div', 'ms-panel-item-copy');
        copy.append(
          el('div', 'ms-item-title', entity.title),
          el('div', 'ms-item-desc', entity.unavailableReason || '不可打开'),
        );
        row.append(copy, badge('不可打开', 'muted'));
        card.append(row);
      }

      const uniqueRelations = [];
      const seenChips = new Map();
      for (const relation of entity.relations) {
        const chipKey = `${relation.kind}:${relation.direction}:${relation.relationType}:${relation.status === 'unresolved' ? 'unresolved' : 'resolved'}`;
        if (seenChips.has(chipKey)) {
          seenChips.get(chipKey).count += 1;
          continue;
        }
        const entry = { relation, count: 1 };
        seenChips.set(chipKey, entry);
        uniqueRelations.push(entry);
      }
      const relationChips = el('div', 'ms-related-relations');
      for (const { relation, count } of uniqueRelations) {
        const chip = el('span', `ms-related-rel ms-related-rel-${relation.kind === 'relation' ? 'semantic' : 'wikilink'} ms-related-rel-${relation.direction}${relation.status === 'unresolved' ? ' ms-related-rel-unresolved' : ''}`);
        chip.dataset.relationKind = relation.kind;
        chip.dataset.relationDirection = relation.direction;
        chip.dataset.relationType = relation.relationType;
        chip.dataset.relationStatus = relation.status || '';
        if (relation.kind === 'relation') {
          chip.textContent = `${relation.direction === 'outgoing' ? '→' : '←'} ${relation.directionLabel}${count > 1 ? ` ×${count}` : ''}`;
          chip.title = `${relation.direction === 'outgoing' ? '当前笔记 → 该笔记' : '该笔记 → 当前笔记'} · ${relation.relationType}${relation.status ? ` · ${relation.status}` : ''}`;
        } else if (relation.direction === 'outgoing') {
          chip.textContent = `Wikilink${count > 1 ? ` ×${count}` : ''}`;
          chip.title = '当前笔记通过正文 Wikilink 引用该笔记';
        } else {
          chip.textContent = `反向引用${count > 1 ? ` ×${count}` : ''}`;
          chip.title = '该笔记通过正文 Wikilink 引用当前笔记';
        }
        relationChips.append(chip);
      }
      card.append(relationChips);

      const relationDetails = el('details', 'ms-related-details');
      relationDetails.append(el('summary', undefined, `关系详情（${entity.relations.length}）`));
      const detailBody = el('div', 'ms-related-detail-body');
      for (const relation of entity.relations) {
        const row = el('div', 'ms-related-detail-row');
        row.dataset.relationKind = relation.kind;
        row.dataset.relationDirection = relation.direction;
        row.dataset.relationType = relation.relationType;
        if (relation.relationId) row.dataset.relationId = relation.relationId;
        const directionText = relation.direction === 'outgoing' ? '当前笔记 → 该笔记' : '该笔记 → 当前笔记';
        const kindText = relation.kind === 'relation'
          ? `${relation.directionLabel}（${relation.relationType}）${relation.relationId ? ` · ${shortId(relation.relationId)}` : ''}`
          : `${relation.direction === 'incoming' ? '反向引用' : 'Wikilink'}${relation.target ? ` · ${relation.target}` : ''}`;
        row.append(
          el('span', 'ms-related-detail-kind', kindText),
          el('span', 'ms-muted ms-small', `${directionText}${relation.status ? ` · ${relation.status}` : ''}`),
        );
        if (relation.sources?.length) {
          const sourceRow = el('div', 'ms-related-detail-sources');
          sourceRow.append(el('span', 'ms-muted ms-small', '来源'));
          for (const sourceId of relation.sources) {
            const sourceButton = el('button', 'ms-link-button ms-related-source-jump', shortId(sourceId));
            sourceButton.type = 'button';
            sourceButton.dataset.sourceId = sourceId;
            sourceButton.title = `在来源中查看 ${sourceId}`;
            sourceButton.addEventListener('click', () => jumpToInspectorSource(sourceId));
            sourceRow.append(sourceButton);
          }
          row.append(sourceRow);
        }
        detailBody.append(row);
      }
      relationDetails.append(detailBody);
      card.append(relationDetails);
      scroll.append(card);
    }
    scroll.append(el('hr', 'ms-inspector-sep'));
    const local = el('button', 'button secondary small', '在图谱中定位');
    local.type = 'button';
    local.addEventListener('click', () => openLocalGraph(nodeId));
    scroll.append(local);
  }

  function jumpToInspectorSource(sourceId) {
    if (!sourceId) return;
    state.inspectorTab = 'sources';
    state.inspectorSourceFocus = sourceId;
    persist();
    paintInspector();
  }

  function paintNoteSources(scroll, detail) {
    const sources = detail.sources ?? [];
    scroll.append(panelLabel(`来源${sources.length ? `（${sources.length}）` : ''}`));
    if (!sources.length) scroll.append(el('div', 'ms-muted ms-small', '暂无来源'));
    for (const source of sources) {
      const locator = source.locator ?? {};
      const locLabel = assetLocationLabel({ page_number: locator.page, paragraph_index: locator.paragraph, locator }) || '原件';
      const focused = state.inspectorSourceFocus === source.source_id;
      const box = el('div', `ms-inspector-source${focused ? ' active' : ''}`);
      box.dataset.sourceId = source.source_id;
      if (focused) box.setAttribute('aria-current', 'true');
      const head = el('div', 'ms-meta-row');
      head.append(
        badge(source.evidence_level || 'unknown', source.evidence_level === 'observed' ? 'ok' : 'warning'),
        badge(source.kind || 'source', 'muted'),
        el('span', 'ms-mono', shortId(source.source_id)),
      );
      box.append(head);
      box.append(el('div', 'ms-item-desc', `${locLabel} · ${source.status || '-'} · 捕获 ${formatTime(source.captured_at)}`));
      if (source.verification_note) box.append(el('div', 'ms-muted ms-small', source.verification_note));
      if (typeof locator.asset_id === 'string' && locator.asset_id) {
        const info = assetInfoById(locator.asset_id);
        const open = el('button', 'button secondary small', '打开原件并对照');
        open.type = 'button';
        open.addEventListener('click', () => openAsset(locator.asset_id, {
          page_number: locator.page, paragraph_index: locator.paragraph, chunk_id: locator.chunk_id,
        }));
        const openRow = el('div', 'ms-meta-row');
        openRow.append(el('span', 'ms-muted ms-small', info?.original_filename || '来源资料'), open);
        box.append(openRow);
      } else {
        box.append(el('div', 'ms-muted ms-small', '此来源没有可打开的资料原件。'));
      }
      scroll.append(box);
    }
    const knownSourceIds = new Set(sources.map(source => source.source_id));
    const relationSourceIds = [...new Set((detail.relations ?? []).flatMap(relation => relation.sources ?? []))]
      .filter(sourceId => !knownSourceIds.has(sourceId));
    if (relationSourceIds.length) {
      scroll.append(panelLabel('关系引用的来源'));
      for (const sourceId of relationSourceIds) {
        const focused = state.inspectorSourceFocus === sourceId;
        const box = el('div', `ms-inspector-source${focused ? ' active' : ''}`);
        box.dataset.sourceId = sourceId;
        if (focused) box.setAttribute('aria-current', 'true');
        const head = el('div', 'ms-meta-row');
        head.append(badge('关系来源', 'muted'), el('span', 'ms-mono', shortId(sourceId)));
        box.append(head, el('div', 'ms-item-desc', '由关联关系引用；当前笔记的来源详情未包含此条记录。'));
        scroll.append(box);
      }
    }
    if (state.inspectorSourceFocus) {
      const focused = [...scroll.querySelectorAll('.ms-inspector-source')].find(node => node.dataset.sourceId === state.inspectorSourceFocus);
      if (focused) requestAnimationFrame(() => focused.scrollIntoView({ block: 'nearest' }));
    }
  }

  const REVISION_REASON_CN = {
    edit: '手动编辑', create: '创建笔记', adopt: '外部文件同步', restore: '恢复历史版本',
    proposal_commit: 'AI 提案应用', rename: '重命名', move: '移动位置', migrate: '结构迁移',
  };
  const REVISION_ACTOR_CN = {
    user: '你', external: '外部文件', agent: 'AI 助手', assistant: 'AI 助手', system: '系统', watcher: '文件监听',
  };
  function paintNoteHistory(scroll, nodeId, detail) {
    const note = ensureNoteState(nodeId);
    const revisions = [...(detail.revisions ?? [])].reverse();
    scroll.append(panelLabel(`版本历史${revisions.length ? `（${revisions.length}）` : ''}`));
    if (!revisions.length) scroll.append(el('div', 'ms-muted ms-small', '这篇笔记还没有历史版本。'));
    const summary = detail.node;
    for (const revision of revisions.slice(0, 60)) {
      const current = revision.revision_id === summary.current_revision_id;
      const selected = note.revision.id === revision.revision_id;
      const row = el('button', `ms-revision-row${selected ? ' active' : ''}`);
      row.type = 'button';
      row.dataset.revisionId = revision.revision_id;
      row.title = `版本标识：${revision.revision_id}`;
      const reasonText = REVISION_REASON_CN[revision.reason] || revision.reason || '更新';
      const actorText = REVISION_ACTOR_CN[revision.author?.actor] || revision.author?.actor || '本地';
      row.append(
        el('span', 'ms-revision-reason', reasonText),
        el('span', 'ms-muted ms-small', `${actorText} · ${formatTime(revision.created_at)}`),
      );
      if (current) row.append(badge('当前', 'ok'));
      row.addEventListener('click', () => selectRevision(nodeId, revision.revision_id));
      scroll.append(row);
    }
    if (note.revision.loading) scroll.append(el('div', 'ms-muted ms-small', '正在读取历史版本…'));
    if (note.revision.error) scroll.append(el('div', 'ms-error-line', localizeRuntimeError(note.revision.error, { context: 'history' }).message));
    if (note.revision.detail) {
      const rev = note.revision.detail;
      const box = el('div', 'ms-revision-detail');
      box.append(el('div', 'ms-panel-label', `版本 ${shortId(rev.revision.revision_id)} · ${rev.revision.reason || '-'}`));
      const pre = el('pre', 'ms-raw small');
      pre.textContent = withoutManagedMetadataLines(rev.content);
      box.append(pre);
      if (rev.content_truncated) box.append(el('div', 'ms-muted ms-small', '历史版本内容显示已截断。'));
      if (rev.revision.revision_id !== summary.current_revision_id) {
        const restore = el('button', 'button secondary small', '恢复此版本');
        restore.type = 'button';
        restore.disabled = Boolean(state.action) || note.dirty;
        restore.title = note.dirty ? '请先保存或放弃当前草稿，再恢复历史版本' : '以当前哈希与修订为基线，把此版本恢复为新的恢复修订';
        restore.addEventListener('click', () => restoreRevision(nodeId, rev.revision.revision_id));
        box.append(restore);
      }
      scroll.append(box);
    }
  }

  function paintAssetRelated(scroll, detail) {
    const asset = detail.asset;
    const assetState = state.assets[asset.asset_id];
    scroll.append(panelLabel('资料信息'));
    const box = el('div', 'ms-inspector-card');
    box.append(
      el('div', 'ms-item-title', asset.original_filename),
      el('div', 'ms-item-desc', `${asset.asset_kind.toUpperCase()} · ${formatBytes(asset.size_bytes)}${asset.chunk_count ? ` · ${asset.chunk_count} 段` : ''}`),
    );
    if (!asset.available) box.append(el('div', 'ms-error-line', `原件不可用 · ${availabilityLabel(asset.availability)}`));
    scroll.append(box);
    if (asset.parse_error || ['text_unavailable', 'failed', 'partial'].includes(asset.parse_status)) {
      const notice = parseStatusNotice(asset);
      const banner = el('div', `ms-banner ${notice.tone === 'error' ? 'ms-banner-error' : notice.tone === 'info' ? 'ms-banner-info' : 'ms-banner-warning'}`);
      banner.append(el('span', 'ms-banner-text', notice.message));
      appendTechnicalDetail(banner, notice.detail);
      scroll.append(banner);
    }
    scroll.append(panelLabel(`相关知识（${detail.related_nodes?.length ?? 0}）`));
    if (!detail.related_nodes?.length) scroll.append(el('div', 'ms-muted ms-small', '暂无关联笔记'));
    for (const node of detail.related_nodes ?? []) {
      scroll.append(panelButton({
        iconName: 'fileText', title: node.title || node.path, desc: node.path,
        onClick: () => openNote(node.node_id, { title: node.title || node.path }),
      }));
    }
    scroll.append(el('hr', 'ms-inspector-sep'));
    scroll.append(panelLabel('OCR / 视觉结果'));
    const analyses = detail.visual_analyses ?? [];
    if (!analyses.length) scroll.append(el('div', 'ms-muted ms-small', '暂无结果'));
    for (const analysis of analyses.slice(0, 12)) {
      scroll.append(panelButton({
        iconName: 'sparkle',
        title: `${visualKindLabel(analysis.kind)} · ${visualStatusLabel(analysis.status)}`,
        desc: `${visualPageLabel(analysis.page_identity, analysis.page_number)}${analysis.model_derived ? ' · model_derived' : ''}`,
        onClick: () => {
          if (assetState) {
            assetState.ocrOpen = true;
            if (analysis.page_number != null) assetState.page = analysis.page_number;
          }
          bumpView(tabKeyFor('asset', asset.asset_id));
          paintAll();
        },
      }));
    }
    scroll.append(el('hr', 'ms-inspector-sep'));
    scroll.append(panelLabel('生成知识提案'));
    if (assetState) {
      const proposalRow = el('div', 'ms-asset-proposal ms-inspector-proposal');
      const input = el('input', 'ms-input ms-input-small');
      input.type = 'text';
      input.placeholder = '可选：聚焦主题';
      input.setAttribute('aria-label', '资料提案聚焦主题');
      input.value = assetState.proposalFocus || '';
      input.disabled = Boolean(assetState.proposalPending);
      input.addEventListener('input', () => { assetState.proposalFocus = input.value; });
      const propose = el('button', 'button secondary small', assetState.proposalPending ? '生成中…' : '生成提案');
      propose.type = 'button';
      propose.disabled = Boolean(state.action) || Boolean(assetState.proposalPending) || !asset.chunk_count;
      propose.title = asset.chunk_count
        ? '只发送有界提取片段，结果进入待审批提案'
        : '没有提取片段的资料不能生成知识提案';
      propose.addEventListener('click', () => proposeAsset(asset.asset_id, (assetState.proposalFocus || '').trim()));
      proposalRow.append(input, propose);
      scroll.append(proposalRow);
    }
  }

  function paintAssetSources(scroll, detail) {
    const sources = detail.sources ?? [];
    scroll.append(panelLabel(`来源定位${sources.length ? `（${sources.length}）` : ''}`));
    if (!sources.length) scroll.append(el('div', 'ms-muted ms-small', '暂无来源定位'));
    for (const source of sources.slice(0, 40)) {
      const locator = source.locator ?? {};
      const loc = assetLocationLabel({ page_number: locator.page, paragraph_index: locator.paragraph, locator });
      scroll.append(panelButton({
        iconName: 'link',
        title: `${source.kind || 'source'} · ${loc || '原件'}`,
        desc: `${source.evidence_level || 'unknown'} · ${source.status || '-'} · ${shortId(source.source_id)}`,
        onClick: () => {
          if (locator.page != null) {
            state.inspectorTab = 'sources';
            const assetState = state.assets[detail.asset.asset_id];
            if (assetState) { assetState.page = locator.page; bumpView(tabKeyFor('asset', detail.asset.asset_id)); paintAll(); }
          }
        },
      }));
    }
  }

  function paintAssetHistory(scroll, detail) {
    scroll.append(panelLabel('资料历史'));
    const asset = detail.asset;
    for (const [label, value] of [
      ['导入时间', formatTime(asset.created_at)],
      ['更新时间', formatTime(asset.updated_at)],
      ['解析状态', asset.parse_status],
      ['可用性代码', asset.availability],
      ['解析器', `${asset.parser_name || '-'} ${asset.parser_version || ''}`.trim()],
      ['存储', asset.storage_kind === 'external' ? '外部引用' : '托管原件'],
      ['内容哈希', asset.content_hash],
    ]) {
      const row = el('div', 'ms-inspector-kv');
      row.append(el('span', 'ms-muted ms-small', label), el('span', 'ms-mono ms-small', String(value ?? '-')));
      scroll.append(row);
    }
    if (detail.chunks?.length) {
      const groups = new Map();
      for (const chunk of detail.chunks) {
        const label = chunk.page_number != null ? `第 ${chunk.page_number} 页` : (chunk.paragraph_index != null ? `段落 ${chunk.paragraph_index}` : '片段');
        groups.set(label, (groups.get(label) ?? 0) + 1);
      }
      for (const [label, count] of groups) scroll.append(el('div', 'ms-muted ms-small', `${label} · ${count} 个提取片段`));
    }
  }

  function paintGraphInspector(scroll) {
    const selectedEdgeId = state.graph.selectedEdgeId;
    const selectedNodeId = state.graph.selectedNodeId;
    if (selectedEdgeId) {
      const { nodes, edges } = graphCurrentData();
      const edge = edges.find(item => item.edge_id === selectedEdgeId)
        ?? (state.graph.graph?.edges ?? []).find(item => item.edge_id === selectedEdgeId);
      if (!edge) {
        scroll.append(el('div', 'ms-muted ms-small', '选中的关系已不在当前筛选中。'));
        return;
      }
      const nodeMap = new Map(nodes.map(node => [node.node_id, node]));
      const fromName = nodeMap.get(edge.from_node_id)?.title || titleFromCaches(edge.from_node_id);
      const toName = nodeMap.get(edge.to_node_id)?.title || titleFromCaches(edge.to_node_id);
      scroll.append(panelLabel('关系详情'));
      scroll.append(el('div', 'ms-item-title', edge.kind === 'relation' ? relationTypeLabel(edge.relation_type) : edge.kind === 'source' ? '来源边' : 'Wikilink 导航'));
      scroll.append(el('div', 'ms-item-desc', `${fromName} → ${toName}`));
      const meta = el('div', 'ms-meta-row');
      meta.append(badge(edge.kind, edge.kind === 'relation' ? 'accent' : 'muted'));
    if (edge.status) meta.append(badge(edge.status, toneForStatus(edge.status)));
      scroll.append(meta);
      if (edge.dangling) scroll.append(el('div', 'ms-banner ms-banner-warning', '目标节点不在当前有界图谱视图内（dangling），仍保留真实关系方向。'));
      if (edge.sources?.length) {
        scroll.append(panelLabel('来源'));
        for (const sourceId of edge.sources) scroll.append(el('div', 'ms-mono ms-small', sourceId));
      }
      return;
    }
    if (selectedNodeId) {
      const { nodes, edges } = graphCurrentData();
      const node = nodes.find(item => item.node_id === selectedNodeId)
        ?? (state.graph.graph?.nodes ?? []).find(item => item.node_id === selectedNodeId);
      if (!node) {
        scroll.append(el('div', 'ms-muted ms-small', '选中的节点已不在当前视图中。'));
        return;
      }
      scroll.append(panelLabel('选中节点'));
      scroll.append(el('div', 'ms-node-detail-title', node.title));
      const meta = el('div', 'ms-meta-row');
      const NODE_STATUS_CN = { active: '生效中', archived: '已归档', draft: '草稿', pending: '待处理', deprecated: '已停用' };
      const TRUST_CN = { user_authored: '手动编写', manual: '手动编写', ai_generated: 'AI 生成', assistant: 'AI 生成', adopted: '外部同步', external: '外部同步', verified: '已确认', inferred: 'AI 推断' };
      meta.append(badge(nodeTypeLabel(node.node_type), 'accent'));
      if (node.status) meta.append(badge(NODE_STATUS_CN[node.status] || node.status, toneForStatus(node.status)));
      if (node.trust) meta.append(badge(TRUST_CN[node.trust] || node.trust, 'muted'));
      scroll.append(meta);
      if (node.path) scroll.append(el('div', 'ms-muted ms-small ms-mono', node.path));
      const actions = el('div', 'ms-row');
      const open = el('button', 'button primary small', '打开节点');
      open.type = 'button';
      open.addEventListener('click', () => openGraphNode(node.node_id));
      actions.append(open);
      if (!node.node_id.startsWith('source:')) {
        const localBtn = el('button', 'button secondary small', '局部图谱');
        localBtn.type = 'button';
        localBtn.addEventListener('click', () => openLocalGraph(node.node_id));
        actions.append(localBtn);
      }
      scroll.append(actions);
      if (node.virtual === 'source' || node.node_type === 'source') {
        const locator = node.source?.locator ?? {};
        scroll.append(el('div', 'ms-panel-note', `${node.source?.evidence_level || node.trust || '来源'}${locator.page != null ? ` · 第 ${locator.page} 页` : ''}`));
        return;
      }
      const info = graphDetailInfo(node.node_id);
      if (info.loading && !info.detail) {
        scroll.append(el('div', 'ms-muted ms-small', '正在读取节点关系与来源…'));
      } else if (info.error && !info.detail) {
        scroll.append(el('div', 'ms-error-line', localizeRuntimeError(info.error, { context: 'query' }).message));
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => reloadGraphDetail(node.node_id));
        scroll.append(retry);
      } else if (info.detail) {
        const detail = info.detail;
        if (detail.relations?.length) {
          scroll.append(panelLabel('真实关系（方向）'));
          for (const relation of detail.relations) {
            const outgoing = relation.from_node_id === node.node_id;
            const other = outgoing ? relation.to_node_id : relation.from_node_id;
            scroll.append(panelButton({
              iconName: 'network', title: `${outgoing ? '→' : '←'} ${nodeTitleById(other)}`,
              desc: `${relationTypeLabel(relation.relation_type)} · ${relation.status === 'active' ? '生效中' : (relation.status || '生效中')}`,
              onClick: () => openNote(other, { title: nodeTitleById(other) }),
              badgeText: relationTypeLabel(relation.relation_type),
            }));
          }
        } else {
          scroll.append(el('div', 'ms-muted ms-small', '暂无语义关系'));
        }
        if (detail.wikilinks?.length) {
          scroll.append(panelLabel('双向链接'));
          for (const target of detail.wikilinks.slice(0, 16)) {
            const parsed = parseWikilinkInner(target) ?? { target, anchor: '', alias: target };
            scroll.append(panelButton({
              iconName: 'link', title: parsed.alias || target,
              onClick: () => openWikilink(node.node_id, parsed),
            }));
          }
        }
        scroll.append(panelLabel(`来源（${detail.sources?.length ?? 0}）`));
        if (!detail.sources?.length) scroll.append(el('div', 'ms-muted ms-small', '暂无来源'));
        for (const source of detail.sources ?? []) {
          const locator = source.locator ?? {};
          scroll.append(panelButton({
            iconName: 'link',
            title: `${source.kind || 'source'} · ${assetLocationLabel({ page_number: locator.page, paragraph_index: locator.paragraph, locator }) || '原件'}`,
            desc: `${source.evidence_level || 'unknown'} · ${shortId(source.source_id)}`,
            onClick: () => {
              if (typeof locator.asset_id === 'string' && locator.asset_id) {
                openAsset(locator.asset_id, { page_number: locator.page, paragraph_index: locator.paragraph, chunk_id: locator.chunk_id });
              } else toast('该来源没有可打开的原件资料。', { tone: 'info', holdMs: 2400 });
            },
          }));
        }
      }
      void edges;
      return;
    }
    scroll.append(el('div', 'ms-muted ms-small', '选择节点或关系查看详情'));
  }

  function statusKindsLabel() {
    const active = activeTab();
    if (!active) return '';
    if (active.type === 'note') return 'Markdown';
    if (active.type === 'asset') {
      const asset = state.assets[active.id]?.detail?.asset;
      if (asset?.asset_kind === 'pdf') return 'PDF';
      if (asset?.asset_kind === 'image') return '图片';
      if (asset?.asset_kind === 'docx') return 'DOCX';
      if (asset?.asset_kind === 'text') return 'TXT';
      return '资料';
    }
    if (active.type === 'graph') return '知识图谱';
    if (active.type === 'reviews') return '审核';
    if (active.type === 'maintenance') return '设置与维护';
    return '知识首页';
  }

  function paintStatusbar() {
    const bar = state.refs.statusbar;
    if (!bar) return;
    bar.replaceChildren();
    const active = activeTab();
    bar.append(el('span', 'ms-status-kind', statusKindsLabel()));
    let middle = '';
    if (active?.type === 'note') {
      middle = '';
    } else if (active?.type === 'asset') {
      const asset = state.assets[active.id]?.detail?.asset;
      if (asset) middle = asset.available ? '原件可预览' : `原件不可用 · ${availabilityLabel(asset.availability)}`;
    } else if (active?.type === 'graph') {
      middle = state.graph.scope === 'local' ? '局部' : '全局';
    } else if (active?.type === 'reviews') {
      middle = state.reviews.mode === 'issues' ? '待处理事项' : 'AI 提案';
    } else if (active?.type === 'maintenance') {
      middle = state.status ? (statusBrowsing() ? '只读浏览（未启用）' : statusActive() ? '已启用' : '未启用') : '';
    }
    if (middle) bar.append(el('span', 'ms-status-sep', '·'), el('span', 'ms-status-middle', middle));
    const connection = el('span', 'ms-chrome-right');
    connection.append(el('span', state.connected ? 'ms-conn-dot ms-conn-ok' : 'ms-conn-dot ms-conn-error'),
      state.connected ? 'Runtime 已连接' : 'Runtime 未连接');
    bar.append(connection);
  }

  function paintAll() {
    if (!state.open || !state.host || !state.shell) return;
    applyShellClasses();
    paintRail();
    paintExplorerHead();
    paintExplorerTree();
    paintTabs();
    paintToolbar();
    paintBanner();
    paintContent();
    paintInspector();
    paintStatusbar();
  }

  function schedulePaint() {
    if (!state.open || state.paintTimer) return;
    state.paintTimer = setTimeout(() => {
      state.paintTimer = null;
      paintAll();
    }, 0);
  }

  function bumpActiveView() {
    const active = activeTab();
    if (!active) return;
    if (active.type === 'note' || active.type === 'asset' || active.type === 'graph' || active.type === 'reviews' || active.type === 'home' || active.type === 'maintenance') {
      bumpView(active.key);
    }
  }

  // --------------------------------------------------------------- lifecycle
  function poll() {
    if (!state.open || document.hidden || state.action) return;
    if (state.statusQuery) return;
    const activeElement = document.activeElement;
    const typing = activeElement && state.host?.contains(activeElement)
      && ['INPUT', 'TEXTAREA', 'SELECT'].includes(activeElement.tagName);
    if (typing) return;
    refreshStatus();
    const active = activeTab();
    if (active?.type === 'reviews' && !state.action) {
      if (state.reviews.mode === 'proposals') refreshProposals();
      else refreshIssues();
    }
  }

  function open() {
    if (state.open) return;
    state.open = true;
    state.connected = ctx.connected ? ctx.connected() : true;
    state.theme = currentTheme();
    if (!ctx.knowledge?.focused?.() && !ctx.knowledge?.isOpen?.()) ctx.knowledge?.open?.();
    refreshStatus();
    if (!state.pollTimer) state.pollTimer = setInterval(poll, POLL_MS);
  }

  function close() {
    clearAllNoteSaveTimers();
    state.open = false;
    if (state.resizeHandler) { window.removeEventListener('resize', state.resizeHandler); state.resizeHandler = null; }
    if (state.pollTimer) { clearInterval(state.pollTimer); state.pollTimer = null; }
    if (state.paintTimer) { clearTimeout(state.paintTimer); state.paintTimer = null; }
    if (state.persistTimer) { clearTimeout(state.persistTimer); state.persistTimer = null; }
    if (state.explorer.searchTimer) { clearTimeout(state.explorer.searchTimer); state.explorer.searchTimer = null; }
    cleanupMounted();
    closeWorkspaceDialogs();
    state.host = null;
    state.shell = null;
    state.refs = {};
  }

  function render(container) {
    if (!state.open) open();
    state.host = container;
    buildShell(container);
    if (!state.resizeHandler) {
      // Crossing the narrow breakpoint must re-evaluate the shell classes so a
      // wide-layout inspector never turns into a stale overlay covering text.
      state.resizeHandler = () => {
        if (!state.open || !state.shell) return;
        if (innerWidth > 1100) state.narrowInspectorShown = false;
        applyShellClasses();
        paintToolbar();
        paintStatusbar();
      };
      window.addEventListener('resize', state.resizeHandler);
    }
  }

  function onConnection(frame) {
    state.connected = ctx.connected ? ctx.connected() : frame?.state === 'connected';
    state.connection = frame?.state ?? state.connection;
    if (state.connected && state.open) {
      refreshStatus();
      const active = activeTab();
      if (active?.type === 'note') { const note = state.notes[active.id]; if (note && !note.dirty) reloadNote(active.id); }
      if (active?.type === 'asset') { const assetState = state.assets[active.id]; if (assetState) reloadAsset(active.id); }
      if (active?.type === 'graph' && state.graph.graph) refreshGraph();
      if (active?.type === 'reviews') {
        if (state.reviews.mode === 'proposals') refreshProposals();
        else refreshIssues();
      }
    }
    paintAll();
  }

  function onThemeChange() {
    state.theme = currentTheme();
    state.editorAdapter?.setTheme?.(state.theme);
    if (state.open) paintRail();
  }

  function handleKeydown(event) {
    if (!state.open) return false;
    if (document.querySelector('dialog[open]')) return false;
    const mod = event.metaKey || event.ctrlKey;
    const key = String(event.key ?? '').toLowerCase();
    if (statusActive() && mod && !event.altKey && !event.shiftKey && key === 'k') {
      event.preventDefault();
      focusExplorer();
      return true;
    }
    if (mod && !event.altKey && !event.shiftKey && key === 's') {
      const active = activeTab();
      if (active?.type === 'note' && ['edit', 'source'].includes(state.notes[active.id]?.mode)) {
        event.preventDefault();
        saveNote(active.id);
        return true;
      }
      return false;
    }
    if (mod && !event.altKey && !event.shiftKey && key === 'f') {
      const active = activeTab();
      if (active?.type === 'note' && state.notes[active.id]?.mode === 'read') {
        const controller = state.mounted?.controller;
        if (controller?.openFind) {
          event.preventDefault();
          controller.openFind();
          return true;
        }
      }
      return false;
    }
    if (mod && !event.altKey && !event.shiftKey && key === 'e') {
      const active = activeTab();
      if (active?.type === 'note' && state.notes[active.id]?.detail) {
        event.preventDefault();
        const note = state.notes[active.id];
        setNoteMode(active.id, note.mode === 'edit' ? 'read' : 'edit');
        return true;
      }
      return false;
    }
    if (mod && !event.altKey && !event.shiftKey && key === 'w') {
      event.preventDefault();
      const active = activeTab();
      if (active) closeTab(active.key);
      return true;
    }
    if (event.altKey && !mod && event.key === 'ArrowLeft') {
      event.preventDefault();
      back();
      return true;
    }
    if (event.altKey && !mod && event.key === 'ArrowRight') {
      event.preventDefault();
      forward();
      return true;
    }
    if (event.key === 'Escape') {
      if (event.target?.closest?.('.ms-explorer-search, .ms-graph-search, .ms-input')) return false;
      if (inspectorVisible()) {
        event.preventDefault();
        toggleInspector();
        return true;
      }
    }
    return false;
  }

  const api = {
    state,
    spaceActions,
    spaceField: () => (state.spaceId ? { space_id: state.spaceId } : {}),
    statusActive,
    statusBrowsing,
    statusReadable,
    openDisabledSpace,
    openEnableMemory,
    openRecoveryDialog,
    openSpaceDialog,
    currentTheme,
    ensureNote: ensureNoteState,
    ensureAsset: ensureAssetState,
    reloadNote,
    reloadAsset,
    retryAsset,
    importAsset,
    extractAsset,
    forgetAsset,
    proposeAsset,
    requestAssetVisual,
    confirmVisualRequest,
    retryVisualAnalysis,
    cancelVisual,
    createNoteFromVisual,
    showExplorerTab: tab => {
      state.explorer.viewTab = tab === 'assets' ? 'assets' : 'dirs';
      if (state.explorer.viewTab === 'assets' && !state.explorer.assetsLoaded && !state.explorer.assetsLoading) refreshAssets();
      if (state.explorerCollapsed) toggleExplorer();
      paintExplorerTree();
    },
    listKnownNotes: () => [...collectKnownNodes().values()],
    openMainWindow: () => ctx.closePage?.(),
    createNewNote,
    openNewNoteDialog,
    openNote,
    openAsset,
    openGraph,
    openLocalGraph,
    openGraphNode,
    openReviews,
    openProposal,
    openIssue,
    openMaintenance,
    openHome,
    openSettings,
    openExternal,
    setNoteMode,
    noteDraftChanged,
    noteSaveStatus,
    openFieldSource,
    saveNote,
    confirmUnknownSave,
    noteSelectionChanged,
    setActiveEditor,
    formatActive,
    reloadServerNote,
    adoptConflictBase,
    selectRevision,
    restoreRevision,
    openWikilink,
    resolveWikilinkTarget,
    resolveRelativeTarget,
    loadNoteImage,
    copyToClipboard,
    queueAnchorScroll,
    setGraphScope,
    setGraphFilter,
    selectGraphNode,
    selectGraphEdge,
    clearGraphSelection,
    ensureGraphDetail,
    reloadGraph,
    reloadGraphDetail,
    searchGraphNodes,
    graphDetailInfo,
    setReviewMode,
    setProposalFilter,
    setIssueFilter,
    selectProposal,
    selectIssue,
    decideProposal,
    commitProposal,
    reassessProposal,
    decideIssue,
    reassessIssue,
    setMaintenanceTab,
    reloadStatus,
    refreshStatus,
    refreshExplorerNodes,
    refreshAssets,
    refreshSuggestions,
    refreshProposals,
    refreshIssues,
    reloadNode: reloadNote,
    toast,
    confirm: confirmDialog,
    setBanner,
    clearBanner,
    bumpView,
    bumpActiveView,
    paintAll,
    paintInspector,
    paintExplorerTree,
    paintRail,
    paintTabs,
    paintToolbar,
    paintStatusbar,
    persist,
    focusExplorer,
    closePage: () => ctx.closePage?.(),
    knowledge: ctx.knowledge,
    editorAdapter: () => state.editorAdapter,
  };

  return {
    render, open, close, consumeEvent, onConnection, openStorageSettings, onThemeChange, handleKeydown,
    focused: () => state.open,
    unsavedDraftCount: () => Object.values(state.notes).filter(note => note.dirty).length,
    flushPersisted: () => persist(),
  };
}
