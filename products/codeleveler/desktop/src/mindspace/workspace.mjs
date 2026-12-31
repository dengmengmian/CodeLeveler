// MindSpace UI V1 workspace shell: independent knowledge workspace with a
// left rail, real file/asset explorer, multi-tab content host, right context
// inspector and secondary maintenance entry. All reads and writes go through
// the typed MindSpace runtime protocol; the shell never touches SQLite or the
// Vault directly.
import { brandLogo } from '../icons.mjs';
import { el, iconButton, iconNode, toast, confirmDialog, openDialog, closeDialog, wireTabs } from '../ui.mjs';
import { createSearch, loadSearchPage } from './search.mjs';
import { buildQuestion } from './question.mjs';
import { renderNoteView } from './note-view.mjs';
import { renderAssetView } from './reader-view.mjs';
import { emptyGraphState, graphQueries, localFocus } from './graph-state.mjs';
import { appendLinksPage, assetCandidate, explicitPath, linksOffset, normalizeRelativePath, noteCandidates } from './links.mjs';
import { renderGraphView } from './graph-view.mjs';
import { getTitle, parseFrontmatter, sameManagedMetadata, withoutManagedMetadataLines } from './frontmatter.mjs';
import { renderReviewView } from './review-view.mjs';
import { renderHomeView } from './home-view.mjs';
import { renderMemoryView } from './memory-view.mjs';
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
  nodeTypeLabel, visualKindLabel, visualPageLabel, visualStatusLabel, assetLocationLabel,
  parseWikilinkInner, mindSpaceInactiveView, EXPLORER_PAGE_LIMIT,
  parseMemoryPath, filterMemoryItems, MEMORY_DIR,
} from './store.mjs';

const POLL_MS = 5000;
// Bounded fallback when a change event was missed (watcher down, dropped
// frame): the memory page still re-reads from the authority at this cadence.
const MEMORY_FALLBACK_POLL_MS = 60000;
// Dream controls are Space-state writes (no Vault file event in another client
// process); a small bounded status query keeps the bar in sync across clients.
const MEMORY_DREAM_FALLBACK_POLL_MS = 5000;
// Coalesce bursts of vault writes (multi-file saves, Dream batches).
const MEMORY_EVENT_DEBOUNCE_MS = 80;
const QUERY_TIMEOUT_MS = 15000;
const MEMORY_PAGE_LIMIT = 200;
const MEMORY_AUTO_PAGES = 10;
const MEMORY_ACTION_TIMEOUT_MS = 60000;
const MEMORY_DREAM_TIMEOUT_MS = 900000;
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
    viewTab: 'dirs', search: null,
    searchTimer: null,
    searchInput: null,
    spaceSig: '',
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
    mode: 'read', savedContent: '', draft: '', baseHash: null, baseRevision: null,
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

function emptyMemoryState() {
  return {
    items: [], total: 0, loading: false, error: null, loaded: false, truncated: false, query: null,
    filters: { scope: 'all', status: 'all', category: 'all', query: '' },
    searchQuery: null, searchText: '', searchLoading: false, searchError: null, searchHits: null, searchTruncated: false,
    dream: null, dreamError: null,
    loadedAt: 0, lastEventAt: 0, eventTimer: null, stale: false, refreshAfter: false, dreamCheckedAt: 0,
  };
}

