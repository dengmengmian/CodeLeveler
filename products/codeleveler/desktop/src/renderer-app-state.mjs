// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: app state.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionDetails, connectionProblem, connectionUsable, runtimeOf, snapshotFailureRetryable } from './connection-state.mjs';
import { sessionWorkspaceRoot } from './presentation.mjs';
import { el, toast } from './ui.mjs';
import { unknownRuntimeEventCount } from './renderer-events.mjs';
export function createAppStateModule(deps) {
/* --------------------------------------------------------------- app state */

function isHome() {
  if (deps.sideMode && deps.current) return false;
  return !deps.current || (!deps.botNav.active() && !deps.botNav.owner() && deps.botReturn?.sessionId !== deps.current.session.id && !deps.current.messages.length && !deps.current.tools.length
    && !deps.current.approvals.length && !deps.current.clarifications.length && !deps.current.plan?.steps?.length
    && !deps.current.session.execution_task?.goal_id && !deps.current.children?.length && !deps.current.backgroundTasks?.length
    && !deps.liveWorkspaceTerminals().length && !attachments().some(item => item.status === 'ready' && item.attachment));
}
function hasWorkspace() {
  return typeof deps.current?.session.repository === 'string' && deps.current.session.repository !== '';
}
function sessionFileRoot(session = deps.current?.session) {
  return sessionWorkspaceRoot(session);
}
function attachments() {
  if (deps.agentDrilldown) return [];
  return deps.attachmentDrafts.get(draftKey()) ?? [];
}
// A draft belongs to one stored session identity: the source store that owns
// the session plus its SessionId. Two Hosts that happen to reuse a SessionId
// (copied fixtures, restored backups) can never share a composer draft or its
// pending attachments.
function draftKeyFor(source, sessionId) {
  return sessionId ? `${source || ''}:${sessionId}` : 'new-session';
}
function draftKey() { return deps.current ? draftKeyFor(deps.currentSource, deps.current.session.id) : 'new-session'; }
// Legacy drafts were keyed by the bare SessionId. Move one into the scoped key
// the first time that exact session is opened; a draft written under another
// source's scoped key is never consulted.
function sessionDraft(key, sessionId) {
  if (deps.drafts.has(key)) return deps.drafts.get(key);
  if (sessionId && deps.drafts.has(sessionId)) {
    const legacy = deps.drafts.get(sessionId);
    deps.drafts.delete(sessionId);
    deps.cleanDrafts.delete(sessionId);
    deps.drafts.set(key, legacy);
    deps.saveDrafts();
    return legacy;
  }
  return undefined;
}
function uploadPending() {
  return attachments().some(item => ['uploading', 'queued', 'unknown'].includes(item.status));
}
function stashDraft() { if (deps.sideMode && !deps.sideReady) return; const key = draftKey(); const value = deps.$('message').value; deps.drafts.set(key, value); deps.saveDrafts(); deps.queueDraftScan(key, value); }

function resetSyncState() {
  if (deps.snapshotRetryTimer) { clearTimeout(deps.snapshotRetryTimer); deps.snapshotRetryTimer = null; }
  deps.stateSyncing = false;
}
function setStateSyncing(on) {
  if (deps.stateSyncing === on) return;
  deps.stateSyncing = on;
  if (on) deps.snapshotRetryDelay = 1000;
  controls();
  if (deps.current) deps.renderHeader();
  deps.scheduleConversation();
}
function isSnapshotRetryableError(error) {
  return snapshotFailureRetryable(error);
}
function scheduleSnapshotRetry(sessionId) {
  setStateSyncing(true);
  if (deps.snapshotRetryTimer) return;
  const attempt = async () => {
    deps.snapshotRetryTimer = null;
    if (!deps.current || deps.current.session.id !== sessionId) return;
    try {
      const historyLoaded = await deps.refreshSnapshot();
      if (deps.openingTask || deps.current?.session?.id !== sessionId) return;
      deps.refreshRunTelemetry();
      if (!historyLoaded) await deps.loadHistory();
      await deps.refreshTasks();
      setStateSyncing(false);
    } catch (error) {
      if (isSnapshotRetryableError(error)) {
        deps.snapshotRetryTimer = setTimeout(attempt, deps.snapshotRetryDelay);
        deps.snapshotRetryDelay = Math.min(deps.snapshotRetryDelay * 2, 5000);
      } else {
        setStateSyncing(false);
        showError(error.message);
      }
    }
  };
  deps.snapshotRetryTimer = setTimeout(attempt, deps.snapshotRetryDelay);
}

function controls() {
  const sideGated = deps.sideMode && !deps.sideReady;
  const seat = deps.$('composer-seat');
  if (seat && deps.sideMode) {
    seat.hidden = sideGated;
    seat.inert = sideGated;
  }
  const uploads = uploadPending();
  const drilldown = !!deps.agentDrilldown;
  const drilldownWritable = drilldown
    && !deps.agentDrilldown.historyReadOnly
    && deps.agentDrilldown.historyLoaded
    && !!deps.drilldownChild();
  const childRunning = drilldown && deps.childFollowupRunning(deps.agentDrilldown.parentSessionId, deps.agentDrilldown.childId);
  const hasContent = deps.$('message').value.trim() !== '' || attachments().some(item => item.status === 'ready');
  const running = ['running', 'waiting_user'].includes(deps.current?.status);
  const offline = !connectionUsable(deps.connectionState);
  const frozen = sideGated || deps.loading || !!deps.uncertain || uploads || offline || deps.stateSyncing || (drilldown && !drilldownWritable);
  deps.$('message').disabled = sideGated || (drilldown && !drilldownWritable);
  deps.$('message').placeholder = drilldown
    ? (drilldownWritable ? '描述任务，/ 调用指令' : '此子 Agent 只读或历史暂不可用')
    : '描述任务，/ 调用指令';
  deps.$('send').disabled = sideGated || deps.composerSubmitting || frozen || !hasContent || childRunning;
  const sendStatus = deps.$('composer-send-status');
  const sendStatusText = drilldown
    ? (drilldownWritable ? '' : '只读下钻')
    : deps.composerSubmitting ? '正在发送…' : '';
  if (sendStatus.textContent !== sendStatusText) sendStatus.textContent = sendStatusText;
  deps.$('attachment-add').disabled = sideGated || frozen || drilldown;
  const summaryAdd = deps.$('summary-panel')?.querySelector?.('[data-summary-focus="add"]');
  if (summaryAdd) summaryAdd.disabled = deps.$('attachment-add').disabled;
  deps.$('model-picker').disabled = frozen;
  const modePicker = deps.$('mode-picker');
  modePicker.disabled = frozen;
  if (frozen) modePicker.removeAttribute('aria-haspopup');
  else modePicker.setAttribute('aria-haspopup', 'menu');
  deps.$('permission-picker').disabled = frozen;
  deps.paintReviewEntry();
  deps.$('workspace-picker').disabled = frozen;
  deps.$('new-session').disabled = deps.loading || uploads || offline;
  deps.$('leading-new').disabled = deps.$('new-session').disabled;
  deps.$('stop').hidden = drilldown ? !childRunning : (!running || deps.stateSyncing);
  deps.$('stop').disabled = deps.loading;
  deps.$('send').hidden = drilldown ? (!drilldownWritable || childRunning) : ((running && !hasContent) || deps.stateSyncing);
  for (const button of document.querySelectorAll('#workspace-list .session-row, #workspace-list .group-new, .pane-tab, .add-tab, .add-tab-menu')) {
    button.disabled = deps.loading || !!deps.uncertain || uploads;
  }
  // A definition-trust answer is the exception: an explicit `/skill` send is
  // itself waiting on that answer, so the submit action's `loading` flag is
  // true by construction. The card disables its own buttons when one is
  // clicked; the global in-flight flag must not deadlock the waiter it awaits.
  for (const button of document.querySelectorAll('.takeover button')) {
    if (button.closest('.definition-trust-card')) continue;
    if (button.closest('.clarification-card')) {
      const blocked = button.dataset.uploadBlocked === 'true'
        || (button.classList.contains('clarification-send') && button.dataset.noAnswer === 'true');
      button.disabled = deps.loading || !!deps.uncertain || blocked;
      continue;
    }
    button.disabled = deps.loading || !!deps.uncertain;
  }
  deps.renderTaskIndicator();
  deps.refreshCommandMenu();
}

// One visible state, sourced from both layers the bridge reports: the child
// process channel (`state`) and what the runtime itself proved (`runtime`).
// A live child is never rendered as a usable runtime on its own.
function applyConnection(frame) {
  const wasUsable = connectionUsable(deps.connectionState);
  const previousRuntime = runtimeOf(deps.connectionState);
  const runtime = frame.runtime === undefined
    ? previousRuntime
    : frame.runtime.state && frame.runtime.state !== previousRuntime.state
      ? { ...frame.runtime }
      : { ...previousRuntime, ...frame.runtime };
  if (deps.connectionState.state !== frame.state) deps.settingsRuntimeProbe = null;
  deps.connectionState = { ...deps.connectionState, ...frame, runtime };
  const usable = connectionUsable(deps.connectionState);
  deps.paintSettingsRuntime();
  // An MCP request that was in flight when the stream dropped has an unknown
  // outcome. Release its latch and say so; reconnecting reads the authority.
  if (!usable && wasUsable) {
    deps.mcpTransportLost();
    // A memory request in flight when the stream dropped has an unknown
    // outcome; releasing its latch says so instead of leaving a false "pending".
    const lostMemoryLabel = deps.memoryActions.drop();
    if (lostMemoryLabel) {
      clearTimeout(deps.memoryActionTimer);
      deps.memoryActionTimer = null;
      const message = `连接中断：${lostMemoryLabel}的结果未知，请在重新连接后刷新记忆状态。`;
      if (deps.memoryView.dialog?.open) { deps.memoryView.error = message; deps.paintMemoryDialog(); }
      else toast(message, { tone: 'warning', holdMs: 6000 });
    }
    if (deps.skillRead?.status === 'pending') {
      deps.skillRead = { ...deps.skillRead, status: 'unknown', error: 'Runtime 连接中断；技能状态未确认。重新连接后会重新读取。' };
      deps.paintSkills();
    }
  } else if (usable && (!wasUsable || frame.resumed)) {
    if (deps.settingsSection === 'mcp' && deps.$('settings-dialog').open) deps.refreshMcp();
    // A reconnect invalidates every in-flight answer; re-read the registry
    // rather than leaving a stale list or an unanswered query.
    if (deps.current) deps.requestSkills({ force: true });
    else deps.requestHomeSkills({ force: true });
    if (deps.memoryView.dialog) deps.requestMemoryStatus({ silent: true });
  }
  // Old drafts are rescanned only once the host bridge answers; retry on a
  // later connection instead of leaving them permanently unpersisted.
  if (usable && deps.legacyDrafts.size) void deps.migrateLegacyDrafts();
  const banner = deps.$('connection-banner');
  if (banner) {
    const problem = connectionProblem(deps.connectionState);
    if (!problem) {
      banner.hidden = true;
      banner.replaceChildren();
      delete banner.dataset.tone;
      if (frame.resumed) toast('已重新连接 Runtime', { tone: 'success', holdMs: 2200 });
    } else {
      banner.dataset.tone = problem.tone;
      banner.replaceChildren(el('span', 'connection-text', problem.text));
      if (problem.tone === 'error') {
        const details = connectionDetails(deps.connectionState, deps.$('brand-version').textContent);
        const unknownCount = unknownRuntimeEventCount(deps.api, deps.current?.session?.id);
        if (unknownCount > 0) details.push(['未知 Runtime 事件', String(unknownCount)]);
        if (details.length) {
          const box = el('details', 'connection-details');
          box.append(el('summary', undefined, '诊断信息'));
          for (const [label, value] of details) {
            box.append(el('div', 'connection-detail-row', `${label}：${value}`));
          }
          banner.append(box);
        }
      }
      if (problem.retry) {
        const retry = el('button', 'button secondary small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => action(() => deps.api.reconnect()));
        banner.append(retry);
      }
      banner.hidden = false;
    }
  }
  if (deps.current && usable !== wasUsable) deps.renderSummary();
  deps.renderGoalStatus();
  controls();
}

async function action(callback, { onError = null, clearGlobal = true } = {}) {
  if (clearGlobal) showError('');
  deps.busy += 1;
  deps.loading = true;
  controls();
  try {
    return await callback();
  } catch (error) {
    if (onError) onError(error.message);
    else showError(error.message);
  } finally {
    deps.loading = --deps.busy > 0;
    controls();
  }
}

function showError(message) {
  const banner = deps.$('error-banner');
  banner.textContent = message;
  banner.hidden = !message;
}
function composerError(message) {
  const node = deps.$('composer-error');
  node.textContent = message;
  node.hidden = !message;
}
  return {
    isHome,
    hasWorkspace,
    sessionFileRoot,
    attachments,
    draftKeyFor,
    draftKey,
    sessionDraft,
    uploadPending,
    stashDraft,
    resetSyncState,
    setStateSyncing,
    isSnapshotRetryableError,
    scheduleSnapshotRetry,
    controls,
    applyConnection,
    action,
    showError,
    composerError,
  };
}