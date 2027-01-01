// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: lifecycle.
// Factory with explicit live-binding accessors passed through `deps`.
import { deliveryUncertainRetryable, confirmUncertainDelivery, envelopeHasReceiptScope } from './connection-state.mjs';
import { sourceErrorSummary, validCollaboration } from './presentation.mjs';
import {
  projectSnapshot, embeddedHistory, applySessionMetadata, commandEnvelope, permissionConfirmed, contextModelChanged, retainInterruptedThoughts,
  mergeRestoredConversation, reconcileBackgroundJobs,
} from './state.mjs';
import { el, toast } from './ui.mjs';
export function createLifecycleModule(deps) {
/* --------------------------------------------------------------- lifecycle */

function dismissPage() {
  if (deps.sideMode) return;
  if (!deps.entryPage && !deps.botsPage.isManagerOpen()) return;
  if (deps.entryPage === 'bots') {
    deps.botsPage.close();
    deps.$('entry-page').classList.remove('bot-entry');
  } else if (deps.botsPage.isManagerOpen()) {
    deps.botsPage.close();
  }
  deps.entryPage = null;
  deps.$('entry-page').hidden = true;
  deps.stopSchedulePolling();
  for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', 'false');
}

async function newSession() {
  if (deps.sideMode) return;
  await deps.ensureProviderState();
  if (deps.providerConfigurationBlocksStart()) {
    deps.composerError(deps.providerSetupMessage());
    deps.render();
    return;
  }
  dismissPage();
  deps.resetScheduleProjection();
  deps.resetMcpForSessionChange();
  deps.resetMemoryForSessionChange();
  if (!deps.agentDrilldown) deps.stashDraft();
  deps.clearAgentDrilldown();
  deps.selection = null;
  deps.current = null;
  deps.skillRead = null;
  deps.skillDetail = null;
  deps.history = [];
  deps.historyLoaded = true;
  deps.uncertain = null;
  deps.pendingSubmit = false;
  deps.activeView = 'chat';
  deps.liveTrajectory = [];
  deps.liveTurnStartAt = null;
  deps.liveTurnClosed = false;
  deps.trajectorySelectedId = null;
  deps.trajectoryNodeLimit = 50;
  deps.trajectoryRange = null;
  deps.trajectoryViewport = null;
  deps.$('message').value = deps.drafts.get('new-session') ?? '';
  deps.queueDraftScan('new-session', deps.$('message').value);
  deps.resetTranscriptSurface();
  deps.$('conversation').replaceChildren();
  deps.render();
  deps.action(createTask);
}

async function createTask({ permission = deps.settings.defaultPermission } = {}) {
  const key = deps.selection?.id ?? null;
  const source = deps.currentSource;
  const sameHome = () => !deps.current && deps.currentSource === source && (deps.selection?.id ?? null) === key;
  await deps.ensureProviderState();
  if (!sameHome()) throw new Error('会话或工作区已切换，请重新操作');
  if (deps.providerConfigurationBlocksStart()) throw new Error(deps.providerSetupMessage());
  if (!deps.pendingCreation || deps.pendingCreation.key !== key) deps.pendingCreation = { key, id: crypto.randomUUID() };
  const pinned = deps.pendingModel ?? deps.providerState.data?.resolved_default_model ?? null;
  const axis = validCollaboration(deps.pendingCollaboration) ? deps.pendingCollaboration : 'chat';
  const result = await deps.api.createTask(key, deps.pendingCreation.id, pinned ?? undefined, axis);
  deps.pendingCreation = null;
  if (!sameHome()) throw new Error('会话或工作区已切换，请重新操作');
  const draftText = deps.$('message').value;
  if (deps.pendingModel) deps.pendingModel = null;
  // The created session's axis is what the Runtime wrote; the pending choice
  // only stated the request.
  if (validCollaboration(result.session?.collaboration)) deps.pendingCollaboration = result.session.collaboration;
  deps.pendingCreation = null;
  deps.history = [];
  deps.historyLoaded = true;
  deps.uncertain = null;
  deps.resetSyncState();
  deps.currentSource = result.source_id ?? null;
  deps.current = attachExtras(projectSnapshot(result.session), result.session);
  deps.resetScheduleProjection();
  deps.resetMcpForSessionChange();
  deps.resetMemoryForSessionChange();
  deps.resetSkillsForSessionChange();
  deps.lastEventSeq = result.session.last_sequence ?? 0;
  deps.activeView = 'chat';
  deps.liveTrajectory = [];
  deps.liveTurnStartAt = null;
  deps.liveTurnClosed = false;
  deps.trajectorySelectedId = null;
  deps.trajectoryNodeLimit = 50;
  deps.trajectoryRange = null;
  deps.trajectoryViewport = null;
  deps.resetTranscriptSurface();
  deps.$('conversation').replaceChildren();
  revealSidebarProject(deps.current.session.repository);
  deps.loadRightbar(deps.current.session.id);
  deps.render();
  void deps.refreshProviders({ quiet: true });
  if (draftText) {
    deps.$('message').value = draftText;
    deps.resizeComposer();
    deps.drafts.set(deps.draftKey(), draftText);
    if (deps.cleanDrafts.get('new-session') === draftText) deps.cleanDrafts.set(deps.draftKey(), draftText);
    deps.cleanDrafts.delete('new-session');
    deps.drafts.delete('new-session');
    deps.saveDrafts();
  }
  await refreshTasks();
  if (deps.current?.session.id !== result.session.id || deps.currentSource !== (result.source_id ?? null)) {
    throw new Error('会话已切换，请重新操作');
  }
  // A default and an explicit choice need the same Runtime confirmation.
  // Propagate failures so the pending first submission cannot continue.
  if (!permissionConfirmed(deps.current, result.session.id, permission)) {
    await deps.applyPermission(result.session.id, permission);
  }
  deps.$('message').focus();
  deps.refreshContextUsage();
  setTimeout(deps.refreshRunTelemetry, 100);
}

function revealSidebarProject(path) {
  const opened = deps.foldedGroups.delete(path || '(loose)');
  const parentId = deps.workspacePreference(path)?.workspaceId ?? 'default';
  if ((path && deps.foldedGroups.delete('workspace:' + parentId)) || opened) deps.saveSettings();
}

async function createTaskInWorkspace(path) {
  const draftText = deps.drafts.get('new-session') ?? '';
  let folder = deps.chosenWorkspaces.get(deps.workspaceKey(path));
  if (!folder && deps.tasks.some(task => task.primary_workspace === path)) folder = await deps.api.chooseRecentWorkspace(path);
  if (!folder) {
    // Empty projects have no Runtime history to authorize a recent-folder selection after restart.
    folder = await deps.api.chooseFolder();
    if (folder && deps.workspaceKey(folder.path) !== deps.workspaceKey(path)) throw new Error(`请选择原项目文件夹：${path}`);
    if (folder) deps.chosenWorkspaces.set(deps.workspaceKey(path), folder);
  }
  if (!folder) return;
  deps.selection = folder;
  deps.current = null;
  deps.history = [];
  deps.$('message').value = draftText;
  deps.drafts.set('new-session', draftText);
  deps.resetTranscriptSurface();
  deps.$('conversation').replaceChildren();
  await createTask();
}

async function openTask(task, { restoring = false, executionKind = null } = {}) {
  if (deps.uploadPending()) throw new Error('附件处理尚未完成，请先处理当前上传');
  if (!deps.sideMode) dismissPage();
  deps.closeFind();
  if (!deps.agentDrilldown) deps.stashDraft();
  deps.clearAgentDrilldown();
  const version = ++deps.opening;
  const priorSession = deps.current;
  const priorSource = deps.currentSource;
  deps.pendingReturnScroll = null;
  deps.openingTask = task;
  deps.botNav.syncNavigation();
  deps.activeView = 'chat';
  deps.renderHeader();
  deps.renderContextMeter();
  deps.renderTrajectory();
  deps.renderConversation();
  try {
    const result = await deps.api.openTask({ id: task.id, source_id: task.source_id });
    if (version !== deps.opening) return;
    const embedded = embeddedHistory(result.session);
    deps.history = embedded ?? [];
    deps.historyLoaded = embedded !== null;
    deps.selection = null;
    deps.uncertain = null;
    deps.resetSyncState();
    deps.pendingSubmit = false;
    if (!restoring) revealSidebarProject(task.primary_workspace);
    deps.currentSource = result.source_id ?? task.source_id;
    deps.currentExecutionKind = executionKind;
    if (priorSession && (priorSession.session.id !== result.session.id || priorSource !== deps.currentSource)) {
      leaveActiveSession(priorSession, priorSource);
    }
    const replayed = projectSnapshot(result.session, deps.history, { awaitingHistory: !deps.historyLoaded });
    const sessionKey = deps.draftKeyFor(deps.currentSource, result.session.id);
    const suspended = deps.suspendedSessions.get(sessionKey);
    deps.suspendedSessions.delete(sessionKey);
    deps.current = attachExtras(suspended && !replayed.historyPending
      ? mergeRestoredConversation(replayed, suspended) : replayed, result.session);
    deps.current.session = replayed.session;
    deps.current.status = replayed.status;
    deps.current.plan = replayed.plan ?? deps.current.plan;
    deps.current.approvals = replayed.approvals;
    deps.current.clarifications = replayed.clarifications;
    deps.current.definitionTrust = replayed.definitionTrust;
    deps.clearContextRead();
    deps.current.contextUsage = null;
    deps.current.contextCompacted = false;
    deps.resetScheduleProjection();
    deps.resetMcpForSessionChange();
    deps.resetMemoryForSessionChange();
    deps.resetSkillsForSessionChange();
    deps.lastEventSeq = result.session.last_sequence ?? 0;
    deps.activeView = 'chat';
    deps.liveTrajectory = [];
    deps.liveTurnStartAt = null;
    deps.liveTurnClosed = false;
    deps.trajectorySelectedId = null;
    deps.trajectoryNodeLimit = 50;
    deps.trajectoryRange = null;
    deps.trajectoryViewport = null;
    const openedKey = deps.draftKey();
    deps.$('message').value = deps.sessionDraft(openedKey, deps.current.session.id) ?? '';
    deps.queueDraftScan(openedKey, deps.$('message').value);
    deps.openingTask = null;
    deps.botNav.syncNavigation();
    deps.resetTranscriptSurface();
    deps.$('conversation').replaceChildren();
    deps.loadRightbar(deps.current.session.id);
    deps.render();
    void deps.refreshProviders({ quiet: true });
    deps.refreshContextUsage();
    scheduleBackgroundStatusRefresh();
    const openedSessionId = deps.current?.session?.id ?? null;
    if (!deps.historyLoaded) await loadHistory();
    if (version !== deps.opening || deps.current?.session?.id !== openedSessionId) return;
    setTimeout(() => {
      if (version === deps.opening && deps.current?.session?.id === openedSessionId) deps.refreshRunTelemetry();
    }, 100);
    deps.restoreTranscriptScrollPosition();
    deps.closeNarrowSidebar();
    if (deps.sideMode) deps.$('message')?.focus({ preventScroll: true });
  } finally {
    if (version === deps.opening && deps.openingTask) {
      deps.openingTask = null;
      deps.botNav.syncNavigation();
      deps.renderHeader();
      deps.renderContextMeter();
      deps.renderConversation();
    }
  }
}

/** A snapshot row carries Runtime-observed age, not an anchor; publish one so
 * the live duration keeps moving between refreshes. */
function activeJobRecord(job, prior = []) {
  const known = prior.find(candidate => candidate.task_id === job.task_id);
  return {
    ...(known ?? {}),
    ...job,
    started_at: known?.started_at ?? job.started_at ?? Date.now() - (job.elapsed_ms ?? 0),
    output: known?.output ?? job.output ?? '',
  };
}

function attachExtras(state, snapshot) {
  return {
    ...state,
    children: snapshot.children ?? state.children ?? [],
    backgroundTasks: (snapshot.active_background_tasks ?? state.backgroundTasks ?? []).map(job => activeJobRecord(job)),
    usage: state.usage ?? null,
  };
}

// Selection can also be cleared by switching projects without opening a task.
// Keep polling possible if the first directory read after detaching fails.
function leaveActiveSession(state, source) {
  deps.suspendRunningState(state, source);
  const waiting = state.approvals.length || state.clarifications.length || state.definitionTrust.length;
  if (!waiting && !['running', 'waiting_user'].includes(state.status)) return;
  deps.tasks = deps.tasks.map(task => task.id === state.session.id && task.source_id === source
    ? { ...task, status: waiting ? 'waiting_user' : state.status, status_confirmed: false } : task);
  void refreshTasks().catch(error => deps.showError(error.message));
}

// Only the selected session has an event subscription. Re-read the directory
// while another session is active, without stacking reads or replacing a
// focused tree on every tick. A foreground refresh supersedes a pending poll.
let backgroundStatusTimer;
function scheduleBackgroundStatusRefresh() {
  clearTimeout(backgroundStatusTimer);
  if (deps.sideMode || document.hidden || !deps.tasks.some(task => !deps.selectedTask(task)
    && ['running', 'waiting_user'].includes(task.status))) return;
  backgroundStatusTimer = setTimeout(() => {
    void refreshTasks({ background: true }).catch(error => deps.showError(error.message));
  }, 2000);
}

async function refreshTasks({ background = false } = {}) {
  clearTimeout(backgroundStatusTimer);
  let repaint = true;
  const request = ++deps.taskIndexRequest;
  const include = (deps.settings.archivedFilter ?? 'default') !== 'default';
  try {
    const index = await deps.api.listTasks(include ? { include_archived: true } : undefined);
    if (request !== deps.taskIndexRequest) return;
    const next = index.tasks ?? [];
    if (background && next.length === deps.tasks.length && next.every((task, i) =>
      task.id === deps.tasks[i].id && task.source_id === deps.tasks[i].source_id &&
      task.status === deps.tasks[i].status && task.status_confirmed === deps.tasks[i].status_confirmed &&
      task.last_activity_at === deps.tasks[i].last_activity_at && task.title === deps.tasks[i].title)) {
      repaint = false;
    }
    deps.tasks = next;
    deps.sourceErrors = index.source_errors ?? [];
  } catch (error) {
    if (request !== deps.taskIndexRequest) return;
    if (background) deps.tasks = deps.tasks.map(task => !deps.selectedTask(task) && ['running', 'waiting_user'].includes(task.status)
      ? { ...task, status_confirmed: false } : task);
    throw error;
  } finally {
    if (request === deps.taskIndexRequest) {
      deps.tasksLoading = false;
      if (repaint) deps.renderSidebar();
      scheduleBackgroundStatusRefresh();
    }
  }
  if (deps.sourceErrors.length) {
    const summary = sourceErrorSummary(deps.sourceErrors);
    const banner = deps.$('error-banner');
    banner.replaceChildren(el('div', undefined, summary.summary));
    const details = el('details', 'source-errors');
    details.append(el('summary', undefined, '查看错误详情'));
    for (const item of summary.details) details.append(el('p', undefined, `${item.count} 个来源：${item.message}`));
    banner.append(details);
    banner.hidden = false;
  }
}

async function refreshMetadata() {
  if (!deps.current) return;
  const id = deps.current.session.id;
  const source = deps.currentSource;
  const sessionBefore = deps.current.session;
  const snapshot = await deps.api.snapshot(id);
  if (deps.currentSource !== source || deps.current?.session.id !== id || deps.staleSequence(snapshot.last_sequence)) return;
  deps.startupRecovery = snapshot.startup_recovery ?? null;
  // A command-time confirmation cannot clear a plan or diff the event stream
  // already produced.
  deps.current = attachExtras(applySessionMetadata(deps.current, snapshot, { liveProjection: false }), snapshot);
  deps.reconcileUserShellTabs();
  deps.renderHeader();
  deps.renderConversationPlan();
  deps.renderComposerMeta();
  deps.renderContextMeter();
  deps.renderSidebar();
  if (contextModelChanged(sessionBefore, deps.current.session)) deps.refreshContextUsage();
}

async function refreshSnapshot() {
  if (!deps.current) return;
  const id = deps.current.session.id;
  const source = deps.currentSource;
  const snapshot = await deps.api.snapshot(id);
  if (deps.currentSource !== source || deps.current?.session.id !== id) return;
  deps.startupRecovery = snapshot.startup_recovery ?? null;
  // Same rule as a broadcast snapshot: a response that predates live state
  // must not replace it (it is the terminal-time refresh, so a slow answer
  // could otherwise resurrect the running row).
  if (deps.staleSequence(snapshot.last_sequence)) return;
  deps.lastEventSeq = Math.max(deps.lastEventSeq, snapshot.last_sequence ?? 0);
  const prior = deps.current;
  const diffQuery = deps.current.diffQuery;
  const diffError = deps.current.diffError;
  const settledBackgroundTasks = deps.current.settledBackgroundTasks ?? [];
  const priorBackgroundTasks = deps.current.backgroundTasks ?? [];
  const receivedHistory = embeddedHistory(snapshot);
  if (receivedHistory !== null) {
    deps.history = receivedHistory;
    deps.historyLoaded = true;
  }
  const replayed = projectSnapshot(snapshot, deps.history, { awaitingHistory: !deps.historyLoaded });
  deps.current = attachExtras(retainInterruptedThoughts(mergeRestoredConversation(replayed, prior), prior), snapshot);
  // The snapshot is the authority for session metadata, status and the plan;
  // the merge only protects the live transcript from a stale replay.
  deps.current.session = replayed.session;
  if (contextModelChanged(prior.session, replayed.session)) {
    deps.clearContextRead();
    deps.current.contextUsage = null;
    deps.current.contextCompacted = false;
    deps.refreshContextUsage();
  }
  deps.current.status = replayed.status;
  deps.current.plan = replayed.plan ?? deps.current.plan;
  deps.current.approvals = replayed.approvals;
  deps.current.clarifications = replayed.clarifications;
  deps.current.definitionTrust = replayed.definitionTrust;
  deps.current.settledBackgroundTasks = settledBackgroundTasks;
  const reconciled = reconcileBackgroundJobs({
    active: (snapshot.active_background_tasks ?? []).map(job => activeJobRecord(job, priorBackgroundTasks)),
    prior: priorBackgroundTasks,
    records: snapshot.background_tasks ?? [],
    settled: settledBackgroundTasks,
  });
  deps.current.backgroundTasks = reconciled.backgroundTasks;
  deps.current.settledBackgroundTasks = reconciled.settledBackgroundTasks;
  deps.current.diffQuery = diffQuery;
  if (!snapshot.diff) deps.current.diffError = diffError;
  deps.reconcileUserShellTabs();
  deps.setStateSyncing(false);
  deps.render();
  return receivedHistory !== null;
}

async function loadHistory() {
  if (!deps.current) return;
  const sessionId = deps.current.session.id;
  const fallback = () => {
    if (deps.current?.session?.id !== sessionId || deps.historyLoaded) return;
    // No authoritative history is coming: do not leave the conversation on
    // its loading state forever. The snapshot's own rows remain the only
    // fallback the runtime offered.
    deps.historyLoaded = true;
    const replayed = projectSnapshot(deps.current.session, deps.history, { awaitingHistory: false });
    deps.current = attachExtras(mergeRestoredConversation(replayed, deps.current), deps.current.session);
    deps.render();
  };
  let result;
  try {
    result = await deliver({ type: 'query_session_history', session_id: sessionId, query_id: crypto.randomUUID() });
  } catch (error) {
    fallback();
    throw error;
  }
  if (!result?.ok) fallback();
}

// A reconnect snapshot carries messages the old replay buffer never saw.
// Rebuild from the snapshot now, then replace it with the fresh durable log.
function reloadHistory() {
  loadHistory().catch(error => toast(`历史加载失败：${error.message}`, { tone: 'error', holdMs: 4000 }));
}

async function deliver(command, envelope = commandEnvelope(deps.current.session.id, command, deps.current.session.last_sequence ?? 0)) {
  let result = await deps.api.deliver(envelope);
  let confirmedAfterTimeout = false;
  if (!result.ok) {
    if (result.error.code === 'version_conflict') await refreshMetadata();
    // A read-only query that loses its answer has no effect to be uncertain
    // about. Freezing every command behind it would disable the composer after
    // a mere history refresh, so only mutating commands hold the gate.
    const readOnly = /^(query_|get_|list_)/.test(String(command.type));
    const uncertainOutcome = deliveryUncertainRetryable(result.error.kind);
    if (!readOnly && uncertainOutcome && envelopeHasReceiptScope(envelope)) {
      deps.uncertain = envelope;
      deps.deliveryConfirming = envelope.command_id;
      deps.renderInteractions();
      try {
        result = await confirmUncertainDelivery(envelope, {
          deliver: target => deps.api.deliver(target),
          isUncertain: () => deps.uncertain?.command_id === envelope.command_id,
        });
      } finally {
        if (deps.deliveryConfirming === envelope.command_id) deps.deliveryConfirming = null;
      }
      confirmedAfterTimeout = result.ok;
    }
    if (!result.ok) {
      const stillUnknown = deliveryUncertainRetryable(result.error.kind);
      if (stillUnknown) {
        deps.uncertain = envelope;
      } else if (deps.uncertain?.command_id === envelope.command_id) {
        // A definite refusal (unresolvable, conflict or runtime error) is not
        // a success and not a pending gate. Release the freeze and let the
        // Runtime snapshot show what actually happened.
        deps.uncertain = null;
        if (deps.current?.session?.id === envelope.session_id) {
          void refreshSnapshot().catch(() => {});
        }
      }
      deps.renderInteractions();
      throw new Error(result.error.message);
    }
  }
  if (deps.uncertain?.command_id === envelope.command_id) deps.uncertain = null;
  if (confirmedAfterTimeout && deps.current?.session?.id === envelope.session_id) {
    try { await refreshSnapshot(); } catch { /* the caller still has the confirmed result */ }
  }
  if (command.type === 'submit_message' && command.session_id === deps.current?.session.id) {
    if (deps.$('message').value.trim() === command.content) {
      deps.$('message').value = '';
      deps.clearDraft();
      deps.resizeComposer();
    }
    const sent = new Set((command.attachments ?? []).map(ref => ref.id));
    deps.attachmentDrafts.set(deps.draftKey(), deps.attachments().filter(item => !sent.has(item.attachment?.id)));
    deps.renderAttachments();
  }
  deps.renderInteractions();
  return result;
}
  return {
    dismissPage,
    newSession,
    createTask,
    revealSidebarProject,
    createTaskInWorkspace,
    openTask,
    activeJobRecord,
    attachExtras,
    leaveActiveSession,
    scheduleBackgroundStatusRefresh,
    refreshTasks,
    refreshMetadata,
    refreshSnapshot,
    loadHistory,
    reloadHistory,
    deliver,
  };
}