export function createMindspaceWorkspace(ctx) {
  const state = {
    open: false, host: null, shell: null, refs: {},
    openStorageWhenReady: false,
    status: null, statusQuery: null, statusLoading: false, statusError: null, statusSig: '',
    browsingExisting: false,
    spaceId: null,
    tabs: [createTab('home')], activeKey: 'home', history: ['home'], historyIndex: 0, viewTokens: {},
    focusedReading: false,
    explorerOpen: true, inspectorOpen: true, narrowInspectorShown: false, inspectorTab: 'related',
    inspectorRelatedSelection: null, inspectorSourceFocus: null,
    expanded: new Set(),
    explorer: emptyExplorer(),
    notes: {}, assets: {},
    graph: emptyGraphState(),
    reviews: emptyReviewState(),
    memory: emptyMemoryState(),
    proposalsAll: { items: [], total: 0, loading: false, error: null, query: null, loaded: false },
    maintenanceTab: 'storage',
    action: null, queries: new Map(),
    banner: null, connection: 'connected', connected: true,
    lastNoteId: null, lastWorkspaceKey: null,
    mounted: null, editorAdapter: null,
    paintTimer: null, pollTimer: null, lastTypedAt: 0,
    theme: 'light',
    lastDeleted: null, treeSelectedPath: null,
    imageCache: new Map(), imageRequests: new Map(),
    dialogs: new Set(),
  };

  const locale = () => (ctx.locale?.() === 'en' ? 'en' : 'zh');
  const tr = (zh, en) => (locale() === 'en' ? en : zh);
  function currentTheme() { return ctx.currentTheme?.() ?? state.theme; }
  function spaceIdValue() { return state.spaceId || null; }
  function withSpace(command) {
    if (command.type === 'configure_mind_space' || command.type === 'query_mind_space') return command;
    // Memory commands are space-bound by the runtime's bound Space, not by a
    // `space_id` field; adding one would fail the typed envelope validation.
    if (String(command.type).endsWith('_memory')) return { ...command };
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
      graphFocusId: state.graph.focusId,
      graphRelationType: state.graph.filters.relationType,
      drafts: Object.entries(state.notes)
        .filter(([, note]) => hasPendingDraft(note))
        .map(([nodeId, note]) => ({
          nodeId,
          draft: note.draft,
          savedContent: note.savedContent,
          saveUnknown: note.saveUnknown || note.saving,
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
    if (!state.spaceId) return !Object.values(state.notes).some(hasPendingDraft);
    const snapshot = snapshotPersisted();
    const saved = savePersisted(ctx.storage, 'space:' + state.spaceId, snapshot);
    const unsafe = !saved && snapshot.drafts.length > 0;
    if (unsafe || state.draftWarning) {
      const titles = snapshot.drafts.slice(0, 3).map(({ nodeId }) =>
        findTab(tabKeyFor('note', nodeId))?.title || '未命名笔记');
      state.draftWarning = unsafe
        ? '无法完整保留本地草稿（' + titles.join('、') + (snapshot.drafts.length > titles.length ? '等' : '') +
          '）。请先保存或复制未保存的内容，再关闭窗口。'
        : null;
      paintBanner();
    }
    return !unsafe;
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
      try { closeDialog(dialog, 'workspace-close'); } catch { /* dialog already closed */ }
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
        saveUnknown: entry.saveUnknown,
        saveError: entry.saveUnknown ? '上次保存结果未知，请先确认保存状态。' : null,
        recovering: !conflict,
        dirty: true, focusEditor: true,
      };
    }
    state.assets = {};
    state.explorer = { ...emptyExplorer(), searchInput };
    state.graph = emptyGraphState();
    state.graph.scope = saved.graphScope;
    state.graph.focusId = saved.graphFocusId;
    state.graph.filters.relationType = saved.graphRelationType || 'all';
    state.reviews = emptyReviewState();
    state.memory = emptyMemoryState();
    state.proposalsAll = { items: [], total: 0, loading: false, error: null, query: null, loaded: false };
    state.status = null;
    state.statusSig = '';
    state.statusError = null;
    state.statusLoading = false;
    state.statusQuery = null;
    state.banner = null;
    state.lastNoteId = null;
    state.lastWorkspaceKey = null;
    state.focusedReading = false;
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
      graphDataChanged();
      if (succeeded && ['rename_node', 'move_node', 'rename_directory', 'move_directory', 'restore_trash', 'proposal_commit'].includes(result.action)) {
        const current = activeTab();
        if (current?.type === 'note') reloadNote(current.id);
      }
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
    if (!type.startsWith('mind_space_') && !type.startsWith('memory_')) return false;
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
      case 'mind_space_changed':
        onMindSpaceChanged(data);
        break;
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
    // The status callback already paints changes and leaves idle polls alone.
    if (type !== 'mind_space_loaded' && type !== 'memory_action_finished' && type !== 'memory_file_loaded' && type !== 'memory_loaded') schedulePaint();
    return true;
  }

  function scheduleMemoryRefresh() {
    const mem = state.memory;
    mem.stale = true;
    if (activeTab()?.type !== 'memory') return;
    if (mem.query) { mem.refreshAfter = true; return; }
    if (mem.eventTimer) return;
    mem.eventTimer = setTimeout(() => {
      mem.eventTimer = null;
      if (!state.open || document.hidden || activeTab()?.type !== 'memory') return;
      if (state.memory.query) { state.memory.refreshAfter = true; return; }
      state.memory.stale = false;
      refreshMemoryList();
      refreshMemoryDreamStatus();
      const active = activeTab();
      if (active?.type === 'note') {
        const note = state.notes[active.id];
        if (note?.detail && !hasPendingDraft(note)) reloadNote(active.id);
      }
    }, MEMORY_EVENT_DEBOUNCE_MS);
  }

  function onMindSpaceChanged() {
    // Structured change boundary from the Runtime (watcher reconcile, CLI or
    // another window commit, capture, Dream): refresh the memory projection
    // from the authority instead of polling it every 5 seconds.
    state.memory.lastEventAt = Date.now();
    scheduleMemoryRefresh();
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

  function refreshStatus(requestedSpace = state.spaceId, { background = false } = {}) {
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
      const recovered = state.statusError && !status.error;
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
      if (readableNow && (changedSpace || firstLoad || (!wasActive && enabledNow))) {
        refreshExplorerData();
        refreshSuggestions();
      }
      if (state.activeKey === 'memory' && (changedSpace || (readableNow && !wasActive && enabledNow) || (readableNow && firstLoad))) {
        refreshMemoryList();
      }
      if (previousSig !== signature || firstLoad || recovered || changedSpace) {
        if (state.activeKey === 'home') bumpView('home');
        if (state.activeKey === 'maintenance') bumpView('maintenance');
        if (readableNow && !state.proposalsAll.loaded && !state.proposalsAll.loading) refreshSuggestions();
        paintAll();
      } else if (!background) {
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
    // Periodic checks must not destroy focus, selection or a menu while waiting.
    if (!background || state.statusLoading) paintAll();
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

  function requestSearchPage(search, kind) {
    if (state.explorer.search !== search) return;
    loadSearchPage(search, kind, sendQuery, () => {
      if (state.explorer.search === search) paintExplorerTree();
    });
  }

  function performSearch(rawQuery, debounce = false) {
    const explorer = state.explorer;
    if (explorer.searchTimer) clearTimeout(explorer.searchTimer);
    const search = createSearch(rawQuery);
    explorer.search = search.query ? search : null;
    if (state.refs.explorerScroll) state.refs.explorerScroll.scrollTop = 0;
    if (!search.query) { paintExplorerTree(); return; }
    const run = () => {
      explorer.searchTimer = null;
      requestSearchPage(search, 'notes');
      requestSearchPage(search, 'assets');
    };
    if (debounce) {
      explorer.searchTimer = setTimeout(run, 260);
      paintExplorerTree();
    } else run();
  }

  function clearSearch() {
    if (state.explorer.searchInput) state.explorer.searchInput.value = '';
    performSearch('');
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

  function cancelNoteRead(note) {
    if (!note?.query) return;
    clearTimeout(state.queries.get(note.query)?.timer);
    state.queries.delete(note.query);
    note.query = null;
    note.loading = false;
  }

  function loadNode(nodeId, { committed = null } = {}) {
    if (!nodeId) return;
    const note = ensureNoteState(nodeId);
    if (note.query || note.recovering === 'save') return;
    note.loading = !note.detail;
    note.error = null;
    const failed = error => {
      note.query = null;
      note.loading = false;
      note.error = error || '未收到笔记内容（结果未知）';
      // Replace an initial loading view without remounting a live editor.
      if (!note.detail) bumpView(tabKeyFor('note', nodeId));
      paintAll();
    };
    note.query = sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: NOTE_CONTENT_BYTES,
    }), data => {
      if (data.error || !data.node) return failed(data.error || '笔记不可用');
      note.query = null;
      note.loading = false;
      if (committed !== null) {
        // Refresh metadata for exactly the acknowledged content. A later
        // keystroke, replacement tab or external revision wins this race.
        const current = data.node;
        if (state.notes[nodeId] !== note || hasPendingDraft(note) || current.content_out_of_sync
          || note.draft !== committed || current.content !== committed
          || current.node.content_hash !== note.baseHash
          || current.node.current_revision_id !== note.baseRevision) return;
        note.detail = current;
        if (state.activeKey === tabKeyFor('note', nodeId)) paintInspector();
        return;
      }
      applyNodeDetail(nodeId, data.node);
    }, failed);
  }

  function reloadNote(nodeId) {
    const note = ensureNoteState(nodeId);
    if (note.query) return;
    note.loading = !note.detail;
    loadNode(nodeId);
  }

  // Reading is a presentation choice. It never grants a disk response
  // permission to replace a newer draft or an unresolved save.
  function hasPendingDraft(note) {
    return Boolean(note && (note.dirty || note.conflict || note.saving || note.saveUnknown));
  }

  function applyNodeDetail(nodeId, node) {
    const note = ensureNoteState(nodeId);
    const previous = note.detail;
    note.detail = node;
    note.loading = false;
    note.error = null;
    const key = tabKeyFor('note', nodeId);
    if (!hasPendingDraft(note)) updateTabTitle(key, node.node.title || node.node.path || '笔记');
    if (statusBrowsing() || node.content_truncated || (node.content_out_of_sync && note.mode !== 'source')) note.mode = 'read';
    const changed = !previous
      || previous.content_out_of_sync !== node.content_out_of_sync
      || previous.content !== node.content
      || previous.node.content_hash !== node.node.content_hash
      || previous.node.current_revision_id !== node.node.current_revision_id;
    if (!hasPendingDraft(note)) {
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
      note.externalChanged = Boolean(node.content_out_of_sync || (note.baseHash && note.baseHash !== node.node.content_hash));
      if (note.conflict && note.conflict.serverContent == null && node.content != null && !node.content_truncated && !node.content_out_of_sync) {
        note.conflict = {
          ...note.conflict,
          serverContent: node.content,
          actualHash: node.node.content_hash,
          actualRevisionId: node.node.current_revision_id,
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
    if (statusBrowsing()) return { state: 'read_only', key: 'readonly', label: '只读', tone: 'muted', persistent: true };
    if (!note) return { state: 'saved', key: 'saved', label: '', tone: 'muted', persistent: false };
    return noteSaveUiState(note);
  }

  function noteDraftChanged(nodeId, text) {
    const note = ensureNoteState(nodeId);
    if (statusBrowsing()) return false;
    const wasDirty = note.dirty;
    state.lastTypedAt = Date.now();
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
    scheduleNoteSave(nodeId);
    if (note.dirty !== wasDirty) updateDirtyChrome();
    if (hasPendingDraft(note)) scheduleDraftPersist();
    else persist();
    return note.dirty;
  }

  function scheduleNoteSave(nodeId, delay = AUTOSAVE_DELAY_MS) {
    const note = state.notes[nodeId];
    if (!note) return;
    clearNoteSaveTimer(note);
    if (!statusActive() || !note.dirty || note.conflict || note.saving || note.saveUnknown || note.recovering) return;
    if (note.detail?.content_truncated || note.detail?.content_out_of_sync) return;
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
      if (next === 'edit' && note.detail.content_out_of_sync) {
        toast('文件在别处有改动，请先重新读取并确认同步状态。', { tone: 'warning' });
        return;
      }
      if (note.detail.content_truncated) {
        toast('笔记内容超过当前显示上限，为避免覆盖完整文件，当前仅支持只读查看。', { tone: 'warning', holdMs: 3600 });
        return;
      }
      if (note.mode !== next) {
        if (!hasPendingDraft(note)) {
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
    if (!detail || !statusActive()) return false;
    if (detail.content_out_of_sync) {
      if (!automatic) toast('请先重新读取笔记，当前草稿已保留。', { tone: 'warning' });
      return false;
    }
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
    persist();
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
      cancelNoteRead(note);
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
            // The acknowledgement has no link data. Never attach a previous
            // revision's relationships to the newly confirmed content.
            links: null, wikilinks: [], relations: [],
            content: sent,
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
        note.afterSaveClose = null;
        if (note.dirty) scheduleNoteSave(nodeId);
        else loadNode(nodeId, { committed: sent });
        if (!automatic && !note.dirty) {
          toast(result.status === 'unchanged' ? '内容未变化' : '已保存', { tone: 'success', holdMs: 2600 });
        }
      } else if (result.status === 'conflicted' || result.conflict_kind) {
        note.afterSaveClose = null;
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
        note.afterSaveClose = null;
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
      note.afterSaveClose = null;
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
    cancelNoteRead(note);
    note.recovering = 'save';
    updateDirtyChrome();
    if (state.activeKey === tabKeyFor('note', nodeId)) paintAll();
    sendQuery(withSpace({
      type: 'read_mind_space_node', node_id: nodeId, max_content_bytes: NOTE_CONTENT_BYTES,
    }), data => {
      note.recovering = false;
      if (state.notes[nodeId] !== note) return;
      if (data.error || !data.node || data.node.content_truncated || data.node.content_out_of_sync) {
        recordDiagnostic('note-save-confirm', data.error || 'missing, incomplete or unsynchronized revision');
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
      if (state.notes[nodeId] !== note) return;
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
    cancelNoteRead(note);
    clearNoteSaveTimer(note);
    if (note.detail && conflict.actualHash) {
      note.detail = {
        ...note.detail,
        links: null, wikilinks: [], relations: [],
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
    note.mode = statusBrowsing() ? 'read' : 'edit';
    note.frontmatterView = 'body';
    note.focusEditor = note.mode === 'edit';
    note.discardAdapterOnUnmount = true;
    persist();
    bumpView(tabKeyFor('note', nodeId));
    reloadNote(nodeId);
    paintAll();
  }

  function adoptConflictBase(nodeId) {
    const note = ensureNoteState(nodeId);
    const conflict = note.conflict;
    if (!statusActive() || note.detail?.content_out_of_sync || !conflict?.actualHash || !conflict.actualRevisionId || conflict.serverContent == null) return;
    cancelNoteRead(note);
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
    if (!statusActive() || !note.detail || note.detail.content_truncated || note.detail.content_out_of_sync) return;
    const fm = parseFrontmatter(note.draft ?? note.detail.content ?? '');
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
    if (!node || !statusActive() || note.detail.content_out_of_sync) return;
    if (hasPendingDraft(note)) {
      toast('当前有未保存草稿；请先保存或放弃草稿，再恢复历史版本。', { tone: 'warning', holdMs: 3200 });
      return;
    }
    confirmDialog({
      title: '恢复历史版本',
      body: `将把 ${revisionId} 的内容作为新的“恢复”修订写入笔记 ${node.path}。当前内容会保留在历史中。`,
      confirm: '恢复', cancel: '取消',
    }).then(ok => {
      if (!ok) return;
      if (state.notes[nodeId] !== note || !statusActive() || note.detail?.content_out_of_sync
        || hasPendingDraft(note) || note.detail?.node?.content_hash !== node.content_hash
        || note.detail.node.current_revision_id !== node.current_revision_id) {
        toast('笔记已发生变化，未恢复历史版本。请重新核对。', { tone: 'warning' });
        return;
      }
      sendAction(withSpace({
        type: 'restore_mind_space_revision',
        node_id: node.node_id, revision_id: revisionId,
        expected_content_hash: node.content_hash, expected_revision_id: node.current_revision_id,
      }), '恢复历史版本', result => {
        if (result.status === 'applied' || result.status === 'unchanged') {
          cancelNoteRead(note);
          if (!hasPendingDraft(note)) note.mode = 'read';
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

  function knownAssets() {
    const assets = new Map();
    for (const item of state.explorer.assets ?? []) assets.set(item.asset_id, item);
    for (const body of Object.values(state.assets)) {
      const item = body.detail?.asset;
      if (item) assets.set(item.asset_id, item);
    }
    return [...assets.values()];
  }

  function resolveWikilinkTarget(target, nodeId) {
    const detail = state.activeKey === 'graph' ? state.graph.details.get(nodeId) : state.notes[nodeId]?.detail;
    const indexed = detail?.links?.outgoing.find(row => row.target === target);
    if (indexed?.node) return { type: 'note', note: indexed.node };
    if (!indexed && target.includes('/')) {
      const note = explicitPath(target, collectKnownNodes().values());
      if (note) return { type: 'note', note };
    }
    const asset = assetCandidate(target, knownAssets());
    if (asset) return { type: 'asset', asset };
    return null;
  }

  function resolveRelativeTarget(notePath, href) {
    const raw = String(href ?? '');
    const [path, anchor] = raw.split('#', 2);
    let decoded;
    try { decoded = decodeURIComponent(path); } catch { return null; }
    const targetPath = normalizeRelativePath(notePath, decoded);
    if (!targetPath) return null;
    const nodes = collectKnownNodes();
    const note = [...nodes.values()].find(item => item.path === targetPath);
    if (note) return { type: 'note', note, path: note.path, anchor };
    const assets = knownAssets();
    const exact = assets.filter(item => [item.metadata?.relative_path, item.metadata?.vault_path].includes(targetPath));
    const asset = exact.length === 1 ? exact[0] : !exact.length && assetCandidate(targetPath.split('/').pop(), assets);
    return asset ? { type: 'asset', asset, path: targetPath, anchor } : null;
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
    const active = activeTab();
    if (!anchor || active?.type !== 'note') return;
    const note = ensureNoteState(active.id);
    note.pendingAnchor = anchor;
    state.mounted?.controller?.revealAnchor?.();
  }

  function chooseLinkedNote(candidates, visit) {
    const dialog = el('dialog', 'modal ms-note-dialog');
    const card = el('div', 'ms-modal-card');
    const heading = '选择要打开的笔记';
    dialog.setAttribute('aria-label', heading);
    card.append(el('h2', undefined, heading), el('p', 'ms-muted ms-small', '链接无法唯一确定目标，请按路径选择。'));
    const select = el('select', 'ms-select');
    select.setAttribute('aria-label', '笔记路径');
    for (const item of candidates) select.append(el('option', undefined, item.path));
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', '取消');
    cancel.type = 'button';
    cancel.addEventListener('click', () => closeDialog(dialog));
    const open = el('button', 'button primary small', '打开笔记');
    open.addEventListener('click', () => {
      const selected = candidates[select.selectedIndex];
      closeDialog(dialog);
      if (selected) visit(selected);
    });
    actions.append(cancel, open);
    card.append(select, actions);
    dialog.append(card);
    state.dialogs.add(dialog);
    openDialog(dialog, {
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
  }

  let navigationSequence = 0;
  async function openWikilink(nodeId, link) {
    const target = link?.target;
    if (!target) return;
    const seq = ++navigationSequence;
    const origin = state.activeKey;
    const space = state.spaceId;
    const mode = link.anchor ? 'read' : null;
    const visit = node => {
      if (state.activeKey !== tabKeyFor('note', node.node_id)) {
        openNote(node.node_id, { title: node.title || node.path, mode });
      }
      queueAnchorScroll(link.anchor);
    };
    const resolved = resolveWikilinkTarget(target, nodeId);
    if (resolved?.type === 'asset') { openAsset(resolved.asset.asset_id); return; }
    if (resolved?.type === 'note') { visit(resolved.note); return; }
    const known = collectKnownNodes();
    const result = await searchGraphNodes(target, 100);
    if (!state.open || seq !== navigationSequence || state.activeKey !== origin || state.spaceId !== space) return;
    for (const item of result.items) known.set(item.node_id, item);
    const candidates = noteCandidates(target, known.values());
    if (candidates.length) {
      chooseLinkedNote(candidates, visit);
    } else if (result.error) {
      recordDiagnostic('wikilink-search', result.error);
      toast('链接目标暂时无法查询，请稍后重试。', { tone: 'error', holdMs: 3600 });
    } else {
      toast('未找到明确匹配的笔记，请检查链接标题或路径。', { tone: 'info', holdMs: 4200 });
    }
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
  const {
    ensureGraphLoaded, refreshGraph, graphDataChanged, reloadGraph, ensureGraphDetail, reloadGraphDetail, graphDetailInfo,
  } = graphQueries({ state, sendQuery, statusReadable, bumpView, paintAll, noteBytes: NOTE_CONTENT_BYTES });

  function graphCurrentData() {
    return state.mounted?.controller?.currentGraphData?.() ?? { nodes: [], edges: [] };
  }

  function loadMoreLinks(detail, done) {
    const nodeId = detail.node.node_id;
    const links = detail.links;
    const offset = linksOffset(links);
    if (offset == null || pendingLinks.has(detail)) return;
    pendingLinks.add(detail);
    const finish = data => {
      pendingLinks.delete(detail);
      if (detail.links !== links) return;
      const isGraph = state.graph.details.get(nodeId) === detail;
      if (!isGraph && state.notes[nodeId]?.detail !== detail) return;
      const merged = !data?.error && appendLinksPage(detail, data?.node);
      if (!merged) {
        done?.(false);
        toast(data?.node ? '关联已变化，请刷新后重试。' : '暂时无法读取更多关联，请重试。', { tone: 'error' });
        return;
      }
      detail.links = merged;
      done?.(true);
      if (isGraph && state.graph.scope === 'local' && state.graph.focusId === nodeId) bumpView('graph');
      paintAll();
    };
    sendQuery({ type: 'read_mind_space_node', node_id: nodeId, links_offset: offset, max_content_bytes: 1 },
      finish, () => finish(null));
  }
  const pendingLinks = new WeakSet();

  function appendLinkStatus(scroll, detail) {
    const links = detail.links;
    if (!links) {
      scroll.append(el('div', 'ms-muted ms-small', '链接索引暂不可用，关联可能不完整。'));
      return;
    }
    const counts = (rows, total) => rows.length < total ? formatCount(rows.length) + ' / ' + formatCount(total) : formatCount(total);
    const text = '引用 ' + counts(links.outgoing, links.outgoing_total) + ' · 反向引用 ' + counts(links.incoming, links.incoming_total);
    scroll.append(el('div', 'ms-muted ms-small', text));
    if (linksOffset(links) == null) return;
    const more = el('button', 'button secondary small', '加载更多关联');
    more.type = 'button';
    more.disabled = pendingLinks.has(detail);
    more.addEventListener('click', () => {
      more.disabled = true;
      loadMoreLinks(detail, () => { more.disabled = false; });
    });
    scroll.append(more);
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
      const id = localFocus(state);
      state.graph.focusId = id;
      state.graph.selectedNodeId = id;
      if (id) ensureGraphDetail(id);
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
    if (!nodeId || nodeId.startsWith('source:')) return;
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
      state.graph.focusId = localFocus(state);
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
        graphDataChanged();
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

  // ---------------------------------------------------------------- memory
  // Unified memory management lives inside the MindSpace window: the list is
  // the Runtime's own node projection of `06-Memory` (never SQLite or the
  // Vault directly), scope/category come from the authoritative path layout,
  // and remember/forget/dream go through the typed memory commands.
  function memoryTabActive() {
    return activeTab()?.type === 'memory';
  }

  function repaintMemoryView() {
    if (memoryTabActive()) state.mounted?.controller?.repaint?.();
  }

  function memoryTab() {
    return findTab('memory') ?? (() => {
      const created = createTab('memory', null, tr('记忆', 'Memory'));
      state.tabs.push(created);
      return created;
    })();
  }

  function openMemory() {
    const tab = memoryTab();
    if (state.activeKey === tab.key) {
      bumpView('memory');
      paintAll();
      if (!state.memory.loaded && !state.memory.query) refreshMemoryList();
      refreshMemoryDreamStatus();
      return;
    }
    navigateTo(tab.key);
  }

  function fetchMemoryPage(offset, done) {
    sendQuery({
      type: 'list_mind_space_nodes', directory: MEMORY_DIR, limit: MEMORY_PAGE_LIMIT, offset,
    }, data => {
      if (data.error || !data.page) {
        done(data.error || tr('记忆列表不可用（结果未知）', 'Memory list unavailable (result unknown)'), null);
        return;
      }
      done(null, data.page);
    }, error => done(error || tr('未收到记忆列表（结果未知）', 'No memory list response (result unknown)'), null), 30000);
  }

  function refreshMemoryList({ append = false, afterWrite = false } = {}) {
    const mem = state.memory;
    if (mem.query && !afterWrite) return;
    if (state.status && !statusReadable()) {
      mem.loading = false;
      mem.loaded = true;
      mem.error = statusBrowsing() ? null : '知识空间尚未启用';
      repaintMemoryView();
      return;
    }
    const collected = append ? [...mem.items] : [];
    let pages = 0;
    let total = append ? mem.total : 0;
    let truncated = false;
    // A pre-write page or same-text search can arrive after the new read.
    const request = Symbol();
    mem.query = request;
    mem.loading = !append && collected.length === 0;
    mem.error = null;
    if (!append && mem.searchText) memorySearch(mem.searchText);
    else repaintMemoryView();
    const finish = error => {
      mem.query = null;
      mem.loading = false;
      mem.loaded = true;
      if (error) {
        mem.error = error;
      } else {
        mem.items = collected;
        mem.total = total;
        mem.truncated = truncated;
        mem.loadedAt = Date.now();
      }
      repaintMemoryView();
      if (error && mem.stale) {
        // A change arrived while the failed read was in flight; retry on the
        // next event/activation rather than spinning here.
        mem.refreshAfter = true;
      } else if (mem.refreshAfter) {
        mem.refreshAfter = false;
        if (!error) scheduleMemoryRefresh();
      }
    };
    const step = offsetValue => {
      fetchMemoryPage(offsetValue, (error, page) => {
        if (mem.query !== request) return;
        if (error) {
          finish(error);
          return;
        }
        pages += 1;
        total = page.total ?? collected.length;
        truncated = Boolean(page.truncated);
        const raw = page.items ?? [];
        for (const item of raw) {
          if (parseMemoryPath(item.path)) collected.push(item);
        }
        if (truncated && raw.length > 0 && pages < MEMORY_AUTO_PAGES) {
          step(offsetValue + raw.length);
        } else {
          finish(null);
        }
      });
    };
    step(append ? mem.items.length : 0);
  }

  function loadMoreMemory() {
    if (state.memory.query) return;
    refreshMemoryList({ append: !state.memory.error });
  }

  function memorySearch(raw) {
    const mem = state.memory;
    const query = String(raw ?? '').trim();
    mem.filters.query = query;
    mem.searchText = query;
    if (!query) {
      mem.searchHits = null;
      mem.searchError = null;
      mem.searchLoading = false;
      mem.searchTruncated = false;
      repaintMemoryView();
      return;
    }
    mem.searchLoading = true;
    mem.searchError = null;
    const request = Symbol();
    mem.searchQuery = request;
    repaintMemoryView();
    sendQuery({ type: 'search_mind_space', query, limit: 100, offset: 0 }, data => {
      if (mem.searchQuery !== request || mem.searchText !== query) return;
      mem.searchLoading = false;
      if (data.error || !data.page) {
        mem.searchError = data.error || '搜索不可用（结果未知）';
        mem.searchHits = null;
      } else {
        mem.searchError = null;
        mem.searchHits = data.page.items ?? [];
        mem.searchTruncated = Boolean(data.page.truncated);
      }
      repaintMemoryView();
    }, error => {
      if (mem.searchQuery !== request || mem.searchText !== query) return;
      mem.searchLoading = false;
      mem.searchError = error || '未收到搜索结果（结果未知）';
      mem.searchHits = null;
      repaintMemoryView();
    });
  }

  function setMemoryFilter(patch) {
    if (!patch || typeof patch !== 'object') return;
    const mem = state.memory;
    for (const key of ['scope', 'status', 'category']) {
      if (typeof patch[key] === 'string') mem.filters[key] = patch[key];
    }
    repaintMemoryView();
  }

  function clearMemoryFilters() {
    const mem = state.memory;
    mem.filters = { scope: 'all', status: 'all', category: 'all', query: '' };
    mem.searchText = '';
    mem.searchHits = null;
    mem.searchError = null;
    mem.searchLoading = false;
    mem.searchTruncated = false;
    repaintMemoryView();
  }

  function sendMemoryCommand(command, label, onResult, timeoutMs = MEMORY_ACTION_TIMEOUT_MS, { silent = false, refreshList = true } = {}) {
    const queryId = crypto.randomUUID();
    const timer = setTimeout(() => {
      if (!state.queries.delete(queryId)) return;
      if (silent) {
        state.memory.dreamError = tr('未在限定时间内收到 Dream 状态', 'Dream status was not received in time');
        repaintMemoryView();
        return;
      }
      setBanner('warning', tr(`操作“${label}”的结果未知：未在限定时间内收到运行时答复。已刷新记忆列表，不会自动重放。`, `Outcome of “${label}” is unknown: the runtime did not answer in time. The memory list was refreshed and the action is not replayed automatically.`));
      refreshMemoryList({ afterWrite: true });
      paintAll();
    }, timeoutMs);
    state.queries.set(queryId, {
      timer,
      onResult: data => {
        const result = data.result ?? { action: String(command.type), ok: false, message: tr('缺少结果', 'Missing result') };
        if (result.dream) state.memory.dream = result.dream;
        if (silent) {
          if (!result.ok) state.memory.dreamError = result.message || tr('Dream 状态不可用', 'Dream status unavailable');
        } else {
          setBanner(result.ok ? 'success' : 'error', result.message || (result.ok ? tr(`${label}完成`, `${label} finished`) : tr(`${label}未完成`, `${label} did not finish`)), null);
        }
        if (refreshList && result.ok) refreshMemoryList({ afterWrite: true });
        try { onResult?.(result); } catch (error) { console.error('memory action callback failed', error); }
        repaintMemoryView();
        paintAll();
      },
    });
    ctx.deliver({ ...command, session_id: ctx.channel, query_id: queryId }).catch(error => {
      const entry = state.queries.get(queryId);
      if (!entry) return;
      clearTimeout(entry.timer);
      state.queries.delete(queryId);
      if (silent) {
        state.memory.dreamError = error?.message || tr('Dream 状态不可用', 'Dream status unavailable');
        repaintMemoryView();
        return;
      }
      setBanner('error', tr(`${label}未能发送：${error?.message || '连接失败'}`, `${label} could not be sent: ${error?.message || 'connection failed'}`), null);
      paintAll();
    });
  }

  function openMemoryNote(item, mode = 'read') {
    if (!item?.node_id) return;
    openNote(item.node_id, { title: item.title || '', mode });
  }

  function rememberMemoryDialog() {
    if (!statusActive()) {
      toast(tr('知识空间尚未启用，无法保存记忆。', 'No knowledge space is enabled; memory cannot be saved.'), { tone: 'warning' });
      return;
    }
    const dialog = el('dialog', 'modal ms-note-dialog ms-memory-dialog');
    dialog.setAttribute('aria-label', tr('新增记忆', 'New memory'));
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, tr('新增记忆', 'New memory')));
    const close = el('button', 'icon-button');
    close.type = 'button';
    close.setAttribute('aria-label', tr('关闭', 'Close'));
    close.append(iconNode('close', { size: 16 }));
    head.append(close);
    card.append(head);
    const form = el('form', 'ms-modal-form');
    const area = el('textarea', 'ms-input ms-memory-text');
    area.rows = 6;
    area.placeholder = tr('例如：回答保持简洁，先给结论。', 'e.g. Keep answers concise and lead with the conclusion.');
    const field = el('label', 'ms-field');
    field.append(el('span', 'ms-field-label', tr('记忆内容（Markdown，全局记忆）', 'Memory content (Markdown, global memory)')), area);
    const errorLine = el('div', 'ms-error-line');
    errorLine.hidden = true;
    form.append(
      el('p', 'ms-muted ms-small', tr('立即写入 MindSpace Vault 的 06-Memory/Preferences，无需审批；下一次请求即可召回。', 'Writes immediately to 06-Memory/Preferences in the MindSpace Vault without approval; recallable on the next request.')),
      field,
      errorLine,
    );
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', tr('取消', 'Cancel'));
    cancel.type = 'button';
    const submit = el('button', 'button primary small', tr('保存记忆', 'Save memory'));
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(actions);
    card.append(form);
    dialog.append(card);
    state.dialogs.add(dialog);
    const cleanup = () => closeDialog(dialog);
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const content = area.value.trim();
      if (!content) {
        errorLine.textContent = tr('请填写要记住的内容。', 'Enter the memory content to save.');
        errorLine.hidden = false;
        return;
      }
      submit.disabled = true;
      submit.textContent = tr('保存中…', 'Saving…');
      errorLine.hidden = true;
      sendMemoryCommand({ type: 'remember_memory', content }, tr('保存记忆', 'Save memory'), result => {
        if (result.ok) {
          cleanup();
        } else {
          errorLine.textContent = result.message || tr('保存未完成', 'Save did not finish');
          errorLine.hidden = false;
          submit.disabled = false;
          submit.textContent = tr('保存记忆', 'Save memory');
        }
      });
    });
    openDialog(dialog, {
      initialFocus: area,
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
    area.focus?.();
  }

  function forgetMemoryItem(item) {
    if (!item?.path || !item.content_hash) {
      toast(tr('该记忆缺少内容哈希，请刷新后重试。', 'This memory has no content hash; refresh and try again.'), { tone: 'warning' });
      return;
    }
    const info = parseMemoryPath(item.path);
    const scope = info?.scope === 'global' ? 'global' : 'workspace';
    const title = item.title || item.path;
    confirmDialog({
      title: tr('遗忘这条记忆？', 'Forget this memory?'),
      body: tr(`将遗忘“${title}”。它会被永久抑制并从召回中移除，后续 Capture/Dream 不会自动恢复它；其他记忆不受影响。`, `Forget “${title}”. It will be permanently suppressed and removed from recall; later Capture/Dream will not restore it, and other memories are unaffected.`),
      confirm: tr('遗忘', 'Forget'),
      cancel: tr('取消', 'Cancel'),
      danger: true,
    }).then(confirmed => {
      if (!confirmed) return;
      sendMemoryCommand(
        { type: 'forget_memory', scope, path: item.path, content_hash: item.content_hash },
        tr('遗忘记忆', 'Forget memory'),
        result => {
          if (result.ok) toast(tr(`已遗忘：${title}`, `Forgotten: ${title}`), { tone: 'success' });
          else toast(result.message || tr('遗忘未完成', 'Forget did not finish'), { tone: 'error', holdMs: 4600 });
        },
      );
    });
  }

  function runMemoryDreamNow(batch = false) {
    if (!statusActive()) {
      toast(tr('知识空间尚未启用，无法运行记忆整理。', 'No knowledge space is enabled; Memory Dream cannot run.'), { tone: 'warning' });
      return;
    }
    sendMemoryCommand(
      { type: 'run_memory_dream', batch: Boolean(batch) },
      batch ? tr('批量记忆整理', 'Batch Memory Dream') : tr('记忆整理', 'Memory Dream'),
      result => {
        if (result.ok) toast(result.message || tr('记忆整理完成', 'Memory Dream finished'), { tone: 'success' });
        else toast(result.message || tr('记忆整理未完成', 'Memory Dream did not finish'), { tone: 'warning', holdMs: 4600 });
      },
      MEMORY_DREAM_TIMEOUT_MS,
    );
  }

  function refreshMemoryDreamStatus() {
    if (!statusActive()) return;
    state.memory.dreamCheckedAt = Date.now();
    memoryDreamControl('status');
  }

  function memoryDreamControl(action) {
    const labels = { status: tr('Dream 状态', 'Dream status'), pause: tr('暂停记忆整理', 'Pause Memory Dream'), resume: tr('继续记忆整理', 'Resume Memory Dream'), cancel: tr('取消记忆整理', 'Cancel Memory Dream') };
    const silent = action === 'status';
    sendMemoryCommand(
      { type: 'control_memory_dream', action },
      labels[action] ?? tr('记忆整理控制', 'Memory Dream control'),
      result => {
        if (silent) {
          state.memory.dreamError = result.ok ? null : (result.message || tr('Dream 状态不可用', 'Dream status unavailable'));
        } else if (!result.ok) {
          toast(result.message || tr('记忆整理控制未完成', 'Memory Dream control did not finish'), { tone: 'warning', holdMs: 4400 });
        }
        if (result.dream) state.memory.dream = result.dream;
        repaintMemoryView();
      },
      MEMORY_ACTION_TIMEOUT_MS,
      { silent, refreshList: false },
    );
  }

  function reindexMemory() {
    if (!statusActive()) {
      toast(tr('知识空间尚未启用，无法重建索引。', 'No knowledge space is enabled; the index cannot be rebuilt.'), { tone: 'warning' });
      return;
    }
    sendMemoryCommand(
      { type: 'reindex_memory' },
      tr('重建索引', 'Rebuild index'),
      result => {
        if (result.ok) toast(result.message || tr('索引已重建', 'Index rebuilt'), { tone: 'success' });
        else toast(result.message || tr('重建索引未完成', 'Index rebuild did not finish'), { tone: 'warning', holdMs: 4600 });
      },
      MEMORY_DREAM_TIMEOUT_MS,
    );
  }

  function archiveMemoryItem(item) {
    if (!item?.path) return;
    sendMemoryCommand({ type: 'archive_memory', path: item.path }, tr('归档记忆', 'Archive memory'), result => {
      if (result.ok) toast(tr(`已归档：${item.title || item.path}`, `Archived: ${item.title || item.path}`), { tone: 'success' });
      else toast(result.message || tr('归档未完成', 'Archive did not finish'), { tone: 'error', holdMs: 4600 });
    });
  }

  function restoreMemoryItem(item) {
    if (!item?.path) return;
    sendMemoryCommand({ type: 'restore_memory', path: item.path }, tr('恢复记忆', 'Restore memory'), result => {
      if (result.ok) toast(tr(`已恢复：${item.title || item.path}`, `Restored: ${item.title || item.path}`), { tone: 'success' });
      else toast(result.message || tr('恢复未完成', 'Restore did not finish'), { tone: 'error', holdMs: 4600 });
    });
  }

  function memoryActionDialog({ title, description, fields, confirmLabel, onSubmit }) {
    const dialog = el('dialog', 'modal ms-note-dialog ms-memory-dialog');
    dialog.setAttribute('aria-label', title);
    const card = el('div', 'ms-modal-card');
    const head = el('div', 'ms-modal-head');
    head.append(el('h2', undefined, title));
    const close = el('button', 'icon-button');
    close.type = 'button';
    close.setAttribute('aria-label', tr('关闭', 'Close'));
    close.append(iconNode('close', { size: 16 }));
    head.append(close);
    card.append(head);
    const form = el('form', 'ms-modal-form');
    const inputs = {};
    if (description) form.append(el('p', 'ms-muted ms-small', description));
    for (const field of fields) {
      const wrapper = el('label', 'ms-field');
      wrapper.append(el('span', 'ms-field-label', field.label));
      const input = field.multiline ? el('textarea', 'ms-input ms-memory-text') : el('input', 'ms-input');
      if (field.multiline) input.rows = field.rows ?? 3;
      else input.type = 'text';
      if (field.placeholder) input.placeholder = field.placeholder;
      if (field.value) input.value = field.value;
      if (field.maxLength && !field.multiline) input.maxLength = field.maxLength;
      wrapper.append(input);
      form.append(wrapper);
      inputs[field.key] = input;
    }
    const errorLine = el('div', 'ms-error-line');
    errorLine.hidden = true;
    form.append(errorLine);
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary small', tr('取消', 'Cancel'));
    cancel.type = 'button';
    const submit = el('button', 'button primary small', confirmLabel);
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(actions);
    card.append(form);
    dialog.append(card);
    state.dialogs.add(dialog);
    const cleanup = () => closeDialog(dialog);
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
    form.addEventListener('submit', event => {
      event.preventDefault();
      const values = {};
      for (const field of fields) values[field.key] = inputs[field.key].value;
      const localError = onSubmit.validate?.(values);
      if (localError) {
        errorLine.textContent = localError;
        errorLine.hidden = false;
        return;
      }
      submit.disabled = true;
      submit.textContent = tr('处理中…', 'Working…');
      errorLine.hidden = true;
      const fail = message => {
        errorLine.textContent = message || tr('操作未完成', 'Operation did not finish');
        errorLine.hidden = false;
        submit.disabled = false;
        submit.textContent = confirmLabel;
      };
      onSubmit.send(values, { fail, close: cleanup });
    });
    openDialog(dialog, {
      initialFocus: inputs[fields[0].key],
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
    inputs[fields[0].key].focus?.();
  }

  function correctMemoryFactDialog(item) {
    if (!item?.path) return;
    memoryActionDialog({
      title: tr('事实级纠正', 'Correct fact'),
      description: tr(`只替换“${item.title || item.path}”中与旧事实完全一致的一行；同笔记的其他事实、笔记身份与历史保持不变。旧事实必须唯一匹配一行。`, `Replace only the line in “${item.title || item.path}” that exactly matches the old fact; other facts, note identity and history stay intact. The old fact must match exactly one line.`),
      fields: [
        { key: 'fact', label: tr('要替换的旧事实（原样一行）', 'Old fact to replace (one exact line)'), multiline: true, rows: 2, placeholder: tr('例如：用户目前居住在北京。', 'e.g. The user currently lives in Beijing.') },
        { key: 'new_fact', label: tr('新事实（单行）', 'New fact (single line)'), multiline: true, rows: 2, placeholder: tr('例如：用户目前居住在上海。', 'e.g. The user currently lives in Shanghai.') },
      ],
      confirmLabel: tr('纠正事实', 'Correct fact'),
      onSubmit: {
        validate: values => {
          if (!values.fact.trim() || !values.new_fact.trim()) return tr('请填写旧事实与新事实。', 'Enter both the old and the new fact.');
          if (/[\n\r]/.test(values.fact.trim()) || /[\n\r]/.test(values.new_fact.trim())) return tr('事实必须各占一行。', 'Each fact must be on a single line.');
          return null;
        },
        send: (values, api) => {
          sendMemoryCommand(
            { type: 'correct_memory_fact', path: item.path, fact: values.fact.trim(), new_fact: values.new_fact.trim() },
            tr('事实级纠正', 'Correct fact'),
            result => {
              if (result.ok) { api.close(); toast(tr('已纠正该事实', 'Fact corrected'), { tone: 'success' }); }
              else api.fail(result.message);
            },
          );
        },
      },
    });
  }

  function forgetMemoryFactDialog(item) {
    if (!item?.path || !item.content_hash) {
      toast(tr('该记忆缺少内容哈希，请刷新后重试。', 'This memory has no content hash; refresh and try again.'), { tone: 'warning' });
      return;
    }
    const info = parseMemoryPath(item.path);
    const scope = info?.scope === 'global' ? 'global' : 'workspace';
    memoryActionDialog({
      title: tr('事实级遗忘', 'Forget fact'),
      description: tr(`只遗忘“${item.title || item.path}”中与所填内容完全一致的一行；其他事实保持有效。被遗忘的事实会被抑制，不会在后续召回中出现。`, `Forget only the line in “${item.title || item.path}” that exactly matches the text below; other facts remain active. The forgotten fact is suppressed and will not appear in later recall.`),
      fields: [
        { key: 'fact', label: tr('要遗忘的事实（原样一行）', 'Fact to forget (one exact line)'), multiline: true, rows: 2, placeholder: tr('例如：用户目前居住在上海。', 'e.g. The user currently lives in Shanghai.') },
      ],
      confirmLabel: tr('遗忘该事实', 'Forget fact'),
      onSubmit: {
        validate: values => {
          if (!values.fact.trim()) return tr('请填写要遗忘的事实。', 'Enter the fact to forget.');
          if (/[\n\r]/.test(values.fact.trim())) return tr('事实必须占一行。', 'The fact must be on a single line.');
          return null;
        },
        send: (values, api) => {
          sendMemoryCommand(
            { type: 'forget_memory_fact', scope, path: item.path, content_hash: item.content_hash, fact: values.fact.trim() },
            tr('事实级遗忘', 'Forget fact'),
            result => {
              if (result.ok) { api.close(); toast(result.message || tr('已遗忘该事实', 'Fact forgotten'), { tone: 'success' }); }
              else api.fail(result.message);
            },
          );
        },
      },
    });
  }

  function promoteMemoryDialog(item) {
    if (!item?.path) return;
    memoryActionDialog({
      title: tr('提升为知识', 'Promote to knowledge'),
      description: tr(`把“${item.title || item.path}”提升为 MindSpace 正式知识笔记（默认写入 03-Knowledge），来源记忆将归档并保留 derived_from 溯源。`, `Promote “${item.title || item.path}” into a formal MindSpace knowledge note (03-Knowledge by default); the source memory is archived with derived_from provenance.`),
      fields: [
        { key: 'title', label: tr('知识笔记标题', 'Knowledge note title'), value: item.title || '', maxLength: 200, placeholder: tr('知识笔记标题', 'Knowledge note title') },
        { key: 'content', label: tr('知识正文（Markdown）', 'Knowledge body (Markdown)'), multiline: true, rows: 6, placeholder: tr('写下要沉淀为正式知识的内容…', 'Write the content to keep as formal knowledge…') },
      ],
      confirmLabel: tr('提升为知识', 'Promote to knowledge'),
      onSubmit: {
        validate: values => {
          if (!values.title.trim()) return tr('请填写知识笔记标题。', 'Enter the knowledge note title.');
          if (!values.content.trim()) return tr('请填写知识正文。', 'Enter the knowledge body.');
          return null;
        },
        send: (values, api) => {
          sendMemoryCommand(
            { type: 'promote_memory', paths: [item.path], title: values.title.trim(), content: values.content.trim() },
            tr('提升为知识', 'Promote to knowledge'),
            result => {
              if (result.ok) { api.close(); toast(result.message || tr('已提升为知识', 'Promoted to knowledge'), { tone: 'success' }); }
              else api.fail(result.message);
            },
            MEMORY_ACTION_TIMEOUT_MS,
          );
        },
      },
    });
  }

  function openMemoryRowMenu(event, item) {
    event?.preventDefault?.();
    event?.stopPropagation?.();
    const rect = event?.currentTarget?.getBoundingClientRect?.() ?? { left: 0, bottom: 0, right: 0 };
    const items = [
      { label: tr('事实级纠正…', 'Correct fact…'), onSelect: () => correctMemoryFactDialog(item) },
    ];
    if (item.status === 'archived') {
      items.push({ label: tr('恢复为有效', 'Restore to active'), onSelect: () => restoreMemoryItem(item) });
    } else {
      items.push({ label: tr('归档', 'Archive'), onSelect: () => archiveMemoryItem(item) });
    }
    items.push(
      { label: tr('提升为知识…', 'Promote to knowledge…'), onSelect: () => promoteMemoryDialog(item) },
      { separator: true },
      { label: tr('事实级遗忘…', 'Forget fact…'), onSelect: () => forgetMemoryFactDialog(item), danger: true },
    );
    openContextMenuAt(rect.left, rect.bottom + 4, items, { restoreFocus: null });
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
    if (!['note', 'graph'].includes(tab.type)) state.focusedReading = false;
    // Workspace-level banners describe the surface where the action happened;
    // navigating away resolves the context instead of leaving stale errors.
    if (switchedTab) state.banner = null;
    if (tab.type === 'home') bumpView('home');
    if (push) pushHistory(key);
    if (tab.type === 'note') {
      state.lastNoteId = tab.id;
      state.lastWorkspaceKey = key;
      const note = ensureNoteState(tab.id);
      if (statusBrowsing()) note.mode = 'read';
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
        state.graph.focusId ||= localFocus(state);
        if (state.graph.focusId) ensureGraphDetail(state.graph.focusId);
      }
    } else if (tab.type === 'reviews') {
      refreshStatus();
      if (state.reviews.mode === 'proposals') refreshProposals();
      else refreshIssues();
    } else if (tab.type === 'memory') {
      refreshMemoryList();
      refreshMemoryDreamStatus();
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

  function openNote(nodeId, { title = null, mode = null } = {}) {
    if (!nodeId) return;
    const key = tabKeyFor('note', nodeId);
    let tab = findTab(key);
    if (!tab) {
      tab = createTab('note', nodeId, title || titleFromCaches(nodeId));
      state.tabs.push(tab);
    }
    const note = ensureNoteState(nodeId);
    if (statusBrowsing() || note.detail?.content_truncated || note.detail?.content_out_of_sync) note.mode = 'read';
    else if (mode && !hasPendingDraft(note)) {
      note.mode = mode === 'edit' || mode === 'source' ? mode : 'read';
      note.frontmatterView = note.mode === 'source' ? 'source' : 'body';
    }
    if (!note.detail && !note.loading) loadNode(nodeId);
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
    if (state.focusedReading) return false;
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
    if (state.focusedReading) toggleFocusMode();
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
      cancelNoteRead(state.notes[tab.id]);
      clearNoteSaveTimer(state.notes[tab.id]);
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
      if (hasPendingDraft(note)) {
        // Discard is a real choice only while no write has left the renderer.
        const resumeAutosave = Boolean(note.saveTimer);
        clearNoteSaveTimer(note);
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
        save.disabled = !statusActive() || note.recovering === 'save';
        const finish = (resume = false) => {
          if (!state.dialogs.has(dialog)) return;
          closeDialog(dialog, resume ? 'cancel' : 'discard');
        };
        cancel.addEventListener('click', () => finish(true));
        discard.addEventListener('click', () => {
          finish();
          if (state.notes[noteId] !== note) return;
          if (note.saving) { closeTab(key); return; }
          closeTabForce(key);
        });
        save.addEventListener('click', () => {
          if (state.notes[noteId] !== note) { finish(); return; }
          if (!hasPendingDraft(note)) { finish(); closeTabForce(key); return; }
          note.afterSaveClose = key;
          const started = saveNote(noteId);
          if (!started) note.afterSaveClose = null;
          finish(!started && Boolean(state.action));
        });
        actions.append(cancel, discard, save);
        card.append(actions);
        dialog.append(card);
        state.dialogs.add(dialog);
        openDialog(dialog, {
          initialFocus: save,
          removeOnClose: true,
          onClose: reason => {
            if (!state.dialogs.delete(dialog)) return;
            if ((reason === 'cancel' || reason === 'close') && resumeAutosave && state.notes[noteId] === note) {
              scheduleNoteSave(noteId);
            }
          },
        });
        return;
      }
    }
    closeTabForce(key);
  }

  function spaceSwitchBlocked() {
    return state.action || ctx.knowledge?.hasPendingOperation?.()
      || Object.values(state.notes).some(hasPendingDraft);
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
    card.append(form); dialog.append(card); state.dialogs.add(dialog);
    const cleanup = () => { closeDialog(dialog); };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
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
    openDialog(dialog, {
      initialFocus: input,
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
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
    card.append(form); dialog.append(card); state.dialogs.add(dialog);
    const cleanup = () => { closeDialog(dialog); };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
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
    openDialog(dialog, {
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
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
    if (!statusActive()) return [{ label: '复制路径', onSelect: () => copyTreePath(directory) }];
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
    const open = { label: '打开', onSelect: () => openNote(node.node_id, { title: node.title || node.path }) };
    if (!statusActive()) return [open, { label: '复制路径', onSelect: () => copyTreePath(node.path) }];
    return [
      open,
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
    state.dialogs.add(dialog);
    const cleanup = () => { closeDialog(dialog); };
    close.addEventListener('click', cleanup);
    cancel.addEventListener('click', cleanup);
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
    openDialog(dialog, {
      initialFocus: titleInput,
      removeOnClose: true,
      onClose: () => { state.dialogs.delete(dialog); },
    });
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
    const fresh = create && !recovery && options.fresh;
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
    const vault = field('笔记与资料目录', fresh ? '' : initialVault, true);
    let database;
    if (create && !recovery && !fresh) {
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
      database = field('状态目录', fresh ? '' : initialState, true);
    }
    const hint = recovery
      ? '将保留原目录中已有的内容并补全初始化，不会删除文件；如无法安全恢复，可改用全新的目录。'
      : fresh
        ? '请为新知识空间选择两个独立的空目录。原知识空间的内容不会迁移。'
        : create
          ? '笔记以标准 Markdown 保存在本地文件夹；启用后原有记忆会保留，随时可切换。'
          : '请选择创建空间时使用的笔记目录与状态目录。';
    const actions = el('div', 'ms-modal-actions');
    const cancel = el('button', 'button secondary', '取消');
    cancel.type = 'button';
    cancel.addEventListener('click', () => closeDialog(dialog));
    const submit = el('button', 'button primary', recovery ? '恢复并启用' : create ? '创建并启用' : '打开并启用');
    submit.type = 'submit';
    actions.append(cancel, submit);
    form.append(el('p', 'ms-muted', hint), error, actions);
    card.append(head, form);
    dialog.append(card);
    // While configuration is in flight, Escape must not dismiss the sheet.
    dialog.addEventListener('cancel', event => { if (submit.disabled) event.preventDefault(); });
    let stopVerify = () => {};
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
      stopVerify = () => { if (verifyTimer) { clearInterval(verifyTimer); verifyTimer = null; } };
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
            if (dialog.open) closeDialog(dialog);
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
    state.dialogs.add(dialog);
    openDialog(dialog, {
      initialFocus: name || vault,
      removeOnClose: true,
      onClose: () => {
        stopVerify();
        state.dialogs.delete(dialog);
      },
    });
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
    searchInput.addEventListener('input', () => performSearch(searchInput.value, true));
    searchInput.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        clearSearch();
        searchInput.blur();
      } else if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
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
    wireTabs(tabsHost);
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
    state.shell.classList.toggle('ms-focused', state.focusedReading);
    state.shell.dataset.page = activeTab()?.type ?? 'home';
    state.shell.classList.toggle('ms-explorer-closed', !state.explorerOpen);
    state.refs.explorerToggle.title = state.explorerOpen ? '收起文件目录' : '展开文件目录';
    state.refs.explorerToggle.setAttribute('aria-expanded', String(state.explorerOpen));
    state.refs.explorer.inert = !state.explorerOpen;
    state.shell.classList.toggle('ms-inspector-open', inspectorVisible());
    state.shell.dataset.inspectorTab = state.inspectorTab;
  }

  function spaceLabel() {
    const status = state.status;
    const space = status?.spaces?.find(item => item.space_id === state.spaceId) ?? status?.active_space;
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
      iconName: 'layers', label: tr('记忆 · 统一记忆管理', 'Memory · Unified memory management'), shortLabel: tr('记忆', 'Memory'),
      active: activeType === 'memory', onClick: () => openMemory(),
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
    if (state.explorer.search) {
      renderSearchResults(scroll, state.explorer.search);
      scroll.scrollTop = keepScroll;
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
      b.dataset.tab = id;
      b.addEventListener('click', () => {
        if (state.explorer.viewTab === id) return;
        state.explorer.viewTab = id;
        if (id === 'assets' && !state.explorer.assetsLoaded && !state.explorer.assetsLoading) refreshAssets();
        paintExplorerTree();
      });
      viewSwitch.append(b);
    }
    wireTabs(viewSwitch);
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
      scroll.append(sectionTitle('最近修改'));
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

  function renderSearchResults(scroll, search) {
    const { query } = search;
    const activeKey = activeTab()?.key;
    scroll.append(el('div', 'ms-section-title', '搜索“' + query + '”'));
    for (const [kind, label] of [['notes', '笔记'], ['assets', '资料']]) {
      const page = search[kind];
      const notes = kind === 'notes';
      const section = el('div', 'ms-search-section');
      const pending = page.loading || Boolean(state.explorer.searchTimer);
      const count = page.hits.length;
      const suffix = count ? ' · ' + count + (page.truncated || page.capped ? '+' : '') : '';
      section.append(el('div', 'ms-panel-label', label + suffix));
      for (const hit of page.hits) {
        const row = el('button', 'ms-search-row');
        row.type = 'button';
        const id = notes ? hit.node_id : hit.asset_id;
        row.dataset[notes ? 'nodeId' : 'assetId'] = id;
        if (activeKey === tabKeyFor(notes ? 'note' : 'asset', id)) row.setAttribute('aria-current', 'true');
        row.append(iconNode(hit.asset_kind === 'image' ? 'image' : 'fileText', { size: 14 }));
        const copy = el('div', 'ms-search-copy');
        const loc = notes ? '' : assetLocationLabel(hit);
        copy.append(el('div', 'ms-item-title', notes ? hit.title || hit.path : hit.display_name || hit.original_filename));
        copy.append(el('div', 'ms-item-desc', notes ? hit.path : hit.original_filename + (loc ? ' · ' + loc : '')));
        if (hit.snippet) {
          const snippet = el('div', 'ms-search-snippet');
          appendSearchSnippet(snippet, hit.snippet, query);
          copy.append(snippet);
        }
        row.append(copy);
        row.addEventListener('click', () => {
          if (!notes) {
            openAsset(id, { page_number: hit.page_number, paragraph_index: hit.paragraph_index, chunk_id: hit.chunk_id });
            return;
          }
          search.reveal = { id, query, snippet: hit.snippet };
          const note = ensureNoteState(id);
          if (note.mode !== 'read' && !hasPendingDraft(note)) bumpView(tabKeyFor('note', id));
          openNote(id, { title: hit.title || hit.path, mode: 'read' });
        });
        section.append(row);
      }
      const status = el('div', 'ms-tree-note ms-search-status');
      status.setAttribute('role', 'status');
      if (page.error) {
        status.classList.add('ms-error-line');
        status.textContent = localizeRuntimeError(page.error, { context: notes ? 'explorer' : 'asset' }).message;
      } else if (pending) status.textContent = count ? '正在加载更多…' : '正在搜索' + label + '…';
      else if (page.capped) status.textContent = '已达检索上限，请细化关键词。';
      else if (!count) status.textContent = '没有匹配的' + label + '。';
      if (status.textContent) section.append(status);
      if (!pending && (page.error || page.truncated)) {
        const more = el('button', 'button ghost small ms-search-more', (page.error ? '重试' : '加载更多') + label);
        more.type = 'button';
        more.dataset.kind = kind;
        more.addEventListener('click', () => requestSearchPage(search, kind));
        section.append(more);
      }
      scroll.append(section);
    }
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
      const dirty = hasPendingDraft(note);
      const iconName = tab.type === 'note' ? 'fileText' : tab.type === 'asset' ? 'fileText' : tab.type === 'graph' ? 'network' : tab.type === 'reviews' ? 'inbox' : tab.type === 'memory' ? 'layers' : tab.type === 'maintenance' ? 'settings' : 'home';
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
    wireTabs(host);
  }

  function toggleFocusMode(restoreFocus = false) {
    state.focusedReading = !state.focusedReading;
    applyShellClasses();
    paintToolbar();
    if (restoreFocus) state.refs.toolbar?.querySelector('.ms-focus-mode')?.focus({ preventScroll: true });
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
        askAiBtn.title = '将当前笔记的来源、版本和正文填入主窗口草稿，确认后再发送';
        askAiBtn.append(iconNode('message', { size: 13 }), el('span', undefined, '问 AI'), iconNode('chevronDown', { size: 11 }));
        askAiBtn.addEventListener('click', event => {
          event.stopPropagation();
          const rect = askAiBtn.getBoundingClientRect();
          const handoff = async intent => {
            if (!state.connected || state.statusError || !statusReadable() || !ctx.askQuestion || state.notes[active.id] !== note) {
              toast('笔记当前不可用，请恢复连接后再试。', { tone: 'warning' });
              return;
            }
            try {
              const request = buildQuestion({ intent, spaceId: state.spaceId, spaceName: spaceLabel(), note });
              const result = await ctx.askQuestion(request);
              if (!result?.ok) throw new Error('请在主窗口确认草稿状态。');
            } catch (error) {
              toast(error.message, { tone: 'error', holdMs: 4600 });
            }
          };
          openContextMenuAt(rect.left, rect.bottom + 6, [
            { label: '让 AI 总结这篇笔记', onSelect: () => handoff('summary') },
            { label: '提炼关键要点与待办', onSelect: () => handoff('actions') },
            { label: '分析与空间内其他笔记的关联', onSelect: () => handoff('related') },
            { separator: true },
            { label: '带引用去主窗口自由提问', onSelect: () => handoff('ask') },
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
          button.disabled = (mode !== 'read' && (statusBrowsing() || Boolean(note.detail?.content_truncated)))
            || (mode === 'edit' && Boolean(note.detail?.content_out_of_sync));
          button.setAttribute('aria-pressed', String(currentMode === mode));
          button.title = title;
          button.addEventListener('click', () => setNoteMode(active.id, mode));
          modeSwitch.append(button);
        }
        right.append(modeSwitch);
        const saveStatus = noteSaveStatus(note);
        if ((currentMode !== 'read' && !note.detail?.content_out_of_sync) || saveStatus.state !== 'saved') {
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
    if (active?.type === 'note' || active?.type === 'graph') {
      const label = state.focusedReading ? '退出专注模式' : '进入专注模式';
      const focus = el('button', 'ms-tool-btn ms-focus-mode');
      focus.type = 'button';
      focus.title = label + ' (⇧⌘F)';
      focus.setAttribute('aria-label', label);
      focus.setAttribute('aria-pressed', String(state.focusedReading));
      focus.append(iconNode(state.focusedReading ? 'restore' : 'expand', { size: 16 }));
      focus.addEventListener('click', () => toggleFocusMode(true));
      right.append(focus);
    }
    if (hasInspectorContext(active) && !state.focusedReading) {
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
    if (state.draftWarning) items.push({ tone: 'error', text: state.draftWarning });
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
      case 'memory':
        controller = renderMemoryView(api, host);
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
    tabs.setAttribute('aria-label', tr('关联上下文分类', 'Related context tabs'));
    for (const [id, label] of [['related', tr('关联', 'Related')], ['sources', tr('来源', 'Sources')], ['history', tr('历史', 'History')]]) {
      const button = el('button', `ms-inspector-tab${state.inspectorTab === id ? ' active' : ''}`, label);
      button.type = 'button';
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(state.inspectorTab === id));
      button.dataset.tab = id;
      button.addEventListener('click', () => {
        state.inspectorTab = id;
        persist();
        paintInspector();
      });
      tabs.append(button);
    }
    wireTabs(tabs);
    host.append(tabs);
    const scroll = el('div', 'ms-inspector-scroll');
    host.append(scroll);
    inspector.replaceChildren(host);

    if (!active) return;
    if (active.type === 'note') {
      if (!detail) {
        scroll.append(el('div', 'ms-muted ms-small', body?.loading ? tr('正在读取笔记关联信息…', 'Loading note context…') : tr('打开笔记后显示关联知识、来源与历史版本。', 'Open a note to see related knowledge, sources and version history.')));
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
    const spaceId = state.spaceId || state.status?.active_space?.space_id || state.status?.selected_space_id || null;
    const entities = buildRelatedEntities({
      nodeId,
      spaceId,
      detail,
      graph: detail.content_out_of_sync || detail.links === null ? null : state.graph.graph,
      knownNodes,
      knownAssets: knownAssets(),
    });
    scroll.append(panelLabel(`关联知识${entities.length ? `（${entities.length}）` : ''}`));
    appendLinkStatus(scroll, detail);
    if (!entities.length && detail.links) scroll.append(el('div', 'ms-muted ms-small', '暂无关联知识'));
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
        row.title = [entity.title, entity.path].filter(Boolean).join(' · ');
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
      const relationChips = el('span', 'ms-related-relations');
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
          chip.textContent = `引用${count > 1 ? ` ×${count}` : ''}`;
          chip.title = '当前笔记的正文引用了这篇笔记';
        } else {
          chip.textContent = `反向引用${count > 1 ? ` ×${count}` : ''}`;
          chip.title = '这篇笔记的正文引用了当前笔记';
        }
        relationChips.append(chip);
      }
      const relationDetails = el('details', 'ms-related-details');
      const summary = el('summary');
      summary.title = `关系详情（${entity.relations.length}）`;
      summary.setAttribute('aria-label', `${summary.title} · ${relationChips.textContent}`);
      summary.append(relationChips, iconNode('chevronRight', { size: 12 }));
      relationDetails.append(summary);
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
    scroll.append(panelLabel(tr(`来源${sources.length ? `（${sources.length}）` : ''}`, `Sources${sources.length ? ` (${sources.length})` : ''}`)));
    if (!sources.length) scroll.append(el('div', 'ms-muted ms-small', tr('暂无来源', 'No sources yet')));
    for (const source of sources) {
      const locator = source.locator ?? {};
      const locLabel = assetLocationLabel({ page_number: locator.page, paragraph_index: locator.paragraph, locator }, locale()) || tr('原件', 'Original');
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
      box.append(el('div', 'ms-item-desc', `${locLabel} · ${source.status || '-'} · ${tr('捕获', 'captured')} ${formatTime(source.captured_at)}`));
      if (source.verification_note) box.append(el('div', 'ms-muted ms-small', source.verification_note));
      if (typeof locator.asset_id === 'string' && locator.asset_id) {
        const info = assetInfoById(locator.asset_id);
        const open = el('button', 'button secondary small', tr('打开原件并对照', 'Open source and compare'));
        open.type = 'button';
        open.addEventListener('click', () => openAsset(locator.asset_id, {
          page_number: locator.page, paragraph_index: locator.paragraph, chunk_id: locator.chunk_id,
        }));
        const openRow = el('div', 'ms-meta-row');
        openRow.append(el('span', 'ms-muted ms-small', info?.original_filename || tr('来源资料', 'Source asset')), open);
        box.append(openRow);
      } else {
        box.append(el('div', 'ms-muted ms-small', tr('此来源没有可打开的资料原件。', 'This source has no openable original asset.')));
      }
      scroll.append(box);
    }
    const knownSourceIds = new Set(sources.map(source => source.source_id));
    const relationSourceIds = [...new Set((detail.relations ?? []).flatMap(relation => relation.sources ?? []))]
      .filter(sourceId => !knownSourceIds.has(sourceId));
    if (relationSourceIds.length) {
      scroll.append(panelLabel(tr('关系引用的来源', 'Sources referenced by relations')));
      for (const sourceId of relationSourceIds) {
        const focused = state.inspectorSourceFocus === sourceId;
        const box = el('div', `ms-inspector-source${focused ? ' active' : ''}`);
        box.dataset.sourceId = sourceId;
        if (focused) box.setAttribute('aria-current', 'true');
        const head = el('div', 'ms-meta-row');
        head.append(badge(tr('关系来源', 'Relation source'), 'muted'), el('span', 'ms-mono', shortId(sourceId)));
        box.append(head, el('div', 'ms-item-desc', tr('由关联关系引用；当前笔记的来源详情未包含此条记录。', 'Referenced by a relation; this note’s source detail does not include this record.')));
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
  const REVISION_REASON_EN = {
    edit: 'Manual edit', create: 'Note created', adopt: 'External sync', restore: 'Version restored',
    proposal_commit: 'AI proposal applied', rename: 'Renamed', move: 'Moved', migrate: 'Layout migrated',
  };
  const REVISION_ACTOR_EN = {
    user: 'You', external: 'External file', agent: 'AI assistant', assistant: 'AI assistant', system: 'System', watcher: 'Watcher',
  };
  function paintNoteHistory(scroll, nodeId, detail) {
    const note = ensureNoteState(nodeId);
    const revisions = [...(detail.revisions ?? [])].reverse();
    scroll.append(panelLabel(tr(`版本历史${revisions.length ? `（${revisions.length}）` : ''}`, `Version history${revisions.length ? ` (${revisions.length})` : ''}`)));
    if (!revisions.length) scroll.append(el('div', 'ms-muted ms-small', tr('这篇笔记还没有历史版本。', 'This note has no history yet.')));
    const summary = detail.node;
    for (const revision of revisions.slice(0, 60)) {
      const current = revision.revision_id === summary.current_revision_id;
      const selected = note.revision.id === revision.revision_id;
      const row = el('button', `ms-revision-row${selected ? ' active' : ''}`);
      row.type = 'button';
      row.dataset.revisionId = revision.revision_id;
      row.title = tr(`版本标识：${revision.revision_id}`, `Revision id: ${revision.revision_id}`);
      const reasonText = (locale() === 'en' ? REVISION_REASON_EN : REVISION_REASON_CN)[revision.reason] || revision.reason || tr('更新', 'Updated');
      const actorText = (locale() === 'en' ? REVISION_ACTOR_EN : REVISION_ACTOR_CN)[revision.author?.actor] || revision.author?.actor || tr('本地', 'Local');
      row.append(
        el('span', 'ms-revision-reason', reasonText),
        el('span', 'ms-muted ms-small', `${actorText} · ${formatTime(revision.created_at)}`),
      );
      if (current) row.append(detail.content_out_of_sync ? badge(tr('上次同步', 'Last synced')) : badge(tr('当前', 'Current'), 'ok'));
      row.addEventListener('click', () => selectRevision(nodeId, revision.revision_id));
      scroll.append(row);
    }
    if (note.revision.loading) scroll.append(el('div', 'ms-muted ms-small', tr('正在读取历史版本…', 'Loading version history…')));
    if (note.revision.error) scroll.append(el('div', 'ms-error-line', localizeRuntimeError(note.revision.error, { context: 'history' }).message));
    if (note.revision.detail) {
      const rev = note.revision.detail;
      const box = el('div', 'ms-revision-detail');
      box.append(el('div', 'ms-panel-label', tr(`版本 ${shortId(rev.revision.revision_id)} · ${rev.revision.reason || '-'}`, `Revision ${shortId(rev.revision.revision_id)} · ${rev.revision.reason || '-'}`)));
      const pre = el('pre', 'ms-raw small');
      pre.textContent = withoutManagedMetadataLines(rev.content);
      box.append(pre);
      if (rev.content_truncated) box.append(el('div', 'ms-muted ms-small', tr('历史版本内容显示已截断。', 'The historical revision content is truncated.')));
      if (rev.revision.revision_id !== summary.current_revision_id) {
        const restore = el('button', 'button secondary small', tr('恢复此版本', 'Restore this version'));
        restore.type = 'button';
        restore.disabled = !statusActive() || Boolean(state.action) || hasPendingDraft(note) || Boolean(detail.content_out_of_sync);
        restore.title = detail.content_out_of_sync ? tr('请先同步文件，再恢复历史版本', 'Sync the file before restoring a version')
          : hasPendingDraft(note) ? tr('请先处理当前草稿，再恢复历史版本', 'Resolve the current draft before restoring a version') : tr('将此版本恢复为新的修订', 'Restore this version as a new revision');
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
      const edge = edges.find(item => item.edge_id === selectedEdgeId);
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
      const node = nodes.find(item => item.node_id === selectedNodeId);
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
        appendLinkStatus(scroll, detail);
        const outgoing = detail.links?.outgoing ?? (detail.wikilinks ?? []).map(target => ({ target }));
        if (outgoing.length) {
          scroll.append(panelLabel('双向链接'));
          for (const { target, node: destination } of outgoing) {
            const parsed = parseWikilinkInner(target) ?? { target, anchor: '', alias: target };
            scroll.append(panelButton({
              iconName: 'link', title: destination?.title || parsed.alias || target, desc: destination?.path,
              onClick: () => openWikilink(node.node_id, parsed),
            }));
          }
        }
        if (detail.links?.incoming.length) {
          scroll.append(panelLabel('反向引用'));
          for (const origin of detail.links.incoming) {
            scroll.append(panelButton({
              iconName: 'link', title: origin.title || origin.path, desc: origin.path,
              onClick: () => openNote(origin.node_id, { title: origin.title || origin.path }),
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
    if (active.type === 'memory') return tr('记忆', 'Memory');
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
    } else if (active?.type === 'memory') {
      const mem = state.memory;
      if (mem.searchText) middle = `搜索“${mem.searchText}”`;
      else if (mem.loaded) middle = `${mem.items.length} 条`;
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
    const search = state.explorer.search;
    const hit = search?.reveal;
    if (hit && activeTab()?.key !== tabKeyFor('note', hit.id)) search.reveal = null;
    else if (hit && !state.notes[hit.id]?.query) {
      search.reveal = null;
      state.mounted?.controller?.revealSearch?.(hit);
    }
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
    if (active.type === 'note' || active.type === 'asset' || active.type === 'graph' || active.type === 'reviews' || active.type === 'memory' || active.type === 'home' || active.type === 'maintenance') {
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
    if (typing || (activeElement?.isContentEditable && Date.now() - state.lastTypedAt < POLL_MS)) return;
    refreshStatus(state.spaceId, { background: true });
    const active = activeTab();
    if (active?.type === 'reviews' && !state.action) {
      if (state.reviews.mode === 'proposals') refreshProposals();
      else refreshIssues();
    }
    if (active?.type === 'memory' && !state.memory.query && !state.memory.searchLoading
      && Date.now() - (state.memory.loadedAt ?? 0) >= MEMORY_FALLBACK_POLL_MS) {
      // Normal path is the Runtime's structured `mind_space_changed` event; this
      // is only the bounded fallback for a missed event (watcher unavailable).
      refreshMemoryList();
      refreshMemoryDreamStatus();
    }
    if (active?.type === 'memory'
      && Date.now() - (state.memory.dreamCheckedAt ?? 0) >= MEMORY_DREAM_FALLBACK_POLL_MS) {
      refreshMemoryDreamStatus();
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
    if (!state.visibilityHandler && typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
      state.visibilityHandler = () => {
        if (!document.hidden && state.memory.stale) scheduleMemoryRefresh();
      };
      document.addEventListener('visibilitychange', state.visibilityHandler);
    }
  }

  function close() {
    clearAllNoteSaveTimers();
    state.open = false;
    if (state.resizeHandler) { window.removeEventListener('resize', state.resizeHandler); state.resizeHandler = null; }
    if (state.pollTimer) { clearInterval(state.pollTimer); state.pollTimer = null; }
    if (state.paintTimer) { clearTimeout(state.paintTimer); state.paintTimer = null; }
    if (state.memory.eventTimer) { clearTimeout(state.memory.eventTimer); state.memory.eventTimer = null; }
    if (state.visibilityHandler) {
      if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') document.removeEventListener('visibilitychange', state.visibilityHandler);
      state.visibilityHandler = null;
    }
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
      if (active?.type === 'memory') {
        refreshMemoryList();
        refreshMemoryDreamStatus();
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
    if (mod && event.shiftKey && !event.altKey && key === 'f' && ['note', 'graph'].includes(activeTab()?.type)) {
      event.preventDefault();
      toggleFocusMode();
      return true;
    }
    if (statusReadable() && mod && !event.altKey && !event.shiftKey && key === 'k') {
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
      if (state.focusedReading && !event.defaultPrevented) {
        event.preventDefault();
        toggleFocusMode(true);
        return true;
      }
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
    locale,
    tr,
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
    openMemory,
    refreshMemoryList,
    loadMoreMemory,
    memorySearch,
    setMemoryFilter,
    clearMemoryFilters,
    rememberMemoryDialog,
    forgetMemoryItem,
    runMemoryDreamNow,
    openMemoryNote,
    refreshMemoryDreamStatus,
    memoryDreamControl,
    reindexMemory,
    archiveMemoryItem,
    restoreMemoryItem,
    correctMemoryFactDialog,
    forgetMemoryFactDialog,
    promoteMemoryDialog,
    openMemoryRowMenu,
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
    loadMoreLinks,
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
    locale, tr, relocalize: () => { if (!state.open) return; for (const tab of state.tabs) { if (tab.type === 'memory') tab.title = tr('记忆', 'Memory'); } const active = activeTab(); if (active?.type === 'memory') bumpView(active.key); paintAll(); repaintMemoryView(); },
    focused: () => state.open,
    unsavedDraftCount: () => Object.values(state.notes).filter(hasPendingDraft).length,
    flushPersisted: () => persist(),
  };
}
