// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: event stream.
// Factory with explicit live-binding accessors passed through `deps`.
import { streamedOutputRate } from './telemetry.mjs';
import { browserActivity, goalTerminalFromEvent } from './presentation.mjs';
import { updateStreamingPlanItem } from './transcript-window.mjs';
import {
  projectSnapshot, embeddedHistory, applySessionMetadata, applyEvent, terminalEvents, applyUploadEvent, applyReadResult, contextModelChanged,
  expireDiffQuery, retainInterruptedThoughts, mergeRestoredConversation, reconcileBackgroundJobs, sessionModelState, sameModel,
} from './state.mjs';
import { toast } from './ui.mjs';
import { createScopedUnknownEventDiagnostics } from './event-registry.mjs';
const unknownDiagnosticsByApi = new WeakMap();
/** Safe unknown RuntimeEvent count for one window adapter and session scope. */
export function unknownRuntimeEventCount(api, sessionId) {
  const key = api && (typeof api === 'object' || typeof api === 'function') ? api : null;
  const diagnostics = key ? unknownDiagnosticsByApi.get(key) : null;
  return diagnostics ? diagnostics.snapshot(sessionId).count : 0;
}
export function createEventsModule(deps) {
/* ------------------------------------------------------------ event stream */

const unknownEvents = createScopedUnknownEventDiagnostics();
const diagnosticsApiKey = deps.api && (typeof deps.api === 'object' || typeof deps.api === 'function') ? deps.api : null;
if (diagnosticsApiKey) unknownDiagnosticsByApi.set(diagnosticsApiKey, unknownEvents);

deps.api.onEvent(frame => {
  // Only actual runtime frames carry RuntimeEvent tags. Unknown tags are
  // counted per session and never stored, logged or shown as a prompt.
  if (frame?.event === 'runtime') unknownEvents.record(frame.session_id, frame.data?.type);
  if (!deps.sideMode) {
    if (frame.event === 'bots_changed' || frame.event === 'connection') deps.botNav.invalidate(frame);
    if (frame.event === 'bots_changed') return;
    if (deps.knowledge.consumeEvent(frame)) return;
    if (frame.event === 'runtime' && frame.session_id === deps.current?.session?.id
      && terminalEvents.has(frame.data?.type)) {
      deps.knowledge.onTurnSettled();
    }
    deps.knowledge.onRuntimeEvent(frame);
  }
  if (frame.event === 'session_syncing') {
    if (!deps.current?.session?.id || frame.session_id === deps.current.session.id) {
      deps.setStateSyncing(true);
    }
    return;
  }
  if (deps.consumeBrowserTestEvent(frame)) return;
  if (deps.consumeMcpEvent(frame)) return;
  if (deps.consumeScheduleEvent(frame)) return;
  if (deps.consumeSkillEvent(frame)) return;
  if (deps.consumeMemoryEvent(frame)) return;
  if (deps.consumeReviewEvent(frame)) return;
  if (frame.event === 'connection') { deps.applyConnection(frame); if (!deps.sideMode) deps.knowledge.onConnection(frame); return; }
  if (frame.event === 'restored') {
    // The Main process reopened the confirmed session after a bridge loss.
    // Apply the fresh snapshot; history stays authoritative and is reloaded.
    deps.setStateSyncing(false);
    const result = frame.data ?? {};
    const session = result.session;
    if (!session?.id) return;
    deps.currentSource = result.source_id ?? deps.currentSource;
    const embedded = embeddedHistory(session);
    deps.history = embedded ?? [];
    deps.historyLoaded = embedded !== null;
    deps.startupRecovery = session.startup_recovery ?? null;
    deps.current = deps.attachExtras(projectSnapshot(session, deps.history, { awaitingHistory: !deps.historyLoaded }), session);
    deps.resetScheduleProjection();
    deps.resetMcpForSessionChange();
    deps.resetMemoryForSessionChange();
    deps.resetSkillsForSessionChange();
    deps.lastEventSeq = session.last_sequence ?? 0;
    deps.activeView = 'chat';
    deps.liveTrajectory = [];
    deps.liveTurnStartAt = null;
    deps.liveTurnClosed = false;
    deps.trajectorySelectedId = null;
    deps.trajectoryNodeLimit = 50;
    deps.trajectoryRange = null;
    deps.trajectoryViewport = null;
    const restoredKey = deps.draftKeyFor(deps.currentSource, session.id);
    deps.$('message').value = deps.sessionDraft(restoredKey, session.id) ?? deps.$('message').value;
    deps.queueDraftScan(restoredKey, deps.$('message').value);
    deps.reconcileUserShellTabs();
    deps.render();
    deps.applyConnection({ event: 'connection', state: 'connected', resumed: true });
    if (!deps.historyLoaded) deps.reloadHistory();
    deps.refreshRunTelemetry();
    deps.refreshContextUsage();
    // A reconnect is where a settlement this client missed becomes visible.
    deps.requestReviews();
    deps.refreshTasks();
    if (!deps.sideMode) deps.knowledge.onSessionChanged();
    return;
  }
  if (deps.attachmentEarly && frame.session_id === deps.attachmentEarly.sessionId && frame.event === 'runtime'
    && ['attachment_added', 'attachment_processing_failed'].includes(frame.data?.type)
    && frame.data.command_id && !deps.attachmentEarly.events.some(event => event.command_id === frame.data.command_id)) {
    if (deps.attachmentEarly.events.length < 16) deps.attachmentEarly.events.push(frame.data);
  }
  if (frame.event === 'error') {
    if (deps.current?.diffQuery?.status === 'pending') {
      deps.current = expireDiffQuery(deps.current, deps.current.diffQuery.id, 'Runtime 连接中断，变更结果未确认');
      deps.renderRightbar();
    }
    deps.showError(frame.error.message);
    return;
  }
  if (frame.event === 'handoff') return;
  if (frame.event === 'runtime' && ['secret_captured', 'secret_capture_failed'].includes(frame.data?.type)) {
    deps.applySecretCaptureEvent(frame.data);
    return;
  }
  if (frame.session_id === deps.current?.session.id && frame.event === 'runtime'
    && ['attachment_added', 'attachment_processing_failed'].includes(frame.data?.type)) {
    const previous = deps.attachments();
    const next = applyUploadEvent(previous, frame.data);
    if (next !== previous) {
      deps.attachmentDrafts.set(deps.draftKey(), next);
      deps.uploadingKey = null;
      deps.renderAttachments();
    }
  }
  if (frame.event === 'runtime' && frame.session_id !== deps.current?.session.id) {
    // A suspended running session keeps only its already-received live
    // projection for display continuity. A terminal event discards it; the
    // durable history query owns the settled transcript.
    const key = deps.draftKeyFor(deps.currentSource, frame.session_id);
    const cached = deps.suspendedSessions.get(key);
    if (cached && frame.data?.type) {
      if (terminalEvents.has(frame.data.type)) deps.suspendedSessions.delete(key);
      else deps.suspendedSessions.set(key, applyEvent(cached, frame.data));
    }
    return;
  }
  if (frame.session_id !== deps.current?.session.id) return;
  if (frame.event === 'snapshot') {
    if (deps.staleSequence(frame.data.last_sequence)) { deps.setStateSyncing(false); return; }
    deps.setStateSyncing(false);
    deps.startupRecovery = frame.data.startup_recovery ?? null;
    deps.lastEventSeq = Math.max(deps.lastEventSeq, frame.data.last_sequence ?? 0);
    const prior = deps.current;
    const diffQuery = deps.current?.diffQuery;
    const diffError = deps.current?.diffError;
    const settledBackgroundTasks = deps.current?.settledBackgroundTasks ?? [];
    const priorBackgroundTasks = deps.current?.backgroundTasks ?? [];
    const receivedHistory = embeddedHistory(frame.data);
    if (receivedHistory !== null) {
      deps.history = receivedHistory;
      deps.historyLoaded = true;
    }
    const replayed = projectSnapshot(frame.data, deps.history, { awaitingHistory: !deps.historyLoaded });
    deps.current = deps.attachExtras(mergeRestoredConversation(replayed, prior), frame.data);
    deps.current.session = replayed.session;
    deps.current.status = replayed.status;
    deps.current.plan = replayed.plan ?? deps.current.plan;
    deps.current.approvals = replayed.approvals;
    deps.current.clarifications = replayed.clarifications;
    deps.current.definitionTrust = replayed.definitionTrust;
    deps.current.settledBackgroundTasks = settledBackgroundTasks;
    const reconciled = reconcileBackgroundJobs({
      active: (frame.data.active_background_tasks ?? []).map(job => deps.activeJobRecord(job, priorBackgroundTasks)),
      prior: priorBackgroundTasks,
      records: frame.data.background_tasks ?? [],
      settled: settledBackgroundTasks,
    });
    deps.current.backgroundTasks = reconciled.backgroundTasks;
    deps.current.settledBackgroundTasks = reconciled.settledBackgroundTasks;
    // Lagged subscriptions can miss compaction even with the same model.
    deps.clearContextRead();
    deps.current.contextCompacted = false;
    deps.current.contextUsage = null;
    deps.current.diffQuery = diffQuery;
    if (!frame.data.diff) deps.current.diffError = diffError;
    deps.reconcileUserShellTabs();
    deps.render();
    if (!deps.sideMode) deps.knowledge.onSessionChanged();
    deps.refreshContextUsage();
    return;
  }
  if (frame.event !== 'runtime') return;
  const event = frame.data;
  if (event.type === 'startup_recovery') {
    deps.startupRecovery = event.recovery ?? null;
    deps.renderStartupRecovery();
    return;
  }
  if (event.type === 'diagnostics_loaded') {
    // A query answer, not conversation state: resolve the waiter that asked
    // for this exact report and never let it enter the transcript.
    const pending = deps.diagnosticRequests.get(event.query_id);
    if (pending) {
      clearTimeout(pending.timer);
      deps.diagnosticRequests.delete(event.query_id);
      pending.resolve(event.report);
    }
    return;
  }
  if (event.type === 'tool_output_loaded') {
    // A read answer, not conversation state: it resolves the query that asked
    // for it and never enters the transcript, trajectory or seq watermark.
    const pending = deps.toolOutputRequests.get(event.query_id);
    if (pending) {
      clearTimeout(pending.timer);
      deps.toolOutputRequests.delete(event.query_id);
      pending.resolve(event.output);
    }
    return;
  }
  if (event.type === 'usage_loaded') {
    if (deps.sessionUsageQuery?.sessionId === deps.current.session.id && event.query_id === deps.sessionUsageQuery.queryId
      && event.report?.scope === 'session') {
      deps.current = { ...deps.current, sessionUsage: event.report };
      deps.renderContextMeter();
    }
    return;
  }
  // Some bridges attach durable sequence numbers to live events. Once a
  // newer snapshot or event is applied, an earlier declaration cannot reopen
  // an older plan. Untagged Desktop streams retain their transport order.
  if (event.type === 'plan_updated' && typeof event.seq === 'number' && event.seq <= deps.lastEventSeq) return;
  if (event.type === 'plan_updated' && deps.current?.session?.id) {
    for (const key of [...deps.dismissedPlanApprovals]) {
      if (key.startsWith(`${deps.current.session.id}:`)) deps.dismissedPlanApprovals.delete(key);
    }
  }
  deps.recordLiveTrajectory(event);
  if (typeof event.seq === 'number') deps.lastEventSeq = Math.max(deps.lastEventSeq, event.seq);
  if (event.type === 'session_history_loaded') {
    deps.history = event.entries ?? [];
    deps.historyLoaded = true;
    deps.liveTrajectory = [];
    const replayed = projectSnapshot(deps.current.session, deps.history, { awaitingHistory: false });
    deps.current = retainInterruptedThoughts(mergeRestoredConversation(replayed, deps.current), deps.current);
    // History answers can arrive after a live PlanUpdated. Keep the plan the
    // current snapshot or event stream already projected.
    deps.current.plan ??= replayed.plan;
    // Durable history can turn a seemingly empty session into a conversation.
    deps.renderHeader();
    deps.renderComposerMeta();
    deps.renderContextMeter();
    deps.renderConversation();
    if (deps.rightbarOpen) deps.renderRightbar();
    else deps.renderSummary();
    if (deps.activeView === 'trajectory') deps.renderTrajectory();
    return;
  }
  if (event.type === 'session_opened') {
    deps.setStateSyncing(false);
    if (deps.staleSequence(event.session.last_sequence)) return;
    deps.lastEventSeq = Math.max(deps.lastEventSeq, event.session.last_sequence ?? 0);
    deps.awaitingSwitch = null;
    // The stale replay buffer predates whatever forced the reconnect; the
    // snapshot is the newer truth. Reload the durable log right after.
    const embedded = embeddedHistory(event.session);
    deps.history = embedded ?? [];
    deps.historyLoaded = embedded !== null;
    deps.current = deps.attachExtras(projectSnapshot(event.session, deps.history, { awaitingHistory: !deps.historyLoaded }), event.session);
    deps.resetMcpForSessionChange();
    deps.resetMemoryForSessionChange();
    deps.resetSkillsForSessionChange();
    deps.liveTrajectory = [];
    deps.liveTurnStartAt = null;
    deps.liveTurnClosed = false;
    deps.reconcileUserShellTabs();
    deps.render();
    if (!deps.historyLoaded) deps.reloadHistory();
    deps.refreshRunTelemetry();
    deps.refreshContextUsage();
    // A session's durable review index is read when the session is opened:
    // the replay carries the reviews its notices name, and this list also
    // reaches a row written before that mechanism. Terminal-time history
    // reloads do not repeat it.
    deps.requestReviews();
    deps.refreshTasks();
    return;
  }
  if (event.type === 'session_updated') {
    if (deps.staleSequence(event.session.last_sequence)) { deps.setStateSyncing(false); return; }
    deps.setStateSyncing(false);
    deps.lastEventSeq = Math.max(deps.lastEventSeq, event.session.last_sequence ?? 0);
    const sessionBefore = deps.current.session;
    deps.current = deps.attachExtras(applySessionMetadata(deps.current, event.session), event.session);
    const modelAfter = sessionModelState(deps.current.session);
    // Any movement of the committed choice or the executing model changes
    // whose context accounting the meter may show.
    const modelChanged = contextModelChanged(sessionBefore, deps.current.session);
    // The committed switch has been adopted by the live turn: the executing
    // model reached the choice WHILE the turn is running. A finished turn's
    // snapshot names the committed row as its model; that is not an adoption.
    const stillRunning = ['running', 'waiting_user'].includes(deps.current.session.status);
    if (stillRunning && deps.awaitingSwitch && deps.awaitingSwitch.sessionId === deps.current.session.id) {
      if (modelAfter.rejected && sameModel(modelAfter.rejected.model, deps.awaitingSwitch.model)) {
        // The running turn could not apply the choice: this is not adoption.
        deps.awaitingSwitch = null;
      } else if (modelAfter.executing && sameModel(modelAfter.executing, deps.awaitingSwitch.model)
        && sameModel(modelAfter.executing, modelAfter.configured)) {
        const adopted = deps.awaitingSwitch.model;
        deps.awaitingSwitch = null;
        toast(`已切换模型：${adopted.model}`, { tone: 'info', holdMs: 1800 });
      }
    }
    deps.reconcileUserShellTabs();
    deps.renderHeader();
    deps.renderComposerMeta();
    deps.renderComposerDocks();
    deps.renderContextMeter();
    deps.renderSidebar();
    // The runtime's status changed on this event: a turn can be Running before
    // its first streaming frame arrives. controls() owns the Stop/Send
    // visibility, so it must refresh from the same event that changed the
    // status instead of waiting for the next full render.
    deps.controls();
    // The status the runtime settles after a turn arrives here, not on the
    // terminal event. Refresh the running row and plan with the new status.
    deps.renderSummary();
    if (modelChanged) deps.refreshContextUsage();
    scheduleConversation();
    return;
  }
  if (event.type === 'token_usage') {
    // A snapshot of the request that just reported. A missing reasoning
    // breakdown is unreported, not the previous request's count.
    deps.current = {
      ...deps.current,
      outputRate: streamedOutputRate(deps.current.streamTiming, event.output_tokens, performance.now()) ?? deps.current.outputRate,
      usage: {
        input_tokens: event.input_tokens ?? null,
        output_tokens: event.output_tokens ?? null,
        cached_input_tokens: event.cached_input_tokens ?? null,
        reasoning_tokens: event.reasoning_tokens ?? null,
      },
    };
    deps.renderContextMeter();
    deps.scheduleRunTelemetry();
    scheduleConversation();
    return;
  }
  if (event.type === 'context_usage') {
    deps.clearContextRead();
    deps.current = { ...deps.current, contextUsage: event.accounting, contextCompacted: false, streamTiming: { first: null, last: null } };
    deps.renderContextMeter();
    return;
  }
  if (event.type === 'context_loaded') {
    const read = deps.current.contextQuery;
    if (applyReadResult(read, frame) === read) return;
    deps.clearContextRead();
    deps.current.contextUsage = event.accounting ?? null;
    if (deps.current.contextUsage) deps.current.contextCompacted = false;
    deps.renderContextMeter();
    return;
  }
  if (event.type === 'budget_loaded') {
    // A query answer, not conversation state. A stale correlation is dropped:
    // the status belongs to the session/epoch the client is showing now.
    if (!deps.budgetQueryId || event.query_id !== deps.budgetQueryId) return;
    deps.current = { ...deps.current, budget: event.status ?? null };
    deps.renderContextMeter();
    deps.renderGoalStatus();
    deps.renderSummary();
    return;
  }
  if (event.type === 'child_history_loaded') {
    const sessionId = event.session_id ?? deps.current?.session?.id;
    if (deps.current?.session.id === sessionId
      && deps.agentDrilldown
      && deps.agentDrilldown.parentSessionId === sessionId
      && deps.agentDrilldown.childId === event.child_id
      && (!deps.agentDrilldown.historyQueryId || !event.query_id || deps.agentDrilldown.historyQueryId === event.query_id)) {
      const key = deps.drilldownDraftKey(sessionId, event.child_id);
      const buffered = deps.childHistoryBuffers.get(key) ?? [];
      deps.childHistoryBuffers.delete(key);
      deps.agentDrilldown.history = deps.mergeChildHistoryEntries(event.entries ?? [], buffered);
      deps.agentDrilldown.historyLoaded = true;
      deps.agentDrilldown.historyReadOnly = !!event.read_only;
      deps.agentDrilldown.historyReason = event.reason ?? '';
      deps.agentDrilldown.historyError = null;
      scheduleConversation();
      deps.controls();
    }
    return;
  }
  if (event.type === 'child_history_appended') {
    const sessionId = event.session_id;
    if (!deps.current?.session || deps.current.session.id !== sessionId || !event.child_id) return;
    const entries = Array.isArray(event.entries) ? event.entries : [];
    if (!entries.length) return;
    if (deps.agentDrilldown
      && deps.agentDrilldown.parentSessionId === sessionId
      && deps.agentDrilldown.childId === event.child_id) {
      if (deps.agentDrilldown.historyLoaded) {
        deps.agentDrilldown.history = deps.mergeChildHistoryEntries(deps.agentDrilldown.history, entries);
        scheduleConversation();
        deps.controls();
      } else {
        deps.bufferChildHistory(deps.drilldownDraftKey(sessionId, event.child_id), entries);
      }
    }
    return;
  }
  if (event.type === 'child_input_accepted') {
    const sessionId = event.session_id;
    if (!deps.current?.session || deps.current.session.id !== sessionId || !event.child_id) return;
    const text = String(event.text ?? '').trim();
    const key = deps.drilldownDraftKey(sessionId, event.child_id);
    const pending = text ? (deps.childPendingSubmissions.get(key)?.get(text) ?? 0) : 0;
    if (pending > 0) {
      deps.dropChildPendingSubmission(sessionId, event.child_id, text);
      deps.clearAcceptedChildDraft(sessionId, event.child_id, text);
    }
    if (deps.agentDrilldown
      && deps.agentDrilldown.parentSessionId === sessionId
      && deps.agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      deps.controls();
    }
    return;
  }
  if (event.type === 'child_followup_started') {
    const sessionId = event.session_id;
    if (!deps.current?.session || deps.current.session.id !== sessionId || !event.child_id) return;
    deps.markChildFollowupRunning(sessionId, event.child_id, true);
    const child = (deps.current.children ?? []).find(item => item.id === event.child_id);
    if (child) {
      child.state = 'running';
      child.done = false;
      child.ok = false;
    }
    deps.renderHeader();
    deps.renderSummary();
    if (deps.agentDrilldown
      && deps.agentDrilldown.parentSessionId === sessionId
      && deps.agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      deps.controls();
    }
    return;
  }
  if (event.type === 'child_followup_finished') {
    const sessionId = event.session_id;
    if (!deps.current?.session || deps.current.session.id !== sessionId || !event.child_id) return;
    deps.markChildFollowupRunning(sessionId, event.child_id, false);
    deps.childPendingSubmissions.delete(deps.drilldownDraftKey(sessionId, event.child_id));
    const child = (deps.current.children ?? []).find(item => item.id === event.child_id);
    if (child) {
      child.state = 'settled';
      child.done = true;
      child.ok = !!event.ok;
      child.summary = event.summary ?? child.summary;
    }
    deps.renderHeader();
    deps.renderSummary();
    if (deps.agentDrilldown
      && deps.agentDrilldown.parentSessionId === sessionId
      && deps.agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      deps.controls();
    }
    if (deps.rightbarOpen) deps.renderRightbar();
    return;
  }
  if (event.type.startsWith('sub_agent_')) {
    deps.current = applySubagentEvent(deps.current, event);
    deps.renderHeader();
    if (deps.rightbarOpen) deps.renderRightbar();
    else deps.renderSummary();
    return;
  }
  if (event.type.startsWith('background_task_') || event.type === 'background_tasks_reconciled') {
    deps.current = applyBackgroundEvent(deps.current, event);
    deps.renderHeader();
    if (event.type === 'background_task_output') {
      deps.updateBackgroundOutput(event.task_id);
    } else {
      deps.refreshBackgroundTab();
      deps.renderSummary();
    }
    return;
  }
  if (event.type === 'notification') {
    // The Runtime's notification is the authority for outcomes a command
    // receipt cannot prove (for example a revoked reference). Show info too;
    // a warning/error keeps its longer hold.
    const warning = ['warning', 'error'].includes(event.level);
    toast(event.message, { tone: warning ? event.level : 'info', holdMs: warning ? 5000 : 2600 });
    return;
  }
  if (event.type === 'config_reloaded') {
    // Applied by the watcher or an explicit reload: the host read is the
    // authority, so re-read it instead of patching a local copy. A connection
    // result measured against the previous configuration is no longer proof.
    deps.providerTest = null;
    void deps.refreshProviders({ quiet: true });
    if (event.outcome === 'failed') {
      toast(`配置重新加载失败：${event.error ?? '未知错误'}`, { tone: 'error', holdMs: 5200 });
    } else if (event.outcome === 'applied') {
      toast(`配置已重新加载 · v${event.version}`, { tone: 'info', holdMs: 2200 });
    }
    return;
  }
  // Terminal bytes belong to the attached emulator and to nothing else. They
  // are never persisted, replayed, or folded into the transcript.
  if (event.type === 'user_shell_terminal_output') {
    deps.terminals.executionOutput(event.execution_id, event.data_base64);
    return;
  }
  const pendingDiff = deps.current.diffQuery?.status === 'pending' && event.query_id === deps.current.diffQuery.id;
  const statusBefore = deps.displayedTaskStatus();
  const activityBefore = deps.current.activity;
  const retryBefore = deps.modelRetry;
  deps.current = applyEvent(deps.current, event);
  deps.observeLiveToolClock(event);
  if (event.type === 'context_compacted') {
    deps.clearContextRead();
    deps.current = { ...deps.current, contextUsage: null, contextCompacted: true };
    deps.renderContextMeter();
    deps.refreshContextUsage();
  }
  if (typeof event.type === 'string' && event.type.startsWith('user_shell_')) {
    if (event.type === 'user_shell_exited') deps.terminals.executionExited(event);
    deps.reconcileUserShellTabs();
    deps.persistRightbar();
  }
  if (event.type === 'assistant_message_started' || event.type === 'reasoning_started') {
    deps.current.streamTiming ??= { first: null, last: null };
  }
  if (deps.current.streamTiming && (event.type === 'assistant_text_delta' || event.type === 'reasoning_delta') && event.delta) {
    const now = performance.now();
    deps.current.streamTiming = { first: deps.current.streamTiming.first ?? now, last: now };
  } else if (['assistant_attempt_reset', 'tool_call_completed', 'turn_yielded'].includes(event.type)
    || terminalEvents.has(event.type)) {
    deps.current.streamTiming = null;
  }
  if ((event.type === 'user_message_added' && event.message?.kind == null) || event.type === 'goal_recovery') {
    if (deps.displayedGoalTerminal?.sessionId === deps.current.session.id) deps.displayedGoalTerminal = null;
  }
  const execution = deps.current.session.execution_task;
  if (execution && (execution.running || event.type === 'task_cancelled')
    && deps.current.session.collaboration === 'goal' && terminalEvents.has(event.type)) {
    const terminal = goalTerminalFromEvent(event);
    if (terminal) deps.displayedGoalTerminal = {
      ...terminal, sessionId: deps.current.session.id, goalId: execution.goal_id, turn: deps.current.session.latest_turn_ordinal,
    };
  }
  if (event.type.startsWith('btw_') || event.type === 'goal_recap_created') deps.renderBtw();
  // A review card and the report tab both read the conversation projection.
  // The terminal arrives here (not through a query), so the pane is repainted
  // from the durable fact instead of a local guess.
  if (typeof event.type === 'string' && event.type.startsWith('review_') && deps.rightbarOpen) deps.renderRightbar();
  // The header and composer read status/activity; when an event changes either
  // they must be refreshed here, not only on the next full render.
  if (deps.displayedTaskStatus() !== statusBefore) {
    deps.renderSidebar();
    deps.renderHeader();
    deps.renderComposerMeta();
  } else if (deps.current.activity !== activityBefore) { deps.renderHeader(); deps.renderComposerMeta(); }
  deps.modelRetry = event.type === 'model_retrying' ? { attempt: event.attempt ?? 0, max: event.max_attempts ?? 0 } : null;
  if (terminalEvents.has(event.type)) { deps.pendingSubmit = false; deps.renderContextMeter(); setTimeout(deps.flushQueuedMessage, 0); }
  if (terminalEvents.has(event.type) && deps.current?.session?.id) deps.goalStatusProbes.delete(deps.current.session.id);
  if (terminalEvents.has(event.type) && deps.current?.session?.id) deps.goalStops.delete(deps.current.session.id);
  if (event.type === 'user_message_added' && deps.current?.session?.id) deps.goalStatusProbes.delete(deps.current.session.id);
  if (event.type === 'user_message_added' && deps.current?.session?.id) deps.goalStops.delete(deps.current.session.id);
  if (event.type === 'tool_call_started' && deps.current?.session?.id
    && (deps.current.session.collaboration ?? 'chat') === 'goal'
    && !deps.current.session.execution_task
    && (deps.goalStatusProbes.get(deps.current.session.id) ?? 0) < deps.GOAL_STATUS_PROBE_LIMIT) {
    // The goal record can be committed after the submit acknowledgement. A
    // probe can therefore miss it; retry on a later tool of the same turn (at
    // most three times) instead of leaving the bar absent or polling.
    deps.goalStatusProbes.set(deps.current.session.id, (deps.goalStatusProbes.get(deps.current.session.id) ?? 0) + 1);
    void deps.refreshMetadata().catch(() => {});
  }
  if (event.type === 'goal_continuation_stopped' && deps.current?.session?.id) {
    // The last window's yielded terminal already closed that window; the
    // runtime only refused to open another empty one. The goal still owes
    // work, so this is a warning — never a completion or failure receipt.
    const windows = event.consecutive_windows_without_work ?? 0;
    deps.goalStops.set(deps.current.session.id, { goalId: execution?.goal_id, turn: deps.current.session.latest_turn_ordinal, windows });
    deps.renderGoalStatus();
    deps.renderSummary();
    return;
  }
  if (event.type === 'turn_yielded' && !deps.openingTask) {
    // A goal window closed with work still owed; the runtime continues the
    // same logical turn in a fresh window. This is NOT a completion — no
    // receipt is painted — and the snapshot is re-read so the Goal bar shows
    // the runtime's own projection rather than a window-local guess.
    deps.refreshSnapshot().catch(error => {
      if (deps.isSnapshotRetryableError(error)) deps.scheduleSnapshotRetry(deps.current.session.id);
      else deps.showError(error.message);
    });
  }
  if (terminalEvents.has(event.type) && deps.sessionFileRoot()) {
    // The turn may have created, changed or removed files. Reload the file
    // tree's already-open directories and every open preview from disk; the
    // tab's own renderer choice and scroll target survive, only the bytes
    // change. A preview is read-only, so there is no edit to protect.
    deps.refreshWorkspaceViews(deps.current.session);
  }
  if (terminalEvents.has(event.type) && deps.hasWorkspace()) {
    const owner = deps.draftKey();
    const attemptDiff = (attempt = 0) => {
      if (attempt > 6 || deps.openingTask || !deps.current?.session?.repository || deps.draftKey() !== owner) return;
      if (deps.loading || deps.uncertain) { setTimeout(() => attemptDiff(attempt + 1), 400); return; }
      deps.requestDiff();
    };
    setTimeout(() => attemptDiff(), 800);
  }
  if (event.type === 'tool_call_completed') {
    // These two tools change the Skill registry on disk. The next list answer
    // is the authority; this only asks for it while the change is fresh.
    const tool = deps.current.tools.findLast(item => (item.callId ?? item.id) === event.id);
    if (tool && ['save_skill', 'delete_skill'].includes(tool.name)) deps.requestSkills({ force: true });
    if (event.ok && tool?.name === 'update_plan' && deps.current.session.collaboration === 'goal'
      && deps.current.plan?.state !== 'active') {
      // A fast tool can commit its plan just after the admission snapshot.
      const sessionId = deps.current.session.id;
      void deps.refreshMetadata().then(() => {
        if (deps.current?.session.id !== sessionId) return;
        scheduleConversation();
        if (deps.rightbarOpen) deps.renderRightbar();
      }).catch(() => {});
    }
  }
  if (event.type === 'definition_trust_resolved') {
    // The resolved event arrives for every client; the decision may have
    // written a persistent approval. Re-read the registry instead of guessing
    // from the decision.
    if (deps.current) deps.requestSkills({ force: true });
  }
  if (['diff_updated', 'diff_failed'].includes(event.type) && deps.current.diffQuery
    && event.query_id === deps.current.diffQuery.id
    && ['confirmed', 'failed'].includes(deps.current.diffQuery.status)) {
    if (pendingDiff && deps.rightbarOpen) {
      const tab = Object.values(deps.rightbarTabs).find(item => item.kind === 'changes' && item.source !== 'confirmed');
      if (tab && !tab.selected) tab.selected = deps.current.diff?.files?.[0]?.path ?? null;
    }
    deps.renderRightbar();
    deps.renderConversation();
  }
  deps.controls();
  if (event.type === 'assistant_text_delta' && deps.current.activity === activityBefore && deps.modelRetry === retryBefore) scheduleStreamingPaint();
  else if (event.type !== 'plan_updated') scheduleConversation();
  const refreshWorkspace = (event.type === 'tool_call_completed' && event.applied_diff && deps.rightbarOpen
    && Object.values(deps.rightbarTabs).some(tab => tab.sessionChanges))
    || (['tool_call_started', 'tool_call_completed'].includes(event.type)
      && deps.current.tools.some(tool => (tool.callId ?? tool.id) === event.id && browserActivity(tool)));
  if (refreshWorkspace) deps.renderRightbar();
  if (['approval_requested', 'approval_resolved', 'clarification_requested', 'clarification_resolved', 'definition_trust_requested', 'definition_trust_resolved'].includes(event.type)) deps.renderInteractions();
  if (terminalEvents.has(event.type) || [
    'user_message_added', 'goal_recovery', 'plan_updated', 'approval_requested', 'approval_resolved',
    'clarification_requested', 'clarification_resolved', 'definition_trust_requested', 'definition_trust_resolved',
  ].includes(event.type)) {
    deps.renderSummary();
    deps.renderGoalStatus();
  } else if (!refreshWorkspace && ['tool_call_images', 'tool_call_completed'].includes(event.type)) deps.renderSummary();
  if (event.type === 'turn_progress') deps.scheduleRunTelemetry();
  if (terminalEvents.has(event.type) && !deps.openingTask) {
    // Read-only settlement refresh must not lock navigation or consume clicks.
    const sessionId = deps.current.session.id;
    (async () => {
      const historyLoaded = await deps.refreshSnapshot();
      if (deps.openingTask || deps.current?.session.id !== sessionId) return;
      deps.refreshRunTelemetry();
      if (!historyLoaded) await deps.loadHistory();
      await deps.refreshTasks();
    })().catch(error => {
      if (deps.isSnapshotRetryableError(error)) deps.scheduleSnapshotRetry(sessionId);
      else deps.showError(error.message);
    });
  }
  if (terminalEvents.has(event.type) && deps.rightbarOpen) deps.renderRightbar();
});

function applySubagentEvent(state, event) {
  const children = [...(state.children ?? [])];
  const index = children.findIndex(child => child.id === event.id);
  const next = { ...(index >= 0 ? children[index] : { id: event.id }) };
  if (event.type === 'sub_agent_updated') Object.assign(next, {
    nickname: event.nickname, role: event.role, title: event.title, done: event.done, ok: event.ok,
    detail: event.detail, background: event.background, scope: event.scope, outcome: event.outcome,
    ...(event.done ? { summary: event.detail } : {}),
  });
  if (event.type === 'sub_agent_state_changed') {
    next.state = event.state;
    if (event.state === 'settled') next.done = true;
    else if (event.state === 'running' || event.state === 'interrupted') next.done = false;
  }
  if (event.type === 'sub_agent_progress') Object.assign(next, { input_tokens: event.input_tokens, output_tokens: event.output_tokens, cached_input_tokens: event.cached_input_tokens });
  if (event.type === 'sub_agent_activity') Object.assign(next, { phase: event.phase, tool: event.tool, preview: event.preview, is_error: event.is_error });
  if (index >= 0) children[index] = next; else children.push(next);
  return { ...state, children };
}

function applyBackgroundEvent(state, event) {
  const jobs = [...(state.backgroundTasks ?? [])];
  if (event.type === 'background_tasks_reconciled') {
    // Authoritative replacement after a lifecycle broadcast lag. Keep the local
    // clock anchor and streamed output for rows we already know.
    const prior = new Map(jobs.map(job => [job.task_id, job]));
    const active = (event.tasks ?? []).map(task => {
      const known = prior.get(task.task_id);
      return known
        ? { ...known, program: task.program, args: task.args, pid: task.pid, elapsed_ms: task.elapsed_ms }
        : { ...task, started_at: Date.now() - (task.elapsed_ms ?? 0), output: '' };
    });
    return { ...state, backgroundTasks: active };
  }
  if (event.type === 'background_task_started') {
    jobs.push({ task_id: event.task_id, program: event.program, args: event.args, pid: event.pid, elapsed_ms: 0, started_at: Date.now(), output: '' });
    return { ...state, backgroundTasks: jobs };
  }
  if (event.type === 'background_task_output') {
    const index = jobs.findIndex(job => job.task_id === event.task_id);
    if (index >= 0) jobs[index] = { ...jobs[index], output: `${jobs[index].output ?? ''}${event.chunk ?? ''}`.slice(-65536) };
    return { ...state, backgroundTasks: jobs };
  }
  if (event.type === 'background_task_exited') {
    const exiting = jobs.find(task => task.task_id === event.task_id);
    // A snapshot refresh can drop the active row before this event arrives.
    // The exit event itself is the authority for the terminal fact.
    const record = exiting ?? { task_id: event.task_id, program: '', args: [], started_at: Date.now() };
    const settled = [...(state.settledBackgroundTasks ?? []), {
      ...record,
      status: event.ok === false ? 'failed' : 'completed',
      finished_at: Date.now(),
      output: event.output ?? record.output ?? '',
      exit_code: event.exit_code,
      duration_ms: event.duration_ms,
      stopped: event.stopped === true,
    }].slice(-20);
    deps.pendingJobStops.delete(event.task_id);
    if (deps.jobsArmed === event.task_id) deps.disarmJob();
    return { ...state, backgroundTasks: jobs.filter(task => task.task_id !== event.task_id), settledBackgroundTasks: settled };
  }
  if (event.type === 'background_task_unknown') {
    // The runtime could not establish the task's outcome. That is its own
    // terminal fact: never paint it as running, failed, or stopped.
    const record = jobs.find(task => task.task_id === event.task_id);
    const settled = [...(state.settledBackgroundTasks ?? []), {
      ...(record ?? { task_id: event.task_id, program: '', args: [], started_at: Date.now() }),
      status: 'unknown',
      finished_at: Date.now(),
      output: event.output ?? record?.output ?? '',
      duration_ms: event.duration_ms,
      stopped: false,
    }].slice(-20);
    deps.pendingJobStops.delete(event.task_id);
    if (deps.jobsArmed === event.task_id) deps.disarmJob();
    return { ...state, backgroundTasks: jobs.filter(task => task.task_id !== event.task_id), settledBackgroundTasks: settled };
  }
  return { ...state, backgroundTasks: jobs };
}

let fullPaintPending = false;
// A streaming delta only appends to one assistant message. Painting the whole
// transcript for every token batch makes long sessions cost O(history) per
// frame (measured 60ms/frame at 300 turns). A delta-only frame therefore
// updates just that message; any other event in the same frame upgrades the
// paint to the full transcript diff.
function scheduleConversation() {
  fullPaintPending = true;
  schedulePaint();
}
function scheduleStreamingPaint() {
  schedulePaint();
}
function schedulePaint() {
  if (deps.paintPending) return;
  deps.paintPending = true;
  requestAnimationFrame(() => {
    const full = fullPaintPending;
    deps.paintPending = false;
    fullPaintPending = false;
    if (full) deps.renderConversation();
    else renderStreamingMessage();
  });
}

function streamingMessageById(messages, messageId) {
  for (let at = (messages?.length ?? 0) - 1; at >= 0; at -= 1) {
    if (messages[at]?.id === messageId) return messages[at];
  }
  return null;
}

function syncStreamingPlanItem(messageId) {
  const plan = deps.transcriptPlan;
  const item = updateStreamingPlanItem({
    plan,
    owner: deps.currentTranscriptOwner(),
    messageId,
    message: streamingMessageById(deps.current.messages, messageId),
    estimateBlock: deps.estimateTranscriptBlock,
    window: deps.transcriptWindow,
  });
  if (!item) return null;
  plan.version = ++deps.transcriptPlanVersion;
  deps.transcriptFindCache = null;
  return item;
}

function renderStreamingMessage() {
  const list = deps.$('conversation');
  const scroller = deps.$('conversation-scroll');
  const messageId = deps.current?.streamingMessageId;
  if (!deps.current || !messageId || deps.openingTask || !list || !scroller) {
    deps.renderConversation();
    return;
  }
  const key = `message:${messageId}`;
  const row = list.querySelector(`[data-key="${key}"]`);
  const win = deps.transcriptWindow;
  if (!row && !(win && !win.following)) {
    deps.renderConversation();
    return;
  }
  // Only the streaming message changed since the plan was projected. Update
  // that message in place; a missing or mismatched plan/window falls back to
  // a full render so classification, find order and remount text stay exact.
  const item = syncStreamingPlanItem(messageId);
  if (!item) {
    deps.renderConversation();
    return;
  }
  if (!row) {
    // The streaming row belongs to a block outside the mounted window while
    // the reader is scrolled away. Leave the DOM and scroll position untouched;
    // remounting later paints the accumulated text from the updated plan.
    if (!deps.$('find-bar').hidden) deps.updateFind(false);
    deps.updateScrollBottom();
    return;
  }
  deps.assistantTextNode(new Map([[key, row]]), item);
  if (win && deps.transcriptPlan?.owner === deps.currentTranscriptOwner()) {
    if (!win.fullRender) deps.measureTranscriptBlocks(win, list);
    if (win.following) {
      const target = scroller.scrollHeight;
      if (Math.abs(scroller.scrollTop - target) > 0.5) {
        deps.transcriptProgrammaticScrollTop = target;
        scroller.scrollTop = target;
      }
      win.handleScroll(scroller.scrollTop, Math.max(1, scroller.clientHeight || 800), { programmatic: true });
      deps.transcriptProgrammaticScrollTop = scroller.scrollTop;
    }
  } else {
    const nearBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 120;
    if (nearBottom) scroller.scrollTop = scroller.scrollHeight;
  }
  if (!deps.$('find-bar').hidden) deps.updateFind(false);
  deps.updateScrollBottom();
  deps.updateTurnRailActive();
}
  return {
    scheduleConversation,
    unknownEvents,
  };
}